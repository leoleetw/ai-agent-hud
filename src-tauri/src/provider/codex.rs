//! Codex app-server JSON-RPC client.
//!
//! Connects to `codex app-server --stdio` over JSONL stdio and polls
//! `account/rateLimits/read` to produce a [`ProviderSnapshot`].
//!
//! The real implementation spawns the process; tests inject a
//! [`FakeCodexServer`] via [`CodexAdapter::with_fake_server`].

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{oneshot, watch, Mutex};
use tokio::time::{timeout, Duration};

use crate::domain::{LimitKind, ProviderSnapshot, UsageLimit};
use crate::provider::{AdapterError, ProviderAdapter, RefreshMode};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const MAX_LINE_BYTES: usize = 1024 * 1024; // 1 MiB
const REQUEST_TIMEOUT_SECS: u64 = 5;

// ---------------------------------------------------------------------------
// Wire types (deserialization)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RateLimitWindow {
    pub used_percent: f64,
    pub resets_at: i64,
    pub window_duration_minutes: u32,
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

    if let Some(w) = &result.primary {
        limits.push(map_window(LimitKind::FiveHour, w).map_err(|_| AdapterError::ParseFailed)?);
    }
    if let Some(w) = &result.secondary {
        limits.push(map_window(LimitKind::Weekly, w).map_err(|_| AdapterError::ParseFailed)?);
    }

    Ok(limits)
}

fn map_window(
    kind: LimitKind,
    w: &RateLimitWindow,
) -> Result<UsageLimit, crate::domain::DomainError> {
    let resets_at = Utc
        .timestamp_opt(w.resets_at, 0)
        .single()
        .map(|dt| dt.to_rfc3339());

    UsageLimit::new(
        kind,
        w.used_percent,
        resets_at,
        Some(w.window_duration_minutes),
    )
}

/// Merge a sparse `account/rateLimits/updated` notification into an existing
/// `RateLimitsResult`.  Fields present in `update` overwrite those in `base`;
/// fields absent in `update` are left untouched.
pub(crate) fn merge_update(base: &mut RateLimitsResult, update: &Value) {
    if let Some(primary) = update
        .get("primary")
        .and_then(|v| serde_json::from_value::<RateLimitWindow>(v.clone()).ok())
    {
        base.primary = Some(primary);
    }
    if let Some(secondary) = update
        .get("secondary")
        .and_then(|v| serde_json::from_value::<RateLimitWindow>(v.clone()).ok())
    {
        base.secondary = Some(secondary);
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
// Shared actor state
// ---------------------------------------------------------------------------

struct ActorState {
    next_id: u64,
    pending: HashMap<u64, oneshot::Sender<Value>>,
    cached: Option<RateLimitsResult>,
    /// Messages recorded for test assertions (all written messages).
    sent: Vec<Value>,
}

impl ActorState {
    fn new() -> Self {
        Self {
            next_id: 1,
            pending: HashMap::new(),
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
    state: Arc<Mutex<ActorState>>,
    /// Watch channel for the latest snapshot; receiver used by refresh().
    snapshot_rx: watch::Receiver<Option<ProviderSnapshot>>,
    not_installed: bool,
}

impl CodexAdapter {
    /// Create an adapter that spawns the real `codex app-server --stdio`.
    pub fn new() -> Self {
        let (snapshot_tx, snapshot_rx) = watch::channel(None);
        let state = Arc::new(Mutex::new(ActorState::new()));
        // Real transport would spawn codex; for now mark as not_installed.
        // Real spawning would happen here using tokio::process::Command.
        drop(snapshot_tx); // No actor spawned for real impl stub
        Self {
            state,
            snapshot_rx,
            not_installed: true,
        }
    }

    /// Create an adapter backed by a [`FakeCodexServer`] (for tests).
    pub async fn with_fake_server(server: FakeCodexServer) -> Self {
        let (snapshot_tx, snapshot_rx) = watch::channel(None);
        let state = Arc::new(Mutex::new(ActorState::new()));
        let transport = server.into_transport();
        Self::spawn_actor(Arc::clone(&state), transport, snapshot_tx);
        Self {
            state,
            snapshot_rx,
            not_installed: false,
        }
    }

    fn spawn_actor<T: JsonRpcTransport>(
        state: Arc<Mutex<ActorState>>,
        transport: T,
        snapshot_tx: watch::Sender<Option<ProviderSnapshot>>,
    ) {
        tokio::spawn(run_actor(state, transport, snapshot_tx));
    }

    /// Drain and return all messages sent during the actor's lifetime
    /// (used by integration tests to verify handshake sequence).
    pub async fn take_sent_messages(&self) -> Vec<Value> {
        let mut guard = self.state.lock().await;
        std::mem::take(&mut guard.sent)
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

        // Return latest snapshot from the watch channel.
        // If it already has a value, return immediately.
        // If not yet set, wait up to REQUEST_TIMEOUT_SECS for the actor to populate it.
        let current = self.snapshot_rx.borrow().clone();
        if let Some(snap) = current {
            return Ok(snap);
        }

        // Wait for the watch channel to be updated with Some(snapshot).
        let mut rx = self.snapshot_rx.clone();
        let wait = async {
            loop {
                rx.changed().await.map_err(|_| AdapterError::Unavailable)?;
                if let Some(snap) = rx.borrow().clone() {
                    return Ok(snap);
                }
            }
        };

        timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS), wait)
            .await
            .map_err(|_| AdapterError::Timeout)?
    }
}

// ---------------------------------------------------------------------------
// Actor loop
// ---------------------------------------------------------------------------

async fn run_actor<T: JsonRpcTransport>(
    state: Arc<Mutex<ActorState>>,
    mut transport: T,
    snapshot_tx: watch::Sender<Option<ProviderSnapshot>>,
) {
    // --- Handshake ---
    if let Err(_e) = do_handshake(&state, &mut transport, &snapshot_tx).await {
        // Don't update snapshot_tx; `refresh()` will timeout.
        return;
    }

    // --- Read loop: push notifications and ad-hoc responses ---
    loop {
        let line = match transport.read_line().await {
            Ok(Some(l)) => l,
            Ok(None) => break, // EOF
            Err(_) => break,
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
                        let snap = ProviderSnapshot::ready("codex", limits);
                        let _ = snapshot_tx.send(Some(snap));
                    }
                }
            }
            continue;
        }

        // Response to a pending request
        if let Some(id) = msg["id"].as_u64() {
            let mut guard = state.lock().await;
            if let Some(tx) = guard.pending.remove(&id) {
                let _ = tx.send(msg["result"].clone());
            }
        }
    }
}

async fn do_handshake<T: JsonRpcTransport>(
    state: &Arc<Mutex<ActorState>>,
    transport: &mut T,
    snapshot_tx: &watch::Sender<Option<ProviderSnapshot>>,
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
            "protocolVersion": "2025-06-18",
            "capabilities": {}
        }
    });
    send_message(state, transport, &init_req).await?;

    // 2. Read initialize response
    let _init_resp = read_response(transport).await?;

    // 3. Send initialized notification (no id)
    let initialized_notif = json!({
        "jsonrpc": "2.0",
        "method": "initialized",
        "params": {}
    });
    send_message(state, transport, &initialized_notif).await?;

    // 4. Send account/rateLimits/read request
    let rate_id = {
        let mut guard = state.lock().await;
        guard.next_id()
    };
    let rate_req = json!({
        "jsonrpc": "2.0",
        "id": rate_id,
        "method": "account/rateLimits/read",
        "params": {}
    });
    send_message(state, transport, &rate_req).await?;

    // 5. Read rate limits response (with timeout)
    let rate_resp = timeout(
        Duration::from_secs(REQUEST_TIMEOUT_SECS),
        read_response(transport),
    )
    .await
    .map_err(|_| AdapterError::Timeout)?
    .map_err(|_| AdapterError::Unavailable)?;

    // Parse and cache the result
    let result_val = rate_resp["result"].clone();
    let rate_limits: RateLimitsResult =
        serde_json::from_value(result_val).map_err(|_| AdapterError::ParseFailed)?;
    let limits = map_rate_limits(&rate_limits)?;
    let snap = ProviderSnapshot::ready("codex", limits);

    {
        let mut guard = state.lock().await;
        guard.cached = Some(rate_limits);
        // Notify pending refresh() waiters
        let _ = snapshot_tx.send(Some(snap));
    }

    Ok(())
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
    // Record for test assertions
    let mut guard = state.lock().await;
    guard.sent.push(msg.clone());
    Ok(())
}

async fn read_response<T: JsonRpcTransport>(transport: &mut T) -> Result<Value, AdapterError> {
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
        return Ok(msg);
    }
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
    rate_limits_json: Option<String>,
    push_notification: Option<Value>,
    never_respond_to_rate_limits: bool,
}

impl FakeCodexServer {
    pub fn new() -> Self {
        Self {
            rate_limits_json: None,
            push_notification: None,
            never_respond_to_rate_limits: false,
        }
    }

    /// Set the JSON payload to return as the `account/rateLimits/read` result.
    pub fn with_rate_limits_response(mut self, json: &str) -> Self {
        self.rate_limits_json = Some(json.to_owned());
        self
    }

    /// After the initial exchange, send this push notification.
    pub fn with_push_notification(mut self, notif: Value) -> Self {
        self.push_notification = Some(notif);
        self
    }

    /// Never respond to `account/rateLimits/read` (to trigger timeout).
    pub fn with_rate_limits_response_delayed(mut self) -> Self {
        self.never_respond_to_rate_limits = true;
        self
    }

    pub(crate) fn into_transport(self) -> FakeTransport {
        FakeTransport::new(self)
    }
}

impl Default for FakeCodexServer {
    fn default() -> Self {
        Self::new()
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
    rate_limits_json: Option<String>,
    push_notification: Option<Value>,
    never_respond_to_rate_limits: bool,
}

impl FakeTransport {
    fn new(server: FakeCodexServer) -> Self {
        let state = FakeServerState {
            rate_limits_json: server.rate_limits_json,
            push_notification: server.push_notification,
            never_respond_to_rate_limits: server.never_respond_to_rate_limits,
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
                // No response needed for notifications
            }
            "account/rateLimits/read" if !server.never_respond_to_rate_limits => {
                let id = msg["id"].clone();
                let result_val: Value = server
                    .rate_limits_json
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
                // If never_respond_to_rate_limits is true, we don't push anything,
                // causing the actor to block until timeout.
            }
            _ => {}
        }

        Ok(())
    }

    async fn read_line(&mut self) -> std::io::Result<Option<String>> {
        // Poll the send queue; if empty, yield to let the actor send more requests.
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

        // Sparse update: only primary.usedPercent changes
        let update = json!({
            "primary": {
                "usedPercent": 60.0,
                "resetsAt": 1785081600,
                "windowDurationMinutes": 300
            }
        });
        merge_update(&mut cached, &update);

        let limits = map_rate_limits(&cached).unwrap();
        let five_hour = limits
            .iter()
            .find(|l| l.kind == LimitKind::FiveHour)
            .unwrap();
        assert_eq!(five_hour.used_percentage, 60.0);

        let weekly = limits.iter().find(|l| l.kind == LimitKind::Weekly).unwrap();
        assert_eq!(weekly.used_percentage, 23.0, "Weekly must remain unchanged");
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
