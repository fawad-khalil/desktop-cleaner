import { invoke } from "@tauri-apps/api/core";
import type { SearchFilter } from "./search";

export interface DriveInfo {
  name: string;
  mount_point: string;
  file_system: string;
  kind: string;
  total: number;
  available: number;
  removable: boolean;
}

export interface Entry {
  name: string;
  path: string;
  size: number;
  is_dir: boolean;
  files: number;
  /** Largest items one level down (only on a scan's direct children). */
  children?: Entry[];
}

export interface TypeBucket {
  category: string;
  size: number;
  files: number;
}

export interface ScanResult {
  path: string;
  total: number;
  files: number;
  entries: Entry[];
  types: TypeBucket[];
  ages: TypeBucket[];
  skipped: number;
  /** Folder the saved index was scanned from (e.g. the drive). */
  root: string;
  /** When the index was last brought up to date / fully rescanned (epoch seconds). */
  updated_at: number;
  full_scan_at: number;
}

export interface Refreshed {
  result: ScanResult;
  /** events: replayed change history; mtime: compared folder times; full: rescanned everything. */
  method: "events" | "mtime" | "full";
}

export interface FileItem {
  path: string;
  size: number;
  last_used: number | null;
}

export interface ProcInfo {
  pid: number;
  parent: number | null;
  name: string;
  exe: string | null;
  memory: number;
  cpu: number;
  disk_read: number;
  disk_written: number;
  run_time: number;
  connections: number;
  listening: number;
  /** Friendly name of the app this process belongs to. */
  app: string;
  kind: "app" | "background" | "system";
  /** Runs as the current user. */
  mine: boolean;
  /** Bytes since the process started and current bytes/s; null where the OS doesn't report them. */
  net_rx: number | null;
  net_tx: number | null;
  net_rx_rate: number | null;
  net_tx_rate: number | null;
  /** Average power over the last refresh in watts (macOS, own processes). */
  power_w: number | null;
}

export interface ProcSnapshot {
  processes: ProcInfo[];
  total_memory: number;
  used_memory: number;
  cpu: number;
  cpu_count: number;
  net_rx_rate: number;
  net_tx_rate: number;
  net_available: boolean;
  /** Per-process traffic numbers are available (macOS). */
  net_per_process: boolean;
}

export interface CacheInfo {
  name: string;
  group: string;
  path: string;
  size: number;
  files: number;
  /** Protected by macOS and not read without Full Disk Access (size 0). */
  needs_access: boolean;
}

export interface AppInfo {
  name: string;
  version: string | null;
  publisher: string | null;
  location: string | null;
  size: number | null;
  installed: string | null;
  last_used: number | null;
  /** Why it can't be removed from here; null when it can. */
  blocked: string | null;
}

export interface AppLeftover {
  path: string;
  size: number;
}

export interface RemoveOutcome {
  moved: string[];
  freed: number;
  failed: [string, string][];
  launched: boolean;
  command: string | null;
}

/** Whether this copy can update itself, and why not if it can't. */
export interface UpdateSupport {
  version: string;
  enabled: boolean;
  reason: string | null;
}

export const api = {
  updateSupport: () => invoke<UpdateSupport>("update_support"),
  listDrives: () => invoke<DriveInfo[]>("list_drives"),
  /** Folders inside the last scan are answered from memory unless `fresh`. */
  scanDir: (path: string, fresh = false) => invoke<ScanResult>("scan_dir", { path, fresh }),
  /** Brings the saved index containing `path` up to date and returns `path`. */
  refreshIndex: (path: string) => invoke<Refreshed>("refresh_index", { path }),
  /** Files counted so far by the scan in progress. */
  scanProgress: () => invoke<number>("scan_progress"),
  openFullDiskAccess: () => invoke<void>("open_full_disk_access"),
  largestFiles: (path: string, category: string | null, age: number | null, limit = 100, search: SearchFilter | null = null) =>
    invoke<FileItem[]>("largest_files", { path, category, age, limit, search }),
  /** Why a search pattern is invalid for the backend (Rust regex syntax), or null. */
  checkSearch: (filter: SearchFilter) => invoke<string | null>("check_search", { filter }),
  listProcesses: () => invoke<ProcSnapshot>("list_processes"),
  /** Asks processes to quit normally; the backend refuses system ones. */
  quitProcesses: (pids: number[]) => invoke<number>("quit_processes", { pids }),
  listCaches: () => invoke<CacheInfo[]>("list_caches"),
  listApps: () => invoke<AppInfo[]>("list_apps"),
  appLeftovers: (location: string) => invoke<AppLeftover[]>("app_leftovers", { location }),
  /** `target`: location on macOS/Linux, display name on Windows. Never deletes permanently. */
  removeApp: (target: string, leftovers: string[]) => invoke<RemoveOutcome>("remove_app", { target, leftovers }),
};

export type Target =
  /** With `min_age_days`, only items nothing inside has been used for that long. */
  | { kind: "contents"; path: string; min_age_days?: number; search?: SearchFilter | null }
  | { kind: "old_files"; path: string; min_age_days: number; min_size: number; search?: SearchFilter | null };

export interface Candidate {
  path: string;
  size: number;
  is_dir: boolean;
  last_used: number | null;
  source: string;
}

export interface Refusal {
  path: string;
  reason: string;
}

export interface Preview {
  items: Candidate[];
  total: number;
  protected: Refusal[];
  protected_count: number;
  truncated: boolean;
}

export interface CleanResult {
  moved: number;
  freed: number;
  failed: Refusal[];
}

export const cleanupApi = {
  preview: (targets: Target[]) => invoke<Preview>("cleanup_preview", { targets }),
  /** Moves items to the Recycle Bin / Trash. Never permanent. */
  execute: (paths: string[]) => invoke<CleanResult>("cleanup_execute", { paths }),
  checkPath: (path: string) => invoke<string | null>("check_path", { path }),
};

export interface Leftover {
  title: string;
  description: string;
  paths: string[];
  size: number;
  action: "trash" | "system_tool" | "command" | "manual";
  command: string | null;
}

export const leftoverApi = {
  find: () => invoke<Leftover[]>("find_leftovers"),
  openSystemCleanup: () => invoke<void>("open_system_cleanup"),
};

export interface Volume {
  mount_point: string;
  device: string;
  label: string;
  file_system: string;
  total: number;
  removable: boolean;
  /** Why it can't be formatted; null when it can. */
  blocked: string | null;
  confirm_text: string;
  file_systems: string[];
}

export const formatApi = {
  list: () => invoke<Volume[]>("list_format_volumes"),
  /** Permanently erases the volume. The backend re-checks everything. */
  format: (mountPoint: string, fileSystem: string, label: string, confirm: string) =>
    invoke<void>("format_volume", { mountPoint, fileSystem, label, confirm }),
};

export interface Sensor { label: string; celsius: number }
export interface DiskHealth {
  name: string; kind: string | null; interface: string | null; capacity_bytes: number | null; internal: boolean | null;
  smart_status: string | null; temp_c: number | null; wear_pct: number | null;
  available_spare_pct: number | null; spare_threshold_pct: number | null;
  data_written_bytes: number | null; data_read_bytes: number | null; power_on_hours: number | null; power_cycles: number | null;
  unsafe_shutdowns: number | null; media_errors: number | null;
  reallocated_sectors: number | null; pending_sectors: number | null; uncorrectable_sectors: number | null;
  /** "Good", "Watch" or "Replace soon"; null when there's nothing to judge by. */
  verdict: string | null; concerns: string[]; note: string | null;
}
export interface Health {
  temps: { cpu: Sensor[]; gpu: Sensor[]; storage: Sensor[]; battery: Sensor[]; ram: Sensor[]; other: Sensor[]; note: string | null };
  fans: { fans: { index: number; rpm: number; min_rpm: number | null; max_rpm: number | null }[]; note: string | null };
  gpu: { name: string | null; utilization: number | null; note: string | null };
  battery: {
    percent: number | null; charging: boolean; plugged_in: boolean; fully_charged: boolean;
    cycles: number | null; design_cycles: number | null; design_mah: number | null; max_mah: number | null;
    health_pct: number | null; condition: string | null; temp_c: number | null; voltage_v: number | null;
    current_a: number | null; power_w: number | null; minutes_to_empty: number | null; minutes_to_full: number | null;
  } | null;
  battery_note: string | null;
  power: {
    adapter_connected: boolean; adapter_name: string | null; adapter_watts: number | null;
    adapter_voltage_v: number | null; adapter_current_a: number | null; system_power_w: number | null; note: string | null;
  };
  storage: DiskHealth[];
  storage_note: string | null;
  ram_temp_note: string | null;
  history: { day: number; health_pct: number; max_mah: number; design_mah: number; cycles: number }[];
  projection: { date_80: number | null; cycles_80: number | null; basis: string } | null;
  drain: { at: number; percent: number; power_w: number }[];
}

export const healthApi = {
  get: () => invoke<Health>("get_health"),
};

export interface CacheInfo { level: number; kind: string; size_bytes: number; count: number | null; scope: string | null }
export interface MemModule {
  slot: string | null; size_bytes: number | null; kind: string | null; speed_mts: number | null;
  manufacturer: string | null; part: string | null; status: string | null;
}
export interface GpuInfo {
  name: string; vendor: string | null; cores: number | null; vram_total_bytes: number | null; vram_used_bytes: number | null;
  unified_memory: boolean; utilization: number | null; temp_c: number | null; driver: string | null; note: string | null;
}
export interface Hardware {
  cpu: {
    brand: string; vendor: string; arch: string; physical_cores: number | null; logical_cores: number;
    performance_cores: number | null; efficiency_cores: number | null; frequency_mhz: number | null;
    usage: number; per_core: number[]; note: string | null;
  };
  caches: CacheInfo[];
  caches_note: string | null;
  memory: {
    total_bytes: number; used_bytes: number; available_bytes: number; swap_total_bytes: number; swap_used_bytes: number;
    compressed_bytes: number | null; pressure: "Normal" | "Elevated" | "High"; pressure_basis: string;
    modules: MemModule[]; modules_note: string | null; ecc: { corrected: number; uncorrected: number } | null;
    health: "Good" | "Watch" | "Problem"; concerns: string[]; test_hint: string;
  };
  gpus: GpuInfo[];
  gpus_note: string | null;
  disks: DiskHealth[];
  disks_note: string | null;
}

export const hardwareApi = {
  get: () => invoke<Hardware>("get_hardware"),
};

export interface AlertSettings {
  enabled: boolean;
  run_in_background: boolean;
  low_disk: boolean;
  low_disk_pct: number;
  low_disk_gb: number;
  drive_health: boolean;
  battery: boolean;
  runaway: boolean;
  runaway_cpu_pct: number;
  runaway_minutes: number;
}
export interface Alert { at: number; kind: string; title: string; body: string }
export interface AlertsView { settings: AlertSettings; recent: Alert[]; tray: boolean }

export const alertsApi = {
  get: () => invoke<AlertsView>("get_alerts"),
  save: (settings: AlertSettings) => invoke<void>("set_alert_settings", { settings }),
  test: () => invoke<void>("test_alert"),
};

export interface StartupItem {
  /** Opaque handle for setEnabled. */
  id: string;
  name: string;
  /** "Launch agent", "Run key", "Autostart entry", "User service"… */
  kind: string;
  /** "At login", "Keeps running", "Every 1 h"…, when known. */
  when: string | null;
  /** Installed for this user only, or for everyone. */
  scope: "user" | "system";
  enabled: boolean;
  command: string | null;
  /** File path or registry key it's registered in. */
  location: string;
  /** Running now; null when we can't tell which process it is. */
  running: boolean | null;
  /** Memory (bytes) and processor (% of total) of its processes now, when running. */
  memory: number | null;
  cpu: number | null;
  impact: "high" | "medium" | "low" | null;
  /** Why it can't be turned on or off here; null when it can. */
  locked: string | null;
}

export interface Startup {
  items: StartupItem[];
  /** Sources that couldn't be read, and why. */
  notes: string[];
  /** The OS has its own startup settings page (macOS, Windows). */
  settings_page: boolean;
}

export const startupApi = {
  /** `loginItems` (macOS): also read classic login items, which asks for Automation permission once. */
  list: (loginItems = false) => invoke<Startup>("list_startup", { loginItems }),
  /** Takes effect from the next login. Nothing is stopped or deleted. */
  setEnabled: (id: string, enabled: boolean, loginItems = false) =>
    invoke<void>("set_startup_enabled", { id, enabled, loginItems }),
  openSettings: () => invoke<void>("open_startup_settings"),
};

export interface DupFile {
  path: string;
  /** Last modified (epoch seconds). */
  modified: number | null;
}

export interface DupGroup {
  /** Size of each copy. */
  size: number;
  /** Oldest first. */
  files: DupFile[];
  /** Space freed by keeping one copy. */
  wasted: number;
}

export interface DupReport {
  path: string;
  min_size: number;
  groups: DupGroup[];
  wasted: number;
  /** Groups found beyond those returned. */
  more_groups: number;
  candidates: number;
  unreadable: number;
  indexed_at: number;
}

export interface DupRemoval {
  keep: string;
  remove: string[];
}

export const duplicatesApi = {
  /** Uses (and refreshes) the Disk index for `path`, scanning it first if there's none. */
  find: (path: string, minSize: number) => invoke<DupReport>("find_duplicates", { path, minSize }),
  progress: () => invoke<{ done: number; total: number }>("duplicates_progress"),
  /** Moves copies to the Recycle Bin / Trash, each only if its kept copy is still identical. */
  trash: (sets: DupRemoval[]) => invoke<CleanResult>("trash_duplicates", { sets }),
};
