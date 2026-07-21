use std::{fs, path::Path, path::PathBuf};

use ai_agent_hud_lib::provider::claude::{
    install_collector, is_collector_installed, restore_collector, ClaudeIntegrationPaths,
    InstallOutcome, RestoreOutcome,
};
use serde_json::{json, Value};
use tempfile::tempdir;

fn paths(root: &Path) -> ClaudeIntegrationPaths {
    ClaudeIntegrationPaths {
        settings_path: root.join(".claude/settings.json"),
        metadata_path: root.join("claude-collector.json"),
        app_data_dir: root.to_path_buf(),
    }
}

fn exe() -> PathBuf {
    PathBuf::from(r"C:\Program Files\AI Agent HUD\ai-agent-hud.exe")
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn write_settings(paths: &ClaudeIntegrationPaths, value: Value) {
    fs::create_dir_all(paths.settings_path.parent().unwrap()).unwrap();
    fs::write(&paths.settings_path, serde_json::to_vec(&value).unwrap()).unwrap();
}

#[test]
fn install_writes_metadata_and_chains_into_status_line() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());
    write_settings(
        &paths,
        json!({ "statusLine": { "type": "command", "command": "claude-hud" } }),
    );

    let outcome = install_collector(&paths, &exe()).unwrap();

    assert_eq!(outcome, InstallOutcome::Installed);
    let metadata = read_json(&paths.metadata_path);
    assert_eq!(metadata["schema_version"], 3);
    assert_eq!(
        metadata["previous_status_line"]["command"], "claude-hud",
        "the replaced command must be recorded for restore"
    );

    let settings = read_json(&paths.settings_path);
    let command = settings["statusLine"]["command"].as_str().unwrap();
    assert!(
        command.contains("collect-statusline"),
        "managed command must invoke the collector: {command}"
    );
    assert!(
        command.contains("claude-hud"),
        "managed command must still run the previous command: {command}"
    );
}

#[test]
fn install_without_existing_status_line_only_collects() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());

    assert_eq!(
        install_collector(&paths, &exe()).unwrap(),
        InstallOutcome::Installed
    );

    let settings = read_json(&paths.settings_path);
    let command = settings["statusLine"]["command"].as_str().unwrap();
    assert!(command.contains("collect-statusline"), "{command}");
    assert!(
        !command.contains('|'),
        "with no previous command there is nothing to chain to: {command}"
    );
}

#[test]
fn stale_marker_does_not_block_a_real_install() {
    // Regression: an older build left a v2 marker file but never wrote our
    // command into settings.json. Re-installing must still chain the collector,
    // not short-circuit to AlreadyInstalled on the marker's mere existence.
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());
    write_settings(
        &paths,
        json!({ "statusLine": { "type": "command", "command": "claude-hud" } }),
    );
    // Simulate a leftover marker with no chained command (v2 shape).
    fs::create_dir_all(&paths.app_data_dir).unwrap();
    fs::write(
        &paths.metadata_path,
        serde_json::to_vec(&json!({
            "schema_version": 2,
            "installed_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap(),
    )
    .unwrap();

    assert!(
        !is_collector_installed(&paths),
        "a bare marker with no statusLine wiring must read as not installed"
    );

    let outcome = install_collector(&paths, &exe()).unwrap();
    assert_eq!(outcome, InstallOutcome::Installed);
    assert!(
        is_collector_installed(&paths),
        "after install the collector must be detectable in settings.json"
    );

    let settings = read_json(&paths.settings_path);
    let command = settings["statusLine"]["command"].as_str().unwrap();
    assert!(command.contains("collect-statusline"), "{command}");
    assert!(command.contains("claude-hud"), "{command}");
    // The freshly-recorded metadata must capture the real previous command.
    let metadata = read_json(&paths.metadata_path);
    assert_eq!(metadata["schema_version"], 3);
    assert_eq!(metadata["previous_status_line"]["command"], "claude-hud");
}

#[test]
fn install_twice_returns_already_installed() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());
    write_settings(
        &paths,
        json!({ "statusLine": { "type": "command", "command": "claude-hud" } }),
    );

    assert_eq!(
        install_collector(&paths, &exe()).unwrap(),
        InstallOutcome::Installed
    );
    assert_eq!(
        install_collector(&paths, &exe()).unwrap(),
        InstallOutcome::AlreadyInstalled
    );
}

#[test]
fn restore_puts_back_the_previous_status_line() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());
    write_settings(
        &paths,
        json!({ "statusLine": { "type": "command", "command": "claude-hud" } }),
    );

    install_collector(&paths, &exe()).unwrap();
    let outcome = restore_collector(&paths).unwrap();

    assert_eq!(outcome, RestoreOutcome::Restored);
    assert!(
        !paths.metadata_path.exists(),
        "metadata file must be removed after restore"
    );
    let settings = read_json(&paths.settings_path);
    assert_eq!(
        settings["statusLine"]["command"], "claude-hud",
        "the original command must be restored verbatim"
    );
}

#[test]
fn restore_leaves_user_modified_status_line_untouched() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());
    write_settings(
        &paths,
        json!({ "statusLine": { "type": "command", "command": "claude-hud" } }),
    );
    install_collector(&paths, &exe()).unwrap();

    // Simulate the user changing statusLine after install.
    write_settings(
        &paths,
        json!({ "statusLine": { "type": "command", "command": "my-own-tool" } }),
    );

    let outcome = restore_collector(&paths).unwrap();

    assert_eq!(outcome, RestoreOutcome::UserModified);
    let settings = read_json(&paths.settings_path);
    assert_eq!(
        settings["statusLine"]["command"], "my-own-tool",
        "a user-modified command must be left as-is"
    );
}

#[test]
fn restore_without_install_returns_not_installed() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());

    let outcome = restore_collector(&paths).unwrap();

    assert_eq!(outcome, RestoreOutcome::NotInstalled);
}

#[test]
fn restore_legacy_metadata_restores_statusline() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());

    // Write a v1-format metadata file with managed_command present.
    let legacy_metadata = json!({
        "schema_version": 1,
        "state": "installed",
        "managed_command": "\"C:\\fake\\ai-agent-hud.exe\" --claude-collector",
        "previous_command": "claude-hud",
        "previous_status_line": {"type": "command", "command": "claude-hud"},
        "managed_settings_hash": "aabbccdd00112233aabbccdd00112233aabbccdd00112233aabbccdd00112233",
        "installed_at": "2026-01-01T00:00:00Z",
        "previous_type_absent": false
    });
    // Ensure the metadata directory exists (app_data_dir == dir.path()).
    fs::create_dir_all(&paths.app_data_dir).unwrap();
    fs::write(
        &paths.metadata_path,
        serde_json::to_vec(&legacy_metadata).unwrap(),
    )
    .unwrap();

    // Write a settings.json that contains the managed statusLine command.
    fs::create_dir_all(paths.settings_path.parent().unwrap()).unwrap();
    fs::write(
        &paths.settings_path,
        serde_json::to_vec(&json!({
            "statusLine": {
                "type": "command",
                "command": "\"C:\\fake\\ai-agent-hud.exe\" --claude-collector"
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let outcome = restore_collector(&paths).unwrap();

    assert_eq!(outcome, RestoreOutcome::Restored);
    assert!(
        !paths.metadata_path.exists(),
        "metadata must be removed after legacy restore"
    );

    let settings = read_json(&paths.settings_path);
    assert_eq!(
        settings["statusLine"]["command"], "claude-hud",
        "statusLine command must be restored to previous value"
    );
    assert_eq!(
        settings["statusLine"]["type"], "command",
        "statusLine type must be restored"
    );
}
