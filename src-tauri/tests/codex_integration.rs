// Integration tests for the Codex app-server JSON-RPC client.
// Uses a fake in-process transport — no real `codex` binary required.

use ai_agent_hud_lib::domain::{LimitKind, ProviderStatus};
use ai_agent_hud_lib::provider::codex::{CodexAdapter, FakeCodexServer};
use ai_agent_hud_lib::provider::{AdapterError, ProviderAdapter};

// ---------------------------------------------------------------------------
// Handshake sequence
// ---------------------------------------------------------------------------

#[tokio::test]
async fn handshake_sends_initialize_initialized_then_rate_limits_read() {
    let fixture = include_str!("fixtures/codex-rate-limits.json");
    let server = FakeCodexServer::new().with_rate_limits_response(fixture);
    let adapter = CodexAdapter::with_fake_server(server).await;

    // Trigger handshake by calling refresh (which performs initial rate limits read)
    let _ = adapter.refresh().await;

    let sent = adapter.take_sent_messages().await;

    assert!(
        sent.len() >= 3,
        "expected at least 3 messages, got {}",
        sent.len()
    );

    // 1st: initialize request
    let init = &sent[0];
    assert_eq!(
        init["method"], "initialize",
        "first message must be initialize"
    );
    assert!(init.get("id").is_some(), "initialize must have an id");

    // 2nd: initialized notification (no id)
    let initialized = &sent[1];
    assert_eq!(
        initialized["method"], "initialized",
        "second message must be initialized"
    );
    assert!(
        initialized.get("id").is_none(),
        "initialized notification must not have an id"
    );

    // 3rd: account/rateLimits/read request
    let rate_limits = &sent[2];
    assert_eq!(
        rate_limits["method"], "account/rateLimits/read",
        "third message must be account/rateLimits/read"
    );
    assert!(
        rate_limits.get("id").is_some(),
        "rateLimits/read must have an id"
    );
}

// ---------------------------------------------------------------------------
// Rate limits response → ProviderSnapshot mapping
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rate_limits_response_maps_to_provider_snapshot() {
    let fixture = include_str!("fixtures/codex-rate-limits.json");
    let server = FakeCodexServer::new().with_rate_limits_response(fixture);
    let adapter = CodexAdapter::with_fake_server(server).await;

    let snapshot = adapter.refresh().await.expect("expected Ok snapshot");

    assert_eq!(snapshot.status, ProviderStatus::Ready);
    assert_eq!(snapshot.limits.len(), 2);

    let five_hour = snapshot
        .limits
        .iter()
        .find(|l| l.kind == LimitKind::FiveHour)
        .expect("expected FiveHour limit");
    assert_eq!(five_hour.used_percentage, 45.0);
    assert_eq!(five_hour.window_duration_minutes, Some(300));

    let weekly = snapshot
        .limits
        .iter()
        .find(|l| l.kind == LimitKind::Weekly)
        .expect("expected Weekly limit");
    assert_eq!(weekly.used_percentage, 23.0);
    assert_eq!(weekly.window_duration_minutes, Some(10080));
}

// ---------------------------------------------------------------------------
// Push notification updates cached snapshot
// ---------------------------------------------------------------------------

#[tokio::test]
async fn push_notification_updates_cached_snapshot() {
    let fixture = include_str!("fixtures/codex-rate-limits.json");
    let server = FakeCodexServer::new()
        .with_rate_limits_response(fixture)
        .with_push_notification(serde_json::json!({
            "jsonrpc": "2.0",
            "method": "account/rateLimits/updated",
            "params": {
                "primary": {
                    "usedPercent": 88.0,
                    "resetsAt": 1785081600,
                    "windowDurationMinutes": 300
                }
            }
        }));
    let adapter = CodexAdapter::with_fake_server(server).await;

    // Initial refresh to populate cache
    let _ = adapter.refresh().await;

    // Wait for the push notification to be processed by the background actor.
    // We watch the snapshot channel for a change rather than sleeping.
    let mut rx = adapter.snapshot_receiver();
    tokio::time::timeout(tokio::time::Duration::from_secs(1), rx.changed())
        .await
        .expect("timed out waiting for push notification to be processed")
        .expect("snapshot channel closed unexpectedly");

    let snapshot = adapter
        .refresh()
        .await
        .expect("expected Ok snapshot after push");

    let five_hour = snapshot
        .limits
        .iter()
        .find(|l| l.kind == LimitKind::FiveHour)
        .expect("expected FiveHour limit");
    assert_eq!(
        five_hour.used_percentage, 88.0,
        "FiveHour must be updated by push notification"
    );

    let weekly = snapshot
        .limits
        .iter()
        .find(|l| l.kind == LimitKind::Weekly)
        .expect("Weekly limit must remain");
    assert_eq!(
        weekly.used_percentage, 23.0,
        "Weekly must remain unchanged after push"
    );
}

// ---------------------------------------------------------------------------
// Request timeout → AdapterError::Timeout
// ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn request_timeout_returns_unavailable() {
    // Server that never responds to rateLimits/read (stays alive, never closes)
    let server = FakeCodexServer::new().with_rate_limits_response_delayed();
    let adapter = CodexAdapter::with_fake_server(server).await;

    // Advance time past the 5-second timeout
    tokio::time::advance(tokio::time::Duration::from_secs(6)).await;

    let result = adapter.refresh().await;

    assert!(
        matches!(result, Err(AdapterError::Timeout)),
        "expected Timeout, got {:?}",
        result
    );
}
