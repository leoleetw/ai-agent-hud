use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::SystemTime,
};

use chrono::{DateTime, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::{parse_statusline, ClaudeSnapshotStore, MAX_SNAPSHOT_BYTES};

const MAX_SETTINGS_BYTES: usize = 1024 * 1024;
const MAX_METADATA_BYTES: usize = 1024 * 1024;
const MAX_LOG_BYTES: u64 = 1024 * 1024;
const MAX_LOG_ENTRY_BYTES: usize = 64 * 1024;
const METADATA_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone)]
pub struct ClaudeIntegrationPaths {
    pub settings_path: PathBuf,
    pub metadata_path: PathBuf,
    pub app_data_dir: PathBuf,
    pub executable_path: PathBuf,
    pub collector_log_path: PathBuf,
}

impl ClaudeIntegrationPaths {
    pub fn production() -> Result<Self, ClaudeIntegrationError> {
        let user_profile = env::var_os("USERPROFILE").ok_or(ClaudeIntegrationError::Paths)?;
        let app_data = env::var_os("APPDATA").ok_or(ClaudeIntegrationError::Paths)?;
        let app_data_dir = PathBuf::from(app_data).join("ai-agent-hud");
        Ok(Self {
            settings_path: PathBuf::from(user_profile)
                .join(".claude")
                .join("settings.json"),
            metadata_path: app_data_dir.join("claude-collector.json"),
            collector_log_path: app_data_dir.join("claude-collector.log"),
            app_data_dir,
            executable_path: env::current_exe().map_err(|_| ClaudeIntegrationError::Paths)?,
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
    #[error("Claude collector command cannot be represented safely")]
    UnsafeCommand,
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
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreOutcome {
    Restored,
    NotInstalled,
    UserModified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeCliAction {
    Application,
    Collect,
    Restore,
}

pub fn claude_cli_action(args: &[OsString]) -> ClaudeCliAction {
    match args {
        [flag] if flag == "--claude-collector" => ClaudeCliAction::Collect,
        [flag] if flag == "--restore-claude-collector" => ClaudeCliAction::Restore,
        _ => ClaudeCliAction::Application,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectorDiagnostic {
    SnapshotFailed,
    PreviousCommandFailed,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CollectorOutcome {
    pub snapshot_stored: bool,
    pub previous_command_ran: bool,
    pub stdout: Vec<u8>,
    pub exit_code: i32,
    pub diagnostic: Option<CollectorDiagnostic>,
}

#[derive(Debug)]
pub struct PreviousCommandOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
}

pub trait PreviousCommandRunner {
    fn run(&self, command: &str, stdin: &[u8]) -> io::Result<PreviousCommandOutput>;
}

#[derive(Debug)]
pub struct PreviousCommandCompletion {
    pub stderr: Vec<u8>,
    pub exit_code: i32,
}

pub trait StreamingCommandSession {
    fn write_stdin(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn finish(self: Box<Self>) -> io::Result<PreviousCommandCompletion>;
}

pub trait StreamingCommandRunner {
    fn start(&self, command: &str) -> io::Result<Box<dyn StreamingCommandSession>>;
}

#[derive(Debug, Serialize, Deserialize)]
struct IntegrationMetadata {
    schema_version: u32,
    #[serde(default)]
    state: MetadataState,
    managed_command: String,
    previous_command: Option<String>,
    previous_status_line: Option<Value>,
    managed_settings_hash: String,
    installed_at: String,
    /// True when the previous statusLine object had no `type` field.
    /// On restore, `type` is removed from the restored object to match
    /// the original state.
    #[serde(default)]
    previous_type_absent: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MetadataState {
    #[default]
    Installed,
    Restoring,
}

pub fn managed_collector_command(executable: &Path) -> Result<String, ClaudeIntegrationError> {
    let path = executable
        .to_str()
        .ok_or(ClaudeIntegrationError::UnsafeCommand)?;
    if path.is_empty()
        || path
            .chars()
            .any(|character| matches!(character, '"' | '%' | '!') || character.is_control())
    {
        return Err(ClaudeIntegrationError::UnsafeCommand);
    }
    Ok(format!("\"{path}\" --claude-collector"))
}

pub fn install_collector(
    paths: &ClaudeIntegrationPaths,
) -> Result<InstallOutcome, ClaudeIntegrationError> {
    reject_symlink(&paths.settings_path)?;
    let managed_command = managed_collector_command(&paths.executable_path)?;

    // Acquire exclusive cross-process lock before any read.
    let _lock = acquire_lock(&paths.app_data_dir)?;

    // Read the raw bytes so we can CAS-check them before the final write.
    let settings_bytes_before = read_raw_or_empty(&paths.settings_path)?;
    let mut settings = parse_settings_bytes(&settings_bytes_before)?;

    if paths.metadata_path.exists() {
        let metadata = read_metadata(paths)?;
        validate_metadata(&metadata, &managed_command)?;
        if current_command(&settings) == Some(metadata.managed_command.as_str()) {
            return Ok(InstallOutcome::AlreadyInstalled);
        }
        if pending_install_matches(&settings, &metadata) {
            let object = settings
                .as_object_mut()
                .ok_or(ClaudeIntegrationError::UnsupportedSettings)?;
            let managed_status_line = managed_status_line(
                object.get("statusLine").cloned(),
                &metadata.managed_command,
                metadata.previous_type_absent,
            )?;
            object.insert("statusLine".to_owned(), managed_status_line);
            // CAS: verify settings.json has not changed since our initial read.
            cas_check_settings(&paths.settings_path, &settings_bytes_before)?;
            atomic_write_json(&paths.settings_path, &settings)?;
            return Ok(InstallOutcome::Installed);
        }
        return Ok(InstallOutcome::Conflict);
    }

    let settings_object = settings
        .as_object_mut()
        .ok_or(ClaudeIntegrationError::UnsupportedSettings)?;
    let previous_status_line = settings_object.get("statusLine").cloned();

    // Determine previous_command and whether the type field was absent.
    // Reject any existing statusLine whose type is present but is not "command".
    let (previous_command, previous_type_absent) = match previous_status_line.as_ref() {
        None => (None, false),
        Some(Value::Object(object)) => {
            // Validate the type field before doing anything else.
            match object.get("type") {
                Some(Value::String(t)) if t == "command" => {
                    // type is "command" — normal path
                }
                Some(Value::String(_)) | Some(_) => {
                    // type is present and not "command" — refuse
                    return Err(ClaudeIntegrationError::UnsupportedSettings);
                }
                None => {
                    // type absent — we will insert it; record the fact
                }
            }
            let type_absent = !object.contains_key("type");
            let prev_cmd = match object.get("command") {
                Some(Value::String(command)) => Some(command.clone()),
                Some(_) => return Err(ClaudeIntegrationError::UnsupportedSettings),
                None => None,
            };
            (prev_cmd, type_absent)
        }
        Some(_) => return Err(ClaudeIntegrationError::UnsupportedSettings),
    };

    let managed_status_line = managed_status_line(
        previous_status_line.clone(),
        &managed_command,
        previous_type_absent,
    )?;
    settings_object.insert("statusLine".to_owned(), managed_status_line.clone());

    let metadata = IntegrationMetadata {
        schema_version: METADATA_SCHEMA_VERSION,
        state: MetadataState::Installed,
        managed_command,
        previous_command,
        previous_status_line,
        managed_settings_hash: hash_value(&managed_status_line)?,
        installed_at: DateTime::<Utc>::from(SystemTime::now()).to_rfc3339(),
        previous_type_absent,
    };

    // CAS: verify settings.json has not changed since our initial read.
    cas_check_settings(&paths.settings_path, &settings_bytes_before)?;

    // Metadata is durable before Claude can observe the managed command. If the
    // settings write fails, the retained metadata makes the partial install auditable.
    atomic_write_json(&paths.metadata_path, &metadata)?;
    atomic_write_json(&paths.settings_path, &settings)?;
    Ok(InstallOutcome::Installed)
}

pub fn restore_collector(
    paths: &ClaudeIntegrationPaths,
) -> Result<RestoreOutcome, ClaudeIntegrationError> {
    reject_symlink(&paths.settings_path)?;

    // Acquire exclusive cross-process lock before any read.
    let _lock = acquire_lock(&paths.app_data_dir)?;

    if !paths.metadata_path.exists() {
        return Ok(RestoreOutcome::NotInstalled);
    }
    let managed_command = managed_collector_command(&paths.executable_path)?;
    let mut metadata = read_metadata(paths)?;
    validate_metadata(&metadata, &managed_command)?;
    let mut settings = read_settings_or_empty(&paths.settings_path)?;
    if metadata.state == MetadataState::Restoring && previous_settings_match(&settings, &metadata) {
        fs::remove_file(&paths.metadata_path).map_err(|_| ClaudeIntegrationError::Storage)?;
        return Ok(RestoreOutcome::Restored);
    }
    if current_command(&settings) != Some(metadata.managed_command.as_str()) {
        return Ok(RestoreOutcome::UserModified);
    }
    // Also verify the user has not changed the type away from "command" after install.
    // Safety: execution reaches this check only after command matched, meaning statusLine is an object.
    if current_type(&settings) != Some("command") {
        return Ok(RestoreOutcome::UserModified);
    }

    if metadata.state == MetadataState::Installed {
        metadata.state = MetadataState::Restoring;
        atomic_write_json(&paths.metadata_path, &metadata)?;
    }

    let object = settings
        .as_object_mut()
        .ok_or(ClaudeIntegrationError::UnsupportedSettings)?;
    match metadata.previous_status_line {
        Some(Value::Object(previous)) => {
            let status_line = object
                .get_mut("statusLine")
                .and_then(Value::as_object_mut)
                .ok_or(ClaudeIntegrationError::UnsupportedSettings)?;
            match previous.get("command") {
                Some(Value::String(command)) => {
                    status_line.insert("command".to_owned(), Value::String(command.clone()));
                }
                None => {
                    status_line.remove("command");
                }
                Some(_) => return Err(ClaudeIntegrationError::MetadataMismatch),
            }
            // If the original statusLine had no type, remove the type we inserted
            // during install so the restored object matches the original.
            if metadata.previous_type_absent {
                status_line.remove("type");
            }
        }
        None => {
            let status_line = object
                .get("statusLine")
                .ok_or(ClaudeIntegrationError::UnsupportedSettings)?;
            if hash_value(status_line)? != metadata.managed_settings_hash {
                return Ok(RestoreOutcome::UserModified);
            }
            object.remove("statusLine");
        }
        Some(_) => return Err(ClaudeIntegrationError::MetadataMismatch),
    }
    atomic_write_json(&paths.settings_path, &settings)?;
    fs::remove_file(&paths.metadata_path).map_err(|_| ClaudeIntegrationError::Storage)?;
    Ok(RestoreOutcome::Restored)
}

pub fn run_collector(
    paths: &ClaudeIntegrationPaths,
    raw_stdin: &[u8],
    runner: &dyn PreviousCommandRunner,
) -> CollectorOutcome {
    let snapshot_stored = if raw_stdin.len() > MAX_SNAPSHOT_BYTES {
        false
    } else {
        std::str::from_utf8(raw_stdin)
            .ok()
            .and_then(|raw| parse_statusline(raw, DateTime::<Utc>::from(SystemTime::now())).ok())
            .and_then(|snapshot| {
                ClaudeSnapshotStore::new(&paths.app_data_dir)
                    .ok()
                    .and_then(|store| store.persist(&snapshot).ok())
            })
            .is_some()
    };

    let previous_command = read_metadata(paths).ok().and_then(|metadata| {
        let expected = managed_collector_command(&paths.executable_path).ok()?;
        validate_metadata(&metadata, &expected).ok()?;
        metadata.previous_command
    });
    if let Some(command) = previous_command {
        match runner.run(&command, raw_stdin) {
            Ok(output) => {
                let diagnostic_msg = format!(
                    "[collector] previous command stderr: {} bytes, exit: {}\n",
                    output.stderr.len(),
                    output.exit_code
                );
                let log_failed =
                    append_bounded_log(&paths.collector_log_path, diagnostic_msg.as_bytes())
                        .is_err();
                CollectorOutcome {
                    snapshot_stored,
                    previous_command_ran: true,
                    stdout: output.stdout,
                    exit_code: output.exit_code,
                    diagnostic: if !snapshot_stored {
                        Some(CollectorDiagnostic::SnapshotFailed)
                    } else if log_failed {
                        Some(CollectorDiagnostic::PreviousCommandFailed)
                    } else {
                        None
                    },
                }
            }
            Err(_) => CollectorOutcome {
                snapshot_stored,
                previous_command_ran: false,
                stdout: Vec::new(),
                exit_code: 1,
                diagnostic: Some(CollectorDiagnostic::PreviousCommandFailed),
            },
        }
    } else {
        CollectorOutcome {
            snapshot_stored,
            previous_command_ran: false,
            stdout: Vec::new(),
            exit_code: i32::from(!snapshot_stored),
            diagnostic: (!snapshot_stored).then_some(CollectorDiagnostic::SnapshotFailed),
        }
    }
}

pub fn run_collector_from_reader(
    paths: &ClaudeIntegrationPaths,
    reader: &mut dyn Read,
    runner: &dyn StreamingCommandRunner,
) -> CollectorOutcome {
    let previous_command = trusted_previous_command(paths);
    let had_previous = previous_command.is_some();
    let mut session = previous_command
        .as_deref()
        .and_then(|command| runner.start(command).ok());
    let start_failed = had_previous && session.is_none();
    let mut input_failed = false;
    let mut forwarding_failed = false;
    let mut retained = Vec::with_capacity(MAX_SNAPSHOT_BYTES.min(8192));
    let mut buffer = [0_u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                let remaining = (MAX_SNAPSHOT_BYTES + 1).saturating_sub(retained.len());
                retained.extend_from_slice(&buffer[..read.min(remaining)]);
                if !forwarding_failed {
                    if let Some(active) = session.as_mut() {
                        if active.write_stdin(&buffer[..read]).is_err() {
                            forwarding_failed = true;
                        }
                    }
                }
            }
            Err(_) => {
                input_failed = true;
                break;
            }
        }
    }

    let snapshot_stored = !input_failed && persist_raw_snapshot(paths, &retained);
    if let Some(active) = session {
        match active.finish() {
            Ok(completion) => {
                let diagnostic_msg = format!(
                    "[collector] previous command stderr: {} bytes, exit: {}\n",
                    completion.stderr.len(),
                    completion.exit_code
                );
                let log_failed =
                    append_bounded_log(&paths.collector_log_path, diagnostic_msg.as_bytes())
                        .is_err();
                CollectorOutcome {
                    snapshot_stored,
                    previous_command_ran: true,
                    stdout: Vec::new(),
                    exit_code: completion.exit_code,
                    diagnostic: if !snapshot_stored {
                        Some(CollectorDiagnostic::SnapshotFailed)
                    } else if forwarding_failed || log_failed {
                        Some(CollectorDiagnostic::PreviousCommandFailed)
                    } else {
                        None
                    },
                }
            }
            Err(_) => previous_failed_outcome(snapshot_stored),
        }
    } else if start_failed {
        previous_failed_outcome(snapshot_stored)
    } else {
        CollectorOutcome {
            snapshot_stored,
            previous_command_ran: false,
            stdout: Vec::new(),
            exit_code: i32::from(!snapshot_stored),
            diagnostic: (!snapshot_stored).then_some(CollectorDiagnostic::SnapshotFailed),
        }
    }
}

fn previous_failed_outcome(snapshot_stored: bool) -> CollectorOutcome {
    CollectorOutcome {
        snapshot_stored,
        previous_command_ran: false,
        stdout: Vec::new(),
        exit_code: 1,
        diagnostic: Some(CollectorDiagnostic::PreviousCommandFailed),
    }
}

fn trusted_previous_command(paths: &ClaudeIntegrationPaths) -> Option<String> {
    read_metadata(paths).ok().and_then(|metadata| {
        let expected = managed_collector_command(&paths.executable_path).ok()?;
        validate_metadata(&metadata, &expected).ok()?;
        metadata.previous_command
    })
}

fn persist_raw_snapshot(paths: &ClaudeIntegrationPaths, raw: &[u8]) -> bool {
    if raw.len() > MAX_SNAPSHOT_BYTES {
        return false;
    }
    std::str::from_utf8(raw)
        .ok()
        .and_then(|raw| parse_statusline(raw, DateTime::<Utc>::from(SystemTime::now())).ok())
        .and_then(|snapshot| {
            ClaudeSnapshotStore::new(&paths.app_data_dir)
                .ok()
                .and_then(|store| store.persist(&snapshot).ok())
        })
        .is_some()
}

pub struct SystemShellRunner;

impl PreviousCommandRunner for SystemShellRunner {
    fn run(&self, command: &str, stdin: &[u8]) -> io::Result<PreviousCommandOutput> {
        let shell = env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
        let mut child = Command::new(shell)
            .args(["/D", "/S", "/C"])
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("stdout pipe unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("stderr pipe unavailable"))?;
        let stdout_thread = thread::spawn(move || read_child_stream(stdout));
        let stderr_thread = thread::spawn(move || read_child_stream_bounded(stderr));
        let stdin_result = child
            .stdin
            .take()
            .map(|mut child_stdin| child_stdin.write_all(stdin))
            .transpose();
        let status = child.wait()?;
        let stdout = stdout_thread
            .join()
            .map_err(|_| io::Error::other("stdout reader failed"))??;
        let stderr = stderr_thread
            .join()
            .map_err(|_| io::Error::other("stderr reader failed"))??;
        stdin_result?;
        Ok(PreviousCommandOutput {
            stdout,
            stderr,
            exit_code: status.code().unwrap_or(1),
        })
    }
}

struct SystemStreamingRunner;

struct SystemStreamingSession {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    stderr_thread: thread::JoinHandle<io::Result<Vec<u8>>>,
}

impl StreamingCommandRunner for SystemStreamingRunner {
    fn start(&self, command: &str) -> io::Result<Box<dyn StreamingCommandSession>> {
        let shell = env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
        let mut child = Command::new(shell)
            .args(["/D", "/S", "/C"])
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("stdin pipe unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("stderr pipe unavailable"))?;
        let stderr_thread = thread::spawn(move || read_child_stream_bounded(stderr));
        Ok(Box::new(SystemStreamingSession {
            child,
            stdin: Some(stdin),
            stderr_thread,
        }))
    }
}

impl StreamingCommandSession for SystemStreamingSession {
    fn write_stdin(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("stdin pipe unavailable"))?
            .write_all(bytes)
    }

    fn finish(mut self: Box<Self>) -> io::Result<PreviousCommandCompletion> {
        self.stdin.take();
        let status = self.child.wait()?;
        let stderr = self
            .stderr_thread
            .join()
            .map_err(|_| io::Error::other("stderr reader failed"))??;
        Ok(PreviousCommandCompletion {
            stderr,
            exit_code: status.code().unwrap_or(1),
        })
    }
}

pub fn run_collector_from_stdio(paths: &ClaudeIntegrationPaths) -> i32 {
    run_collector_from_reader(paths, &mut io::stdin().lock(), &SystemStreamingRunner).exit_code
}

fn read_child_stream(mut stream: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn read_child_stream_bounded(mut stream: impl Read) -> io::Result<Vec<u8>> {
    let mut retained = Vec::with_capacity(MAX_LOG_ENTRY_BYTES);
    let mut buffer = [0_u8; 8192];
    loop {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let remaining = MAX_LOG_ENTRY_BYTES.saturating_sub(retained.len());
        retained.extend_from_slice(&buffer[..read.min(remaining)]);
    }
    Ok(retained)
}

fn current_command(settings: &Value) -> Option<&str> {
    settings
        .get("statusLine")?
        .as_object()?
        .get("command")?
        .as_str()
}

fn current_type(settings: &Value) -> Option<&str> {
    settings
        .get("statusLine")?
        .as_object()?
        .get("type")?
        .as_str()
}

fn validate_metadata(
    metadata: &IntegrationMetadata,
    expected_command: &str,
) -> Result<(), ClaudeIntegrationError> {
    if metadata.schema_version != METADATA_SCHEMA_VERSION
        || metadata.managed_command != expected_command
        || DateTime::parse_from_rfc3339(&metadata.installed_at).is_err()
        || metadata.managed_settings_hash.len() != 64
        || !metadata
            .managed_settings_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(ClaudeIntegrationError::MetadataMismatch);
    }
    let expected_previous = match metadata.previous_status_line.as_ref() {
        Some(Value::Object(object)) => match object.get("command") {
            Some(Value::String(command)) => Some(command.as_str()),
            None => None,
            Some(_) => return Err(ClaudeIntegrationError::MetadataMismatch),
        },
        None => None,
        Some(_) => return Err(ClaudeIntegrationError::MetadataMismatch),
    };
    if metadata.previous_command.as_deref() != expected_previous {
        return Err(ClaudeIntegrationError::MetadataMismatch);
    }
    let expected_status_line = managed_status_line(
        metadata.previous_status_line.clone(),
        &metadata.managed_command,
        metadata.previous_type_absent,
    )?;
    if hash_value(&expected_status_line)? != metadata.managed_settings_hash {
        return Err(ClaudeIntegrationError::MetadataMismatch);
    }
    Ok(())
}

fn pending_install_matches(settings: &Value, metadata: &IntegrationMetadata) -> bool {
    match metadata.previous_status_line.as_ref() {
        None => settings
            .as_object()
            .is_some_and(|object| !object.contains_key("statusLine")),
        Some(Value::Object(_)) => current_command(settings) == metadata.previous_command.as_deref(),
        Some(_) => false,
    }
}

fn previous_settings_match(settings: &Value, metadata: &IntegrationMetadata) -> bool {
    match metadata.previous_status_line.as_ref() {
        None => settings
            .as_object()
            .is_some_and(|object| !object.contains_key("statusLine")),
        Some(Value::Object(object)) => {
            let expected = object.get("command").and_then(Value::as_str);
            current_command(settings) == expected
        }
        Some(_) => false,
    }
}

/// Build the managed statusLine object.
///
/// `insert_type` controls whether `"type": "command"` should be inserted into
/// an existing object that originally lacked a `type` field. When the previous
/// value is `None` (no statusLine at all), `type` is always inserted.
fn managed_status_line(
    previous: Option<Value>,
    command: &str,
    insert_type: bool,
) -> Result<Value, ClaudeIntegrationError> {
    match previous {
        Some(Value::Object(mut object)) => {
            object.insert("command".to_owned(), Value::String(command.to_owned()));
            if insert_type {
                object.insert("type".to_owned(), Value::String("command".to_owned()));
            }
            Ok(Value::Object(object))
        }
        None => Ok(Value::Object(Map::from_iter([
            ("type".to_owned(), Value::String("command".to_owned())),
            ("command".to_owned(), Value::String(command.to_owned())),
        ]))),
        Some(_) => Err(ClaudeIntegrationError::UnsupportedSettings),
    }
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
        return Ok(Value::Object(Map::new()));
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

fn read_settings_or_empty(path: &Path) -> Result<Value, ClaudeIntegrationError> {
    match read_capped(path, MAX_SETTINGS_BYTES)? {
        None => Ok(Value::Object(Map::new())),
        Some(bytes) => {
            let value: Value =
                serde_json::from_slice(&bytes).map_err(|_| ClaudeIntegrationError::Malformed)?;
            if !value.is_object() {
                return Err(ClaudeIntegrationError::UnsupportedSettings);
            }
            Ok(value)
        }
    }
}

fn read_metadata(
    paths: &ClaudeIntegrationPaths,
) -> Result<IntegrationMetadata, ClaudeIntegrationError> {
    let bytes = read_capped(&paths.metadata_path, MAX_METADATA_BYTES)?
        .ok_or(ClaudeIntegrationError::MetadataMismatch)?;
    serde_json::from_slice(&bytes).map_err(|_| ClaudeIntegrationError::Malformed)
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

fn hash_value(value: &Value) -> Result<String, ClaudeIntegrationError> {
    let bytes = serde_json::to_vec(value).map_err(|_| ClaudeIntegrationError::Malformed)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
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

fn append_bounded_log(path: &Path, stderr: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let entry = &stderr[..stderr.len().min(MAX_LOG_ENTRY_BYTES)];
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    file.lock_exclusive()?;
    let result = (|| {
        let current_length = file.metadata()?.len();
        if current_length.saturating_add(entry.len() as u64) > MAX_LOG_BYTES {
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
        } else {
            file.seek(SeekFrom::End(0))?;
        }
        file.write_all(entry)?;
        file.flush()
    })();
    let unlock_result = FileExt::unlock(&file);
    result.and(unlock_result)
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
