//! Duplicate files: files with identical content, found without reading
//! more than needed.
//!
//! - Candidates come from the Disk index (refreshed first), which already knows every file of
//!   at least [`index::MIN_TRACKED_FILE`] and its size, so no extra walk of
//!   the drive is needed. Folders where the index kept only the largest
//!   files are listed again so no big file is missed.
//! - Files are grouped by size, then by a hash of their first and last
//!   64 KiB, and only files still matching are hashed in full (BLAKE3).
//! - System files, files inside app bundles and packages, `.git` and
//!   `node_modules` are left out: removing a copy there breaks something.
//!
//! Removal moves extra copies to the Trash / Recycle Bin, never deletes,
//! and only after checking byte for byte that the copy being kept is still
//! identical and is not itself being removed.

use crate::cleanup::{CleanResult, Refusal};
use crate::index;
use crate::safety::{self, Verdict};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

/// Bytes read from each end of a file for the quick hash.
const SAMPLE: u64 = 64 * 1024;
/// Most groups returned; the rest are counted in `more_groups`.
const MAX_GROUPS: usize = 2000;

#[derive(Serialize, Clone, Debug)]
pub struct DupFile {
    pub path: String,
    /// Last modified (seconds since the epoch).
    pub modified: Option<u64>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Group {
    /// Size of each copy.
    pub size: u64,
    /// Oldest first, so the first is the likely original.
    pub files: Vec<DupFile>,
    /// Space freed by keeping one copy.
    pub wasted: u64,
}

#[derive(Serialize, Debug)]
pub struct Report {
    pub path: String,
    pub min_size: u64,
    /// Largest waste first.
    pub groups: Vec<Group>,
    /// Space freed by keeping one copy of everything found (all groups,
    /// including any beyond `groups`).
    pub wasted: u64,
    pub more_groups: usize,
    /// Files of at least `min_size` that were compared.
    pub candidates: u64,
    /// Files that couldn't be read while hashing.
    pub unreadable: u64,
    /// When the index the candidates came from was last updated.
    pub indexed_at: u64,
}

/// (bytes hashed, bytes to hash) for the search in progress.
static DONE: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
/// One search at a time.
static WORK: Mutex<()> = Mutex::new(());

#[derive(Serialize)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
}

pub fn progress() -> Progress {
    Progress { done: DONE.load(Ordering::Relaxed), total: TOTAL.load(Ordering::Relaxed) }
}

/// Folders whose files belong together: removing one copy from inside them
/// breaks an app, a library or a repository.
fn skipped(path: &Path) -> bool {
    path.components().any(|c| {
        let n = c.as_os_str().to_string_lossy().to_lowercase();
        n == ".git"
            || n == "node_modules"
            || [".app", ".framework", ".bundle", ".plugin", ".kext", ".photoslibrary", ".musiclibrary", ".xcarchive"]
                .iter()
                .any(|ext| n.ends_with(ext) && n.len() > ext.len())
    })
}

fn modified(md: &fs::Metadata) -> Option<u64> {
    md.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// Identifies a file on disk, so hard links to one file aren't reported as
/// copies of each other (removing one frees nothing).
#[cfg(unix)]
fn file_id(md: &fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((md.dev(), md.ino()))
}
#[cfg(not(unix))]
fn file_id(_md: &fs::Metadata) -> Option<(u64, u64)> {
    None
}

struct Cand {
    path: PathBuf,
    size: u64,
    modified: Option<u64>,
}

/// Hash of the first and last `SAMPLE` bytes.
fn quick_hash(path: &Path, size: u64) -> std::io::Result<[u8; 32]> {
    let mut f = fs::File::open(path)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; SAMPLE as usize];
    let n = read_up_to(&mut f, &mut buf)?;
    h.update(&buf[..n]);
    if size > 2 * SAMPLE {
        f.seek(SeekFrom::Start(size - SAMPLE))?;
        let n = read_up_to(&mut f, &mut buf)?;
        h.update(&buf[..n]);
    }
    DONE.fetch_add(size.min(2 * SAMPLE), Ordering::Relaxed);
    Ok(*h.finalize().as_bytes())
}

fn full_hash(path: &Path, size: u64) -> std::io::Result<[u8; 32]> {
    let mut f = fs::File::open(path)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut read = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        read += n as u64;
        DONE.fetch_add(n as u64, Ordering::Relaxed);
    }
    if read != size {
        // Changed while being read; don't report it.
        return Err(std::io::Error::other("file changed while reading"));
    }
    Ok(*h.finalize().as_bytes())
}

fn read_up_to(f: &mut fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// Splits each group by `key`, keeping only sub-groups of two or more.
/// Files `key` can't read are dropped and counted in `unreadable`.
fn split<K, F>(groups: Vec<Vec<Cand>>, key: F, unreadable: &AtomicU64) -> Vec<Vec<Cand>>
where
    K: std::hash::Hash + Eq + Send,
    F: Fn(&Cand) -> std::io::Result<K> + Sync,
{
    groups
        .into_par_iter()
        .flat_map_iter(|g| {
            let keyed: Vec<(K, Cand)> = g
                .into_par_iter()
                .filter_map(|c| match key(&c) {
                    Ok(k) => Some((k, c)),
                    Err(_) => {
                        unreadable.fetch_add(1, Ordering::Relaxed);
                        None
                    }
                })
                .collect();
            let mut m: HashMap<K, Vec<Cand>> = HashMap::new();
            for (k, c) in keyed {
                m.entry(k).or_default().push(c);
            }
            m.into_values().filter(|v| v.len() > 1)
        })
        .collect()
}

/// Lists the files directly in `dir` of at least `min_size`.
fn list_big(dir: &Path, min_size: u64) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| e.metadata().is_ok_and(|m| m.len() >= min_size))
        .map(|e| e.path())
        .collect()
}

/// Finds files with identical content under `path`. Uses the Disk index
/// for `path` (scanning it first when there's none).
pub fn find(path: &str, min_size: u64) -> anyhow::Result<Report> {
    let _w = WORK.lock().unwrap_or_else(|e| e.into_inner());
    let min_size = min_size.max(index::MIN_TRACKED_FILE);
    DONE.store(0, Ordering::Relaxed);
    TOTAL.store(0, Ordering::Relaxed);
    if let Verdict::Protected(r) = safety::can_scan(Path::new(path)) {
        anyhow::bail!("{path} can't be searched: {r}");
    }
    // Brought up to date first (cheaply: changed folders only) so new
    // copies are seen; scanned from scratch when there's no index yet.
    let scan = index::refresh_index(path)?.result;
    let root = PathBuf::from(path);
    let tracked = index::tracked_files(&root).ok_or_else(|| anyhow::anyhow!("no index for {path}"))?;

    let mut paths: HashSet<PathBuf> =
        tracked.files.into_iter().filter(|(_, s)| *s >= min_size).map(|(p, _)| p).collect();
    for dir in tracked.capped {
        paths.extend(list_big(&dir, min_size));
    }

    // Current size and time: the index can be a little behind the disk.
    let stated: Vec<(Cand, Option<(u64, u64)>)> = paths
        .into_par_iter()
        .filter(|p| !skipped(p.strip_prefix(&root).unwrap_or(p)))
        .filter_map(|p| {
            let md = fs::symlink_metadata(&p).ok()?;
            if !md.is_file() || md.len() < min_size || !safety::check(&p).is_allowed() {
                return None;
            }
            Some((Cand { size: md.len(), modified: modified(&md), path: p }, file_id(&md)))
        })
        .collect();
    let candidates = stated.len() as u64;

    let mut seen = HashSet::new();
    let mut by_size: HashMap<u64, Vec<Cand>> = HashMap::new();
    for (c, id) in stated {
        if id.is_some_and(|id| !seen.insert(id)) {
            continue; // another link to a file already listed
        }
        by_size.entry(c.size).or_default().push(c);
    }
    let groups: Vec<Vec<Cand>> = by_size.into_values().filter(|v| v.len() > 1).collect();

    let unreadable = AtomicU64::new(0);
    let quick_total: u64 = groups.iter().flatten().map(|c| c.size.min(2 * SAMPLE)).sum();
    TOTAL.store(quick_total, Ordering::Relaxed);
    let groups = split(groups, |c| quick_hash(&c.path, c.size), &unreadable);
    // Files of at most two samples were read whole by the quick hash.
    let (small, big): (Vec<_>, Vec<_>) = groups.into_iter().partition(|g| g[0].size <= 2 * SAMPLE);
    TOTAL.fetch_add(big.iter().flatten().map(|c| c.size).sum(), Ordering::Relaxed);
    let mut groups = split(big, |c| full_hash(&c.path, c.size), &unreadable);
    groups.extend(small);

    let mut out: Vec<Group> = groups
        .into_iter()
        .map(|mut g| {
            g.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| a.path.cmp(&b.path)));
            let size = g[0].size;
            Group {
                size,
                wasted: size * (g.len() as u64 - 1),
                files: g
                    .into_iter()
                    .map(|c| DupFile { path: c.path.to_string_lossy().into_owned(), modified: c.modified })
                    .collect(),
            }
        })
        .collect();
    out.sort_by(|a, b| b.wasted.cmp(&a.wasted).then_with(|| a.files[0].path.cmp(&b.files[0].path)));
    let wasted = out.iter().map(|g| g.wasted).sum();
    let more_groups = out.len().saturating_sub(MAX_GROUPS);
    out.truncate(MAX_GROUPS);
    Ok(Report {
        path: path.to_string(),
        min_size,
        groups: out,
        wasted,
        more_groups,
        candidates,
        unreadable: unreadable.into_inner(),
        indexed_at: scan.updated_at,
    })
}

/// One copy to keep and the copies of it to move to the Trash.
#[derive(Deserialize, Debug)]
pub struct Removal {
    pub keep: String,
    pub remove: Vec<String>,
}

fn same_content(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (mut fa, mut fb) = (fs::File::open(a)?, fs::File::open(b)?);
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let n = read_up_to(&mut fa, &mut ba)?;
        let m = read_up_to(&mut fb, &mut bb)?;
        if n != m || ba[..n] != bb[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

/// Moves extra copies to the Trash / Recycle Bin. A copy is only moved when
/// the file kept for it exists, isn't being moved itself, is not the same
/// file (a hard link), and still has exactly the same content.
pub fn trash_copies(sets: Vec<Removal>) -> CleanResult {
    let mut res = CleanResult { moved: 0, freed: 0, failed: Vec::new() };
    let removing: HashSet<&str> = sets.iter().flat_map(|s| s.remove.iter().map(String::as_str)).collect();
    for set in &sets {
        let keep = Path::new(&set.keep);
        let refuse_all = |res: &mut CleanResult, why: &str| {
            for p in &set.remove {
                res.failed.push(Refusal { path: p.clone(), reason: why.into() });
            }
        };
        if removing.contains(set.keep.as_str()) {
            refuse_all(&mut res, "the copy to keep was also chosen for removal");
            continue;
        }
        let Ok(keep_md) = fs::symlink_metadata(keep) else {
            refuse_all(&mut res, "the copy to keep no longer exists");
            continue;
        };
        if !keep_md.is_file() {
            refuse_all(&mut res, "the copy to keep is not a regular file");
            continue;
        }
        for p in &set.remove {
            let path = Path::new(p);
            let refuse = |res: &mut CleanResult, why: String| res.failed.push(Refusal { path: p.clone(), reason: why });
            if path == keep {
                refuse(&mut res, "it is the copy to keep".into());
                continue;
            }
            if let Verdict::Protected(r) = safety::check(path) {
                refuse(&mut res, format!("refused: {r}"));
                continue;
            }
            let Ok(md) = fs::symlink_metadata(path) else {
                refuse(&mut res, "no longer exists".into());
                continue;
            };
            if !md.is_file() {
                refuse(&mut res, "not a regular file".into());
                continue;
            }
            if file_id(&md).is_some_and(|id| Some(id) == file_id(&keep_md)) {
                refuse(&mut res, "it is another link to the copy kept, so removing it frees nothing".into());
                continue;
            }
            match same_content(keep, path) {
                Ok(true) => {}
                Ok(false) => {
                    refuse(&mut res, "no longer identical to the copy kept".into());
                    continue;
                }
                Err(e) => {
                    refuse(&mut res, format!("couldn't compare with the copy kept: {e}"));
                    continue;
                }
            }
            match trash::delete(path) {
                Ok(()) => {
                    res.moved += 1;
                    res.freed += md.len();
                }
                Err(e) => refuse(&mut res, e.to_string()),
            }
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: usize = 1 << 20;

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("dc-dupes-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn bytes(len: usize, seed: u8) -> Vec<u8> {
        (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    #[test]
    fn finds_identical_files_only() {
        let root = temp("find");
        fs::create_dir_all(root.join("a/b")).unwrap();
        let data = bytes(2 * MB, 1);
        fs::write(root.join("one.bin"), &data).unwrap();
        fs::write(root.join("a/two.bin"), &data).unwrap();
        fs::write(root.join("a/b/three.bin"), &data).unwrap();
        // Same size and same start and end, different middle.
        let mut middle = data.clone();
        middle[MB] ^= 0xff;
        fs::write(root.join("a/near.bin"), &middle).unwrap();
        // Same size, different content.
        fs::write(root.join("other.bin"), bytes(2 * MB, 9)).unwrap();
        // Identical but below the minimum size.
        fs::write(root.join("s1.bin"), vec![7u8; 1000]).unwrap();
        fs::write(root.join("s2.bin"), vec![7u8; 1000]).unwrap();
        // Identical but inside a repository.
        fs::create_dir_all(root.join("repo/.git")).unwrap();
        fs::write(root.join("repo/.git/pack.bin"), &data).unwrap();

        let r = find(&root.to_string_lossy(), 0).unwrap();
        assert_eq!(r.groups.len(), 1, "{:?}", r.groups);
        let g = &r.groups[0];
        assert_eq!(g.size, 2 * MB as u64);
        assert_eq!(g.files.len(), 3);
        assert_eq!(g.wasted, 4 * MB as u64);
        assert_eq!(r.wasted, g.wasted);
        assert!(g.files.iter().all(|f| !f.path.contains("near") && !f.path.contains(".git")));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn finds_big_files_beyond_what_the_index_keeps() {
        // More big files in one folder than the index tracks one by one.
        let root = temp("capped");
        for i in 0..70u8 {
            fs::write(root.join(format!("f{i}.bin")), bytes(MB + i as usize * 10, i)).unwrap();
        }
        // The smallest one, which the index folds into its folder's totals.
        fs::write(root.join("copy.bin"), bytes(MB, 0)).unwrap();
        let r = find(&root.to_string_lossy(), 0).unwrap();
        assert_eq!(r.groups.len(), 1);
        assert_eq!(r.groups[0].files.len(), 2);
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn hard_links_are_not_copies() {
        let root = temp("links");
        let data = bytes(MB + 5, 3);
        fs::write(root.join("a.bin"), &data).unwrap();
        fs::hard_link(root.join("a.bin"), root.join("b.bin")).unwrap();
        let r = find(&root.to_string_lossy(), 0).unwrap();
        assert!(r.groups.is_empty());
        let r = trash_copies(vec![Removal {
            keep: root.join("a.bin").to_string_lossy().into(),
            remove: vec![root.join("b.bin").to_string_lossy().into()],
        }]);
        assert_eq!(r.moved, 0);
        assert!(root.join("b.bin").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn removal_refuses_unsafe_requests() {
        let root = temp("remove");
        let s = |n: &str| root.join(n).to_string_lossy().into_owned();
        fs::write(root.join("keep.bin"), b"same").unwrap();
        fs::write(root.join("changed.bin"), b"diff").unwrap();
        fs::write(root.join("x.bin"), b"same").unwrap();
        let r = trash_copies(vec![
            // Content no longer matches.
            Removal { keep: s("keep.bin"), remove: vec![s("changed.bin")] },
            // The copy to keep is gone.
            Removal { keep: s("missing.bin"), remove: vec![s("x.bin")] },
            // Keeping a file that another set removes.
            Removal { keep: s("x.bin"), remove: vec![s("keep.bin")] },
            // Removing the file kept.
            Removal { keep: s("keep.bin"), remove: vec![s("keep.bin")] },
        ]);
        assert_eq!(r.moved, 0);
        assert_eq!(r.failed.len(), 4);
        for n in ["keep.bin", "changed.bin", "x.bin"] {
            assert!(root.join(n).exists(), "{n} should still exist");
        }
        let r = trash_copies(vec![Removal { keep: s("keep.bin"), remove: vec![dirs::home_dir().unwrap().to_string_lossy().into()] }]);
        assert!(r.failed[0].reason.starts_with("refused"));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn skips_packages_and_repositories() {
        assert!(skipped(Path::new("Apps/Foo.app/Contents/x")));
        assert!(skipped(Path::new("p/node_modules/a/b.js")));
        assert!(skipped(Path::new("p/.git/objects/pack")));
        assert!(!skipped(Path::new("Movies/holiday.mov")));
        assert!(!skipped(Path::new("notes/.app")));
    }
}
