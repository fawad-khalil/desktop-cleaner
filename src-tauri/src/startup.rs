//! Programs that start on their own at login, and turning them off or on
//! again, without admin rights.
//!
//! - macOS: launch agents (`~/Library/LaunchAgents`, `/Library/LaunchAgents`)
//!   and launch daemons (`/Library/LaunchDaemons`), plus classic login items
//!   when the user lets us ask System Events. Agents are turned off with
//!   `launchctl disable gui/<uid>/<label>`, a per-user override that leaves
//!   the file alone. Daemons need admin rights, so they're listed only.
//! - Windows: the Run keys and Startup folders (what Task Manager's Startup
//!   tab shows) and Store apps' startup tasks. Turning one off writes the same
//!   `StartupApproved` value Task Manager writes; entries for all users live
//!   under HKLM and need admin rights, so they're listed only.
//! - Linux: XDG autostart entries and systemd user services. Autostart
//!   entries are turned off with a per-user override in
//!   `~/.config/autostart` (`Hidden=true`); services with
//!   `systemctl --user disable`.
//!
//! "Uses now" is measured from the matching running processes (and their
//! children) and left empty when we can't tell which process it is. Changes
//! apply from the next login; nothing is stopped or deleted.

use crate::processes::ProcState;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Serialize, Clone, Debug)]
pub struct StartupItem {
    /// Opaque handle for `set_enabled`.
    pub id: String,
    pub name: String,
    /// What kind of entry this is, in plain words ("Launch agent", "Run key"…).
    pub kind: String,
    /// When it starts ("At login", "Keeps running", "Every 1 h"…), when known.
    pub when: Option<String>,
    /// Installed for this user only ("user") or for everyone ("system").
    pub scope: &'static str,
    pub enabled: bool,
    pub command: Option<String>,
    /// Where it's registered: a file path or registry key.
    pub location: String,
    /// Whether it's running now; null when we can't tell which process is it.
    pub running: Option<bool>,
    /// Memory of its processes and their children, when running.
    pub memory: Option<u64>,
    /// Percent of total processor capacity, when running.
    pub cpu: Option<f32>,
    /// "high", "medium" or "low", from `memory` and `cpu`; null when not running.
    pub impact: Option<&'static str>,
    /// Why it can't be turned on or off from here; null when it can.
    pub locked: Option<String>,
}

#[derive(Serialize, Debug, Default)]
pub struct Startup {
    pub items: Vec<StartupItem>,
    /// Sources we couldn't read, and why.
    pub notes: Vec<String>,
    /// Whether the OS has its own startup settings page we can open.
    pub settings_page: bool,
}

/// How to find an item's processes.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)] // each OS uses some of these
pub enum Probe {
    /// The OS told us the pid (`None`: the OS says it isn't running).
    Pid(Option<u32>),
    /// Full path of the executable.
    Exe(String),
    /// A piece of the executable's path (Store apps' package name).
    ExeContains(String),
    /// Can't tell (a shell or interpreter runs it, or no program known).
    Unknown,
}

const GB: u64 = 1024 * 1024 * 1024;

/// The same rule as the What's running tab, so both say the same thing:
/// high from 30% of the processor, 15% of memory or 3 GB; medium from 8%,
/// 5% or 1 GB; else low.
pub fn impact(memory: u64, cpu: f32, total_memory: u64) -> &'static str {
    let share = memory as f64 / total_memory.max(1) as f64 * 100.0;
    if cpu >= 30.0 || share >= 15.0 || memory >= 3 * GB {
        "high"
    } else if cpu >= 8.0 || share >= 5.0 || memory >= GB {
        "medium"
    } else {
        "low"
    }
}

/// Lists startup items. `login_items` (macOS) also asks System Events for
/// classic login items, which shows a one-time Automation prompt.
pub fn list(state: &ProcState, login_items: bool) -> Startup {
    let (mut out, probes) = os::list(login_items);
    measure(&mut out.items, &probes, state);
    out.items.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then(b.memory.unwrap_or(0).cmp(&a.memory.unwrap_or(0)))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// Turns an item on or off from the next login. The id is checked against
/// a fresh listing, so only items we listed and may change are touched.
pub fn set_enabled(id: &str, enabled: bool, login_items: bool) -> anyhow::Result<()> {
    let (current, _) = os::list(login_items);
    let item = current
        .items
        .iter()
        .find(|i| i.id == id)
        .ok_or_else(|| anyhow::anyhow!("That startup item is no longer there. Refresh the list."))?;
    if let Some(why) = &item.locked {
        anyhow::bail!("{why}");
    }
    if item.enabled == enabled {
        return Ok(());
    }
    os::set_enabled(item, enabled)?;
    // Confirm the OS took it, rather than reporting a change that didn't happen.
    let (after, _) = os::list(login_items);
    match after.items.iter().find(|i| i.id == id) {
        Some(i) if i.enabled != enabled => anyhow::bail!(
            "The system didn't apply the change to {}. It may be turned on for all users, which needs administrator rights.",
            item.name
        ),
        _ => Ok(()),
    }
}

/// Opens the OS's own startup settings page (macOS Login Items, Windows
/// Startup apps).
pub fn open_settings() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.LoginItems-Settings.extension")
        .spawn()?;
    #[cfg(windows)]
    std::process::Command::new("explorer").arg("ms-settings:startupapps").spawn()?;
    #[cfg(all(unix, not(target_os = "macos")))]
    anyhow::bail!("There's no system-wide startup settings page on Linux.");
    #[allow(unreachable_code)]
    Ok(())
}

/// Fills running/memory/cpu/impact from the processes each probe finds.
fn measure(items: &mut [StartupItem], probes: &[Probe], state: &ProcState) {
    crate::processes::with_system(state, |sys| {
        let cpus = sys.cpus().len().max(1) as f32;
        let total = sys.total_memory();
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut by_exe: HashMap<String, Vec<u32>> = HashMap::new();
        let mut procs: HashMap<u32, (u64, f32)> = HashMap::new();
        for p in sys.processes().values().filter(|p| p.thread_kind().is_none()) {
            let pid = p.pid().as_u32();
            procs.insert(pid, (p.memory(), p.cpu_usage() / cpus));
            if let Some(pp) = p.parent() {
                children.entry(pp.as_u32()).or_default().push(pid);
            }
            if let Some(e) = p.exe() {
                by_exe.entry(norm(&e.to_string_lossy())).or_default().push(pid);
            }
        }
        for (item, probe) in items.iter_mut().zip(probes) {
            let roots: Option<Vec<u32>> = match probe {
                Probe::Unknown => None,
                Probe::Pid(None) => Some(vec![]),
                Probe::Pid(Some(pid)) => Some(vec![*pid].into_iter().filter(|p| procs.contains_key(p)).collect()),
                Probe::Exe(e) => Some(by_exe.get(&norm(e)).cloned().unwrap_or_default()),
                Probe::ExeContains(s) => {
                    let s = norm(s);
                    Some(by_exe.iter().filter(|(e, _)| e.contains(&s)).flat_map(|(_, p)| p.clone()).collect())
                }
            };
            let Some(roots) = roots else { continue };
            item.running = Some(!roots.is_empty());
            if roots.is_empty() {
                continue;
            }
            let mut seen = HashSet::new();
            let mut stack = roots;
            let (mut memory, mut cpu) = (0u64, 0f32);
            while let Some(pid) = stack.pop() {
                if !seen.insert(pid) {
                    continue;
                }
                if let Some((m, c)) = procs.get(&pid) {
                    memory += m;
                    cpu += c;
                }
                stack.extend(children.get(&pid).into_iter().flatten());
            }
            item.memory = Some(memory);
            item.cpu = Some(cpu);
            item.impact = Some(impact(memory, cpu, total));
        }
    });
}

/// Paths compare case-insensitively on macOS and Windows.
fn norm(p: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) { p.to_lowercase() } else { p.to_string() }
}

fn item(id: String, name: String, kind: &str, scope: &'static str, enabled: bool, location: String) -> StartupItem {
    StartupItem {
        id,
        name,
        kind: kind.to_string(),
        when: None,
        scope,
        enabled,
        command: None,
        location,
        running: None,
        memory: None,
        cpu: None,
        impact: None,
        locked: None,
    }
}

#[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
const ADMIN: &str = "Installed for all users; turning it off needs administrator rights.";

/// Programs that run something else, so their process says nothing about
/// which item started it.
#[cfg_attr(windows, allow(dead_code))]
fn is_launcher(program: &str) -> bool {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let base = base.strip_suffix(".exe").unwrap_or(base).to_lowercase();
    matches!(
        base.as_str(),
        "sh" | "bash" | "dash" | "zsh" | "fish" | "env" | "python" | "python3" | "perl" | "ruby" | "node"
            | "flatpak" | "snap" | "osascript" | "open" | "cmd" | "powershell" | "pwsh" | "wscript" | "cscript"
            | "rundll32" | "java" | "dbus-send" | "gdbus" | "systemctl" | "xdg-open"
    ) || base.starts_with("python")
}

// ---------------------------------------------------------------- macOS ---

/// `launchctl print-disabled` output → label → disabled. Older macOS prints
/// `true`/`false`, newer `disabled`/`enabled`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_print_disabled(out: &str) -> HashMap<String, bool> {
    out.lines()
        .filter_map(|l| {
            let (k, v) = l.trim().split_once("=>")?;
            let k = k.trim().trim_matches('"');
            let v = match v.trim().trim_end_matches(',') {
                "disabled" | "true" => true,
                "enabled" | "false" => false,
                _ => return None,
            };
            Some((k.to_string(), v))
        })
        .collect()
}

/// `launchctl list` output ("PID\tStatus\tLabel") → label → pid if running.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_launchctl_list(out: &str) -> HashMap<String, Option<u32>> {
    out.lines()
        .skip(1)
        .filter_map(|l| {
            let mut f = l.split('\t');
            let pid = f.next()?.trim().parse().ok();
            let _status = f.next()?;
            Some((f.next()?.trim().to_string(), pid))
        })
        .collect()
}

/// "Every 1 h" etc. for StartInterval seconds.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn every(secs: u64) -> String {
    match secs {
        s if s >= 86_400 && s % 86_400 == 0 => format!("Every {} d", s / 86_400),
        s if s >= 3600 && s % 3600 == 0 => format!("Every {} h", s / 3600),
        s if s >= 60 => format!("Every {} min", s / 60),
        s => format!("Every {s} s"),
    }
}

/// The app bundle a program lives in: "/Applications/Foo.app/Contents/…" → "Foo".
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn app_of(program: &str) -> Option<String> {
    let i = program.find(".app/")?;
    let start = program[..i].rfind('/').map_or(0, |s| s + 1);
    Some(program[start..i].to_string())
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;

    static STORE: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// Where login items we removed are remembered, so they can be put back.
    pub fn set_store(p: PathBuf) {
        *STORE.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
    }

    #[derive(serde::Serialize, serde::Deserialize, Clone)]
    struct LoginItem {
        name: String,
        path: String,
        #[serde(default)]
        hidden: bool,
    }

    fn removed() -> Vec<LoginItem> {
        let f = STORE.lock().unwrap_or_else(|e| e.into_inner()).clone();
        f.and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_removed(v: &[LoginItem]) -> anyhow::Result<()> {
        let f = STORE.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(f) = f else { anyhow::bail!("No place to remember the login item") };
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(f, serde_json::to_vec_pretty(v)?)?;
        Ok(())
    }

    fn uid() -> u32 {
        unsafe { libc::getuid() }
    }

    fn launchctl(args: &[&str]) -> Option<String> {
        let o = Command::new("/bin/launchctl").args(args).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    }

    fn jxa(script: &str, args: &[&str]) -> Result<String, String> {
        let o = Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", script])
            .args(args)
            .output()
            .map_err(|e| e.to_string())?;
        if o.status.success() {
            Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
        }
    }

    pub fn list(login_items: bool) -> (Startup, Vec<Probe>) {
        let mut out = Startup { settings_page: true, ..Default::default() };
        let mut probes = Vec::new();
        let gui = format!("gui/{}", uid());
        let gui_disabled = launchctl(&["print-disabled", &gui]).map(|s| parse_print_disabled(&s));
        let sys_disabled = launchctl(&["print-disabled", "system"]).map(|s| parse_print_disabled(&s));
        let loaded = launchctl(&["list"]).map(|s| parse_launchctl_list(&s)).unwrap_or_default();
        if gui_disabled.is_none() {
            out.notes.push("launchctl didn't report which agents are turned off, so the switches show what each file asks for.".into());
        }

        let home = dirs::home_dir().unwrap_or_default();
        let dirs: [(PathBuf, &str, &'static str); 3] = [
            (home.join("Library/LaunchAgents"), "Launch agent", "user"),
            (PathBuf::from("/Library/LaunchAgents"), "Launch agent", "system"),
            (PathBuf::from("/Library/LaunchDaemons"), "Launch daemon", "system"),
        ];
        for (dir, kind, scope) in dirs {
            let daemon = kind == "Launch daemon";
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) != Some("plist") {
                    continue;
                }
                let Some((label, program, args, file_disabled, when)) = read_plist(&path) else { continue };
                if label.starts_with("com.apple.") {
                    continue;
                }
                let overrides = if daemon { &sys_disabled } else { &gui_disabled };
                let disabled = overrides.as_ref().and_then(|m| m.get(&label).copied()).unwrap_or(file_disabled);
                let name = program.as_deref().and_then(app_of).unwrap_or_else(|| label.clone());
                let mut it = item(
                    format!("{}|{label}", if daemon { "daemon" } else { "agent" }),
                    name,
                    kind,
                    scope,
                    !disabled,
                    path.to_string_lossy().into_owned(),
                );
                it.when = Some(when);
                it.command = args.or_else(|| program.clone());
                if daemon {
                    it.locked = Some(ADMIN.into());
                }
                let probe = if !daemon && !disabled {
                    Probe::Pid(loaded.get(&label).copied().flatten())
                } else {
                    match &program {
                        Some(p) if !is_launcher(p) => Probe::Exe(p.clone()),
                        _ => Probe::Unknown,
                    }
                };
                out.items.push(it);
                probes.push(probe);
            }
        }

        if login_items {
            let script = r#"JSON.stringify(Application("System Events").loginItems().map(i => ({name: i.name() || "", path: i.path() || "", hidden: !!i.hidden()})).filter(i => i.path))"#;
            match jxa(script, &[]).and_then(|s| serde_json::from_str::<Vec<LoginItem>>(&s).map_err(|e| e.to_string())) {
                Ok(items) => {
                    let present: HashSet<String> = items.iter().map(|i| i.path.clone()).collect();
                    let gone: Vec<LoginItem> = removed().into_iter().filter(|r| !present.contains(&r.path)).collect();
                    for (li, enabled) in items.into_iter().map(|i| (i, true)).chain(gone.into_iter().map(|i| (i, false))) {
                        let mut it = item(
                            format!("login|{}", li.path),
                            li.name.clone(),
                            "Login item",
                            "user",
                            enabled,
                            "System Settings › General › Login Items".into(),
                        );
                        it.when = Some("At login".into());
                        it.command = Some(li.path.clone());
                        probes.push(if li.path.ends_with(".app") || li.path.ends_with(".app/") {
                            Probe::ExeContains(format!("{}/contents/macos/", li.path.trim_end_matches('/')))
                        } else {
                            Probe::Exe(li.path.clone())
                        });
                        out.items.push(it);
                    }
                }
                Err(e) => out.notes.push(format!(
                    "macOS didn't let DesktopCleaner read login items ({}). Allow it under System Settings › Privacy & Security › Automation.",
                    e.lines().last().unwrap_or("not allowed")
                )),
            }
        }
        (out, probes)
    }

    /// (label, program, full command, Disabled key, when it runs).
    fn read_plist(p: &Path) -> Option<(String, Option<String>, Option<String>, bool, String)> {
        let v = plist::Value::from_file(p).ok()?;
        let d = v.as_dictionary()?;
        let label = d.get("Label")?.as_string()?.to_string();
        let argv: Vec<String> = d
            .get("ProgramArguments")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_string().map(String::from)).collect())
            .unwrap_or_default();
        let program = d.get("Program").and_then(|x| x.as_string()).map(String::from).or_else(|| argv.first().cloned());
        let cmd = (!argv.is_empty()).then(|| argv.join(" "));
        let disabled = d.get("Disabled").and_then(|x| x.as_boolean()).unwrap_or(false);
        let keep = d.get("KeepAlive").is_some_and(|k| k.as_boolean() != Some(false));
        let at_load = d.get("RunAtLoad").and_then(|x| x.as_boolean()).unwrap_or(false);
        let when = if keep {
            "Keeps running".to_string()
        } else if at_load {
            "At login".to_string()
        } else if let Some(s) = d.get("StartInterval").and_then(|x| x.as_unsigned_integer()) {
            every(s)
        } else if d.contains_key("StartCalendarInterval") {
            "On a schedule".to_string()
        } else {
            "When needed".to_string()
        };
        Some((label, program, cmd, disabled, when))
    }

    pub fn set_enabled(item: &StartupItem, enabled: bool) -> anyhow::Result<()> {
        let (src, key) = item.id.split_once('|').unwrap_or(("", ""));
        match src {
            "agent" => {
                let target = format!("gui/{}/{key}", uid());
                let o = Command::new("/bin/launchctl")
                    .args([if enabled { "enable" } else { "disable" }, &target])
                    .output()?;
                if !o.status.success() {
                    anyhow::bail!("launchctl: {}", String::from_utf8_lossy(&o.stderr).trim());
                }
                Ok(())
            }
            "login" => {
                let mut gone = removed();
                if enabled {
                    let Some(li) = gone.iter().find(|r| r.path == key).cloned() else {
                        anyhow::bail!("DesktopCleaner doesn't know how to put that login item back.")
                    };
                    let script = r#"function run(a) { const se = Application("System Events"); se.loginItems.push(se.LoginItem({path: a[0], hidden: a[1] === "true"})); return "ok"; }"#;
                    jxa(script, &[&li.path, if li.hidden { "true" } else { "false" }]).map_err(anyhow::Error::msg)?;
                    gone.retain(|r| r.path != key);
                } else {
                    let script = r#"function run(a) { const se = Application("System Events"); const it = se.loginItems().find(i => i.path() === a[0]); if (!it) throw new Error("not found"); const r = JSON.stringify({name: it.name(), path: it.path(), hidden: it.hidden()}); it.delete(); return r; }"#;
                    let s = jxa(script, &[key]).map_err(anyhow::Error::msg)?;
                    let li: LoginItem = serde_json::from_str(&s)?;
                    gone.retain(|r| r.path != li.path);
                    gone.push(li);
                }
                save_removed(&gone)
            }
            _ => anyhow::bail!("This item can't be changed from here."),
        }
    }
}

// -------------------------------------------------------------- Windows ---

/// The program a Windows command line runs: the quoted part, or up to
/// ".exe", or the first word.
#[cfg_attr(not(windows), allow(dead_code))]
fn exe_from_command(cmd: &str) -> Option<String> {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        return rest.split('"').next().filter(|s| !s.is_empty()).map(String::from);
    }
    let lower = cmd.to_lowercase();
    if let Some(i) = lower.find(".exe") {
        return Some(cmd[..i + 4].to_string());
    }
    cmd.split_whitespace().next().map(String::from)
}

/// Expands %VAR% from `get`; unknown variables are left as written.
#[cfg_attr(not(windows), allow(dead_code))]
fn expand_env(s: &str, get: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) if j > 0 => {
                let var = &after[..j];
                match get(var) {
                    Some(v) => out.push_str(&v),
                    None => {
                        out.push('%');
                        out.push_str(var);
                        out.push('%');
                    }
                }
                rest = &after[j + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A `StartupApproved` value: an even first byte (2, 6) is on, odd (3, 7) is
/// off. No value means on.
#[cfg_attr(not(windows), allow(dead_code))]
fn approved(bytes: Option<&[u8]>) -> bool {
    bytes.and_then(|b| b.first()).is_none_or(|b| b & 1 == 0)
}

/// The value Task Manager writes: 3 + time turned off (FILETIME), or 2 + zeros.
#[cfg_attr(not(windows), allow(dead_code))]
fn approved_value(enabled: bool, unix_secs: u64) -> Vec<u8> {
    let mut v = vec![if enabled { 2 } else { 3 }, 0, 0, 0];
    let ft = if enabled { 0 } else { (unix_secs + 11_644_473_600) * 10_000_000 };
    v.extend_from_slice(&ft.to_le_bytes());
    v
}

/// The target path stored in a .lnk shortcut (LinkInfo's LocalBasePath), so
/// a Startup-folder shortcut can be matched to its running program.
#[cfg_attr(not(windows), allow(dead_code))]
fn lnk_target(b: &[u8]) -> Option<String> {
    let u16_at = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as usize);
    let u32_at = |i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize);
    if u32_at(0)? != 0x4C {
        return None;
    }
    let flags = u32_at(0x14)?;
    let mut pos = 0x4C;
    if flags & 1 != 0 {
        pos += 2 + u16_at(pos)?;
    }
    if flags & 2 == 0 {
        return None;
    }
    let info = pos;
    let base = u32_at(info + 16)?;
    if base == 0 {
        return None;
    }
    let s = b.get(info + base..)?;
    let end = s.iter().position(|&c| c == 0)?;
    let path: String = s[..end].iter().map(|&c| c as char).collect();
    (!path.is_empty()).then_some(path)
}

/// Store apps' startup task State: 2 and 4 are on; 3 and 4 are set by policy.
#[cfg_attr(not(windows), allow(dead_code))]
fn appx_state(state: u32) -> (bool, bool) {
    (matches!(state, 2 | 4), matches!(state, 3 | 4))
}

/// "SpotifyAB.SpotifyMusic_zpdnekdrzrea0" → "SpotifyMusic".
#[cfg_attr(not(windows), allow(dead_code))]
fn appx_name(family: &str) -> String {
    let base = family.split('_').next().unwrap_or(family);
    base.split_once('.').map_or(base, |(_, n)| n).to_string()
}

#[cfg(windows)]
mod os {
    use super::*;
    use std::borrow::Cow;
    use std::path::PathBuf;
    use winreg::RegKey;
    use winreg::RegValue;
    use winreg::enums::*;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
    const APPX: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";

    pub fn set_store(_: PathBuf) {}

    fn hive(h: &str) -> RegKey {
        RegKey::predef(if h == "HKLM" { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER })
    }

    fn approved_bytes(h: &str, list: &str, name: &str) -> Option<Vec<u8>> {
        let k = hive(h).open_subkey(format!(r"{APPROVED}\{list}")).ok()?;
        k.get_raw_value(name).ok().map(|v| v.bytes.into_owned())
    }

    fn env(v: &str) -> Option<String> {
        std::env::var(v).ok()
    }

    pub fn list(_login_items: bool) -> (Startup, Vec<Probe>) {
        let mut out = Startup { settings_page: true, ..Default::default() };
        let mut probes = Vec::new();

        for (h, key, list, scope) in [
            ("HKCU", RUN, "Run", "user"),
            ("HKLM", RUN, "Run", "system"),
            ("HKLM", RUN32, "Run32", "system"),
        ] {
            let Ok(k) = hive(h).open_subkey(key) else { continue };
            for (name, val) in k.enum_values().flatten() {
                let Ok(cmd) = String::from_reg_value(&val) else { continue };
                let mut it = item(
                    format!("run|{h}|{list}|{name}"),
                    name.clone(),
                    "Run key",
                    scope,
                    approved(approved_bytes(h, list, &name).as_deref()),
                    format!(r"{h}\{key}"),
                );
                it.when = Some("At login".into());
                it.command = Some(cmd.clone());
                if h == "HKLM" {
                    it.locked = Some(ADMIN.into());
                }
                probes.push(match exe_from_command(&expand_env(&cmd, env)) {
                    Some(p) if !is_launcher(&p) && p.contains('\\') => Probe::Exe(p),
                    _ => Probe::Unknown,
                });
                out.items.push(it);
            }
        }

        let user_dir = dirs::config_dir().map(|d| d.join(r"Microsoft\Windows\Start Menu\Programs\Startup"));
        let common_dir = env("ProgramData").map(|d| PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs\StartUp"));
        for (h, dir, scope) in [("HKCU", user_dir, "user"), ("HKLM", common_dir, "system")] {
            let Some(dir) = dir else { continue };
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let file = e.file_name().to_string_lossy().into_owned();
                if file.eq_ignore_ascii_case("desktop.ini") || !e.path().is_file() {
                    continue;
                }
                let stem = e.path().file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(file.clone());
                let mut it = item(
                    format!("folder|{h}|{file}"),
                    stem,
                    "Startup folder",
                    scope,
                    approved(approved_bytes(h, "StartupFolder", &file).as_deref()),
                    e.path().to_string_lossy().into_owned(),
                );
                it.when = Some("At login".into());
                let target = if file.to_lowercase().ends_with(".lnk") {
                    std::fs::read(e.path()).ok().and_then(|b| lnk_target(&b))
                } else {
                    Some(e.path().to_string_lossy().into_owned())
                };
                it.command = target.clone();
                if h == "HKLM" {
                    it.locked = Some(ADMIN.into());
                }
                probes.push(match target {
                    Some(t) if t.to_lowercase().ends_with(".exe") && !is_launcher(&t) => Probe::Exe(t),
                    _ => Probe::Unknown,
                });
                out.items.push(it);
            }
        }

        if let Ok(root) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(APPX) {
            for pkg in root.enum_keys().flatten() {
                let Ok(pk) = root.open_subkey(&pkg) else { continue };
                for task in pk.enum_keys().flatten() {
                    let Ok(tk) = pk.open_subkey(&task) else { continue };
                    let Ok(state) = tk.get_value::<u32, _>("State") else { continue };
                    let (enabled, policy) = appx_state(state);
                    let mut it = item(
                        format!("appx|{pkg}|{task}"),
                        appx_name(&pkg),
                        "Store app",
                        "user",
                        enabled,
                        format!(r"HKCU\{APPX}\{pkg}\{task}"),
                    );
                    it.when = Some("At login".into());
                    if policy {
                        it.locked = Some("Set by your organization's policy.".into());
                    }
                    let base = pkg.split('_').next().unwrap_or(&pkg).to_string();
                    probes.push(Probe::ExeContains(format!(r"\windowsapps\{base}_")));
                    out.items.push(it);
                }
            }
        }
        (out, probes)
    }

    use winreg::types::FromRegValue;

    pub fn set_enabled(item: &StartupItem, enabled: bool) -> anyhow::Result<()> {
        let parts: Vec<&str> = item.id.splitn(4, '|').collect();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let write_approved = |list: &str, name: &str| -> anyhow::Result<()> {
            let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(format!(r"{APPROVED}\{list}"))?;
            k.set_raw_value(name, &RegValue { bytes: Cow::Owned(approved_value(enabled, now)), vtype: REG_BINARY })?;
            Ok(())
        };
        match parts.as_slice() {
            ["run", "HKCU", "Run", name] => write_approved("Run", name),
            ["folder", "HKCU", name] => write_approved("StartupFolder", name),
            ["appx", pkg, task] => {
                let k = RegKey::predef(HKEY_CURRENT_USER)
                    .open_subkey_with_flags(format!(r"{APPX}\{pkg}\{task}"), KEY_READ | KEY_SET_VALUE)?;
                k.set_value("State", &(if enabled { 2u32 } else { 1u32 }))?;
                Ok(())
            }
            _ => anyhow::bail!("This item can't be changed from here."),
        }
    }
}

// ---------------------------------------------------------------- Linux ---

/// The [Desktop Entry] keys of a .desktop file.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn desktop_entry(content: &str) -> HashMap<String, String> {
    let mut in_entry = false;
    let mut m = HashMap::new();
    for l in content.lines() {
        let l = l.trim();
        if l.starts_with('[') {
            in_entry = l == "[Desktop Entry]";
            continue;
        }
        if in_entry && let Some((k, v)) = l.split_once('=') {
            m.entry(k.trim().to_string()).or_insert_with(|| v.trim().to_string());
        }
    }
    m
}

/// Whether an autostart entry runs: not Hidden and not turned off for GNOME.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn autostart_enabled(e: &HashMap<String, String>) -> bool {
    let t = |k: &str| e.get(k).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let f = |k: &str| e.get(k).is_some_and(|v| v.eq_ignore_ascii_case("false"));
    !t("Hidden") && !f("X-GNOME-Autostart-enabled")
}

/// Whether the entry is meant for this desktop (OnlyShowIn / NotShowIn
/// against XDG_CURRENT_DESKTOP). Unknown desktop: assume yes.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn for_desktop(e: &HashMap<String, String>, current: &[String]) -> bool {
    if current.is_empty() {
        return true;
    }
    let list = |k: &str| -> Option<Vec<String>> {
        e.get(k).map(|v| v.split(';').filter(|s| !s.is_empty()).map(|s| s.to_lowercase()).collect())
    };
    if let Some(only) = list("OnlyShowIn") {
        return only.iter().any(|d| current.contains(d));
    }
    if let Some(not) = list("NotShowIn") {
        return !not.iter().any(|d| current.contains(d));
    }
    true
}

/// Sets Hidden= in the [Desktop Entry] section (and turns a GNOME "off"
/// back on when enabling), keeping everything else.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn with_hidden(content: &str, hidden: bool) -> String {
    let mut out = Vec::new();
    let mut in_entry = false;
    let mut done = false;
    for l in content.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            if in_entry && !done {
                out.push(format!("Hidden={hidden}"));
                done = true;
            }
            in_entry = t == "[Desktop Entry]";
        } else if in_entry {
            let key = t.split_once('=').map(|(k, _)| k.trim());
            if key == Some("Hidden") {
                if !done {
                    out.push(format!("Hidden={hidden}"));
                    done = true;
                }
                continue;
            }
            if !hidden && key == Some("X-GNOME-Autostart-enabled") {
                out.push("X-GNOME-Autostart-enabled=true".to_string());
                continue;
            }
        }
        out.push(l.to_string());
    }
    if !done {
        if !content.contains("[Desktop Entry]") {
            out.insert(0, "[Desktop Entry]".to_string());
            out.insert(1, format!("Hidden={hidden}"));
        } else {
            out.push(format!("Hidden={hidden}"));
        }
    }
    out.join("\n") + "\n"
}

/// The program an Exec= line runs, skipping `env VAR=…` and quotes.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn exec_program(exec: &str) -> Option<String> {
    let mut words = exec.split_whitespace().map(|w| w.trim_matches(|c| c == '"' || c == '\''));
    let mut first = words.next()?;
    if first == "env" || first.ends_with("/env") {
        first = words.find(|w| !w.contains('=') && !w.starts_with('-'))?;
    }
    Some(first.to_string())
}

/// `systemctl show` output: blocks of Key=Value separated by blank lines.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn parse_show(out: &str) -> Vec<HashMap<String, String>> {
    out.split("\n\n")
        .map(|b| {
            b.lines()
                .filter_map(|l| l.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
                .collect::<HashMap<_, _>>()
        })
        .filter(|m| !m.is_empty())
        .collect()
}

/// "{ path=/usr/bin/foo ; argv[]=/usr/bin/foo --bar ; … }" → ("/usr/bin/foo", "/usr/bin/foo --bar").
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn exec_start(v: &str) -> (Option<String>, Option<String>) {
    let field = |k: &str| {
        v.split(" ; ")
            .find_map(|p| p.trim().trim_start_matches("{ ").strip_prefix(k).map(|s| s.trim().to_string()))
    };
    (field("path="), field("argv[]="))
}

#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn valid_unit(u: &str) -> bool {
    u.ends_with(".service") && !u.is_empty() && u.chars().all(|c| c.is_ascii_alphanumeric() || "@._:-\\".contains(c))
}

#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn valid_desktop_file(f: &str) -> bool {
    f.ends_with(".desktop") && !f.contains('/') && !f.starts_with('.')
}

#[cfg(all(unix, not(target_os = "macos")))]
mod os {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    pub fn set_store(_: PathBuf) {}

    fn user_autostart() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("autostart"))
    }

    fn system_autostart() -> Vec<PathBuf> {
        std::env::var("XDG_CONFIG_DIRS")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/etc/xdg".into())
            .split(':')
            .map(|d| Path::new(d).join("autostart"))
            .collect()
    }

    fn which(p: &str) -> Option<String> {
        if p.contains('/') {
            return Some(p.to_string());
        }
        std::env::var("PATH").ok()?.split(':').map(|d| Path::new(d).join(p)).find(|c| c.is_file()).map(|c| c.to_string_lossy().into_owned())
    }

    fn systemctl(args: &[&str]) -> Result<String, String> {
        let o = Command::new("systemctl").arg("--user").args(args).output().map_err(|e| e.to_string())?;
        if o.status.success() {
            Ok(String::from_utf8_lossy(&o.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
        }
    }

    pub fn list(_login_items: bool) -> (Startup, Vec<Probe>) {
        let mut out = Startup::default();
        let mut probes = Vec::new();
        let desktops: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase())
            .collect();

        // file name → (path, scope); the user's copy overrides the system one.
        let mut files: HashMap<String, (PathBuf, &'static str)> = HashMap::new();
        for dir in system_autostart().into_iter().rev() {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                files.insert(e.file_name().to_string_lossy().into_owned(), (e.path(), "system"));
            }
        }
        if let Some(dir) = user_autostart() {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let scope = files.get(&name).map_or("user", |(_, s)| *s);
                files.insert(name, (e.path(), scope));
            }
        }
        for (file, (path, scope)) in files {
            if !valid_desktop_file(&file) {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else { continue };
            let e = desktop_entry(&content);
            if !for_desktop(&e, &desktops) {
                continue;
            }
            let name = e.get("Name").cloned().unwrap_or_else(|| file.trim_end_matches(".desktop").to_string());
            let mut it = item(format!("xdg|{file}"), name, "Autostart entry", scope, autostart_enabled(&e), path.to_string_lossy().into_owned());
            it.when = Some("At login".into());
            it.command = e.get("Exec").cloned();
            probes.push(match it.command.as_deref().and_then(exec_program).and_then(|p| which(&p)) {
                Some(p) if !is_launcher(&p) => Probe::Exe(p),
                _ => Probe::Unknown,
            });
            out.items.push(it);
        }

        match systemctl(&["list-unit-files", "--type=service", "--no-legend", "--no-pager"]) {
            Ok(s) => {
                let units: Vec<(String, String)> = s
                    .lines()
                    .filter_map(|l| {
                        let mut f = l.split_whitespace();
                        Some((f.next()?.to_string(), f.next()?.to_string()))
                    })
                    .filter(|(u, st)| valid_unit(u) && !u.contains("@.") && (st == "enabled" || st == "disabled"))
                    .collect();
                let names: Vec<&str> = units.iter().map(|(u, _)| u.as_str()).collect();
                let mut args = vec!["show", "-p", "Id,Description,FragmentPath,MainPID,ActiveState,ExecStart,UnitFileState"];
                args.extend(names.iter().copied());
                let shown = if names.is_empty() { Ok(String::new()) } else { systemctl(&args) };
                let home = dirs::home_dir().unwrap_or_default();
                for m in parse_show(&shown.unwrap_or_default()) {
                    let Some(id) = m.get("Id").cloned() else { continue };
                    let state = m.get("UnitFileState").map(String::as_str).unwrap_or("");
                    let frag = m.get("FragmentPath").cloned().unwrap_or_default();
                    let mine = Path::new(&frag).starts_with(&home);
                    // Disabled services the system ships are noise; only show
                    // disabled ones the user installed.
                    if state != "enabled" && !(state == "disabled" && mine) {
                        continue;
                    }
                    let desc = m.get("Description").filter(|d| !d.is_empty()).cloned();
                    let mut it = item(
                        format!("systemd|{id}"),
                        desc.unwrap_or_else(|| id.trim_end_matches(".service").to_string()),
                        "User service",
                        if mine { "user" } else { "system" },
                        state == "enabled",
                        if frag.is_empty() { id.clone() } else { frag },
                    );
                    it.when = Some("At login".into());
                    let (_, argv) = m.get("ExecStart").map(|v| exec_start(v)).unwrap_or_default();
                    it.command = argv;
                    let pid = m.get("MainPID").and_then(|p| p.parse::<u32>().ok()).filter(|p| *p > 0);
                    let active = m.get("ActiveState").is_some_and(|s| s == "active");
                    probes.push(match (pid, active) {
                        (Some(p), _) => Probe::Pid(Some(p)),
                        (None, false) => Probe::Pid(None),
                        (None, true) => Probe::Unknown,
                    });
                    out.items.push(it);
                }
            }
            Err(e) => out.notes.push(format!("Couldn't read systemd user services: {e}")),
        }
        (out, probes)
    }

    pub fn set_enabled(item: &StartupItem, enabled: bool) -> anyhow::Result<()> {
        let (src, key) = item.id.split_once('|').unwrap_or(("", ""));
        match src {
            "xdg" if valid_desktop_file(key) => {
                let dir = user_autostart().ok_or_else(|| anyhow::anyhow!("No config folder"))?;
                std::fs::create_dir_all(&dir)?;
                let target = dir.join(key);
                // Start from the user's copy, else the system file it overrides.
                let content = std::fs::read_to_string(&target).or_else(|_| std::fs::read_to_string(&item.location))?;
                std::fs::write(&target, with_hidden(&content, !enabled))?;
                Ok(())
            }
            "systemd" if valid_unit(key) => {
                systemctl(&[if enabled { "enable" } else { "disable" }, "--", key]).map_err(anyhow::Error::msg)?;
                Ok(())
            }
            _ => anyhow::bail!("This item can't be changed from here."),
        }
    }
}

pub use os::set_store;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_impact_from_measured_use() {
        let mb = 1024 * 1024;
        assert_eq!(impact(4 * GB, 0.0, 64 * GB), "high");
        assert_eq!(impact(10 * mb, 35.0, 64 * GB), "high");
        assert_eq!(impact(1300 * mb, 0.0, 8 * GB), "high");
        assert_eq!(impact(1100 * mb, 0.5, 64 * GB), "medium");
        assert_eq!(impact(20 * mb, 9.0, 64 * GB), "medium");
        assert_eq!(impact(200 * mb, 1.0, 64 * GB), "low");
    }

    #[test]
    fn parses_launchctl_output() {
        let d = parse_print_disabled("disabled services = {\n\t\"com.a.agent\" => disabled\n\t\"com.b\" => enabled\n\t\"com.c\" => true\n}\n");
        assert_eq!(d.get("com.a.agent"), Some(&true));
        assert_eq!(d.get("com.b"), Some(&false));
        assert_eq!(d.get("com.c"), Some(&true));
        let l = parse_launchctl_list("PID\tStatus\tLabel\n123\t0\tcom.a.agent\n-\t0\tcom.b\n");
        assert_eq!(l.get("com.a.agent"), Some(&Some(123)));
        assert_eq!(l.get("com.b"), Some(&None));
        assert_eq!(every(3600), "Every 1 h");
        assert_eq!(every(300), "Every 5 min");
        assert_eq!(app_of("/Applications/Google Chrome.app/Contents/MacOS/x").as_deref(), Some("Google Chrome"));
    }

    #[test]
    fn reads_windows_commands_and_values() {
        assert_eq!(exe_from_command(r#""C:\Program Files\A\a.exe" --min"#).as_deref(), Some(r"C:\Program Files\A\a.exe"));
        assert_eq!(exe_from_command(r"C:\Program Files\B\b.EXE /background").as_deref(), Some(r"C:\Program Files\B\b.EXE"));
        let get = |v: &str| (v == "LOCALAPPDATA").then(|| r"C:\Users\u\AppData\Local".to_string());
        assert_eq!(expand_env(r"%LOCALAPPDATA%\x.exe %NOPE% 50%", get), r"C:\Users\u\AppData\Local\x.exe %NOPE% 50%");
        assert!(approved(None));
        assert!(approved(Some(&[2, 0, 0, 0])));
        assert!(approved(Some(&[6, 0, 0, 0])));
        assert!(!approved(Some(&[3, 0, 0, 0])));
        assert!(!approved(Some(&[7])));
        let off = approved_value(false, 0);
        assert_eq!(off.len(), 12);
        assert_eq!(off[0], 3);
        assert_eq!(u64::from_le_bytes(off[4..12].try_into().unwrap()), 116_444_736_000_000_000);
        assert_eq!(approved_value(true, 99), vec![2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(appx_state(2), (true, false));
        assert_eq!(appx_state(1), (false, false));
        assert_eq!(appx_state(3), (false, true));
        assert_eq!(appx_name("SpotifyAB.SpotifyMusic_zpdnekdrzrea0"), "SpotifyMusic");
    }

    #[test]
    fn reads_shortcut_target() {
        // Header (0x4C bytes) with HasLinkInfo only, then a LinkInfo whose
        // LocalBasePath is at offset 0x1C.
        let mut b = vec![0u8; 0x4C];
        b[0] = 0x4C;
        b[0x14] = 2;
        let path = b"C:\\Apps\\tool.exe\0";
        let mut info = vec![0u8; 0x1C];
        info[0..4].copy_from_slice(&((0x1C + path.len()) as u32).to_le_bytes());
        info[4..8].copy_from_slice(&0x1Cu32.to_le_bytes());
        info[16..20].copy_from_slice(&0x1Cu32.to_le_bytes());
        b.extend(info);
        b.extend_from_slice(path);
        assert_eq!(lnk_target(&b).as_deref(), Some(r"C:\Apps\tool.exe"));
        assert_eq!(lnk_target(b"nope"), None);
    }

    #[test]
    fn reads_and_toggles_autostart_entries() {
        let f = "[Desktop Entry]\nName=Foo\nExec=env A=1 foo --x\nX-GNOME-Autostart-enabled=false\n[Desktop Action x]\nHidden=true\n";
        let e = desktop_entry(f);
        assert_eq!(e.get("Name").map(String::as_str), Some("Foo"));
        assert!(!autostart_enabled(&e));
        assert_eq!(exec_program(e.get("Exec").unwrap()).as_deref(), Some("foo"));

        let on = with_hidden(f, false);
        assert!(autostart_enabled(&desktop_entry(&on)));
        assert!(on.contains("[Desktop Action x]\nHidden=true"));
        let off = with_hidden(&on, true);
        assert!(!autostart_enabled(&desktop_entry(&off)));
        assert_eq!(off.matches("Hidden=true").count(), 2);

        let gnome = vec!["gnome".to_string()];
        assert!(for_desktop(&desktop_entry("[Desktop Entry]\nOnlyShowIn=GNOME;Unity;\n"), &gnome));
        assert!(!for_desktop(&desktop_entry("[Desktop Entry]\nOnlyShowIn=KDE;\n"), &gnome));
        assert!(!for_desktop(&desktop_entry("[Desktop Entry]\nNotShowIn=GNOME;\n"), &gnome));
        assert!(valid_desktop_file("foo.desktop"));
        assert!(!valid_desktop_file("../foo.desktop"));
        assert!(valid_unit("pipewire.service"));
        assert!(!valid_unit("x; rm.service"));
    }

    #[test]
    fn reads_systemd_show_output() {
        let s = "Id=a.service\nMainPID=42\nExecStart={ path=/usr/bin/a ; argv[]=/usr/bin/a --flag ; ignore_errors=no }\n\nId=b.service\nMainPID=0\n";
        let m = parse_show(s);
        assert_eq!(m.len(), 2);
        let (p, argv) = exec_start(&m[0]["ExecStart"]);
        assert_eq!(p.as_deref(), Some("/usr/bin/a"));
        assert_eq!(argv.as_deref(), Some("/usr/bin/a --flag"));
        assert!(is_launcher("/bin/sh"));
        assert!(is_launcher(r"C:\Windows\System32\cmd.exe"));
        assert!(!is_launcher("/usr/bin/syncthing"));
    }

    #[test]
    fn lists_without_panicking() {
        let state = ProcState::new();
        let s = list(&state, false);
        for i in &s.items {
            assert!(!i.id.is_empty());
            if i.running != Some(true) {
                assert!(i.impact.is_none());
            }
        }
    }
}
