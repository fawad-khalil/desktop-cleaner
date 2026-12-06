//! Background alerts: low disk space, a drive's health verdict getting
//! worse, battery health milestones and processes that keep a CPU core busy.
//!
//! Every check uses readings the OS gives without admin rights (the same
//! ones the Drives, Health and Processes screens show). When a reading is
//! missing there is no alert: nothing is guessed. Each condition alerts
//! once, when it starts, and what has been announced is saved, so restarting
//! the app doesn't repeat it.

use crate::health;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sysinfo::{Disks, ProcessesToUpdate, System};

/// What the user can turn on or off, and the thresholds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Master switch ("Pause alerts" in the tray turns it off).
    pub enabled: bool,
    /// Closing the window keeps the app running in the tray.
    pub run_in_background: bool,
    pub low_disk: bool,
    /// Alert when a drive has less than this share free…
    pub low_disk_pct: f32,
    /// …or less than this many gigabytes free (whichever comes first).
    pub low_disk_gb: f32,
    pub drive_health: bool,
    pub battery: bool,
    pub runaway: bool,
    /// Share of one CPU core (100 = a whole core).
    pub runaway_cpu_pct: f32,
    pub runaway_minutes: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: true,
            run_in_background: true,
            low_disk: true,
            low_disk_pct: 10.0,
            low_disk_gb: 5.0,
            drive_health: true,
            battery: true,
            runaway: true,
            runaway_cpu_pct: 90.0,
            runaway_minutes: 10,
        }
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Alert {
    /// Epoch seconds.
    pub at: u64,
    /// "disk", "drive", "battery", "process" or "test".
    pub kind: String,
    pub title: String,
    pub body: String,
}

/// What has already been announced, saved between runs.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Announced {
    /// Mount points currently announced as low on space.
    pub low_disks: HashSet<String>,
    /// Last verdict seen per drive name ("Good", "Watch", "Replace soon").
    pub verdicts: HashMap<String, String>,
    /// Lowest battery health milestone announced (90, 80, 70…).
    pub battery_milestone: Option<u32>,
    pub battery_cycles_announced: bool,
    pub battery_failure_announced: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    settings: Settings,
    announced: Announced,
}

struct Inner {
    settings: Settings,
    announced: Announced,
    file: Option<PathBuf>,
    recent: Vec<Alert>,
}

static STATE: LazyLock<Mutex<Inner>> = LazyLock::new(|| {
    Mutex::new(Inner { settings: Settings::default(), announced: Announced::default(), file: None, recent: Vec::new() })
});

fn lock() -> std::sync::MutexGuard<'static, Inner> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Loads saved settings and what was already announced.
pub fn set_file(p: PathBuf) {
    let saved: Saved = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut g = lock();
    g.settings = saved.settings;
    g.announced = saved.announced;
    g.file = Some(p);
}

fn save(g: &Inner) {
    let Some(p) = &g.file else { return };
    let saved = Saved { settings: g.settings.clone(), announced: g.announced.clone() };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(b) = serde_json::to_vec_pretty(&saved) {
        let _ = std::fs::write(p, b);
    }
}

pub fn settings() -> Settings {
    lock().settings.clone()
}

pub fn set_settings(s: Settings) {
    let mut g = lock();
    g.settings = sanitize(s);
    save(&g);
}

fn sanitize(mut s: Settings) -> Settings {
    s.low_disk_pct = s.low_disk_pct.clamp(1.0, 50.0);
    s.low_disk_gb = s.low_disk_gb.clamp(0.0, 1000.0);
    s.runaway_cpu_pct = s.runaway_cpu_pct.clamp(25.0, 1000.0);
    s.runaway_minutes = s.runaway_minutes.clamp(1, 120);
    s
}

/// Alerts raised this session, newest first.
pub fn recent() -> Vec<Alert> {
    lock().recent.clone()
}

// ---------------------------------------------------------------------------
// Checks. Each takes plain readings so it can be tested without hardware.

/// One mounted volume as the OS reports it.
pub struct Volume {
    pub name: String,
    pub mount_point: String,
    pub total: u64,
    pub available: u64,
}

const GB: f64 = 1_000_000_000.0;

/// Free space below the threshold. A drive is announced once when it gets
/// low and again only after it has recovered (5 points or 5 GB above the
/// threshold, so hovering around it doesn't keep alerting).
pub fn check_disks(vols: &[Volume], s: &Settings, a: &mut Announced) -> Vec<Alert> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for v in vols {
        if v.total == 0 || !seen.insert(v.mount_point.clone()) {
            continue;
        }
        let pct = v.available as f64 / v.total as f64 * 100.0;
        let gb = v.available as f64 / GB;
        let low = pct < s.low_disk_pct as f64 || gb < s.low_disk_gb as f64;
        let recovered = pct >= s.low_disk_pct as f64 + 5.0 && gb >= s.low_disk_gb as f64 + 5.0;
        if low && a.low_disks.insert(v.mount_point.clone()) {
            let label = if v.name.is_empty() || v.name == v.mount_point { v.mount_point.clone() } else { format!("{} ({})", v.name, v.mount_point) };
            out.push(Alert {
                at: now(),
                kind: "disk".into(),
                title: format!("{label} is almost full"),
                body: format!("{} free of {} ({pct:.0}%). Open DesktopCleaner to see what's taking space.", size(v.available), size(v.total)),
            });
        } else if recovered {
            a.low_disks.remove(&v.mount_point);
        }
    }
    // Forget drives that are no longer mounted, so plugging one back in
    // while it's still low announces it again.
    a.low_disks.retain(|m| seen.contains(m));
    out
}

fn size(b: u64) -> String {
    let gb = b as f64 / GB;
    if gb >= 1000.0 { format!("{:.1} TB", gb / 1000.0) } else if gb >= 10.0 { format!("{gb:.0} GB") } else { format!("{gb:.1} GB") }
}

fn rank(verdict: &str) -> u8 {
    match verdict {
        "Replace soon" => 2,
        "Watch" => 1,
        _ => 0,
    }
}

/// A drive's verdict getting worse (Good → Watch → Replace soon). Drives
/// without a verdict (nothing readable) are left as they were.
pub fn check_drives(disks: &[health::Disk], a: &mut Announced) -> Vec<Alert> {
    let mut out = Vec::new();
    for d in disks {
        let Some(v) = &d.verdict else { continue };
        let before = a.verdicts.get(&d.name).map(|p| rank(p)).unwrap_or(0);
        if rank(v) > before {
            let why = d.concerns.first().cloned().unwrap_or_default();
            out.push(Alert {
                at: now(),
                kind: "drive".into(),
                title: if rank(v) == 2 { format!("Back up {} now: replace it soon", d.name) } else { format!("Keep an eye on {}", d.name) },
                body: format!("Its health readings changed to \"{v}\". {why}").trim().to_string(),
            });
        }
        a.verdicts.insert(d.name.clone(), v.clone());
    }
    out
}

const MILESTONES: [u32; 5] = [90, 80, 70, 60, 50];

/// Battery capacity dropping below 90, 80, 70… % of design, reaching its
/// rated cycle count (when the battery reports one), or a permanent failure
/// flag. Each is announced once.
pub fn check_battery(b: &health::Battery, a: &mut Announced) -> Vec<Alert> {
    let mut out = Vec::new();
    if let Some(h) = b.health_pct {
        let crossed = MILESTONES.iter().copied().filter(|m| h < *m as f32).min();
        if let Some(m) = crossed {
            if a.battery_milestone.is_none_or(|prev| m < prev) {
                a.battery_milestone = Some(m);
                let advice = if m <= 80 { " Batteries below 80% are usually due for service." } else { "" };
                out.push(Alert {
                    at: now(),
                    kind: "battery".into(),
                    title: format!("Battery health is below {m}%"),
                    body: format!("It now holds {h:.0}% of its design capacity.{advice}"),
                });
            }
        }
    }
    if let (Some(c), Some(d)) = (b.cycles, b.design_cycles) {
        if d > 0 && c >= d && !a.battery_cycles_announced {
            a.battery_cycles_announced = true;
            out.push(Alert {
                at: now(),
                kind: "battery".into(),
                title: "Battery reached its rated cycle count".into(),
                body: format!("{c} charge cycles; it's rated for {d}."),
            });
        }
    }
    if b.condition.as_deref().is_some_and(|c| c.contains("permanent failure")) && !a.battery_failure_announced {
        a.battery_failure_announced = true;
        out.push(Alert {
            at: now(),
            kind: "battery".into(),
            title: "Battery reports a permanent failure".into(),
            body: "The battery has flagged a fault it can't recover from. Have it serviced.".into(),
        });
    }
    out
}

/// One process's CPU use over the last sample, as a share of one core.
pub struct ProcSample {
    pub pid: u32,
    pub name: String,
    pub cpu: f32,
}

/// Counts consecutive busy samples per process; a process that stays above
/// the threshold for the whole window is announced once (until it calms
/// down or exits).
#[derive(Default)]
pub struct Runaway {
    busy: HashMap<u32, u32>,
    announced: HashSet<u32>,
}

impl Runaway {
    pub fn check(&mut self, samples: &[ProcSample], s: &Settings, interval: Duration) -> Vec<Alert> {
        let needed = ((s.runaway_minutes as u64 * 60).div_ceil(interval.as_secs().max(1))).max(1) as u32;
        let mut out = Vec::new();
        let mut live = HashSet::new();
        for p in samples {
            live.insert(p.pid);
            if p.cpu >= s.runaway_cpu_pct {
                let n = self.busy.entry(p.pid).or_default();
                *n += 1;
                if *n >= needed && self.announced.insert(p.pid) {
                    out.push(Alert {
                        at: now(),
                        kind: "process".into(),
                        title: format!("{} is keeping the CPU busy", p.name),
                        body: format!(
                            "It has used {:.0}% of a core or more for {} minutes (process {}). Open Processes to quit it if it's stuck.",
                            s.runaway_cpu_pct, s.runaway_minutes, p.pid
                        ),
                    });
                }
            } else {
                self.busy.remove(&p.pid);
                self.announced.remove(&p.pid);
            }
        }
        self.busy.retain(|pid, _| live.contains(pid));
        self.announced.retain(|pid| live.contains(pid));
        out
    }
}

// ---------------------------------------------------------------------------
// Readings.

/// Fixed and removable volumes that can fill up. Read-only images
/// (squashfs snaps, ISOs), memory-backed and tiny system partitions are
/// skipped: they are full by design.
fn volumes() -> Vec<Volume> {
    const SKIP_FS: [&str; 9] = ["squashfs", "iso9660", "udf", "tmpfs", "devtmpfs", "overlay", "ramfs", "efivarfs", "cd9660"];
    Disks::new_with_refreshed_list()
        .list()
        .iter()
        .filter(|d| !d.is_read_only())
        .filter(|d| !SKIP_FS.contains(&d.file_system().to_string_lossy().to_lowercase().as_str()))
        .filter(|d| d.total_space() >= GB as u64)
        .filter(|d| {
            let m = d.mount_point().to_string_lossy();
            // macOS: these share the boot volume's container ("/" covers it).
            !(cfg!(target_os = "macos") && m.starts_with("/System/Volumes"))
                && !m.starts_with("/boot")
                && !m.starts_with("/snap")
        })
        .map(|d| Volume {
            name: d.name().to_string_lossy().into_owned(),
            mount_point: d.mount_point().to_string_lossy().into_owned(),
            total: d.total_space(),
            available: d.available_space(),
        })
        .collect()
}

fn processes(sys: &mut System) -> Vec<ProcSample> {
    sys.refresh_processes(ProcessesToUpdate::All, true);
    let me = std::process::id();
    sys.processes()
        .values()
        .filter(|p| p.thread_kind().is_none() && p.pid().as_u32() != me)
        .map(|p| ProcSample { pid: p.pid().as_u32(), name: p.name().to_string_lossy().into_owned(), cpu: p.cpu_usage() })
        .collect()
}

// ---------------------------------------------------------------------------
// The background loop.

const PROC_EVERY: Duration = Duration::from_secs(30);
const SLOW_EVERY: Duration = Duration::from_secs(5 * 60);

/// Records alerts and hands each to `notify`, unless alerts are paused.
pub fn raise(alerts: Vec<Alert>, notify: &dyn Fn(&Alert)) {
    if alerts.is_empty() {
        return;
    }
    let mut g = lock();
    if !g.settings.enabled {
        return;
    }
    for a in alerts {
        notify(&a);
        g.recent.insert(0, a);
    }
    g.recent.truncate(50);
}

/// Starts the checks on a background thread. Processes are sampled every
/// 30 s; disks, drive health and the battery every 5 minutes (the first
/// time a minute after launch, so startup stays quick).
pub fn start(notify: impl Fn(&Alert) + Send + 'static) {
    std::thread::Builder::new()
        .name("alerts".into())
        .spawn(move || {
            let mut sys = System::new();
            sys.refresh_processes(ProcessesToUpdate::All, true);
            let mut runaway = Runaway::default();
            let mut next_slow = Instant::now() + Duration::from_secs(60);
            loop {
                std::thread::sleep(PROC_EVERY);
                let s = settings();
                if !s.enabled {
                    continue;
                }
                let mut found = Vec::new();
                if s.runaway {
                    let samples = processes(&mut sys);
                    found.extend(runaway.check(&samples, &s, PROC_EVERY));
                }
                if Instant::now() >= next_slow {
                    next_slow = Instant::now() + SLOW_EVERY;
                    // Read outside the lock: drive health can take seconds.
                    let vols = if s.low_disk { volumes() } else { Vec::new() };
                    let disks = if s.drive_health { health::storage(&health::STATE).0 } else { Vec::new() };
                    let battery = if s.battery { health::read(&health::STATE).battery } else { None };
                    let mut g = lock();
                    let a = &mut g.announced;
                    if s.low_disk {
                        found.extend(check_disks(&vols, &s, a));
                    }
                    if s.drive_health {
                        found.extend(check_drives(&disks, a));
                    }
                    if let Some(b) = &battery {
                        found.extend(check_battery(b, a));
                    }
                    save(&g);
                }
                raise(found, &notify);
            }
        })
        .expect("start alerts thread");
}

/// A sample alert, to check that notifications reach the desktop.
pub fn test_alert() -> Alert {
    Alert {
        at: now(),
        kind: "test".into(),
        title: "DesktopCleaner alerts are on".into(),
        body: "This is a test. Low disk space, drive and battery health and busy processes will show up like this.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vol(mount: &str, total_gb: u64, free_gb: u64) -> Volume {
        Volume { name: "Disk".into(), mount_point: mount.into(), total: total_gb * GB as u64, available: free_gb * GB as u64 }
    }

    #[test]
    fn low_disk_alerts_once_until_it_recovers() {
        let s = Settings::default();
        let mut a = Announced::default();
        assert!(check_disks(&[vol("/", 500, 200)], &s, &mut a).is_empty());
        let first = check_disks(&[vol("/", 500, 40)], &s, &mut a);
        assert_eq!(first.len(), 1);
        assert!(first[0].title.contains("almost full"), "{:?}", first[0]);
        // Still low, or barely above the line: no repeat.
        assert!(check_disks(&[vol("/", 500, 30)], &s, &mut a).is_empty());
        assert!(check_disks(&[vol("/", 500, 55)], &s, &mut a).is_empty());
        // Recovered past the margin, then low again: alerts again.
        assert!(check_disks(&[vol("/", 500, 100)], &s, &mut a).is_empty());
        assert_eq!(check_disks(&[vol("/", 500, 10)], &s, &mut a).len(), 1);
    }

    #[test]
    fn low_disk_uses_absolute_floor_for_big_drives() {
        let s = Settings::default();
        let mut a = Announced::default();
        // 4 GB free on a 30 GB drive is 13%, but under the 5 GB floor.
        assert_eq!(check_disks(&[vol("/data", 30, 4)], &s, &mut a).len(), 1);
        // Unplugged and replugged while still low: announced again.
        check_disks(&[], &s, &mut a);
        assert_eq!(check_disks(&[vol("/data", 30, 4)], &s, &mut a).len(), 1);
        // Zero-size volumes are ignored rather than treated as full.
        assert!(check_disks(&[vol("/empty", 0, 0)], &s, &mut a).is_empty());
    }

    fn disk(name: &str, verdict: Option<&str>) -> health::Disk {
        health::Disk {
            name: name.into(),
            verdict: verdict.map(Into::into),
            concerns: vec!["12 sectors have been remapped.".into()],
            ..Default::default()
        }
    }

    #[test]
    fn drive_alerts_only_when_verdict_worsens() {
        let mut a = Announced::default();
        assert!(check_drives(&[disk("SSD", Some("Good"))], &mut a).is_empty());
        let w = check_drives(&[disk("SSD", Some("Watch"))], &mut a);
        assert_eq!(w.len(), 1);
        assert!(w[0].body.contains("remapped"));
        assert!(check_drives(&[disk("SSD", Some("Watch"))], &mut a).is_empty());
        // Unreadable this time: nothing changes, nothing is guessed.
        assert!(check_drives(&[disk("SSD", None)], &mut a).is_empty());
        assert_eq!(a.verdicts["SSD"], "Watch");
        let r = check_drives(&[disk("SSD", Some("Replace soon"))], &mut a);
        assert!(r[0].title.contains("replace it soon"));
        // Better, then worse again: alerts again.
        check_drives(&[disk("SSD", Some("Good"))], &mut a);
        assert_eq!(check_drives(&[disk("SSD", Some("Watch"))], &mut a).len(), 1);
    }

    #[test]
    fn drive_already_bad_on_first_reading_alerts_once() {
        let mut a = Announced::default();
        assert_eq!(check_drives(&[disk("HDD", Some("Replace soon"))], &mut a).len(), 1);
        assert!(check_drives(&[disk("HDD", Some("Replace soon"))], &mut a).is_empty());
    }

    fn battery(health: Option<f32>) -> health::Battery {
        health::Battery { health_pct: health, ..Default::default() }
    }

    #[test]
    fn battery_milestones_announce_each_step_once() {
        let mut a = Announced::default();
        assert!(check_battery(&battery(Some(95.0)), &mut a).is_empty());
        assert!(check_battery(&battery(None), &mut a).is_empty());
        let x = check_battery(&battery(Some(89.5)), &mut a);
        assert_eq!(x[0].title, "Battery health is below 90%");
        assert!(check_battery(&battery(Some(88.0)), &mut a).is_empty());
        // Readings wobble back up: no repeat when it dips again.
        assert!(check_battery(&battery(Some(90.5)), &mut a).is_empty());
        assert!(check_battery(&battery(Some(89.0)), &mut a).is_empty());
        let y = check_battery(&battery(Some(78.0)), &mut a);
        assert_eq!(y[0].title, "Battery health is below 80%");
        assert!(y[0].body.contains("service"));
    }

    #[test]
    fn battery_cycles_and_failure() {
        let mut a = Announced::default();
        let mut b = battery(None);
        b.cycles = Some(1000);
        b.design_cycles = Some(1000);
        b.condition = Some("Service recommended (battery reports a permanent failure)".into());
        assert_eq!(check_battery(&b, &mut a).len(), 2);
        assert!(check_battery(&b, &mut a).is_empty());
        // No rated count reported: nothing to compare against.
        let mut a = Announced::default();
        let mut b = battery(None);
        b.cycles = Some(5000);
        assert!(check_battery(&b, &mut a).is_empty());
    }

    #[test]
    fn runaway_needs_the_whole_window() {
        let s = Settings { runaway_minutes: 2, ..Default::default() };
        let mut r = Runaway::default();
        let busy = |cpu| vec![ProcSample { pid: 42, name: "spin".into(), cpu }];
        let step = Duration::from_secs(30);
        for _ in 0..3 {
            assert!(r.check(&busy(150.0), &s, step).is_empty());
        }
        let x = r.check(&busy(150.0), &s, step);
        assert_eq!(x.len(), 1);
        assert!(x[0].title.starts_with("spin"));
        assert!(r.check(&busy(150.0), &s, step).is_empty());
        // Calms down, then spins again: needs the full window again.
        r.check(&busy(5.0), &s, step);
        for _ in 0..3 {
            assert!(r.check(&busy(99.0), &s, step).is_empty());
        }
        assert_eq!(r.check(&busy(99.0), &s, step).len(), 1);
        // A dip resets the count; exited processes are forgotten.
        r.check(&[], &s, step);
        assert!(r.busy.is_empty() && r.announced.is_empty());
    }

    #[test]
    fn settings_round_trip_and_clamp() {
        let s = sanitize(Settings { low_disk_pct: 0.0, runaway_minutes: 0, runaway_cpu_pct: 1.0, ..Default::default() });
        assert_eq!((s.low_disk_pct, s.runaway_minutes, s.runaway_cpu_pct), (1.0, 1, 25.0));
        // Older or partial files fill in defaults.
        let s: Settings = serde_json::from_str(r#"{"battery": false}"#).unwrap();
        assert!(!s.battery && s.low_disk && s.enabled);
    }

    #[test]
    fn reads_real_volumes_and_processes() {
        // Every volume reported has a size; this process isn't listed.
        for v in volumes() {
            assert!(v.total > 0, "{}", v.mount_point);
        }
        let mut sys = System::new();
        assert!(processes(&mut sys).iter().all(|p| p.pid != std::process::id()));
    }
}
