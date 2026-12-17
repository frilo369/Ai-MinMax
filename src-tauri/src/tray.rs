use crate::db;
use crate::state::{AppState, LockExt, SchedulerSignal};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

const TRAY_ID: &str = "ai-minmax-tray";

pub fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let open_item = MenuItem::with_id(app, "open", "Open AI MinMax", true, None::<&str>)?;
    let sync_item = MenuItem::with_id(app, "sync", "Sync All Now", true, None::<&str>)?;
    let mute_item = MenuItem::with_id(app, "toggle-mute", "Toggle Mute Sounds", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit AI MinMax", true, None::<&str>)?;

    let menu = Menu::with_items(app, &[&open_item, &sync_item, &mute_item, &sep, &quit_item])?;

    let icon = Image::from_bytes(include_bytes!("../icons/tray.png"))?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("AI MinMax — Live AI Quota Tracker")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => {
                let _ = show_or_recreate_main_window(app);
            }
            "sync" => {
                let state = app.state::<AppState>();
                state.signal(SchedulerSignal::SyncAll);
            }
            "toggle-mute" => {
                let state = app.state::<AppState>();
                if let Ok(conn) = state.db.guard() {
                    if let Ok(mut s) = db::get_settings(&conn) {
                        s.muted = !s.muted;
                        let _ = db::save_settings(&conn, &s);
                    }
                }
                let _ = app.emit("state-updated", ());
                update_tray_tooltip(app);
            }
            "quit" => {
                let state = app.state::<AppState>();
                state.request_exit();
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = show_or_recreate_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

pub fn show_or_recreate_main_window(app: &AppHandle) -> tauri::Result<()> {
    let state = app.state::<AppState>();
    state.set_window_visible(true);

    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        let _ = app.emit("state-updated", ());
        state.signal(SchedulerSignal::SyncIfStale(60));
        state.signal(SchedulerSignal::Reschedule);
        return Ok(());
    }

    let win = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("AI MinMax")
        .inner_size(1060.0, 680.0)
        .min_inner_size(860.0, 540.0)
        .background_color(tauri::window::Color(9, 11, 16, 255))
        .resizable(true)
        .decorations(false)
        .transparent(false)
        .center()
        .visible(true)
        .build()?;

    let _ = win.set_focus();
    state.signal(SchedulerSignal::SyncIfStale(60));
    state.signal(SchedulerSignal::Reschedule);
    Ok(())
}

pub fn hibernate_main_window(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.set_window_visible(false);
    if let Some(win) = app.get_webview_window("main") {
        // Destroy WebView2 window to free ~150 MB RAM while Rust tray + scheduler stays live
        let _ = win.destroy();
    }
    state.signal(SchedulerSignal::Reschedule);
}

pub fn update_tray_tooltip(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let state = app.state::<AppState>();
    if state.fullscreen.paused() {
        let _ = tray.set_tooltip(Some("AI MinMax • Paused during fullscreen"));
        return;
    }
    let Ok(conn) = state.db.guard() else {
        return;
    };
    let Ok(accounts) = db::list_accounts(&conn) else {
        return;
    };
    let settings = db::get_settings(&conn).unwrap_or_default();
    // set_tooltip can wait for the UI thread, which also reads SQLite.
    drop(conn);
    let now = chrono::Utc::now().timestamp();

    let mut next_reset: Option<(i64, String)> = None;
    for rec in &accounts {
        let v = &rec.view;
        for (kind, ts_opt) in [("5H", v.reset_5h_at), ("WK", v.reset_weekly_at)] {
            if let Some(ts) = ts_opt {
                if ts > now && next_reset.as_ref().is_none_or(|(best, _)| ts < *best) {
                    next_reset = Some((
                        ts,
                        format!("{} {} ({})", v.provider.display_name(), v.label, kind),
                    ));
                }
            }
        }
    }

    let mut tip = format!("AI MinMax • {} accounts", accounts.len());
    if let Some((ts, name)) = next_reset {
        let mins = ((ts - now) + 59) / 60;
        let human = if mins >= 1440 {
            format!("{}d {}h", mins / 1440, (mins % 1440) / 60)
        } else if mins >= 60 {
            format!("{}h {}m", mins / 60, mins % 60)
        } else {
            format!("{}m", mins.max(1))
        };
        tip.push_str(&format!("\nNext reset: {name} in {human}"));
    }
    if settings.muted {
        tip.push_str("\nSounds: Muted");
    }
    let _ = tray.set_tooltip(Some(&tip));
}
