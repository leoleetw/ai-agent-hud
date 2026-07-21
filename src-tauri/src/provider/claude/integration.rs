use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use chrono::{DateTime, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_SETTINGS_BYTES: usize = 1024 * 1024;
const MAX_METADATA_BYTES: usize = 1024 * 1024;
const METADATA_SCHEMA_VERSION: u32 = 2;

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

/// Current (v2) metadata — just a presence marker.
#[derive(Debug, Serialize, Deserialize)]
struct IntegrationMetadata {
    schema_version: u32,
    installed_at: String,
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

/// Write a presence-marker metadata file and return `Installed`.
/// Returns `AlreadyInstalled` when the marker already exists.
pub fn install_collector(
    paths: &ClaudeIntegrationPaths,
) -> Result<InstallOutcome, ClaudeIntegrationError> {
    // Acquire exclusive cross-process lock before any read.
    let _lock = acquire_lock(&paths.app_data_dir)?;

    if paths.metadata_path.exists() {
        return Ok(InstallOutcome::AlreadyInstalled);
    }

    let metadata = IntegrationMetadata {
        schema_version: METADATA_SCHEMA_VERSION,
        installed_at: DateTime::<Utc>::from(SystemTime::now()).to_rfc3339(),
    };
    atomic_write_json(&paths.metadata_path, &metadata)?;
    Ok(InstallOutcome::Installed)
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

    // Try to parse as the legacy v1 format to check for `managed_command`.
    let legacy: LegacyMetadata =
        serde_json::from_slice(&metadata_bytes).map_err(|_| ClaudeIntegrationError::Malformed)?;

    // Validate installed_at regardless of version.
    if DateTime::parse_from_rfc3339(&legacy.installed_at).is_err() {
        return Err(ClaudeIntegrationError::MetadataMismatch);
    }

    // Legacy path: v1 metadata that previously modified statusLine.
    if legacy.schema_version == 1 && legacy.managed_command.is_some() {
        restore_legacy_statusline(paths, &legacy)?;
    }

    fs::remove_file(&paths.metadata_path).map_err(|_| ClaudeIntegrationError::Storage)?;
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
