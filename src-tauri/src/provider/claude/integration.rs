use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use chrono::{DateTime, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const MAX_SETTINGS_BYTES: usize = 1024 * 1024;
const MAX_METADATA_BYTES: usize = 1024 * 1024;
const METADATA_SCHEMA_VERSION: u32 = 3;

/// Sentinel present in every managed statusLine command; used to detect our own
/// command and avoid wrapping it a second time.
const MANAGED_SENTINEL: &str = "collect-statusline";

#[derive(Debug, Clone)]
pub struct ClaudeIntegrationPaths {
    pub settings_path: PathBuf,
    pub metadata_path: PathBuf,
    pub app_data_dir: PathBuf,
}

impl ClaudeIntegrationPaths {
    pub fn production() -> Result<Self, ClaudeIntegrationError> {
        let user_profile = std::env::var_os("USERPROFILE").ok_or(ClaudeIntegrationError::Paths)?;
        let app_data = std::env::var_os("APPDATA").ok_or(ClaudeIntegrationError::Paths)?;
        let app_data_dir = PathBuf::from(app_data).join("ai-agent-hud");
        Ok(Self {
            settings_path: PathBuf::from(user_profile)
                .join(".claude")
                .join("settings.json"),
            metadata_path: app_data_dir.join("claude-collector.json"),
            app_data_dir,
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClaudeIntegrationError {
    #[error("Claude integration paths are unavailable")]
    Paths,
    #[error("Claude integration file is too large")]
    TooLarge,
    #[error("Claude integration JSON is malformed")]
    Malformed,
    #[error("Claude integration settings have an unsupported shape")]
    UnsupportedSettings,
    #[error("Claude integration metadata failed ownership validation")]
    MetadataMismatch,
    #[error("Claude integration storage operation failed")]
    Storage,
    #[error("Claude integration settings were concurrently modified")]
    ConcurrentModification,
}

impl From<io::Error> for ClaudeIntegrationError {
    fn from(_: io::Error) -> Self {
        Self::Storage
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    AlreadyInstalled,
    /// Kept for front-end compatibility; no longer returned by the current implementation.
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreOutcome {
    Restored,
    NotInstalled,
    /// Kept for front-end compatibility; no longer returned by the current implementation.
    UserModified,
}

/// Current (v3) metadata. Records the `statusLine` command we installed and the
/// value it replaced, so `restore_collector` can put the original back verbatim.
/// Older v2 markers deserialize with empty `managed_command` / no previous line.
#[derive(Debug, Serialize, Deserialize)]
struct IntegrationMetadata {
    schema_version: u32,
    installed_at: String,
    #[serde(default)]
    managed_command: String,
    #[serde(default)]
    previous_status_line: Option<Value>,
}

/// Legacy (v1) metadata shape — used only during `restore_collector` to detect
/// installs that previously modified `statusLine` and need migration.
#[derive(Debug, Deserialize)]
struct LegacyMetadata {
    schema_version: u32,
    managed_command: Option<String>,
    previous_status_line: Option<Value>,
    #[serde(default)]
    previous_type_absent: bool,
    installed_at: String,
}

/// Install the statusline collector by chaining it into Claude's `statusLine`.
///
/// The existing `statusLine.command` (if any) is preserved: the managed command
/// feeds each statusline payload to our collector (in the background) and then
/// runs the original command unchanged, so a coexisting tool like claude-hud
/// keeps rendering. The original command is recorded for `restore_collector`.
///
/// `exe_path` is the path to this application's executable (the collector runs
/// as `<exe> collect-statusline`). Returns `AlreadyInstalled` when the marker
/// already exists or the current command is already ours.
pub fn install_collector(
    paths: &ClaudeIntegrationPaths,
    exe_path: &Path,
) -> Result<InstallOutcome, ClaudeIntegrationError> {
    reject_symlink(&paths.settings_path)?;

    // Acquire exclusive cross-process lock before any read.
    let _lock = acquire_lock(&paths.app_data_dir)?;

    // NB: we intentionally do NOT short-circuit on `metadata_path.exists()`.
    // A stale marker from an older build (or one whose statusLine write never
    // landed) must not block a real install — the source of truth is whether
    // the current `statusLine.command` actually contains our collector, which
    // is checked via the sentinel below.

    let settings_bytes_before = read_raw_or_empty(&paths.settings_path)?;
    let mut settings = parse_settings_bytes(&settings_bytes_before)?;
    let object = settings
        .as_object_mut()
        .ok_or(ClaudeIntegrationError::UnsupportedSettings)?;

    let previous_status_line = object.get("statusLine").cloned();
    let previous_command: Option<String> = previous_status_line
        .as_ref()
        .and_then(|line| line.get("command"))
        .and_then(|command| command.as_str())
        .map(str::to_owned);

    // Guard against double-wrapping: if the current command is already ours,
    // just (re)establish the marker without touching settings.
    if previous_command
        .as_deref()
        .is_some_and(|command| command.contains(MANAGED_SENTINEL))
    {
        let metadata = IntegrationMetadata {
            schema_version: METADATA_SCHEMA_VERSION,
            installed_at: now_rfc3339(),
            managed_command: previous_command.unwrap_or_default(),
            previous_status_line: None,
        };
        atomic_write_json(&paths.metadata_path, &metadata)?;
        return Ok(InstallOutcome::AlreadyInstalled);
    }

    let managed_command = build_managed_command(exe_path, previous_command.as_deref());
    object.insert(
        "statusLine".to_owned(),
        json!({ "type": "command", "command": managed_command }),
    );

    cas_check_settings(&paths.settings_path, &settings_bytes_before)?;
    atomic_write_json(&paths.settings_path, &settings)?;

    let metadata = IntegrationMetadata {
        schema_version: METADATA_SCHEMA_VERSION,
        installed_at: now_rfc3339(),
        managed_command,
        previous_status_line,
    };
    atomic_write_json(&paths.metadata_path, &metadata)?;
    Ok(InstallOutcome::Installed)
}

/// Report whether the collector is *actually* wired into Claude's `statusLine`.
///
/// This is the source of truth for "is it installed" — it inspects the real
/// `settings.json` rather than trusting the presence of a marker file, so a
/// stale marker (older build, or a write that never landed) is not mistaken for
/// a working install. Any read/parse error is treated as "not installed".
pub fn is_collector_installed(paths: &ClaudeIntegrationPaths) -> bool {
    let Ok(Some(bytes)) = read_capped(&paths.settings_path, MAX_SETTINGS_BYTES) else {
        return false;
    };
    let Ok(settings) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    settings
        .get("statusLine")
        .and_then(|line| line.get("command"))
        .and_then(Value::as_str)
        .is_some_and(|command| command.contains(MANAGED_SENTINEL))
}

fn now_rfc3339() -> String {
    DateTime::<Utc>::from(SystemTime::now()).to_rfc3339()
}

/// Convert a Windows path to the MSYS/Git-Bash form Claude's shell expects,
/// e.g. `C:\Program Files\App\x.exe` → `/c/Program Files/App/x.exe`.
fn to_msys_path(path: &Path) -> String {
    let forward = path.to_string_lossy().replace('\\', "/");
    if let Some((drive, rest)) = forward.split_once(":/") {
        if drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic()) {
            return format!("/{}/{}", drive.to_ascii_lowercase(), rest);
        }
    }
    forward
}

/// Build the managed `statusLine.command`. It reads stdin once, fires the
/// collector in a detached background subshell (so it never delays rendering),
/// then runs the previous command (in a subshell so its final `exec` still
/// receives the piped stdin). With no previous command it only collects.
fn build_managed_command(exe_path: &Path, previous_command: Option<&str>) -> String {
    let exe = to_msys_path(exe_path);
    match previous_command {
        Some(previous) if !previous.trim().is_empty() => format!(
            "i=$(cat); ( printf '%s' \"$i\" | \"{exe}\" collect-statusline >/dev/null 2>&1 & ); printf '%s' \"$i\" | ( {previous} )"
        ),
        _ => format!("\"{exe}\" collect-statusline >/dev/null 2>&1"),
    }
}

/// Remove the presence-marker metadata file and return `Restored`.
///
/// **Legacy migration**: if the stored metadata JSON contains a `managed_command`
/// field (v1 format), it means a previous install modified `settings.json`
/// `statusLine`.  In that case the original `statusLine` is restored from
/// `previous_status_line` before the marker is deleted.
pub fn restore_collector(
    paths: &ClaudeIntegrationPaths,
) -> Result<RestoreOutcome, ClaudeIntegrationError> {
    reject_symlink(&paths.settings_path)?;

    // Acquire exclusive cross-process lock before any read.
    let _lock = acquire_lock(&paths.app_data_dir)?;

    if !paths.metadata_path.exists() {
        return Ok(RestoreOutcome::NotInstalled);
    }

    // Read raw bytes of the metadata so we can inspect the schema version.
    let metadata_bytes = read_capped(&paths.metadata_path, MAX_METADATA_BYTES)?
        .ok_or(ClaudeIntegrationError::MetadataMismatch)?;

    let schema_version = serde_json::from_slice::<Value>(&metadata_bytes)
        .ok()
        .and_then(|value| value.get("schema_version").and_then(Value::as_u64))
        .ok_or(ClaudeIntegrationError::Malformed)?;

    let outcome = if schema_version == 1 {
        // Legacy path: v1 metadata that previously *replaced* statusLine.
        let legacy: LegacyMetadata = serde_json::from_slice(&metadata_bytes)
            .map_err(|_| ClaudeIntegrationError::Malformed)?;
        if DateTime::parse_from_rfc3339(&legacy.installed_at).is_err() {
            return Err(ClaudeIntegrationError::MetadataMismatch);
        }
        if legacy.managed_command.is_some() {
            restore_legacy_statusline(paths, &legacy)?;
        }
        RestoreOutcome::Restored
    } else {
        // v2 marker (no managed command) or v3 chained command.
        let metadata: IntegrationMetadata = serde_json::from_slice(&metadata_bytes)
            .map_err(|_| ClaudeIntegrationError::Malformed)?;
        if DateTime::parse_from_rfc3339(&metadata.installed_at).is_err() {
            return Err(ClaudeIntegrationError::MetadataMismatch);
        }
        if metadata.managed_command.is_empty() {
            RestoreOutcome::Restored
        } else {
            restore_managed_statusline(paths, &metadata)?
        }
    };

    fs::remove_file(&paths.metadata_path).map_err(|_| ClaudeIntegrationError::Storage)?;
    Ok(outcome)
}

/// Restore the `statusLine` recorded in v3 metadata — but only if the current
/// command is still the one we installed. If the user changed it since, leave
/// it untouched and report `UserModified`.
fn restore_managed_statusline(
    paths: &ClaudeIntegrationPaths,
    metadata: &IntegrationMetadata,
) -> Result<RestoreOutcome, ClaudeIntegrationError> {
    let settings_bytes_before = read_raw_or_empty(&paths.settings_path)?;
    let mut settings = parse_settings_bytes(&settings_bytes_before)?;
    let object = settings
        .as_object_mut()
        .ok_or(ClaudeIntegrationError::UnsupportedSettings)?;

    let current_command = object
        .get("statusLine")
        .and_then(|line| line.get("command"))
        .and_then(|command| command.as_str());
    if current_command != Some(metadata.managed_command.as_str()) {
        return Ok(RestoreOutcome::UserModified);
    }

    match &metadata.previous_status_line {
        Some(previous) => {
            object.insert("statusLine".to_owned(), previous.clone());
        }
        None => {
            object.remove("statusLine");
        }
    }

    cas_check_settings(&paths.settings_path, &settings_bytes_before)?;
    atomic_write_json(&paths.settings_path, &settings)?;
    Ok(RestoreOutcome::Restored)
}

/// Restore the `statusLine` in `settings.json` to the value recorded in a v1
/// metadata file.  Does nothing if `settings.json` does not exist.
fn restore_legacy_statusline(
    paths: &ClaudeIntegrationPaths,
    legacy: &LegacyMetadata,
) -> Result<(), ClaudeIntegrationError> {
    let settings_bytes_before = read_raw_or_empty(&paths.settings_path)?;
    let mut settings = parse_settings_bytes(&settings_bytes_before)?;

    let object = settings
        .as_object_mut()
        .ok_or(ClaudeIntegrationError::UnsupportedSettings)?;

    match legacy.previous_status_line.as_ref() {
        Some(Value::Object(previous)) => {
            // Restore the statusLine object in-place, updating only the
            // `command` key (and optionally removing `type` if it was absent
            // before the v1 install).
            let status_line = object
                .entry("statusLine")
                .or_insert_with(|| Value::Object(serde_json::map::Map::new()))
                .as_object_mut()
                .ok_or(ClaudeIntegrationError::UnsupportedSettings)?;

            match previous.get("command") {
                Some(Value::String(cmd)) => {
                    status_line.insert("command".to_owned(), Value::String(cmd.clone()));
                }
                None => {
                    status_line.remove("command");
                }
                Some(_) => return Err(ClaudeIntegrationError::MetadataMismatch),
            }

            if legacy.previous_type_absent {
                status_line.remove("type");
            } else if let Some(Value::String(t)) = previous.get("type") {
                status_line.insert("type".to_owned(), Value::String(t.clone()));
            }
        }
        None => {
            // No previous statusLine — remove the entire key.
            object.remove("statusLine");
        }
        Some(_) => return Err(ClaudeIntegrationError::MetadataMismatch),
    }

    cas_check_settings(&paths.settings_path, &settings_bytes_before)?;
    atomic_write_json(&paths.settings_path, &settings)?;
    Ok(())
}

/// Acquire an exclusive cross-process lock file in `app_data_dir`.
/// The returned `File` holds the lock for as long as it is live (RAII).
fn acquire_lock(app_data_dir: &Path) -> Result<File, ClaudeIntegrationError> {
    fs::create_dir_all(app_data_dir).map_err(|_| ClaudeIntegrationError::Storage)?;
    let lock_path = app_data_dir.join("claude-collector.lock");
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|_| ClaudeIntegrationError::Storage)?;
    file.lock_exclusive()
        .map_err(|_| ClaudeIntegrationError::Storage)?;
    Ok(file)
}

/// Read raw bytes of `settings.json`, returning an empty `Vec` if the file
/// does not exist. Used for the CAS snapshot captured before any computation.
fn read_raw_or_empty(path: &Path) -> Result<Vec<u8>, ClaudeIntegrationError> {
    Ok(read_capped(path, MAX_SETTINGS_BYTES)?.unwrap_or_default())
}

/// Parse settings from the raw bytes previously read by `read_raw_or_empty`.
fn parse_settings_bytes(bytes: &[u8]) -> Result<Value, ClaudeIntegrationError> {
    if bytes.is_empty() {
        return Ok(Value::Object(serde_json::map::Map::new()));
    }
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| ClaudeIntegrationError::Malformed)?;
    if !value.is_object() {
        return Err(ClaudeIntegrationError::UnsupportedSettings);
    }
    Ok(value)
}

/// CAS check: re-read `settings.json` and compare bytes to `before`.
/// Returns `Err(ConcurrentModification)` if the bytes differ.
fn cas_check_settings(path: &Path, before: &[u8]) -> Result<(), ClaudeIntegrationError> {
    let now = read_capped(path, MAX_SETTINGS_BYTES)?.unwrap_or_default();
    if now != before {
        return Err(ClaudeIntegrationError::ConcurrentModification);
    }
    Ok(())
}

fn read_capped(path: &Path, cap: usize) -> Result<Option<Vec<u8>>, ClaudeIntegrationError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(ClaudeIntegrationError::Storage),
    };
    if file
        .metadata()
        .map_err(|_| ClaudeIntegrationError::Storage)?
        .len()
        > cap as u64
    {
        return Err(ClaudeIntegrationError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(cap as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ClaudeIntegrationError::Storage)?;
    if bytes.len() > cap {
        return Err(ClaudeIntegrationError::TooLarge);
    }
    Ok(Some(bytes))
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), ClaudeIntegrationError> {
    let parent = path.parent().ok_or(ClaudeIntegrationError::Storage)?;
    fs::create_dir_all(parent).map_err(|_| ClaudeIntegrationError::Storage)?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| ClaudeIntegrationError::Storage)?;
    serde_json::to_writer(temporary.as_file_mut(), value)
        .map_err(|_| ClaudeIntegrationError::Malformed)?;
    temporary
        .as_file_mut()
        .flush()
        .map_err(|_| ClaudeIntegrationError::Storage)?;
    temporary
        .as_file_mut()
        .sync_all()
        .map_err(|_| ClaudeIntegrationError::Storage)?;
    let mut attempts = 0;
    loop {
        match temporary.persist(path) {
            Ok(_) => break,
            Err(error) if attempts < 20 => {
                temporary = error.file;
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(_) => return Err(ClaudeIntegrationError::Storage),
        }
    }
    sync_parent(parent);
    Ok(())
}

fn sync_parent(parent: &Path) {
    if let Ok(directory) = File::open(parent) {
        let _ = directory.sync_all();
    }
}

fn reject_symlink(path: &Path) -> Result<(), ClaudeIntegrationError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(ClaudeIntegrationError::Storage),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ClaudeIntegrationError::Storage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    /// Unit test: `cas_check_settings` returns `Ok(())` when the file bytes match the
    /// snapshot, and `Err(ConcurrentModification)` when an external writer has changed
    /// the file between the initial read and the CAS re-read.
    #[test]
    fn cas_check_detects_externally_modified_bytes() {
        let mut tmp = NamedTempFile::new().expect("temp file must be created");
        tmp.write_all(b"original").expect("write must succeed");
        tmp.flush().expect("flush must succeed");

        // Matching bytes — no concurrent modification.
        assert!(
            cas_check_settings(tmp.path(), b"original").is_ok(),
            "cas_check_settings must return Ok when bytes are unchanged"
        );

        // Overwrite the file externally (bypasses any advisory lock).
        fs::write(tmp.path(), b"changed").expect("external write must succeed");

        // Mismatched bytes — must return ConcurrentModification.
        let result = cas_check_settings(tmp.path(), b"original");
        assert!(
            matches!(result, Err(ClaudeIntegrationError::ConcurrentModification)),
            "cas_check_settings must return ConcurrentModification when bytes differ; got: {:?}",
            result
        );
    }
}
