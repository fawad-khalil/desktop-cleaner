//! The tray (menu bar on macOS) icon: open the app at a screen, pause
//! alerts, quit. While it exists, closing the window keeps the app running
//! there so background alerts keep working.

use crate::alerts;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Wry};

/// Whether the tray icon was created. Some Linux desktops have no tray;
/// there, closing the window quits as before rather than hiding the app
/// where nobody can reach it.
static READY: AtomicBool = AtomicBool::new(false);

pub fn ready() -> bool {
    READY.load(Ordering::Relaxed)
}

/// The "Pause alerts" item, kept in step with the setting.
pub struct PauseItem(pub CheckMenuItem<Wry>);

/// Shows and focuses the main window, optionally on a given screen.
pub fn show_main(app: &AppHandle, tab: Option<&str>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
    if let Some(t) = tab {
        let _ = app.emit("navigate", t);
    }
}

pub fn sync_pause(app: &AppHandle) {
    if let Some(p) = app.try_state::<PauseItem>() {
        let _ = p.0.set_checked(!alerts::settings().enabled);
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open DesktopCleaner", true, None::<&str>)?;
    let disk = MenuItem::with_id(app, "disk", "Disk", true, None::<&str>)?;
    let processes = MenuItem::with_id(app, "processes", "Processes", true, None::<&str>)?;
    let health = MenuItem::with_id(app, "health", "Health", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "alerts", "Alerts…", true, None::<&str>)?;
    let pause = CheckMenuItem::with_id(app, "pause", "Pause alerts", true, !alerts::settings().enabled, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit DesktopCleaner", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &PredefinedMenuItem::separator(app)?,
            &disk,
            &processes,
            &health,
            &settings,
            &PredefinedMenuItem::separator(app)?,
            &pause,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    app.manage(PauseItem(pause));

    let mut b = TrayIconBuilder::with_id("main")
        .tooltip("DesktopCleaner")
        .menu(&menu)
        // Left click opens the window; the menu is on right click (on
        // macOS and Linux the menu opens on any click, as is usual there).
        .show_menu_on_left_click(cfg!(not(target_os = "windows")))
        .on_menu_event(|app, e| match e.id().as_ref() {
            "open" => show_main(app, None),
            "quit" => app.exit(0),
            "pause" => {
                let mut s = alerts::settings();
                s.enabled = !s.enabled;
                alerts::set_settings(s);
                sync_pause(app);
                let _ = app.emit("alerts-changed", ());
            }
            tab @ ("disk" | "processes" | "health" | "alerts") => show_main(app, Some(tab)),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                if cfg!(target_os = "windows") {
                    show_main(tray.app_handle(), None);
                }
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.build(app)?;
    READY.store(true, Ordering::Relaxed);
    Ok(())
}
