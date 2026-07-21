use std::sync::Arc;

pub mod commands;
pub mod config;
pub mod domain;
pub mod logging;
pub mod provider;
pub mod supervisor;
pub mod tray;
pub mod window;

use commands::HudState;
use config::ConfigStore;
use provider::claude::ClaudeIntegrationPaths;
use supervisor::Supervisor;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let app_data_dir = app
                .path()
                .app_data_dir()
                .expect("app data dir unavailable");
            logging::setup_logging(&app_data_dir.join("logs"));
            let config_store = Arc::new(ConfigStore::new(&app_data_dir));
            let supervisor = Arc::new(
                Supervisor::new(vec![], 20).expect("supervisor initialization failed"),
            );
            let claude_paths = ClaudeIntegrationPaths::production().ok();

            app.manage(HudState {
                supervisor,
                config_store,
                claude_paths,
            });

            tray::setup_tray(app.handle())?;

            if let Some(win) = app.get_webview_window("main") {
                window::setup_close_to_hide(&win);
                // Window is shown from frontend after first paint (main.tsx)
                // to prevent WebView2 black-flash on Windows.
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap_state,
            commands::manual_refresh,
            commands::update_settings,
            commands::install_claude_collector,
            commands::restore_claude_collector,
            commands::show_settings,
            commands::exit_app,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Tauri application");
}
