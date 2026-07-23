use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Listener, Manager,
};

use crate::commands::HudState;

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let menu = build_menu(app, false)?;

    let tray = TrayIconBuilder::new()
        .icon(
            app.default_window_icon()
                .cloned()
                .expect("app icon required for system tray"),
        )
        .tooltip("AI Agent HUD")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "refresh" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let state = app.state::<HudState>();
                    state.supervisor.refresh_all().await;
                });
            }
            "settings" => {
                show_main_window(app);
                let _ = app.emit("open-settings", ());
            }
            "unlock_controls" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = crate::window::set_controls_locked(&window, false);
                }
                let _ = app.emit("controls-lock-state", false);
                let _ = app.emit("controls-unlocked", ());
                show_main_window(app);
            }
            "exit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button,
                button_state,
                ..
            } = event
            {
                if button == MouseButton::Left && button_state == MouseButtonState::Up {
                    show_main_window(tray.app_handle());
                }
            }
        })
        .build(app)?;

    let app_handle = app.clone();
    app.listen("controls-lock-state", move |event| {
        let locked = serde_json::from_str::<bool>(event.payload()).unwrap_or(false);
        if let Ok(menu) = build_menu(&app_handle, locked) {
            let _ = tray.set_menu(Some(menu));
        }
    });

    Ok(())
}

fn build_menu(app: &AppHandle, locked: bool) -> tauri::Result<Menu<tauri::Wry>> {
    let show_item = MenuItem::with_id(app, "show", "Show", true, None::<&str>)?;
    let refresh_item = MenuItem::with_id(app, "refresh", "Refresh", true, None::<&str>)?;
    let settings_item = MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?;
    let unlock_item = MenuItem::with_id(
        app,
        "unlock_controls",
        "Unlock controls",
        true,
        None::<&str>,
    )?;
    let separator = PredefinedMenuItem::separator(app)?;
    let exit_item = MenuItem::with_id(app, "exit", "Exit", true, None::<&str>)?;

    if locked {
        Menu::with_items(app, &[&unlock_item, &exit_item])
    } else {
        Menu::with_items(
            app,
            &[
                &show_item,
                &refresh_item,
                &settings_item,
                &separator,
                &exit_item,
            ],
        )
    }
}

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.set_focus();
    }
}
