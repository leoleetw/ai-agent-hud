#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Statusline collector mode: Claude Code invokes `<exe> collect-statusline`
    // and pipes its statusline JSON on stdin. Handle it before Tauri starts so
    // no window is created.
    if std::env::args().nth(1).as_deref() == Some("collect-statusline") {
        ai_agent_hud_lib::provider::claude::run_statusline_collector();
        return;
    }

    ai_agent_hud_lib::run();
}
