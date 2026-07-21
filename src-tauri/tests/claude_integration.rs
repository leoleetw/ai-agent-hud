use std::{fs, path::Path};

use ai_agent_hud_lib::provider::claude::{
    install_collector, restore_collector, ClaudeIntegrationPaths, InstallOutcome, RestoreOutcome,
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

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn install_creates_metadata_file() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());

    let outcome = install_collector(&paths).unwrap();

    assert_eq!(outcome, InstallOutcome::Installed);
    assert!(paths.metadata_path.exists(), "metadata file must be created");
    let metadata = read_json(&paths.metadata_path);
    assert_eq!(metadata["schema_version"], 2);
    assert!(
        metadata.get("installed_at").is_some(),
        "installed_at must be present"
    );
}

#[test]
fn install_twice_returns_already_installed() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());

    assert_eq!(install_collector(&paths).unwrap(), InstallOutcome::Installed);
    assert_eq!(
        install_collector(&paths).unwrap(),
        InstallOutcome::AlreadyInstalled
    );
}

#[test]
fn restore_removes_metadata_file() {
    let dir = tempdir().unwrap();
    let paths = paths(dir.path());

    install_collector(&paths).unwrap();
    let outcome = restore_collector(&paths).unwrap();

    assert_eq!(outcome, RestoreOutcome::Restored);
    assert!(
        !paths.metadata_path.exists(),
        "metadata file must be removed after restore"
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
