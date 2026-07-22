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

#[tokio::test]
async fn consecutive_refreshes_send_new_reads_and_return_fresh_rate_limits() {
    let initial = include_str!("fixtures/codex-rate-limits.json");
    let updated_46 = r#"{
        "primary": {
            "usedPercent": 46.0,
            "resetsAt": 1785092400,
            "windowDurationMinutes": 300
        },
        "secondary": {
            "usedPercent": 23.0,
            "resetsAt": 1785342600,
            "windowDurationMinutes": 10080
        }
    }"#;
    let updated_47 = updated_46
        .replace("46.0", "47.0")
        .replace("1785092400", "1785103200");
    let server = FakeCodexServer::new().with_rate_limits_responses([
        initial,
        updated_46,
        updated_47.as_str(),
    ]);
    let adapter = CodexAdapter::with_fake_server(server).await;

    let mut snapshots = adapter.snapshot_receiver();
    snapshots
        .changed()
        .await
        .expect("handshake must publish its initial snapshot");
    let initial_snapshot = snapshots
        .borrow()
        .clone()
        .expect("handshake must publish a result")
        .expect("handshake must succeed");
    let first_refresh = adapter.refresh().await.expect("first refresh must succeed");
    let second_refresh = adapter
        .refresh()
        .await
        .expect("second refresh must succeed");

    let limits = [&initial_snapshot, &first_refresh, &second_refresh].map(|snapshot| {
        snapshot
            .limits
            .iter()
            .find(|limit| limit.kind == LimitKind::FiveHour)
            .expect("snapshot must have a five-hour limit")
    });
    assert_eq!(
        limits.map(|limit| limit.used_percentage),
        [45.0, 46.0, 47.0]
    );
    assert_eq!(
        limits.map(|limit| limit.resets_at.as_deref()),
        [
            Some("2026-07-26T16:00:00+00:00"),
            Some("2026-07-26T19:00:00+00:00"),
            Some("2026-07-26T22:00:00+00:00"),
        ]
    );

    let sent = adapter.take_sent_messages().await;
    let read_count = sent
        .iter()
        .filter(|message| message["method"] == "account/rateLimits/read")
        .count();
    assert_eq!(
        read_count, 3,
        "handshake plus each refresh must send a read"
    );
}

#[tokio::test]
async fn concurrent_refreshes_route_each_response_to_its_caller() {
    let initial = include_str!("fixtures/codex-rate-limits.json");
    let response_46 = initial.replace("45.0", "46.0");
    let response_47 = initial.replace("45.0", "47.0");
    let server = FakeCodexServer::new().with_rate_limits_responses([
        initial,
        response_46.as_str(),
        response_47.as_str(),
    ]);
    let adapter = CodexAdapter::with_fake_server(server).await;

    let (first, second) = tokio::join!(adapter.refresh(), adapter.refresh());
    let mut percentages = [first, second].map(|result| {
        result
            .expect("concurrent refresh must succeed")
            .limits
            .into_iter()
            .find(|limit| limit.kind == LimitKind::FiveHour)
            .expect("snapshot must have a five-hour limit")
            .used_percentage
    });
    percentages.sort_by(f64::total_cmp);
    assert_eq!(percentages, [46.0, 47.0]);

    let read_count = adapter
        .take_sent_messages()
        .await
        .into_iter()
        .filter(|message| message["method"] == "account/rateLimits/read")
        .count();
    assert_eq!(
        read_count, 3,
        "handshake plus both callers must send a read"
    );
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

    // Wait for the push notification to be processed by the background actor.
    // We watch the snapshot channel for a change rather than sleeping.
    let mut rx = adapter.snapshot_receiver();
    tokio::time::timeout(tokio::time::Duration::from_secs(1), rx.changed())
        .await
        .expect("timed out waiting for push notification to be processed")
        .expect("snapshot channel closed unexpectedly");

    let snapshot = rx
        .borrow()
        .clone()
        .expect("push must publish a snapshot")
        .expect("push snapshot must be valid");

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
async fn repeated_post_handshake_refresh_timeouts_prune_closed_replies() {
    let fixture = include_str!("fixtures/codex-rate-limits.json");
    let server = FakeCodexServer::new()
        .with_rate_limits_response(fixture)
        .with_post_handshake_rate_limits_delayed();
    let adapter = CodexAdapter::with_fake_server(server).await;

    let mut snapshots = adapter.snapshot_receiver();
    snapshots.changed().await.expect("handshake must complete");
    assert!(matches!(snapshots.borrow().as_ref(), Some(Ok(_))));

    for _ in 0..3 {
        let result = adapter.refresh().await;
        assert!(matches!(result, Err(AdapterError::Timeout)));
        let (_, active_refreshes) = adapter.pending_request_counts().await;
        assert!(
            active_refreshes <= 1,
            "closed timed-out replies must be pruned, got {active_refreshes}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn failed_handshake_cleans_pending_rate_limit_request() {
    let server = FakeCodexServer::new().with_rate_limits_response_delayed();
    let adapter = CodexAdapter::with_fake_server(server).await;
    let mut snapshots = adapter.snapshot_receiver();
    snapshots
        .changed()
        .await
        .expect("failed handshake must publish an error");

    assert!(matches!(
        snapshots.borrow().as_ref(),
        Some(Err(AdapterError::Timeout))
    ));
    assert_eq!(adapter.pending_request_counts().await.0, 0);
}
