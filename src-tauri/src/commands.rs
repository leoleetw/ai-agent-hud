use std::{collections::HashMap, sync::Arc};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{
    config::{AppConfig, ConfigError, ConfigStore},
    domain::ProviderSnapshot,
    provider::claude::{
        install_collector, is_collector_installed, restore_collector, ClaudeIntegrationError,
        ClaudeIntegrationPaths, InstallOutcome, RestoreOutcome,
    },
    supervisor::Supervisor,
};

#[derive(Debug, Serialize)]
pub struct ClaudeIntegrationStatus {
    pub installed: bool,
}

#[derive(Debug, Serialize)]
pub struct BootstrapState {
    pub snapshots: HashMap<String, ProviderSnapshot>,
    pub config: AppConfig,
    pub claude_integration: ClaudeIntegrationStatus,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "message")]
pub enum CommandError {
    Config(String),
    Supervisor(String),
    ClaudeIntegration(String),
    Window(String),
}

impl From<ConfigError> for CommandError {
    fn from(err: ConfigError) -> Self {
        Self::Config(err.to_string())
    }
}

impl From<ClaudeIntegrationError> for CommandError {
    fn from(err: ClaudeIntegrationError) -> Self {
        Self::ClaudeIntegration(err.to_string())
    }
}

pub struct HudState {
    pub supervisor: Arc<Supervisor>,
    pub config_store: Arc<ConfigStore>,
    pub claude_paths: Option<ClaudeIntegrationPaths>,
}

fn install_outcome_str(outcome: InstallOutcome) -> &'static str {
    match outcome {
        InstallOutcome::Installed => "installed",
        InstallOutcome::AlreadyInstalled => "already_installed",
        InstallOutcome::Conflict => "conflict",
    }
}

fn restore_outcome_str(outcome: RestoreOutcome) -> &'static str {
    match outcome {
        RestoreOutcome::Restored => "restored",
        RestoreOutcome::NotInstalled => "not_installed",
        RestoreOutcome::UserModified => "user_modified",
    }
}

#[tauri::command]
pub async fn get_bootstrap_state(
    state: State<'_, HudState>,
) -> Result<BootstrapState, CommandError> {
    // The frontend can request bootstrap before the background scheduler's
    // first refresh has completed. Perform one synchronous refresh here so
    // Codex is not missing on the initial render (saving Settings used to
    // appear to fix this only because it caused a later refresh/event).
    state.supervisor.refresh_all().await;
    let snapshots = state.supervisor.snapshots().await;
    let config = state.config_store.load()?;
    let installed = state
        .claude_paths
        .as_ref()
        .map(is_collector_installed)
        .unwrap_or(false);

    Ok(BootstrapState {
        snapshots,
        config,
        claude_integration: ClaudeIntegrationStatus { installed },
    })
}

#[tauri::command]
pub async fn manual_refresh(state: State<'_, HudState>) -> Result<(), CommandError> {
    state.supervisor.refresh_all().await;
    Ok(())
}

#[tauri::command]
pub async fn update_settings(
    app: AppHandle,
    state: State<'_, HudState>,
    config: AppConfig,
) -> Result<(), CommandError> {
    state.config_store.save(&config)?;
    let _ = state
        .supervisor
        .update_interval(u64::from(config.refresh_interval_secs))
        .await;
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.set_always_on_top(config.always_on_top);
    }
    let _ = app.emit("config-changed", &config);
    Ok(())
}

#[tauri::command]
pub fn install_claude_collector(state: State<'_, HudState>) -> Result<String, CommandError> {
    let paths = state
        .claude_paths
        .as_ref()
        .ok_or_else(|| CommandError::ClaudeIntegration("paths unavailable".to_owned()))?;
    let exe_path = std::env::current_exe()
        .map_err(|error| CommandError::ClaudeIntegration(error.to_string()))?;
    let outcome = install_collector(paths, &exe_path)?;
    Ok(install_outcome_str(outcome).to_owned())
}

#[tauri::command]
pub fn restore_claude_collector(state: State<'_, HudState>) -> Result<String, CommandError> {
    let paths = state
        .claude_paths
        .as_ref()
        .ok_or_else(|| CommandError::ClaudeIntegration("paths unavailable".to_owned()))?;
    let outcome = restore_collector(paths)?;
    Ok(restore_outcome_str(outcome).to_owned())
}

#[tauri::command]
pub async fn show_settings(app: AppHandle) -> Result<(), CommandError> {
    if let Some(win) = app.get_webview_window("main") {
        win.show()
            .map_err(|e| CommandError::Window(e.to_string()))?;
        win.set_focus()
            .map_err(|e| CommandError::Window(e.to_string()))?;
    }
    let _ = app.emit("open-settings", ());
    Ok(())
}

#[tauri::command]
pub fn exit_app(app: AppHandle) -> Result<(), CommandError> {
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub fn set_controls_locked(app: AppHandle, locked: bool) -> Result<(), CommandError> {
    if let Some(window) = app.get_webview_window("main") {
        crate::window::set_controls_locked(&window, locked)
            .map_err(|error| CommandError::Window(error.to_string()))?;
    }
    let _ = app.emit("controls-lock-state", locked);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn bootstrap_state_serializes_with_snake_case_keys() {
        let state = BootstrapState {
            snapshots: HashMap::new(),
            config: AppConfig::default(),
            claude_integration: ClaudeIntegrationStatus { installed: false },
        };
        let json = serde_json::to_value(&state).unwrap();
        assert!(json.get("snapshots").is_some(), "missing snapshots key");
        assert!(json.get("config").is_some(), "missing config key");
        assert!(
            json.get("claude_integration").is_some(),
            "missing claude_integration key"
        );
        assert_eq!(json["claude_integration"]["installed"], false);
    }

    #[test]
    fn command_error_serializes_with_kind_and_message() {
        let err = CommandError::Config("bad config".to_owned());
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["kind"], "config");
        assert_eq!(json["message"], "bad config");

        let err = CommandError::ClaudeIntegration("locked".to_owned());
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["kind"], "claude_integration");
        assert_eq!(json["message"], "locked");
    }

    #[test]
    fn install_outcome_maps_to_expected_strings() {
        assert_eq!(install_outcome_str(InstallOutcome::Installed), "installed");
        assert_eq!(
            install_outcome_str(InstallOutcome::AlreadyInstalled),
            "already_installed"
        );
        assert_eq!(install_outcome_str(InstallOutcome::Conflict), "conflict");
    }

    #[test]
    fn restore_outcome_maps_to_expected_strings() {
        assert_eq!(restore_outcome_str(RestoreOutcome::Restored), "restored");
        assert_eq!(
            restore_outcome_str(RestoreOutcome::NotInstalled),
            "not_installed"
        );
        assert_eq!(
            restore_outcome_str(RestoreOutcome::UserModified),
            "user_modified"
        );
    }
}
