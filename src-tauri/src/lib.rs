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
use provider::claude::{ClaudeAdapter, ClaudeIntegrationPaths, ClaudeSnapshotStore, ClaudeWatcher};
use provider::codex::CodexAdapter;
use provider::ProviderAdapter;
use supervisor::Supervisor;
use tauri::{Emitter, Manager};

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
            let config = config_store.load().unwrap_or_default();
            let always_on_top = config.always_on_top;
            let interval_secs = u64::from(config.refresh_interval_secs);
            let claude_paths = ClaudeIntegrationPaths::production().ok();

            // Claude reads its snapshot from a file the collector maintains; the
            // watcher pushes updates as that file changes. Codex spawns its
            // app-server and is polled on the refresh interval.
            let claude_store = ClaudeSnapshotStore::new(&app_data_dir).ok();

            // CodexAdapter::new() spawns background tasks, so build the
            // supervisor and file watcher inside the async runtime.
            let (supervisor, claude_watcher) = tauri::async_runtime::block_on(async {
                let mut adapters: Vec<Box<dyn ProviderAdapter>> = Vec::new();
                if let Some(store) = &claude_store {
                    adapters.push(Box::new(ClaudeAdapter::new(store.clone())));
                }
                adapters.push(Box::new(CodexAdapter::new()));

                let supervisor = Arc::new(
                    Supervisor::new(adapters, interval_secs)
                        .expect("supervisor initialization failed"),
                );

                let watcher = claude_store.as_ref().and_then(|store| {
                    ClaudeWatcher::start(store.path(), Arc::clone(&supervisor)).ok()
                });

                (supervisor, watcher)
            });

            app.manage(HudState {
                supervisor: Arc::clone(&supervisor),
                config_store,
                claude_paths,
            });

            // Bridge supervisor snapshot updates to the frontend, kick off the
            // polling scheduler, and keep the Claude watcher alive for the life
            // of the process.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let _claude_watcher = claude_watcher; // held alive by this task
                let mut updates = supervisor.subscribe();
                let _ = supervisor.start().await;
                supervisor.refresh_all().await;
                loop {
                    if updates.changed().await.is_err() {
                        break;
                    }
                    let snapshots = updates.borrow().clone();
                    let _ = handle.emit("provider-snapshots-changed", snapshots);
                }
            });

            tray::setup_tray(app.handle())?;

            if let Some(win) = app.get_webview_window("main") {
                window::setup_close_to_hide(&win);
                let _ = win.set_always_on_top(always_on_top);
                // The window is shown from the frontend after it has been sized
                // to its content (useWindowChrome) to prevent a WebView2
                // black-flash and a giant transparent frame on Windows.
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
            commands::set_controls_locked,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Tauri application");
}
