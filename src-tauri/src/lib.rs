mod alerts;
mod apps;
mod caches;
mod cleanup;
mod disk;
mod duplicates;
mod format;
mod hardware;
mod health;
mod index;
mod leftovers;
mod privacy;
mod processes;
mod safety;
mod search;
mod smart;
mod startup;
mod stats;
mod tray;
mod uninstall;
mod watch;

use processes::ProcState;
use tauri::{AppHandle, Emitter, Manager, State};

/// Runs blocking work off the main thread and flattens errors to strings
/// for the frontend.
async fn blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_drives() -> Result<Vec<disk::DriveInfo>, String> {
    blocking(|| Ok(disk::list_drives())).await
}

#[tauri::command]
async fn scan_dir(path: String, fresh: Option<bool>) -> Result<disk::ScanResult, String> {
    blocking(move || index::scan(&path, fresh.unwrap_or(false))).await
}

/// Brings the saved index containing `path` up to date (FSEvents history on
/// macOS, folder times elsewhere, a full rescan weekly) and returns `path`.
#[tauri::command]
async fn refresh_index(path: String) -> Result<index::Refreshed, String> {
    blocking(move || index::refresh_index(&path)).await
}

#[tauri::command]
fn scan_progress() -> u64 {
    disk::scan_progress()
}

/// Opens System Settings at Privacy & Security › Full Disk Access (macOS),
/// where the user can let the app read protected folders.
#[tauri::command]
fn open_full_disk_access() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Whether the app has Full Disk Access (always true off macOS), and why a
/// grant might not apply. Checked without prompting; `recheck` after the
/// user has been to System Settings.
#[tauri::command]
async fn full_disk_access(recheck: Option<bool>) -> Result<privacy::Access, String> {
    blocking(move || Ok(privacy::access(recheck.unwrap_or(false)))).await
}

#[tauri::command]
async fn largest_files(
    path: String,
    category: Option<String>,
    age: Option<usize>,
    limit: Option<usize>,
    search: Option<search::Filter>,
) -> Result<Vec<disk::FileItem>, String> {
    let m = search::matcher(search.as_ref())?;
    blocking(move || {
        Ok(disk::largest_files(&path, category.as_deref(), age, limit.unwrap_or(100), m.as_ref()))
    })
    .await
}

/// Why a search pattern is invalid, or null when it's fine.
#[tauri::command]
fn check_search(filter: search::Filter) -> Option<String> {
    search::check(&filter)
}

#[tauri::command]
fn list_processes(state: State<'_, ProcState>) -> processes::ProcSnapshot {
    processes::snapshot(&state)
}

/// Asks the given processes to quit. System processes are refused.
#[tauri::command]
fn quit_processes(state: State<'_, ProcState>, pids: Vec<u32>) -> Result<u32, String> {
    processes::quit(&state, &pids).map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_caches() -> Result<Vec<caches::CacheInfo>, String> {
    blocking(|| Ok(caches::list())).await
}

#[tauri::command]
async fn list_apps() -> Result<Vec<apps::AppInfo>, String> {
    blocking(|| Ok(apps::list())).await
}

/// Support files an app leaves in the user's Library (macOS).
#[tauri::command]
async fn app_leftovers(location: String) -> Result<Vec<uninstall::Leftover>, String> {
    blocking(move || Ok(uninstall::leftovers(&location))).await
}

/// Removes an app: to the Trash on macOS, via its own uninstaller on
/// Windows, or returns the package-manager command on Linux. `target` is
/// the app's location (macOS, Linux) or display name (Windows).
#[tauri::command]
async fn remove_app(target: String, leftovers: Vec<String>) -> Result<uninstall::Outcome, String> {
    blocking(move || {
        let r = uninstall::remove(&target, &leftovers)?;
        stats::record("app", r.freed, r.moved.len() as u64);
        Ok(r)
    })
    .await
}

#[tauri::command]
async fn cleanup_preview(targets: Vec<cleanup::Target>) -> Result<cleanup::Preview, String> {
    blocking(move || cleanup::preview(targets).map_err(anyhow::Error::msg)).await
}

/// Moves items to the Recycle Bin / Trash. Each path is re-validated.
#[tauri::command]
async fn cleanup_execute(paths: Vec<String>) -> Result<cleanup::CleanResult, String> {
    blocking(move || {
        let r = cleanup::execute(paths);
        stats::record("cleanup", r.freed, r.moved as u64);
        Ok(r)
    })
    .await
}

/// Files with identical content under `path` (at least `min_size` bytes),
/// found from the Disk index.
#[tauri::command]
async fn find_duplicates(path: String, min_size: Option<u64>) -> Result<duplicates::Report, String> {
    blocking(move || duplicates::find(&path, min_size.unwrap_or(0))).await
}

/// Bytes hashed so far by the duplicate search in progress.
#[tauri::command]
fn duplicates_progress() -> duplicates::Progress {
    duplicates::progress()
}

/// Moves extra copies to the Recycle Bin / Trash, each only after checking
/// that the copy kept for it is still identical.
#[tauri::command]
async fn trash_duplicates(sets: Vec<duplicates::Removal>) -> Result<cleanup::CleanResult, String> {
    blocking(move || {
        let r = duplicates::trash_copies(sets);
        stats::record("cleanup", r.freed, r.moved as u64);
        Ok(r)
    })
    .await
}

/// Temperatures, fans, GPU, battery, adapter and storage health.
#[tauri::command]
async fn get_health() -> Result<health::Health, String> {
    blocking(|| Ok(health::read(&health::STATE))).await
}

/// Processor cores and caches, memory, graphics and drive health.
#[tauri::command]
async fn get_hardware() -> Result<hardware::Hardware, String> {
    blocking(|| Ok(hardware::read())).await
}

/// Programs that start at login, with what each uses now. `login_items`
/// (macOS) also reads classic login items via System Events.
#[tauri::command]
async fn list_startup(app: tauri::AppHandle, login_items: Option<bool>) -> Result<startup::Startup, String> {
    let li = login_items.unwrap_or(false);
    blocking(move || Ok(startup::list(&app.state::<ProcState>(), li))).await
}

/// Turns a startup item on or off from the next login. Nothing is stopped
/// or deleted.
#[tauri::command]
async fn set_startup_enabled(id: String, enabled: bool, login_items: Option<bool>) -> Result<(), String> {
    blocking(move || startup::set_enabled(&id, enabled, login_items.unwrap_or(false))).await
}

#[tauri::command]
fn open_startup_settings() -> Result<(), String> {
    startup::open_settings().map_err(|e| e.to_string())
}

/// Space freed this session and all time, with recent cleanups.
#[tauri::command]
fn cleaning_stats() -> stats::Summary {
    stats::summary()
}

#[tauri::command]
fn check_path(path: String) -> Option<String> {
    match safety::check(std::path::Path::new(&path)) {
        safety::Verdict::Allowed => None,
        safety::Verdict::Protected(r) => Some(r),
    }
}

#[tauri::command]
async fn find_leftovers() -> Result<Vec<leftovers::Leftover>, String> {
    blocking(|| Ok(leftovers::find())).await
}

/// Opens the OS's own cleanup tool (Disk Cleanup on Windows). It does not
/// delete anything by itself; the user chooses in that tool.
#[tauri::command]
fn open_system_cleanup() -> Result<(), String> {
    leftovers::open_system_tool().map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_format_volumes() -> Result<Vec<format::Volume>, String> {
    blocking(|| Ok(format::list())).await
}

/// Erases a volume. The backend re-checks eligibility and the typed
/// confirmation; the OS elevation prompt is always shown.
#[tauri::command]
async fn format_volume(
    mount_point: String,
    file_system: String,
    label: String,
    confirm: String,
) -> Result<(), String> {
    blocking(move || format::format(&mount_point, &file_system, &label, &confirm)).await
}

/// Whether this copy can update itself in place, and why not if it can't.
#[derive(serde::Serialize)]
struct UpdateSupport {
    version: String,
    enabled: bool,
    reason: Option<String>,
}

/// Updates need a release build whose config carries the updater public key.
/// CI fills the key in for releases only, so development runs and builds made
/// without it say so instead of offering an update they can't verify.
#[tauri::command]
fn update_support(app: tauri::AppHandle) -> UpdateSupport {
    let version = app.package_info().version.to_string();
    let has_key = app
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|u| u.get("pubkey"))
        .and_then(|k| k.as_str())
        .is_some_and(|k| !k.trim().is_empty());
    let reason = if cfg!(debug_assertions) {
        Some("Development build: updates are only offered to installed releases.")
    } else if !has_key {
        Some("This build wasn't signed for updates. Install the latest release once and it will keep itself up to date.")
    } else {
        None
    };
    UpdateSupport { version, enabled: reason.is_none(), reason: reason.map(str::to_string) }
}

#[derive(serde::Serialize)]
struct AlertsView {
    settings: alerts::Settings,
    recent: Vec<alerts::Alert>,
    /// Whether the tray icon exists (closing the window then keeps the app
    /// running there).
    tray: bool,
}

/// Background alert settings and the alerts raised this session.
#[tauri::command]
fn get_alerts() -> AlertsView {
    AlertsView { settings: alerts::settings(), recent: alerts::recent(), tray: tray::ready() }
}

#[tauri::command]
fn set_alert_settings(app: AppHandle, settings: alerts::Settings) {
    alerts::set_settings(settings);
    tray::sync_pause(&app);
}

/// Sends a sample notification, to check they reach the desktop.
#[tauri::command]
fn test_alert(app: AppHandle) {
    let a = alerts::test_alert();
    notify(&app, &a);
}

/// Shows a desktop notification and tells the window.
fn notify(app: &AppHandle, a: &alerts::Alert) {
    use tauri_plugin_notification::NotificationExt;
    let _ = app.notification().builder().title(&a.title).body(&a.body).show();
    let _ = app.emit("alert", a);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_notification::init())
        .manage(ProcState::new())
        .setup(|app| {
            let store = app.path().app_local_data_dir().ok().map(|d| d.join("index"));
            if let Some(dir) = &store {
                index::set_store_dir(dir.clone());
            }
            if let Ok(dir) = app.path().app_local_data_dir() {
                stats::set_file(dir.join("cleaning-stats.json"));
                health::STATE.set_history_file(dir.join("battery-history.json"));
                alerts::set_file(dir.join("alerts.json"));
                startup::set_store(dir.join("startup-removed-login-items.json"));
            }
            if let Err(e) = tray::create(app.handle()) {
                eprintln!("No tray icon ({e}); closing the window will quit the app.");
            }
            let alert_handle = app.handle().clone();
            alerts::start(move |a| notify(&alert_handle, a));
            let handle = app.handle().clone();
            watch::start(move |root| {
                let _ = handle.emit("index-changed", root.to_string());
            }, store);
            Ok(())
        })
        // With a tray icon, closing the window hides it so alerts keep
        // running; Quit is in the tray menu.
        .on_window_event(|w, e| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                if tray::ready() && alerts::settings().run_in_background {
                    api.prevent_close();
                    let _ = w.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            update_support,
            list_drives,
            scan_dir,
            scan_progress,
            refresh_index,
            open_full_disk_access,
            full_disk_access,
            largest_files,
            check_search,
            list_processes,
            quit_processes,
            list_caches,
            list_apps,
            app_leftovers,
            remove_app,
            cleanup_preview,
            cleanup_execute,
            find_duplicates,
            duplicates_progress,
            trash_duplicates,
            cleaning_stats,
            get_health,
            get_hardware,
            list_startup,
            set_startup_enabled,
            open_startup_settings,
            check_path,
            find_leftovers,
            open_system_cleanup,
            list_format_volumes,
            format_volume,
            get_alerts,
            set_alert_settings,
            test_alert
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, _e| {
            // macOS: clicking the Dock icon brings a hidden window back.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _e {
                tray::show_main(_app, None);
            }
        });
}
