//! Hardware inventory and health: processor cores and caches, memory
//! (modules, usage, pressure, error counters), graphics (cores, video
//! memory) and physical drives. Same rules as the Health screen: only what
//! the OS reports without admin rights, and anything unreadable is shown as
//! unavailable with the reason; values are never guessed.
//!
//! Details that can't change while the app runs (model names, cache sizes,
//! memory modules, GPU core counts) are read once; usage is read each call.

use crate::health;
use serde::Serialize;
use std::sync::{LazyLock, Mutex};
use sysinfo::System;

#[derive(Serialize, Default, Clone, Debug)]
pub struct Cpu {
    pub brand: String,
    pub vendor: String,
    pub arch: String,
    pub physical_cores: Option<usize>,
    pub logical_cores: usize,
    /// Hybrid designs (Apple Silicon, Intel 12th gen+): fast and efficient cores.
    pub performance_cores: Option<u32>,
    pub efficiency_cores: Option<u32>,
    pub frequency_mhz: Option<u64>,
    /// Overall load, in percent.
    pub usage: f32,
    /// Load per logical core, in order.
    pub per_core: Vec<f32>,
    pub note: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Cache {
    pub level: u8,
    /// "Data", "Instruction" or "Unified".
    pub kind: String,
    /// Size of one cache.
    pub size_bytes: u64,
    /// How many of them there are, when known.
    pub count: Option<u32>,
    /// Who shares one cache: "per core", "shared by 4 cores", "performance cores"…
    pub scope: Option<String>,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct MemModule {
    pub slot: Option<String>,
    pub size_bytes: Option<u64>,
    /// "DDR4", "LPDDR5"…
    pub kind: Option<String>,
    pub speed_mts: Option<u32>,
    pub manufacturer: Option<String>,
    pub part: Option<String>,
    /// What the firmware says about the module ("OK"…), when it says anything.
    pub status: Option<String>,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Ecc {
    /// Errors the memory controller fixed on the fly.
    pub corrected: u64,
    /// Errors it couldn't fix.
    pub uncorrected: u64,
}

#[derive(Serialize, Default, Clone, Debug)]
pub struct Memory {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    /// macOS memory compression.
    pub compressed_bytes: Option<u64>,
    /// "Normal", "Elevated" or "High".
    pub pressure: String,
    pub pressure_basis: String,
    pub modules: Vec<MemModule>,
    pub modules_note: Option<String>,
    pub ecc: Option<Ecc>,
    /// "Good", "Watch" or "Problem".
    pub health: String,
    pub concerns: Vec<String>,
    /// How memory can actually be tested on this OS.
    pub test_hint: String,
}

#[derive(Serialize, Default, Clone, Debug, PartialEq)]
pub struct Gpu {
    pub name: String,
    pub vendor: Option<String>,
    /// GPU cores (Apple), compute units or shader cores, when reported.
    pub cores: Option<u32>,
    pub vram_total_bytes: Option<u64>,
    pub vram_used_bytes: Option<u64>,
    /// Shares main memory with the CPU (Apple Silicon, most integrated GPUs).
    pub unified_memory: bool,
    pub utilization: Option<f32>,
    pub temp_c: Option<f32>,
    pub driver: Option<String>,
    pub note: Option<String>,
}

#[derive(Serialize, Default)]
pub struct Hardware {
    pub cpu: Cpu,
    pub caches: Vec<Cache>,
    pub caches_note: Option<String>,
    pub memory: Memory,
    pub gpus: Vec<Gpu>,
    pub gpus_note: Option<String>,
    pub disks: Vec<health::Disk>,
    pub disks_note: Option<String>,
}

/// What doesn't change while the app runs.
#[derive(Default, Clone)]
pub struct Static {
    pub performance_cores: Option<u32>,
    pub efficiency_cores: Option<u32>,
    pub caches: Vec<Cache>,
    pub caches_note: Option<String>,
    pub modules: Vec<MemModule>,
    pub modules_note: Option<String>,
    pub gpus: Vec<Gpu>,
    pub gpus_note: Option<String>,
}

struct Inner {
    sys: System,
    fixed: Option<Static>,
}

static STATE: LazyLock<Mutex<Inner>> = LazyLock::new(|| Mutex::new(Inner { sys: System::new(), fixed: None }));

pub fn read() -> Hardware {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    // CPU load is the change since the previous refresh, so the first
    // reading is zero; the screen polls, so the next one is real.
    g.sys.refresh_cpu_all();
    g.sys.refresh_memory();
    if g.fixed.is_none() {
        let mut f = platform::fixed();
        // Virtual machines and headless servers can report no GPU or memory
        // modules at all; every empty section still explains itself.
        if f.gpus.is_empty() && f.gpus_note.is_none() {
            f.gpus_note = Some("This system didn't report any graphics devices.".into());
        }
        if f.modules.is_empty() && f.modules_note.is_none() {
            f.modules_note = Some("This system didn't report its memory modules.".into());
        }
        if f.caches.is_empty() && f.caches_note.is_none() {
            f.caches_note = Some("This system didn't report cache sizes.".into());
        }
        g.fixed = Some(f);
    }
    let fixed = g.fixed.clone().unwrap_or_default();
    let sys = &g.sys;
    let cpus = sys.cpus();
    let cpu = Cpu {
        brand: cpus.first().map(|c| c.brand().trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "Unknown processor".into()),
        vendor: cpus.first().map(|c| c.vendor_id().to_string()).unwrap_or_default(),
        arch: System::cpu_arch(),
        physical_cores: System::physical_core_count(),
        logical_cores: cpus.len(),
        performance_cores: fixed.performance_cores,
        efficiency_cores: fixed.efficiency_cores,
        frequency_mhz: cpus.iter().map(|c| c.frequency()).max().filter(|f| *f > 0),
        usage: sys.global_cpu_usage(),
        per_core: cpus.iter().map(|c| c.cpu_usage()).collect(),
        note: None,
    };

    let mut memory = Memory {
        total_bytes: sys.total_memory(),
        used_bytes: sys.used_memory(),
        available_bytes: sys.available_memory(),
        swap_total_bytes: sys.total_swap(),
        swap_used_bytes: sys.used_swap(),
        modules: fixed.modules.clone(),
        modules_note: fixed.modules_note.clone(),
        test_hint: platform::TEST_HINT.into(),
        ..Default::default()
    };
    drop(g);
    let live = platform::live_memory();
    memory.compressed_bytes = live.compressed;
    memory.ecc = live.ecc;
    let (pressure, basis) = pressure(&memory, live.os_level);
    memory.pressure = pressure.into();
    memory.pressure_basis = basis;
    assess_memory(&mut memory);

    let mut gpus = fixed.gpus.clone();
    platform::live_gpus(&mut gpus);
    let (disks, disks_note) = health::storage(&health::STATE);
    Hardware { cpu, caches: fixed.caches, caches_note: fixed.caches_note, memory, gpus, gpus_note: fixed.gpus_note, disks, disks_note }
}

/// Memory pressure the OS reports, or one worked out from free memory and
/// swap. `os_level`: 1 normal, 2 elevated, 3+ high.
pub fn pressure(m: &Memory, os_level: Option<(u8, String)>) -> (&'static str, String) {
    let level = |l: u8| match l {
        0 | 1 => "Normal",
        2 => "Elevated",
        _ => "High",
    };
    if let Some((l, basis)) = os_level {
        return (level(l), basis);
    }
    if m.total_bytes == 0 {
        return ("Normal", "Memory size unknown.".into());
    }
    let free = m.available_bytes as f64 / m.total_bytes as f64 * 100.0;
    let swap = if m.swap_total_bytes > 0 { m.swap_used_bytes as f64 / m.swap_total_bytes as f64 * 100.0 } else { 0.0 };
    let l = if free < 5.0 || (free < 10.0 && swap > 50.0) {
        3
    } else if free < 15.0 || swap > 50.0 {
        2
    } else {
        1
    };
    (level(l), format!("{free:.0}% of memory is available and {swap:.0}% of swap is in use."))
}

/// Memory health from what can be known without a memory test: error
/// counters (ECC), what the firmware says about each module, and pressure.
pub fn assess_memory(m: &mut Memory) {
    let mut problem = Vec::new();
    let mut watch = Vec::new();
    if let Some(e) = &m.ecc {
        if e.uncorrected > 0 {
            problem.push(format!("The memory controller logged {} uncorrectable errors.", e.uncorrected));
        }
        if e.corrected > 0 {
            watch.push(format!("The memory controller corrected {} errors; a module may be wearing out.", e.corrected));
        }
    }
    for md in &m.modules {
        if let Some(s) = &md.status {
            let l = s.to_lowercase();
            if !(l == "ok" || l.contains("ok") || l == "empty") {
                problem.push(format!("{} reports \"{s}\".", md.slot.clone().unwrap_or_else(|| "A module".into())));
            }
        }
    }
    if m.pressure == "High" {
        watch.push("Memory is under heavy pressure, so apps are slowed by swapping; close some or add memory.".into());
    }
    m.health = if !problem.is_empty() {
        "Problem"
    } else if !watch.is_empty() {
        "Watch"
    } else {
        "Good"
    }
    .into();
    m.concerns = problem.into_iter().chain(watch).collect();
}

/// Reads nvidia-smi's CSV (name, total MiB, used MiB, load %, °C, driver).
pub fn parse_nvidia_smi(out: &str) -> Vec<Gpu> {
    out.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').map(str::trim).collect();
            if f.len() < 6 || f[0].is_empty() {
                return None;
            }
            let n = |s: &str| s.parse::<f64>().ok();
            Some(Gpu {
                name: f[0].to_string(),
                vendor: Some("NVIDIA".into()),
                vram_total_bytes: n(f[1]).map(|m| (m * 1_048_576.0) as u64),
                vram_used_bytes: n(f[2]).map(|m| (m * 1_048_576.0) as u64),
                utilization: n(f[3]).map(|x| x as f32),
                temp_c: n(f[4]).map(|x| x as f32),
                driver: Some(f[5].to_string()).filter(|s| !s.is_empty()),
                note: Some("NVIDIA drivers don't report the CUDA core count.".into()),
                ..Default::default()
            })
        })
        .collect()
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn nvidia_smi() -> Vec<Gpu> {
    let out = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=name,memory.total,memory.used,utilization.gpu,temperature.gpu,driver_version", "--format=csv,noheader,nounits"])
        .output();
    match out {
        Ok(o) if o.status.success() => parse_nvidia_smi(&String::from_utf8_lossy(&o.stdout)),
        _ => Vec::new(),
    }
}

/// Fills NVIDIA GPUs' live numbers from nvidia-smi, matched by name.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn merge_nvidia(gpus: &mut [Gpu]) {
    let nv = nvidia_smi();
    for n in nv {
        let key = n.name.to_lowercase();
        if let Some(g) = gpus.iter_mut().find(|g| g.name.to_lowercase().contains(&key) || key.contains(&g.name.to_lowercase())) {
            g.vram_total_bytes = n.vram_total_bytes.or(g.vram_total_bytes);
            g.vram_used_bytes = n.vram_used_bytes;
            g.utilization = n.utilization;
            g.temp_c = n.temp_c;
            g.driver = n.driver.or(g.driver.take());
            g.note = n.note;
        }
    }
}

/// "16 GB", "1536 MB", "8 GB" → bytes (binary units, as the OSes mean them).
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let n: f64 = s[..split].trim().parse().ok()?;
    let unit = s[split..].trim().to_uppercase();
    let mul = match unit.trim_end_matches('B').trim_end_matches('I') {
        "" => 1u64,
        "K" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        "T" => 1 << 40,
        _ => return None,
    };
    Some((n * mul as f64) as u64)
}

struct LiveMemory {
    compressed: Option<u64>,
    ecc: Option<Ecc>,
    os_level: Option<(u8, String)>,
}

/// Turns Linux sysfs cache entries (level, type, size, shared_cpu_list) of
/// every core into one row per distinct cache.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub fn group_linux_caches(entries: &[(u8, String, String, String)]) -> Vec<Cache> {
    use std::collections::BTreeMap;
    // (level, kind, size) -> distinct sharing groups
    let mut m: BTreeMap<(u8, String, u64), Vec<String>> = BTreeMap::new();
    for (level, kind, size, shared) in entries {
        let Some(bytes) = parse_size(size) else { continue };
        let groups = m.entry((*level, kind.clone(), bytes)).or_default();
        if !groups.contains(shared) {
            groups.push(shared.clone());
        }
    }
    m.into_iter()
        .map(|((level, kind, size_bytes), groups)| {
            let per = groups.first().map(|g| cpu_list_len(g)).unwrap_or(1);
            Cache {
                level,
                kind,
                size_bytes,
                count: Some(groups.len() as u32),
                scope: Some(if per <= 1 { "per logical core".into() } else { format!("shared by {per} logical cores") }),
            }
        })
        .collect()
}

/// "0-3,8-11" → 8.
fn cpu_list_len(s: &str) -> usize {
    s.split(',')
        .filter(|p| !p.trim().is_empty())
        .map(|p| match p.trim().split_once('-') {
            Some((a, b)) => b.parse::<usize>().unwrap_or(0).saturating_sub(a.parse().unwrap_or(0)) + 1,
            None => 1,
        })
        .sum()
}

// ---------------------------------------------------------------------------
// macOS

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use serde_json::Value;
    use std::process::Command;

    pub const TEST_HINT: &str =
        "A running Mac can't test its own memory cells. To check them, run Apple Diagnostics: shut down, then hold the power button (Apple Silicon) or D (Intel) while starting up.";

    fn sysctl(name: &str) -> Option<u64> {
        let out = Command::new("/usr/sbin/sysctl").args(["-n", name]).output().ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }

    fn profiler(kind: &str) -> Option<Value> {
        let out = Command::new("/usr/sbin/system_profiler").args([kind, "-json"]).output().ok()?;
        serde_json::from_slice::<Value>(&out.stdout).ok()?.get(kind).cloned()
    }

    pub fn fixed() -> Static {
        let mut s = Static::default();
        // Apple Silicon: perflevel0 = performance cores, perflevel1 = efficiency.
        let levels = sysctl("hw.nperflevels").unwrap_or(1);
        if levels >= 2 {
            s.performance_cores = sysctl("hw.perflevel0.physicalcpu").map(|n| n as u32);
            s.efficiency_cores = sysctl("hw.perflevel1.physicalcpu").map(|n| n as u32);
            for (lvl, who) in [(0, "performance"), (1, "efficiency")] {
                let cores = sysctl(&format!("hw.perflevel{lvl}.physicalcpu")).unwrap_or(0) as u32;
                for (key, level, kind) in [("l1icachesize", 1, "Instruction"), ("l1dcachesize", 1, "Data")] {
                    if let Some(b) = sysctl(&format!("hw.perflevel{lvl}.{key}")).filter(|b| *b > 0) {
                        s.caches.push(Cache { level, kind: kind.into(), size_bytes: b, count: Some(cores), scope: Some(format!("per {who} core")) });
                    }
                }
                if let Some(b) = sysctl(&format!("hw.perflevel{lvl}.l2cachesize")).filter(|b| *b > 0) {
                    let per = sysctl(&format!("hw.perflevel{lvl}.cpusperl2")).filter(|n| *n > 0).unwrap_or(cores as u64) as u32;
                    s.caches.push(Cache {
                        level: 2,
                        kind: "Unified".into(),
                        size_bytes: b,
                        count: (per > 0).then(|| cores.div_ceil(per)),
                        scope: Some(format!("shared by {per} {who} cores")),
                    });
                }
            }
            s.caches_note = Some("Apple Silicon has no L3 cache; the System Level Cache in front of memory isn't reported by macOS.".into());
        } else {
            for (key, level, kind) in [("hw.l1icachesize", 1, "Instruction"), ("hw.l1dcachesize", 1, "Data"), ("hw.l2cachesize", 2, "Unified"), ("hw.l3cachesize", 3, "Unified")] {
                if let Some(b) = sysctl(key).filter(|b| *b > 0) {
                    s.caches.push(Cache { level, kind: kind.into(), size_bytes: b, count: None, scope: Some(if level == 1 { "per core".into() } else if level == 3 { "shared".into() } else { "per core".into() }) });
                }
            }
        }
        if s.caches.is_empty() {
            s.caches_note = Some("macOS didn't report cache sizes.".into());
        }

        match profiler("SPMemoryDataType") {
            Some(Value::Array(items)) => {
                for it in &items {
                    // Intel Macs list slots under _items; Apple Silicon has one entry.
                    let slots = it.get("_items").and_then(Value::as_array).cloned().unwrap_or_else(|| vec![it.clone()]);
                    for sl in slots {
                        let t = |k: &str| sl.get(k).and_then(Value::as_str).map(str::to_string).filter(|v| !v.is_empty() && v != "Empty");
                        let size = t("dimm_size").or_else(|| t("SPMemoryDataType"));
                        if size.is_none() && t("dimm_type").is_none() {
                            continue;
                        }
                        s.modules.push(MemModule {
                            slot: t("_name").filter(|n| n != "Memory"),
                            size_bytes: size.as_deref().and_then(parse_size),
                            kind: t("dimm_type"),
                            speed_mts: t("dimm_speed").and_then(|v| v.split_whitespace().next()?.parse().ok()),
                            manufacturer: t("dimm_manufacturer"),
                            part: t("dimm_part_number").filter(|p| p != "-"),
                            status: t("dimm_status"),
                        });
                    }
                }
                if s.modules.len() == 1 && s.modules[0].status.is_none() {
                    s.modules_note = Some("Memory is part of the Apple Silicon chip, so it can't be replaced or upgraded.".into());
                }
            }
            _ => s.modules_note = Some("Couldn't read memory module details.".into()),
        }

        match profiler("SPDisplaysDataType") {
            Some(Value::Array(items)) => {
                for it in items {
                    let t = |k: &str| it.get(k).and_then(Value::as_str).map(str::to_string).filter(|v| !v.is_empty());
                    let vram = t("spdisplays_vram").or_else(|| t("spdisplays_vram_shared")).or_else(|| t("_spdisplays_vram"));
                    let apple = t("sppci_vendor").is_some_and(|v| v.contains("Apple")) || t("sppci_model").is_some_and(|m| m.starts_with("Apple"));
                    let shared = apple || t("spdisplays_vram_shared").is_some();
                    s.gpus.push(Gpu {
                        name: t("sppci_model").or_else(|| t("_name")).unwrap_or_else(|| "GPU".into()),
                        vendor: t("sppci_vendor").map(|v| v.trim_start_matches("sppci_vendor_").to_string()),
                        cores: t("sppci_cores").and_then(|c| c.parse().ok()),
                        vram_total_bytes: if apple { None } else { vram.as_deref().and_then(parse_size) },
                        unified_memory: shared,
                        driver: t("spdisplays_mtlgpufamilysupport").map(|m| m.replace("spdisplays_", "").replace('_', " ")),
                        note: apple.then(|| "Unified memory: the GPU uses the same memory as the processor, so there's no separate video memory.".into()),
                        ..Default::default()
                    });
                }
            }
            _ => s.gpus_note = Some("Couldn't read graphics details.".into()),
        }
        s
    }

    pub fn live_memory() -> LiveMemory {
        // vm_stat: "Pages occupied by compressor: 123456."
        let compressed = Command::new("/usr/bin/vm_stat").output().ok().and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout).to_string();
            let page = text.split("page size of ").nth(1)?.split_whitespace().next()?.parse::<u64>().ok()?;
            let line = text.lines().find(|l| l.starts_with("Pages occupied by compressor"))?;
            let pages: u64 = line.split(':').nth(1)?.trim().trim_end_matches('.').parse().ok()?;
            Some(pages * page)
        });
        // 1 normal, 2 warning, 4 critical: what Activity Monitor's graph shows.
        let os_level = sysctl("kern.memorystatus_vm_pressure_level")
            .map(|l| (if l >= 4 { 3 } else { l as u8 }, "As macOS reports it (the Memory Pressure graph in Activity Monitor).".to_string()));
        LiveMemory { compressed, ecc: None, os_level }
    }

    pub fn live_gpus(gpus: &mut [Gpu]) {
        let Some(out) = Command::new("/usr/sbin/ioreg").args(["-r", "-c", "IOAccelerator", "-d", "1", "-a"]).output().ok() else { return };
        let Ok(v) = plist::Value::from_reader_xml(&out.stdout[..]) else { return };
        let Some(list) = v.as_array() else { return };
        for (i, d) in list.iter().filter_map(plist::Value::as_dictionary).enumerate() {
            let Some(g) = gpus.get_mut(i) else { break };
            if g.cores.is_none() {
                g.cores = d.get("gpu-core-count").and_then(plist::Value::as_unsigned_integer).map(|n| n as u32);
            }
            let Some(p) = d.get("PerformanceStatistics").and_then(plist::Value::as_dictionary) else { continue };
            let n = |k: &str| p.get(k).and_then(plist::Value::as_unsigned_integer);
            g.utilization = n("Device Utilization %").map(|x| x as f32);
            // Memory the GPU holds right now: VRAM on discrete GPUs, shared memory otherwise.
            g.vram_used_bytes = if g.unified_memory { n("In use system memory") } else { n("vramUsedBytes").or(n("In use system memory")) };
            if !g.unified_memory && g.vram_total_bytes.is_none() {
                g.vram_total_bytes = n("vramFreeBytes").zip(n("vramUsedBytes")).map(|(f, u)| f + u);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Linux

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use super::*;
    use std::fs;
    use std::path::Path;

    pub const TEST_HINT: &str =
        "A running system can't fully test its own memory. To check it, boot memtest86+ (offered in the GRUB menu on most distributions).";

    fn read(p: &Path) -> Option<String> {
        fs::read_to_string(p).ok().map(|s| s.trim().to_string())
    }
    fn num(p: &Path) -> Option<u64> {
        read(p)?.parse().ok()
    }

    pub fn fixed() -> Static {
        let mut s = Static::default();
        // Caches of every core, grouped.
        let mut entries = Vec::new();
        if let Ok(rd) = fs::read_dir("/sys/devices/system/cpu") {
            for cpu in rd.flatten() {
                let name = cpu.file_name().to_string_lossy().into_owned();
                if !name.strip_prefix("cpu").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) {
                    continue;
                }
                let Ok(idx) = fs::read_dir(cpu.path().join("cache")) else { continue };
                for e in idx.flatten() {
                    let p = e.path();
                    let (Some(level), Some(kind), Some(size)) = (num(&p.join("level")), read(&p.join("type")), read(&p.join("size"))) else { continue };
                    entries.push((level as u8, kind, size, read(&p.join("shared_cpu_list")).unwrap_or_default()));
                }
            }
        }
        s.caches = group_linux_caches(&entries);
        if s.caches.is_empty() {
            s.caches_note = Some("This system doesn't expose cache sizes (/sys/devices/system/cpu/*/cache).".into());
        }
        // Hybrid Intel CPUs: separate PMUs for P- and E-cores.
        let count = |dir: &str| read(Path::new(dir)).map(|l| cpu_list_len(&l) as u32);
        s.performance_cores = count("/sys/devices/cpu_core/cpus");
        s.efficiency_cores = count("/sys/devices/cpu_atom/cpus");

        s.modules_note = Some("Memory module details (type, speed, maker) come from firmware tables that only root can read (sudo dmidecode -t memory).".into());

        // GPUs from DRM.
        if let Ok(rd) = fs::read_dir("/sys/class/drm") {
            let mut cards: Vec<_> = rd
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().strip_prefix("card").is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())))
                .collect();
            cards.sort_by_key(|e| e.file_name());
            for e in cards {
                let dev = e.path().join("device");
                let vendor = read(&dev.join("vendor")).map(|v| match v.as_str() {
                    "0x10de" => "NVIDIA".to_string(),
                    "0x1002" => "AMD".to_string(),
                    "0x8086" => "Intel".to_string(),
                    other => other.to_string(),
                });
                let slot = read(&dev.join("uevent")).and_then(|u| u.lines().find_map(|l| l.strip_prefix("PCI_SLOT_NAME=").map(str::to_string)));
                let name = slot
                    .as_deref()
                    .and_then(|sl| std::process::Command::new("lspci").args(["-mm", "-s", sl]).output().ok())
                    .and_then(|o| {
                        let line = String::from_utf8_lossy(&o.stdout).to_string();
                        // "00:02.0" "VGA compatible controller" "Intel Corporation" "Device name" …
                        let parts: Vec<&str> = line.split('"').filter(|p| !p.trim().is_empty()).collect();
                        parts.get(3).map(|s| s.to_string())
                    })
                    .or_else(|| vendor.clone().map(|v| format!("{v} GPU ({})", e.file_name().to_string_lossy())))
                    .unwrap_or_else(|| e.file_name().to_string_lossy().into_owned());
                let vram_total = num(&dev.join("mem_info_vram_total"));
                let integrated = vendor.as_deref() == Some("Intel") || vram_total.is_some_and(|v| v <= 1 << 29);
                s.gpus.push(Gpu {
                    name,
                    vendor: vendor.clone(),
                    vram_total_bytes: vram_total,
                    unified_memory: integrated,
                    driver: fs::read_link(dev.join("driver")).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())),
                    note: match vendor.as_deref() {
                        Some("AMD") => Some("The amdgpu driver doesn't report the compute unit count.".into()),
                        Some("Intel") => Some("Integrated graphics share main memory; the driver doesn't report execution units.".into()),
                        _ => None,
                    },
                    ..Default::default()
                });
            }
        }
        if s.gpus.is_empty() {
            s.gpus_note = Some("No graphics devices are exposed under /sys/class/drm.".into());
        }
        s
    }

    pub fn live_memory() -> LiveMemory {
        // EDAC counters exist only with ECC memory and its driver loaded.
        let mut ecc: Option<Ecc> = None;
        if let Ok(rd) = fs::read_dir("/sys/devices/system/edac/mc") {
            for e in rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("mc")) {
                let x = ecc.get_or_insert_with(Ecc::default);
                x.corrected += num(&e.path().join("ce_count")).unwrap_or(0);
                x.uncorrected += num(&e.path().join("ue_count")).unwrap_or(0);
            }
        }
        // Pressure stall information: share of time tasks waited on memory.
        let os_level = read(Path::new("/proc/pressure/memory")).and_then(|t| {
            let avg: f64 = t.lines().next()?.split_whitespace().find_map(|w| w.strip_prefix("avg10="))?.parse().ok()?;
            let l = if avg >= 10.0 { 3 } else if avg >= 1.0 { 2 } else { 1 };
            Some((l, format!("Tasks spent {avg:.1}% of the last 10 seconds waiting for memory (Linux pressure stall information).")))
        });
        LiveMemory { compressed: None, ecc, os_level }
    }

    pub fn live_gpus(gpus: &mut [Gpu]) {
        if let Ok(rd) = fs::read_dir("/sys/class/drm") {
            let mut cards: Vec<_> = rd
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().strip_prefix("card").is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())))
                .collect();
            cards.sort_by_key(|e| e.file_name());
            for (g, e) in gpus.iter_mut().zip(cards) {
                let dev = e.path().join("device");
                g.utilization = num(&dev.join("gpu_busy_percent")).map(|u| u as f32);
                g.vram_used_bytes = num(&dev.join("mem_info_vram_used"));
            }
        }
        if gpus.iter().any(|g| g.vendor.as_deref() == Some("NVIDIA")) {
            merge_nvidia(gpus);
        }
    }
}

// ---------------------------------------------------------------------------
// Windows

#[cfg(windows)]
mod platform {
    use super::*;
    use serde_json::Value;

    pub const TEST_HINT: &str =
        "A running PC can't test its own memory cells. To check them, run Windows Memory Diagnostic (search for it in Start); it tests on the next restart.";

    fn ps(script: &str) -> Option<Value> {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        serde_json::from_slice(&out.stdout).ok()
    }

    fn list(v: Option<&Value>) -> Vec<Value> {
        match v {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::Null) | None => Vec::new(),
            Some(other) => vec![other.clone()],
        }
    }

    pub fn fixed() -> Static {
        let mut s = Static::default();
        let script = r#"
$p = Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue | Select-Object -First 1 L2CacheSize, L3CacheSize, NumberOfCores
$c = Get-CimInstance Win32_CacheMemory -ErrorAction SilentlyContinue | Select-Object Purpose, Level, MaxCacheSize
$m = Get-CimInstance Win32_PhysicalMemory -ErrorAction SilentlyContinue | Select-Object DeviceLocator, Capacity, SMBIOSMemoryType, ConfiguredClockSpeed, Speed, Manufacturer, PartNumber
$v = Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | Select-Object Name, AdapterCompatibility, AdapterRAM, DriverVersion, PNPDeviceID
$r = Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0*' -ErrorAction SilentlyContinue | Select-Object DriverDesc, 'HardwareInformation.qwMemorySize'
@{ cpu = $p; caches = @($c); mem = @($m); gpus = @($v); reg = @($r) } | ConvertTo-Json -Compress -Depth 4
"#;
        let Some(v) = ps(script) else {
            s.caches_note = Some("Couldn't query Windows for processor details.".into());
            s.modules_note = Some("Couldn't query Windows for memory details.".into());
            s.gpus_note = Some("Couldn't query Windows for graphics details.".into());
            return s;
        };
        let u = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64);
        let t = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

        // Win32_CacheMemory: Level 3 = L1, 4 = L2, 5 = L3; MaxCacheSize in KB (total).
        for c in list(v.get("caches")) {
            let level = match u(&c, "Level") {
                Some(3) => 1,
                Some(4) => 2,
                Some(5) => 3,
                _ => continue,
            };
            if let Some(kb) = u(&c, "MaxCacheSize").filter(|k| *k > 0) {
                s.caches.push(Cache { level, kind: "Unified".into(), size_bytes: kb * 1024, count: None, scope: Some("total across all cores".into()) });
            }
        }
        if s.caches.is_empty() {
            if let Some(p) = v.get("cpu") {
                for (k, level) in [("L2CacheSize", 2u8), ("L3CacheSize", 3)] {
                    if let Some(kb) = u(p, k).filter(|k| *k > 0) {
                        s.caches.push(Cache { level, kind: "Unified".into(), size_bytes: kb * 1024, count: None, scope: Some("total across all cores".into()) });
                    }
                }
            }
        }
        s.caches.sort_by_key(|c| c.level);
        if s.caches.is_empty() {
            s.caches_note = Some("Windows didn't report cache sizes.".into());
        } else {
            s.caches_note = Some("Windows reports each level's total size, not per-core caches.".into());
        }

        for m in list(v.get("mem")) {
            s.modules.push(MemModule {
                slot: t(&m, "DeviceLocator"),
                size_bytes: u(&m, "Capacity"),
                kind: u(&m, "SMBIOSMemoryType").and_then(|n| match n {
                    20 => Some("DDR".to_string()),
                    21 => Some("DDR2".into()),
                    24 => Some("DDR3".into()),
                    26 => Some("DDR4".into()),
                    27 => Some("LPDDR".into()),
                    28 => Some("LPDDR2".into()),
                    29 => Some("LPDDR3".into()),
                    30 => Some("LPDDR4".into()),
                    34 => Some("DDR5".into()),
                    35 => Some("LPDDR5".into()),
                    _ => None,
                }),
                speed_mts: u(&m, "ConfiguredClockSpeed").or(u(&m, "Speed")).filter(|s| *s > 0).map(|s| s as u32),
                manufacturer: t(&m, "Manufacturer").filter(|m| m != "Unknown"),
                part: t(&m, "PartNumber"),
                status: None,
            });
        }
        if s.modules.is_empty() {
            s.modules_note = Some("Windows didn't report memory modules.".into());
        }

        // The registry has the true 64-bit VRAM size; AdapterRAM stops at 4 GB.
        let reg = list(v.get("reg"));
        for g in list(v.get("gpus")) {
            let name = t(&g, "Name").unwrap_or_else(|| "GPU".into());
            let reg_size = reg
                .iter()
                .find(|r| t(r, "DriverDesc").as_deref() == Some(name.as_str()))
                .and_then(|r| r.get("HardwareInformation.qwMemorySize"))
                .and_then(Value::as_u64);
            let vendor = t(&g, "AdapterCompatibility");
            let vram = reg_size.or(u(&g, "AdapterRAM")).filter(|b| *b > 0);
            let integrated = vendor.as_deref().is_some_and(|v| v.contains("Intel")) && vram.is_none_or(|b| b <= 1 << 30);
            s.gpus.push(Gpu {
                name,
                vendor,
                vram_total_bytes: vram,
                unified_memory: integrated,
                driver: t(&g, "DriverVersion"),
                note: Some("Windows doesn't report GPU core counts.".into()),
                ..Default::default()
            });
        }
        if s.gpus.is_empty() {
            s.gpus_note = Some("Windows didn't report any graphics adapters.".into());
        }
        s
    }

    pub fn live_memory() -> LiveMemory {
        LiveMemory { compressed: None, ecc: None, os_level: None }
    }

    pub fn live_gpus(gpus: &mut [Gpu]) {
        // Dedicated memory in use, summed over every process, per adapter (only one is common).
        if gpus.len() == 1 {
            let script = r#"try { ((Get-Counter '\GPU Adapter Memory(*)\Dedicated Usage' -ErrorAction Stop).CounterSamples | Measure-Object CookedValue -Maximum).Maximum } catch { $null }"#;
            if let Some(used) = ps(script).and_then(|v| v.as_f64()) {
                gpus[0].vram_used_bytes = Some(used as u64);
            }
        }
        if gpus.iter().any(|g| g.vendor.as_deref().is_some_and(|v| v.contains("NVIDIA"))) {
            merge_nvidia(gpus);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("16 GB"), Some(16 << 30));
        assert_eq!(parse_size("1536 MB"), Some(1536 << 20));
        assert_eq!(parse_size("48K"), Some(48 << 10));
        assert_eq!(parse_size("1.5 GiB"), Some(3 << 29));
        assert_eq!(parse_size("lots"), None);
    }

    #[test]
    fn groups_linux_caches_by_sharing() {
        let mut e = Vec::new();
        for cpu in 0..4 {
            e.push((1, "Data".to_string(), "48K".to_string(), format!("{cpu}")));
            e.push((1, "Instruction".to_string(), "32K".to_string(), format!("{cpu}")));
            e.push((2, "Unified".to_string(), "2048K".to_string(), format!("{}-{}", cpu / 2 * 2, cpu / 2 * 2 + 1)));
            e.push((3, "Unified".to_string(), "12288K".to_string(), "0-3".to_string()));
        }
        let c = group_linux_caches(&e);
        assert_eq!(c.len(), 4);
        assert_eq!(c[0], Cache { level: 1, kind: "Data".into(), size_bytes: 48 << 10, count: Some(4), scope: Some("per logical core".into()) });
        assert_eq!(c[2].count, Some(2));
        assert_eq!(c[2].scope.as_deref(), Some("shared by 2 logical cores"));
        assert_eq!(c[3].count, Some(1));
        assert_eq!(c[3].size_bytes, 12 << 20);
        assert_eq!(cpu_list_len("0-3,8-11"), 8);
    }

    #[test]
    fn parses_nvidia_smi() {
        let g = parse_nvidia_smi("NVIDIA GeForce RTX 4070, 12282, 1034, 7, 45, 560.94\n");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].vram_total_bytes, Some(12282 * 1_048_576));
        assert_eq!(g[0].utilization, Some(7.0));
        assert_eq!(g[0].driver.as_deref(), Some("560.94"));
        assert!(parse_nvidia_smi("").is_empty());
    }

    fn mem(total: u64, avail: u64, swap_used: u64) -> Memory {
        Memory { total_bytes: total, available_bytes: avail, used_bytes: total - avail, swap_total_bytes: 8, swap_used_bytes: swap_used, ..Default::default() }
    }

    #[test]
    fn works_out_pressure_and_health() {
        assert_eq!(pressure(&mem(100, 40, 0), None).0, "Normal");
        assert_eq!(pressure(&mem(100, 12, 0), None).0, "Elevated");
        assert_eq!(pressure(&mem(100, 3, 8), None).0, "High");
        assert_eq!(pressure(&mem(100, 40, 0), Some((3, "os".into()))).0, "High");

        let mut m = mem(100, 40, 0);
        m.pressure = "Normal".into();
        assess_memory(&mut m);
        assert_eq!(m.health, "Good");
        m.ecc = Some(Ecc { corrected: 3, uncorrected: 0 });
        assess_memory(&mut m);
        assert_eq!(m.health, "Watch");
        m.ecc = Some(Ecc { corrected: 3, uncorrected: 1 });
        assess_memory(&mut m);
        assert_eq!(m.health, "Problem");
        assert_eq!(m.concerns.len(), 2);
        let mut m = mem(100, 40, 0);
        m.modules = vec![MemModule { slot: Some("DIMM0/BANK 0".into()), status: Some("ok".into()), ..Default::default() }];
        assess_memory(&mut m);
        assert_eq!(m.health, "Good");
    }

    #[test]
    fn reads_this_machine_without_panicking() {
        let h = read();
        assert!(h.cpu.logical_cores > 0);
        assert!(h.memory.total_bytes > 0);
        assert!(!h.caches.is_empty() || h.caches_note.is_some());
        assert!(!h.gpus.is_empty() || h.gpus_note.is_some());
        if std::env::var_os("SHOW_HARDWARE").is_some() {
            eprintln!("{}", serde_json::to_string_pretty(&serde_json::json!({
                "cpu": h.cpu.brand, "cores": (h.cpu.physical_cores, h.cpu.logical_cores, h.cpu.performance_cores, h.cpu.efficiency_cores),
                "caches": h.caches, "memory": (h.memory.total_bytes, h.memory.pressure, h.memory.health, h.memory.modules),
                "gpus": h.gpus, "disks": h.disks.iter().map(|d| (d.name.clone(), d.kind.clone(), d.verdict.clone())).collect::<Vec<_>>(),
            })).unwrap());
        }
    }
}
