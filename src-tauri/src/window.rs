use tauri::{WebviewWindow, WindowEvent};

/// Uses Tauri's native cursor-ignore support so Windows reliably sends clicks
/// to the app behind the HUD. The HUD is always fixed-size; its dimensions are
/// controlled programmatically from the content-size hook.
pub fn set_controls_locked(window: &WebviewWindow, locked: bool) -> tauri::Result<()> {
    window.set_resizable(false)?;
    window.set_ignore_cursor_events(locked)
}

pub fn setup_close_to_hide(window: &WebviewWindow) {
    let w = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = w.hide();
        }
    });
}
