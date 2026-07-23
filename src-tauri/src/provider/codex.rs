//! Codex app-server JSON-RPC client.
//!
//! Connects to `codex app-server --stdio` over JSONL stdio and polls
//! `account/rateLimits/read` to produce a [`ProviderSnapshot`].
//!
//! The real implementation spawns the process; tests inject a
//! [`FakeCodexServer`] via [`CodexAdapter::with_fake_server`].

use std::sync::Arc;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use chrono::{TimeZone, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, watch, Mutex};
use tokio::time::{timeout, Duration};

use crate::domain::{LimitKind, ProviderSnapshot, UsageLimit};
use crate::provider::{AdapterError, ProviderAdapter, RefreshMode};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const MAX_LINE_BYTES: usize = 1024 * 1024; // 1 MiB
const REQUEST_TIMEOUT_SECS: u64 = 5;

/// Backoff schedule for reconnection (seconds).
const BACKOFF_SCHEDULE_SECS: &[u64] = &[0, 5, 15, 30, 60, 120];

/// Build the command that launches `codex app-server --stdio`.
///
/// On Windows the `codex` on `PATH` is typically an npm shim (`codex.cmd`, a
/// batch file) or a Git-Bash script — there is usually no `codex.exe` on
/// `PATH`. Rust's `Command` only appends `.exe` when resolving a bare program
/// name, so `Command::new("codex")` fails to find the `.cmd` shim and the
/// adapter would wrongly report `not_installed`. Routing through `cmd /C` lets
/// the shell resolve the command via `PATHEXT`, matching how a terminal runs it.
fn codex_command() -> tokio::process::Command {
    use std::process::Stdio;

    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/C", "codex", "app-server", "--stdio"]);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = tokio::process::Command::new("codex");
        cmd.args(["app-server", "--stdio"]);
        cmd
    };

    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    // Suppress the console window flash on Windows (applies to the `cmd` host too).
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.as_std_mut().creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    cmd
}

// ---------------------------------------------------------------------------
// Wire types (deserialization)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RateLimitWindow {
    pub used_percent: f64,
    pub resets_at: i64,
    // codex ≥ 0.144 renamed `windowDurationMinutes` → `windowDurationMins`.
    #[serde(rename = "windowDurationMins", alias = "windowDurationMinutes")]
    pub window_duration_minutes: u32,
}

/// A sparse window used for notification merging — all fields are optional so
/// that a partial notification (e.g. only `usedPercent`) doesn't lose data.
#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PartialRateLimitWindow {
    pub used_percent: Option<f64>,
    pub resets_at: Option<i64>,
    #[serde(rename = "windowDurationMins", alias = "windowDurationMinutes")]
    pub window_duration_minutes: Option<u32>,
}

/// The `account/rateLimits/read` result envelope. codex ≥ 0.144 nests the
/// windows under `rateLimits` (older builds returned `primary`/`secondary` at
/// the top level, which the `#[serde(flatten)]`-free `Option` fields tolerate).
#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RateLimitsReadResult {
    pub rate_limits: Option<RateLimitsResult>,
    // Back-compat with the old flat shape: `primary`/`secondary` at top level.
    #[serde(default)]
    pub primary: Option<RateLimitWindow>,
    #[serde(default)]
    pub secondary: Option<RateLimitWindow>,
}

impl RateLimitsReadResult {
    /// Collapse the envelope into a canonical [`RateLimitsResult`], accepting
    /// either the nested (`rateLimits`) or the legacy flat shape.
    fn into_rate_limits(self) -> RateLimitsResult {
        self.rate_limits.unwrap_or(RateLimitsResult {
            primary: self.primary,
            secondary: self.secondary,
        })
    }
}

#[derive(Debug, Deserialize, Clone)]
pub(crate) struct RateLimitsResult {
    pub primary: Option<RateLimitWindow>,
    pub secondary: Option<RateLimitWindow>,
}

// ---------------------------------------------------------------------------
// Mapping helpers (pure – unit-tested below)
// ---------------------------------------------------------------------------

pub(crate) fn map_rate_limits(result: &RateLimitsResult) -> Result<Vec<UsageLimit>, AdapterError> {
    let mut limits = Vec::with_capacity(2);

    for window in [result.primary.as_ref(), result.secondary.as_ref()]
        .into_iter()
        .flatten()
    {
        limits.push(map_window(window).map_err(|_| AdapterError::ParseFailed)?);
    }

    Ok(limits)
}

/// codex reports `primary`/`secondary` without a stable position→kind mapping —
/// an account may expose only its weekly window as `primary`. Derive the kind
/// from the window's duration instead: a day or longer is the weekly limit,
/// anything shorter is the 5-hour limit.
fn kind_for_duration(window_duration_minutes: u32) -> LimitKind {
    if window_duration_minutes >= 1440 {
        LimitKind::Weekly
    } else {
        LimitKind::FiveHour
    }
}

fn map_window(w: &RateLimitWindow) -> Result<UsageLimit, crate::domain::DomainError> {
    let resets_at = Utc
        .timestamp_opt(w.resets_at, 0)
        .single()
        .map(|dt| dt.to_rfc3339());

    UsageLimit::new(
        kind_for_duration(w.window_duration_minutes),
        w.used_percent,
        resets_at,
        Some(w.window_duration_minutes),
    )
}

/// Merge a sparse `account/rateLimits/updated` notification into an existing
/// `RateLimitsResult`.  Fields present in `update` overwrite those in `base`;
/// fields absent in `update` are left untouched.
///
/// Handles field-level sparseness: a notification with only `usedPercent` will
/// update only that field, preserving `resetsAt` and `windowDurationMinutes`
/// from the cached value.
pub(crate) fn merge_update(base: &mut RateLimitsResult, update: &Value) {
    // codex ≥ 0.144 nests the windows under `rateLimits`; older builds sent
    // them at the top level. Accept either.
    let update = update.get("rateLimits").unwrap_or(update);
    if let Some(partial) = update
        .get("primary")
        .and_then(|v| serde_json::from_value::<PartialRateLimitWindow>(v.clone()).ok())
    {
        let window = base.primary.get_or_insert(RateLimitWindow {
            used_percent: 0.0,
            resets_at: 0,
            window_duration_minutes: 0,
        });
        if let Some(v) = partial.used_percent {
            window.used_percent = v;
        }
        if let Some(v) = partial.resets_at {
            window.resets_at = v;
        }
        if let Some(v) = partial.window_duration_minutes {
            window.window_duration_minutes = v;
        }
    }
    if let Some(partial) = update
        .get("secondary")
        .and_then(|v| serde_json::from_value::<PartialRateLimitWindow>(v.clone()).ok())
    {
        let window = base.secondary.get_or_insert(RateLimitWindow {
            used_percent: 0.0,
            resets_at: 0,
            window_duration_minutes: 0,
        });
        if let Some(v) = partial.used_percent {
            window.used_percent = v;
        }
        if let Some(v) = partial.resets_at {
            window.resets_at = v;
        }
        if let Some(v) = partial.window_duration_minutes {
            window.window_duration_minutes = v;
        }
    }
}

// ---------------------------------------------------------------------------
// Transport trait
// ---------------------------------------------------------------------------

/// Abstraction over reading/writing JSONL lines.
/// Real implementation: child process stdio.
/// Test implementation: in-memory scripted server.
#[async_trait::async_trait]
pub(crate) trait JsonRpcTransport: Send + 'static {
    /// Write a single JSONL line (must include trailing `\n`).
    async fn write_line(&mut self, line: &str) -> std::io::Result<()>;
    /// Read the next JSONL line.  Returns `None` on EOF.
    async fn read_line(&mut self) -> std::io::Result<Option<String>>;
}

// ---------------------------------------------------------------------------
// ChildTransport — wraps real process stdin/stdout
// ---------------------------------------------------------------------------

struct ChildTransport {
    stdin: ChildStdin,
    stdout: CancellationSafeLineReader<ChildStdout>,
}

struct CancellationSafeLineReader<R> {
    inner: BufReader<R>,
    buffer: Vec<u8>,
}

impl<R: AsyncRead + Unpin> CancellationSafeLineReader<R> {
    fn new(reader: R) -> Self {
        Self {
            inner: BufReader::new(reader),
            buffer: Vec::new(),
        }
    }

    async fn read_line(&mut self) -> std::io::Result<Option<String>> {
        let bytes_read = self.inner.read_until(b'\n', &mut self.buffer).await?;
        if bytes_read == 0 && self.buffer.is_empty() {
            return Ok(None);
        }
        let line = std::mem::take(&mut self.buffer);
        String::from_utf8(line)
            .map(Some)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }
}

impl ChildTransport {
    fn from_child(child: &mut Child) -> Option<Self> {
        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        Some(Self {
            stdin,
            stdout: CancellationSafeLineReader::new(stdout),
        })
    }
}

#[async_trait::async_trait]
impl JsonRpcTransport for ChildTransport {
    async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await
    }

    async fn read_line(&mut self) -> std::io::Result<Option<String>> {
        self.stdout.read_line().await
    }
}

// ---------------------------------------------------------------------------
// Shared actor state
// ---------------------------------------------------------------------------

struct ActorState {
    next_id: u64,
    pending: HashMap<u64, oneshot::Sender<Value>>,
    active_refreshes: usize,
    cached: Option<RateLimitsResult>,
    /// Messages recorded for test assertions (all written messages).
    /// Kept in production to allow integration-test helpers to compile;
    /// the overhead is negligible (empty Vec in real usage).
    sent: Vec<Value>,
}

impl ActorState {
    fn new() -> Self {
        Self {
            next_id: 1,
            pending: HashMap::new(),
            active_refreshes: 0,
            cached: None,
            sent: Vec::new(),
        }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

// ---------------------------------------------------------------------------
// CodexAdapter
// ---------------------------------------------------------------------------

/// Adapter that reads Codex rate limits from `codex app-server --stdio`.
pub struct CodexAdapter {
    /// Shared actor state; used by test-helper methods (`take_sent_messages`).
    state: Arc<Mutex<ActorState>>,
    /// Watch channel for the latest snapshot result, including push updates.
    snapshot_rx: watch::Receiver<Option<Result<ProviderSnapshot, AdapterError>>>,
    command_tx: mpsc::Sender<ActorCommand>,
    not_installed: bool,
    /// Shutdown signal sender; dropping this or sending `true` triggers graceful shutdown.
    _shutdown_tx: watch::Sender<bool>,
}

enum ActorCommand {
    Refresh {
        reply: oneshot::Sender<Result<ProviderSnapshot, AdapterError>>,
    },
}

impl CodexAdapter {
    /// Create an adapter that spawns the real `codex app-server --stdio`.
    ///
    /// If `codex` is not in PATH (spawn fails), returns a `not_installed` adapter.
    /// If spawn succeeds, starts the actor background task with restart backoff.
    pub fn new() -> Self {
        let (snapshot_tx, snapshot_rx) = watch::channel(None);
        let state = Arc::new(Mutex::new(ActorState::new()));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (command_tx, command_rx) = mpsc::channel(32);

        let spawn_result = codex_command().spawn();

        match spawn_result {
            Err(_) => {
                // codex not in PATH or not installed
                Self {
                    state,
                    snapshot_rx,
                    command_tx,
                    not_installed: true,
                    _shutdown_tx: shutdown_tx,
                }
            }
            Ok(child) => {
                tokio::spawn(run_restart_loop(
                    Arc::clone(&state),
                    snapshot_tx,
                    shutdown_rx,
                    Some(child),
                    command_rx,
                ));
                Self {
                    state,
                    snapshot_rx,
                    command_tx,
                    not_installed: false,
                    _shutdown_tx: shutdown_tx,
                }
            }
        }
    }

    /// Create an adapter backed by a [`FakeCodexServer`] (for tests).
    pub async fn with_fake_server(server: FakeCodexServer) -> Self {
        let (snapshot_tx, snapshot_rx) = watch::channel(None);
        let state = Arc::new(Mutex::new(ActorState::new()));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (command_tx, mut command_rx) = mpsc::channel(32);
        let transport = server.into_transport();
        let actor_state = Arc::clone(&state);
        tokio::spawn(async move {
            run_actor(
                actor_state,
                transport,
                snapshot_tx,
                shutdown_rx,
                &mut command_rx,
            )
            .await
        });
        Self {
            state,
            snapshot_rx,
            command_tx,
            not_installed: false,
            _shutdown_tx: shutdown_tx,
        }
    }

    /// Drain and return all messages sent during the actor's lifetime
    /// (used by integration tests to verify handshake sequence).
    pub async fn take_sent_messages(&self) -> Vec<Value> {
        let mut guard = self.state.lock().await;
        std::mem::take(&mut guard.sent)
    }

    /// Return handshake and post-handshake pending request counts for tests.
    pub async fn pending_request_counts(&self) -> (usize, usize) {
        let guard = self.state.lock().await;
        (guard.pending.len(), guard.active_refreshes)
    }

    /// Return a clone of the snapshot watch receiver.
    /// Used in tests to wait for background updates without sleeping.
    pub fn snapshot_receiver(
        &self,
    ) -> watch::Receiver<Option<Result<ProviderSnapshot, AdapterError>>> {
        self.snapshot_rx.clone()
    }

    /// Request graceful shutdown: signal the actor to close child stdin and exit.
    pub fn shutdown(&self) {
        let _ = self._shutdown_tx.send(true);
    }
}

impl Default for CodexAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl ProviderAdapter for CodexAdapter {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn mode(&self) -> RefreshMode {
        RefreshMode::Poll
    }

    async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError> {
        if self.not_installed {
            return Ok(ProviderSnapshot::not_installed("codex"));
        }

        let request = async {
            let (reply, response) = oneshot::channel();
            self.command_tx
                .send(ActorCommand::Refresh { reply })
                .await
                .map_err(|_| AdapterError::Unavailable)?;
            response.await.map_err(|_| AdapterError::Unavailable)?
        };

        timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS), request)
            .await
            .map_err(|_| AdapterError::Timeout)?
    }
}

// ---------------------------------------------------------------------------
// Restart loop (real process)
// ---------------------------------------------------------------------------

/// Outer loop that restarts the actor after unexpected exit, with exponential backoff.
/// Backoff resets after a successful `account/rateLimits/read` response.
async fn run_restart_loop(
    state: Arc<Mutex<ActorState>>,
    snapshot_tx: watch::Sender<Option<Result<ProviderSnapshot, AdapterError>>>,
    mut shutdown_rx: watch::Receiver<bool>,
    first_child: Option<Child>,
    mut command_rx: mpsc::Receiver<ActorCommand>,
) {
    let mut backoff_index = 0usize;
    let mut child_opt = first_child;

    loop {
        // Check for shutdown signal before each connect attempt
        if *shutdown_rx.borrow() {
            break;
        }

        let mut child = match child_opt.take() {
            Some(c) => c,
            None => {
                // Respawn the process
                match codex_command().spawn() {
                    Ok(c) => c,
                    Err(_) => break, // still not installed or PATH changed
                }
            }
        };

        let transport = match ChildTransport::from_child(&mut child) {
            Some(t) => t,
            None => break,
        };

        // Run actor until it exits or shutdown is requested
        let handshake_succeeded = tokio::select! {
            success = run_actor(
                Arc::clone(&state),
                transport,
                snapshot_tx.clone(),
                shutdown_rx.clone(),
                &mut command_rx,
            ) => {
                // Actor exited (process died); apply backoff and reconnect
                success
            }
            _ = shutdown_rx.changed() => {
                // Graceful shutdown: wait up to 2s for child, then kill
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                break;
            }
        };

        // Reset backoff after successful handshake
        if handshake_succeeded {
            backoff_index = 0;
        }

        // Apply backoff delay before reconnecting
        let secs = BACKOFF_SCHEDULE_SECS
            .get(backoff_index)
            .copied()
            .unwrap_or(120);
        backoff_index = (backoff_index + 1).min(BACKOFF_SCHEDULE_SECS.len() - 1);

        if !wait_for_backoff_or_shutdown(secs, &mut shutdown_rx).await {
            break;
        }
    }
}

async fn wait_for_backoff_or_shutdown(secs: u64, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    if *shutdown_rx.borrow() {
        return false;
    }
    if secs == 0 {
        return true;
    }

    tokio::select! {
        _ = tokio::time::sleep(Duration::from_secs(secs)) => true,
        changed = shutdown_rx.changed() => changed.is_ok() && !*shutdown_rx.borrow(),
    }
}

// ---------------------------------------------------------------------------
// Actor loop
// ---------------------------------------------------------------------------

async fn run_actor<T: JsonRpcTransport>(
    state: Arc<Mutex<ActorState>>,
    mut transport: T,
    snapshot_tx: watch::Sender<Option<Result<ProviderSnapshot, AdapterError>>>,
    mut shutdown_rx: watch::Receiver<bool>,
    command_rx: &mut mpsc::Receiver<ActorCommand>,
) -> bool {
    // --- Handshake ---
    // The actor owns all transport I/O; handshake reads happen sequentially here
    // before the main read loop starts.
    if let Err(e) = do_handshake(&state, &mut transport, &snapshot_tx).await {
        // Signal the error kind so refresh() returns the right variant
        let _ = snapshot_tx.send(Some(Err(e)));
        return false;
    }

    // --- Main read loop: push notifications and ad-hoc responses ---
    // The actor is the sole consumer of transport; responses are routed to
    // pending oneshot senders registered by callers.
    let mut refresh_replies: HashMap<u64, oneshot::Sender<Result<ProviderSnapshot, AdapterError>>> =
        HashMap::new();
    loop {
        let line = tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            command = command_rx.recv() => {
                let Some(ActorCommand::Refresh { reply }) = command else {
                    break;
                };
                refresh_replies.retain(|_, pending_reply| !pending_reply.is_closed());
                state.lock().await.active_refreshes = refresh_replies.len();
                if reply.is_closed() {
                    continue;
                }
                let id = {
                    let mut guard = state.lock().await;
                    guard.next_id()
                };
                let request = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "account/rateLimits/read",
                    "params": {}
                });
                if let Err(error) = send_message(&state, &mut transport, &request).await {
                    let _ = reply.send(Err(error));
                    break;
                }
                refresh_replies.insert(id, reply);
                state.lock().await.active_refreshes = refresh_replies.len();
                continue;
            }
            line = transport.read_line() => match line {
                Ok(Some(line)) => line,
                Ok(None) | Err(_) => break,
            }
        };

        let trimmed = line.trim_end_matches('\n');
        if trimmed.len() > MAX_LINE_BYTES {
            continue; // discard oversized lines
        }

        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };

        // Push notification (no `id` field)
        if msg.get("id").is_none() {
            if msg["method"] == "account/rateLimits/updated" {
                let params = &msg["params"];
                let mut guard = state.lock().await;
                if let Some(cached) = guard.cached.as_mut() {
                    merge_update(cached, params);
                    if let Ok(limits) = map_rate_limits(cached) {
                        let mut snap = ProviderSnapshot::ready("codex", limits);
                        enrich_with_latest_session(&mut snap);
                        let _ = snapshot_tx.send(Some(Ok(snap)));
                    }
                }
            }
            continue;
        }

        // Response to a pending request — route via pending map
        if let Some(id) = msg["id"].as_u64() {
            if let Some(reply) = refresh_replies.remove(&id) {
                state.lock().await.active_refreshes = refresh_replies.len();
                let result = parse_snapshot(msg["result"].clone());
                if let Ok((rate_limits, snapshot)) = &result {
                    {
                        let mut guard = state.lock().await;
                        guard.cached = Some(rate_limits.clone());
                    }
                    let _ = snapshot_tx.send(Some(Ok(snapshot.clone())));
                }
                let _ = reply.send(result.map(|(_, snapshot)| snapshot));
                continue;
            }
            let mut guard = state.lock().await;
            if let Some(tx) = guard.pending.remove(&id) {
                let _ = tx.send(msg["result"].clone());
            }
        }
    }

    for (_, reply) in refresh_replies {
        let _ = reply.send(Err(AdapterError::Unavailable));
    }
    state.lock().await.active_refreshes = 0;

    true
}

fn parse_snapshot(result: Value) -> Result<(RateLimitsResult, ProviderSnapshot), AdapterError> {
    let rate_limits = serde_json::from_value::<RateLimitsReadResult>(result)
        .map_err(|_| AdapterError::ParseFailed)?
        .into_rate_limits();
    let limits = map_rate_limits(&rate_limits)?;
    let mut snapshot = ProviderSnapshot::ready("codex", limits);
    enrich_with_latest_session(&mut snapshot);
    Ok((rate_limits, snapshot))
}

fn enrich_with_latest_session(snapshot: &mut ProviderSnapshot) {
    let Some(context) = latest_session_context() else {
        return;
    };
    snapshot.current_model = context.model;
    if let Some((used_tokens, context_window)) = context.usage {
        snapshot.context_used_tokens = Some(used_tokens);
        snapshot.context_window_tokens = Some(context_window);
        snapshot.context_usage_percentage =
            Some((used_tokens as f64 / context_window as f64 * 100.0).min(100.0));
    }
}

struct SessionContext {
    model: Option<String>,
    usage: Option<(u64, u64)>,
}

fn latest_session_context() -> Option<SessionContext> {
    let root = PathBuf::from(std::env::var_os("USERPROFILE")?)
        .join(".codex")
        .join("sessions");
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    collect_newest_session(&root, &mut newest);
    let (_, path) = newest?;
    let contents = fs::read_to_string(path).ok()?;
    let mut model = None;
    let mut usage = None;
    for line in contents.lines().rev() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if model.is_none() && value["type"] == "turn_context" {
            model = value["payload"]["model"].as_str().map(str::to_owned);
        }
        if usage.is_none() && value["type"] == "event_msg" {
            let info = &value["payload"]["info"];
            usage = info["last_token_usage"]["total_tokens"]
                .as_u64()
                .zip(info["model_context_window"].as_u64());
        }
        if model.is_some() && usage.is_some() {
            break;
        }
    }
    if model.is_none() && usage.is_none() {
        None
    } else {
        Some(SessionContext { model, usage })
    }
}

fn collect_newest_session(dir: &Path, newest: &mut Option<(SystemTime, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_newest_session(&path, newest);
            continue;
        }
        if path.extension().and_then(|v| v.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if newest.as_ref().is_none_or(|(time, _)| modified > *time) {
            *newest = Some((modified, path));
        }
    }
}

// ---------------------------------------------------------------------------
// Handshake
// ---------------------------------------------------------------------------

/// Perform the JSON-RPC handshake:
///   1. Send `initialize` → read response
///   2. Send `initialized` notification
///   3. Send `account/rateLimits/read` → read response (with timeout)
///   4. Cache result and publish initial snapshot
///
/// Responses are read directly by this function (actor task owns the transport).
/// The pending map is properly wired for post-handshake requests handled by the
/// main actor loop.
async fn do_handshake<T: JsonRpcTransport>(
    state: &Arc<Mutex<ActorState>>,
    transport: &mut T,
    snapshot_tx: &watch::Sender<Option<Result<ProviderSnapshot, AdapterError>>>,
) -> Result<(), AdapterError> {
    // 1. Send initialize request
    let init_id = {
        let mut guard = state.lock().await;
        guard.next_id()
    };
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": init_id,
        "method": "initialize",
        "params": {
            // codex ≥ 0.144 requires `clientInfo`; a missing field is rejected
            // with -32600 and every later request fails with "Not initialized".
            "clientInfo": {
                "name": "ai-agent-hud",
                "title": "AI Agent HUD",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    });
    send_message(state, transport, &init_req).await?;

    // 2. Read initialize response (direct read; actor owns transport)
    let _init_resp = read_line_json(transport).await?;

    // 3. Send initialized notification (no id)
    let initialized_notif = json!({
        "jsonrpc": "2.0",
        "method": "initialized",
        "params": {}
    });
    send_message(state, transport, &initialized_notif).await?;

    // 4. Send account/rateLimits/read request; register oneshot in pending map
    // so that if the main loop picks up the response later it can route correctly.
    let (rate_tx, rate_rx) = oneshot::channel::<Value>();
    let rate_id = {
        let mut guard = state.lock().await;
        let id = guard.next_id();
        guard.pending.insert(id, rate_tx);
        id
    };
    let rate_req = json!({
        "jsonrpc": "2.0",
        "id": rate_id,
        "method": "account/rateLimits/read",
        "params": {}
    });
    let operation = async {
        send_message(state, transport, &rate_req).await?;

        // 5. Read rate limits response with timeout. We read directly here
        // because the actor still exclusively owns the transport.
        timeout(
            Duration::from_secs(REQUEST_TIMEOUT_SECS),
            read_response_with_id(state, transport, rate_id),
        )
        .await
        .map_err(|_| AdapterError::Timeout)?
        .map_err(|_| AdapterError::Unavailable)
    }
    .await;

    // Clean up on every exit path: write error, read error, timeout, or success.
    state.lock().await.pending.remove(&rate_id);
    let result_val = operation?;

    // The oneshot sender was inserted for routing consistency; discard the receiver.
    drop(rate_rx);

    // Parse and cache the result
    let (rate_limits, snap) = parse_snapshot(result_val)?;

    {
        let mut guard = state.lock().await;
        guard.cached = Some(rate_limits);
    }
    let _ = snapshot_tx.send(Some(Ok(snap)));

    Ok(())
}

/// Read lines from the transport until a response with `target_id` arrives.
/// Along the way, any other responses are routed to their pending oneshot senders.
/// Returns the `result` field of the matching response.
async fn read_response_with_id<T: JsonRpcTransport>(
    state: &Arc<Mutex<ActorState>>,
    transport: &mut T,
    target_id: u64,
) -> Result<Value, AdapterError> {
    loop {
        let line = transport
            .read_line()
            .await
            .map_err(|_| AdapterError::Unavailable)?
            .ok_or(AdapterError::Unavailable)?;

        let trimmed = line.trim_end_matches('\n');
        if trimmed.len() > MAX_LINE_BYTES {
            continue;
        }

        let msg: Value = serde_json::from_str(trimmed).map_err(|_| AdapterError::ParseFailed)?;

        if let Some(id) = msg["id"].as_u64() {
            let result = msg["result"].clone();
            // Route to pending oneshot (removes from map, so the main loop won't double-deliver)
            {
                let mut guard = state.lock().await;
                if let Some(tx) = guard.pending.remove(&id) {
                    let _ = tx.send(result.clone());
                }
            }
            if id == target_id {
                return Ok(result);
            }
        }
        // Skip notifications during handshake
    }
}

/// Read a single JSON line from the transport.
async fn read_line_json<T: JsonRpcTransport>(transport: &mut T) -> Result<Value, AdapterError> {
    loop {
        let line = transport
            .read_line()
            .await
            .map_err(|_| AdapterError::Unavailable)?
            .ok_or(AdapterError::Unavailable)?;

        let trimmed = line.trim_end_matches('\n');
        if trimmed.len() > MAX_LINE_BYTES {
            continue;
        }

        return serde_json::from_str(trimmed).map_err(|_| AdapterError::ParseFailed);
    }
}

async fn send_message<T: JsonRpcTransport>(
    state: &Arc<Mutex<ActorState>>,
    transport: &mut T,
    msg: &Value,
) -> Result<(), AdapterError> {
    let line = serde_json::to_string(msg).map_err(|_| AdapterError::Unavailable)? + "\n";
    transport
        .write_line(&line)
        .await
        .map_err(|_| AdapterError::Unavailable)?;
    // Record for assertions (integration tests inspect this; no-op in production).
    {
        let mut guard = state.lock().await;
        guard.sent.push(msg.clone());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// FakeCodexServer (for integration tests)
// ---------------------------------------------------------------------------

/// A scripted JSONL server for use in integration tests.
/// It:
///  - responds to the `initialize` request
///  - responds to `account/rateLimits/read` with pre-loaded JSON
///  - optionally sends a push notification after the initial exchange
pub struct FakeCodexServer {
    rate_limits_json: std::collections::VecDeque<String>,
    push_notification: Option<Value>,
    remaining_rate_limit_responses: Option<usize>,
}

impl Default for FakeCodexServer {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeCodexServer {
    pub fn new() -> Self {
        Self {
            rate_limits_json: std::collections::VecDeque::new(),
            push_notification: None,
            remaining_rate_limit_responses: None,
        }
    }

    /// Set the JSON payload to return as the `account/rateLimits/read` result.
    pub fn with_rate_limits_response(mut self, json: &str) -> Self {
        self.rate_limits_json.push_back(json.to_owned());
        self
    }

    /// Set successive JSON payloads returned by `account/rateLimits/read`.
    /// Once exhausted, the final payload is repeated for later reads.
    pub fn with_rate_limits_responses<'a>(
        mut self,
        responses: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        self.rate_limits_json = responses
            .into_iter()
            .map(str::to_owned)
            .collect::<std::collections::VecDeque<_>>();
        self
    }

    /// After the initial exchange, send this push notification.
    pub fn with_push_notification(mut self, notif: Value) -> Self {
        self.push_notification = Some(notif);
        self
    }

    /// Never respond to `account/rateLimits/read` (to trigger timeout).
    /// The connection stays alive so that a Timeout (not EOF/Unavailable) is returned.
    pub fn with_rate_limits_response_delayed(mut self) -> Self {
        self.remaining_rate_limit_responses = Some(0);
        self
    }

    /// Respond to the handshake read, then leave all refresh reads unanswered.
    pub fn with_post_handshake_rate_limits_delayed(mut self) -> Self {
        self.remaining_rate_limit_responses = Some(1);
        self
    }

    pub(crate) fn into_transport(self) -> FakeTransport {
        FakeTransport::new(self)
    }
}

// ---------------------------------------------------------------------------
// FakeTransport
// ---------------------------------------------------------------------------

/// In-memory transport backed by a scripted server state machine.
pub struct FakeTransport {
    /// Lines the fake server will return (pre-loaded queue).
    to_send: Arc<Mutex<std::collections::VecDeque<String>>>,
    /// Server scripting state.
    server: Arc<Mutex<FakeServerState>>,
}

struct FakeServerState {
    rate_limits_json: std::collections::VecDeque<String>,
    last_rate_limits_json: Option<String>,
    push_notification: Option<Value>,
    remaining_rate_limit_responses: Option<usize>,
}

impl FakeTransport {
    fn new(server: FakeCodexServer) -> Self {
        let state = FakeServerState {
            rate_limits_json: server.rate_limits_json,
            last_rate_limits_json: None,
            push_notification: server.push_notification,
            remaining_rate_limit_responses: server.remaining_rate_limit_responses,
        };
        Self {
            to_send: Arc::new(Mutex::new(std::collections::VecDeque::new())),
            server: Arc::new(Mutex::new(state)),
        }
    }
}

#[async_trait::async_trait]
impl JsonRpcTransport for FakeTransport {
    async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let line_trimmed = line.trim_end_matches('\n');
        let msg: Value = serde_json::from_str(line_trimmed).unwrap_or(Value::Null);

        let mut server = self.server.lock().await;
        let method = msg["method"].as_str().unwrap_or("");

        match method {
            "initialize" => {
                let id = msg["id"].clone();
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {}
                    }
                });
                self.to_send
                    .lock()
                    .await
                    .push_back(serde_json::to_string(&resp).unwrap() + "\n");
            }
            "initialized" => {
                // No response for notifications
            }
            "account/rateLimits/read" if server.remaining_rate_limit_responses != Some(0) => {
                if let Some(remaining) = server.remaining_rate_limit_responses.as_mut() {
                    *remaining -= 1;
                }
                let id = msg["id"].clone();
                let response = server
                    .rate_limits_json
                    .pop_front()
                    .or_else(|| server.last_rate_limits_json.clone());
                if let Some(response) = response.as_ref() {
                    server.last_rate_limits_json = Some(response.clone());
                }
                let result_val: Value = response
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or(json!({}));
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result_val
                });
                let mut queue = self.to_send.lock().await;
                queue.push_back(serde_json::to_string(&resp).unwrap() + "\n");

                // Append push notification after rate limits response
                if let Some(notif) = server.push_notification.take() {
                    queue.push_back(serde_json::to_string(&notif).unwrap() + "\n");
                }
            }
            // When never_respond_to_rate_limits: stay alive (never push anything),
            // so the timeout fires rather than EOF causing Unavailable.
            _ => {}
        }

        Ok(())
    }

    async fn read_line(&mut self) -> std::io::Result<Option<String>> {
        // Poll the send queue; if empty, yield briefly and retry.
        // Never return None (EOF) — the connection stays open so timeouts work correctly.
        loop {
            {
                let mut queue = self.to_send.lock().await;
                if let Some(line) = queue.pop_front() {
                    return Ok(Some(line));
                }
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fragmented_line_survives_interleaved_command_cancellation() {
        let (mut writer, reader) = tokio::io::duplex(256);
        let mut reader = CancellationSafeLineReader::new(reader);
        writer
            .write_all(br#"{"jsonrpc":"2.0","id":7,"res"#)
            .await
            .unwrap();

        let (command_tx, mut command_rx) = mpsc::channel(1);
        tokio::spawn(async move {
            tokio::task::yield_now().await;
            command_tx.send(()).await.unwrap();
        });
        tokio::select! {
            biased;
            line = reader.read_line() => panic!("fragment unexpectedly completed: {line:?}"),
            command = command_rx.recv() => assert_eq!(command, Some(())),
        }

        writer.write_all(b"ult\":{}}\n").await.unwrap();
        let line = reader.read_line().await.unwrap().unwrap();
        assert_eq!(
            line,
            r#"{"jsonrpc":"2.0","id":7,"result":{}}"#.to_owned() + "\n"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn reconnect_backoff_is_interrupted_by_shutdown() {
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        shutdown_tx.send(true).unwrap();
        let started_at = tokio::time::Instant::now();

        assert!(!wait_for_backoff_or_shutdown(120, &mut shutdown_rx).await);
        assert_eq!(tokio::time::Instant::now(), started_at);
    }

    #[test]
    fn maps_primary_and_secondary_windows_to_limits() {
        let json = include_str!("../../tests/fixtures/codex-rate-limits.json");
        let result: RateLimitsResult = serde_json::from_str(json).unwrap();
        let limits = map_rate_limits(&result).unwrap();

        assert_eq!(limits.len(), 2);

        let five_hour = limits
            .iter()
            .find(|l| l.kind == LimitKind::FiveHour)
            .unwrap();
        assert_eq!(five_hour.used_percentage, 45.0);
        assert_eq!(five_hour.window_duration_minutes, Some(300));

        let weekly = limits.iter().find(|l| l.kind == LimitKind::Weekly).unwrap();
        assert_eq!(weekly.used_percentage, 23.0);
        assert_eq!(weekly.window_duration_minutes, Some(10080));
    }

    #[test]
    fn absent_primary_produces_only_weekly_limit() {
        let json = r#"{"primary": null, "secondary": {"usedPercent": 23.0, "resetsAt": 1785342600, "windowDurationMinutes": 10080}}"#;
        let result: RateLimitsResult = serde_json::from_str(json).unwrap();
        let limits = map_rate_limits(&result).unwrap();

        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].kind, LimitKind::Weekly);
    }

    #[test]
    fn sparse_update_merges_without_clearing_other_fields() {
        let base_json = include_str!("../../tests/fixtures/codex-rate-limits.json");
        let mut cached: RateLimitsResult = serde_json::from_str(base_json).unwrap();

        // Sparse update: only primary.usedPercent — no resetsAt or windowDurationMinutes
        let update = json!({
            "primary": {
                "usedPercent": 60.0
            }
        });
        merge_update(&mut cached, &update);

        let limits = map_rate_limits(&cached).unwrap();
        let five_hour = limits
            .iter()
            .find(|l| l.kind == LimitKind::FiveHour)
            .unwrap();
        assert_eq!(five_hour.used_percentage, 60.0);
        // resetsAt and windowDurationMinutes must be preserved from prior state
        assert_eq!(
            five_hour.window_duration_minutes,
            Some(300),
            "window_duration_minutes must be preserved"
        );

        let weekly = limits.iter().find(|l| l.kind == LimitKind::Weekly).unwrap();
        assert_eq!(weekly.used_percentage, 23.0, "Weekly must remain unchanged");
    }

    #[test]
    fn parses_nested_envelope_and_maps_by_window_duration() {
        // Real codex ≥ 0.144 shape: windows nested under `rateLimits`, field
        // renamed to `windowDurationMins`, and `primary` may actually be the
        // weekly window (10080 min) with `secondary` null.
        let raw = r#"{"rateLimits":{"limitId":"codex","primary":{"usedPercent":98,"windowDurationMins":10080,"resetsAt":1785054878},"secondary":null,"planType":"plus"}}"#;
        let result = serde_json::from_str::<RateLimitsReadResult>(raw)
            .unwrap()
            .into_rate_limits();
        let limits = map_rate_limits(&result).unwrap();

        assert_eq!(limits.len(), 1);
        // Mapped by duration, not position: a 10080-minute window is Weekly even
        // though codex returned it as `primary`.
        assert_eq!(limits[0].kind, LimitKind::Weekly);
        assert_eq!(limits[0].used_percentage, 98.0);
        assert_eq!(limits[0].window_duration_minutes, Some(10080));
    }

    #[test]
    fn used_percent_maps_directly_to_used_percentage() {
        for pct in [0.0_f64, 100.0, 73.5] {
            let result = RateLimitsResult {
                primary: Some(RateLimitWindow {
                    used_percent: pct,
                    resets_at: 1785081600,
                    window_duration_minutes: 300,
                }),
                secondary: None,
            };
            let limits = map_rate_limits(&result).unwrap();
            assert_eq!(limits[0].used_percentage, pct);
        }
    }
}
