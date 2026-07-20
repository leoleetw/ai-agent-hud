use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use chrono::{DateTime, Duration, TimeZone, Utc};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Deserialize;
use tokio::{sync::oneshot, task::JoinHandle};

use crate::domain::{DomainError, LimitKind, ProviderSnapshot, ProviderStatus, UsageLimit};
use crate::{
    provider::{AdapterError, ProviderAdapter, RefreshMode},
    supervisor::Supervisor,
};

mod integration;
pub use integration::*;

const MAX_SNAPSHOT_BYTES: usize = 256 * 1024;
const STALE_AFTER: Duration = Duration::minutes(30);

#[derive(Debug, thiserror::Error)]
pub enum ClaudeSnapshotError {
    #[error("Claude snapshot exceeds size limit")]
    TooLarge,
    #[error("Claude snapshot could not be parsed")]
    ParseFailed,
    #[error("Claude snapshot contains invalid data")]
    InvalidData,
    #[error("Claude snapshot storage operation failed")]
    Storage,
    #[error("Claude snapshot watcher operation failed")]
    Watch,
}

impl From<std::io::Error> for ClaudeSnapshotError {
    fn from(_: std::io::Error) -> Self {
        Self::Storage
    }
}

impl From<notify::Error> for ClaudeSnapshotError {
    fn from(_: notify::Error) -> Self {
        Self::Watch
    }
}

impl From<serde_json::Error> for ClaudeSnapshotError {
    fn from(_: serde_json::Error) -> Self {
        Self::ParseFailed
    }
}

impl From<DomainError> for ClaudeSnapshotError {
    fn from(_: DomainError) -> Self {
        Self::InvalidData
    }
}

#[derive(Deserialize)]
struct StatuslineInput {
    version: String,
    rate_limits: Option<RateLimitsInput>,
}

#[derive(Deserialize)]
struct RateLimitsInput {
    five_hour: Option<WindowInput>,
    seven_day: Option<WindowInput>,
}

#[derive(Deserialize)]
struct WindowInput {
    used_percentage: f64,
    resets_at: i64,
}

pub fn parse_statusline(
    raw: &str,
    now: DateTime<Utc>,
) -> Result<ProviderSnapshot, ClaudeSnapshotError> {
    if raw.len() > MAX_SNAPSHOT_BYTES {
        return Err(ClaudeSnapshotError::TooLarge);
    }
    let input: StatuslineInput = serde_json::from_str(raw)?;
    let mut limits = Vec::with_capacity(2);
    if let Some(rate_limits) = input.rate_limits {
        if let Some(window) = rate_limits.five_hour {
            limits.push(map_window(LimitKind::FiveHour, 300, window)?);
        }
        if let Some(window) = rate_limits.seven_day {
            limits.push(map_window(LimitKind::Weekly, 10_080, window)?);
        }
    }
    let timestamp = now.to_rfc3339();
    let snapshot = ProviderSnapshot {
        provider_id: "claude".to_owned(),
        display_name: "Claude Code".to_owned(),
        detected: true,
        enabled: true,
        version: Some(input.version),
        status: if limits.is_empty() {
            ProviderStatus::WaitingForData
        } else {
            ProviderStatus::Ready
        },
        limits,
        observed_at: Some(timestamp.clone()),
        collected_at: Some(timestamp),
        diagnostic_code: None,
    };
    snapshot.validate()?;
    Ok(snapshot)
}

fn map_window(
    kind: LimitKind,
    duration_minutes: u32,
    window: WindowInput,
) -> Result<UsageLimit, ClaudeSnapshotError> {
    let resets_at = Utc
        .timestamp_opt(window.resets_at, 0)
        .single()
        .ok_or(ClaudeSnapshotError::InvalidData)?
        .to_rfc3339();
    Ok(UsageLimit::new(
        kind,
        window.used_percentage,
        Some(resets_at),
        Some(duration_minutes),
    )?)
}

pub fn apply_freshness(
    mut snapshot: ProviderSnapshot,
    now: DateTime<Utc>,
) -> Result<ProviderSnapshot, ClaudeSnapshotError> {
    if snapshot.limits.is_empty() {
        snapshot.status = ProviderStatus::WaitingForData;
        snapshot.diagnostic_code = None;
        snapshot.validate()?;
        return Ok(snapshot);
    }
    if !matches!(
        snapshot.status,
        ProviderStatus::Ready | ProviderStatus::Stale
    ) {
        snapshot.validate()?;
        return Ok(snapshot);
    }
    let observed_at = snapshot
        .observed_at
        .as_deref()
        .ok_or(ClaudeSnapshotError::InvalidData)?;
    let observed_at = DateTime::parse_from_rfc3339(observed_at)
        .map_err(|_| ClaudeSnapshotError::InvalidData)?
        .with_timezone(&Utc);
    if now.signed_duration_since(observed_at) > STALE_AFTER {
        snapshot.status = ProviderStatus::Stale;
        snapshot.diagnostic_code = Some("snapshot_stale".to_owned());
    } else {
        snapshot.status = ProviderStatus::Ready;
        if snapshot.diagnostic_code.as_deref() == Some("snapshot_stale") {
            snapshot.diagnostic_code = None;
        }
    }
    snapshot.validate()?;
    Ok(snapshot)
}

#[derive(Clone)]
pub struct ClaudeSnapshotStore {
    path: PathBuf,
}

impl ClaudeSnapshotStore {
    pub fn new(app_data_dir: impl AsRef<Path>) -> Result<Self, ClaudeSnapshotError> {
        let providers_dir = app_data_dir.as_ref().join("providers");
        fs::create_dir_all(&providers_dir)?;
        Ok(Self {
            path: providers_dir.join("claude.json"),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn persist(&self, snapshot: &ProviderSnapshot) -> Result<(), ClaudeSnapshotError> {
        snapshot.validate()?;
        let parent = self.path.parent().ok_or(ClaudeSnapshotError::Storage)?;
        fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(temporary.as_file_mut(), snapshot)?;
        temporary.as_file_mut().flush()?;
        temporary.as_file_mut().sync_all()?;
        let mut attempts = 0;
        loop {
            match temporary.persist(&self.path) {
                Ok(_) => break,
                Err(error) if attempts < 20 => {
                    temporary = error.file;
                    attempts += 1;
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(_) => return Err(ClaudeSnapshotError::Storage),
            }
        }
        Ok(())
    }

    pub fn load(&self) -> Result<Option<ProviderSnapshot>, ClaudeSnapshotError> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if file.metadata()?.len() > MAX_SNAPSHOT_BYTES as u64 {
            return Err(ClaudeSnapshotError::TooLarge);
        }
        let mut bytes = Vec::new();
        file.take(MAX_SNAPSHOT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err(ClaudeSnapshotError::TooLarge);
        }
        let snapshot: ProviderSnapshot = serde_json::from_slice(&bytes)?;
        snapshot.validate()?;
        Ok(Some(snapshot))
    }
}

pub struct ClaudeAdapter {
    store: ClaudeSnapshotStore,
}

impl ClaudeAdapter {
    pub fn new(store: ClaudeSnapshotStore) -> Self {
        Self { store }
    }

    pub async fn refresh_at(&self, now: DateTime<Utc>) -> Result<ProviderSnapshot, AdapterError> {
        match self.store.load().map_err(|_| AdapterError::ParseFailed)? {
            Some(snapshot) => apply_freshness(snapshot, now).map_err(|_| AdapterError::ParseFailed),
            None => Ok(waiting_snapshot(now)),
        }
    }
}

#[async_trait::async_trait]
impl ProviderAdapter for ClaudeAdapter {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn mode(&self) -> RefreshMode {
        RefreshMode::FileEvent
    }

    async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError> {
        self.refresh_at(DateTime::<Utc>::from(SystemTime::now()))
            .await
    }
}

fn waiting_snapshot(now: DateTime<Utc>) -> ProviderSnapshot {
    let timestamp = now.to_rfc3339();
    ProviderSnapshot {
        provider_id: "claude".to_owned(),
        display_name: "Claude Code".to_owned(),
        detected: true,
        enabled: true,
        version: None,
        status: ProviderStatus::WaitingForData,
        limits: Vec::new(),
        observed_at: Some(timestamp.clone()),
        collected_at: Some(timestamp),
        diagnostic_code: None,
    }
}

pub struct ClaudeWatcher {
    _watcher: RecommendedWatcher,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl ClaudeWatcher {
    pub fn start(
        snapshot_path: impl AsRef<Path>,
        supervisor: Arc<Supervisor>,
    ) -> Result<Self, ClaudeSnapshotError> {
        let snapshot_path = snapshot_path.as_ref().to_owned();
        let directory = snapshot_path
            .parent()
            .ok_or(ClaudeSnapshotError::Watch)?
            .to_owned();
        let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
        let watched_path = snapshot_path.clone();
        let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            if result
                .as_ref()
                .is_ok_and(|event| relevant_event(event, &watched_path))
            {
                let _ = events_tx.send(());
            }
        })?;
        watcher.watch(&directory, RecursiveMode::NonRecursive)?;
        let store = ClaudeSnapshotStore {
            path: snapshot_path,
        };
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    event = events_rx.recv() => {
                        if event.is_none() {
                            break;
                        }
                        tokio::select! {
                            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
                            _ = &mut shutdown_rx => break,
                        }
                        while events_rx.try_recv().is_ok() {}
                        let now = DateTime::<Utc>::from(SystemTime::now());
                        let snapshot = match store.load() {
                            Ok(Some(snapshot)) => match apply_freshness(snapshot, now) {
                                Ok(snapshot) => snapshot,
                                Err(_) => parse_failed_snapshot(now),
                            },
                            Ok(None) => continue,
                            Err(_) => parse_failed_snapshot(now),
                        };
                        let _ = supervisor.ingest_snapshot("claude", snapshot).await;
                    }
                    _ = &mut shutdown_rx => break,
                }
            }
        });
        Ok(Self {
            _watcher: watcher,
            shutdown: Some(shutdown_tx),
            task,
        })
    }

    pub async fn shutdown(mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        let _ = self.task.await;
    }
}

fn relevant_event(event: &Event, snapshot_path: &Path) -> bool {
    !matches!(event.kind, EventKind::Access(_) | EventKind::Other)
        && event.paths.iter().any(|path| path == snapshot_path)
}

fn parse_failed_snapshot(now: DateTime<Utc>) -> ProviderSnapshot {
    let mut snapshot = waiting_snapshot(now);
    snapshot.status = ProviderStatus::ParseFailed;
    snapshot.diagnostic_code = Some("parse_failed".to_owned());
    snapshot
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{Duration, TimeZone, Utc};
    use serde_json::Value;
    use tempfile::tempdir;

    use crate::domain::{LimitKind, ProviderStatus};
    use crate::provider::{ProviderAdapter, RefreshMode};
    use crate::supervisor::Supervisor;

    use super::{
        apply_freshness, parse_statusline, ClaudeAdapter, ClaudeSnapshotStore, ClaudeWatcher,
    };

    #[test]
    fn maps_claude_rate_limits_to_used_percentages() {
        let raw = include_str!("../../tests/fixtures/claude-statusline.json");
        let now = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();

        let snapshot = parse_statusline(raw, now).unwrap();

        assert_eq!(snapshot.limits[0].kind, LimitKind::FiveHour);
        assert_eq!(snapshot.limits[0].used_percentage, 63.0);
        assert_eq!(snapshot.limits[0].window_duration_minutes, Some(300));
        assert_eq!(snapshot.limits[1].kind, LimitKind::Weekly);
        assert_eq!(snapshot.limits[1].window_duration_minutes, Some(10_080));
        assert_eq!(snapshot.provider_id, "claude");
        assert_eq!(snapshot.display_name, "Claude Code");
        assert_eq!(snapshot.version.as_deref(), Some("1.0.80"));
        assert_eq!(snapshot.status, ProviderStatus::Ready);
    }

    #[test]
    fn marks_snapshot_stale_after_thirty_minutes_without_zeroing_limits() {
        let raw = include_str!("../../tests/fixtures/claude-statusline.json");
        let observed = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
        let snapshot = parse_statusline(raw, observed).unwrap();

        let stale = apply_freshness(snapshot, observed + Duration::minutes(31)).unwrap();

        assert_eq!(stale.status, ProviderStatus::Stale);
        assert_eq!(stale.limits[0].used_percentage, 63.0);
        assert_eq!(stale.diagnostic_code.as_deref(), Some("snapshot_stale"));
    }

    #[test]
    fn accepts_independently_missing_windows_and_waits_when_none_are_present() {
        let now = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
        let weekly = parse_statusline(
            r#"{"version":"1","rate_limits":{"seven_day":{"used_percentage":7,"resets_at":1785081600}}}"#,
            now,
        )
        .unwrap();
        assert_eq!(weekly.limits.len(), 1);
        assert_eq!(weekly.limits[0].kind, LimitKind::Weekly);

        let waiting = parse_statusline(r#"{"version":"1"}"#, now).unwrap();
        assert_eq!(waiting.status, ProviderStatus::WaitingForData);
        assert!(waiting.limits.is_empty());
    }

    #[test]
    fn rejects_oversized_and_invalid_limit_inputs() {
        let now = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
        assert!(parse_statusline(&" ".repeat(256 * 1024 + 1), now).is_err());
        for percentage in ["-1", "101", "1e999"] {
            let raw = format!(
                r#"{{"version":"1","rate_limits":{{"five_hour":{{"used_percentage":{percentage},"resets_at":1785081600}}}}}}"#
            );
            assert!(parse_statusline(&raw, now).is_err());
        }
        assert!(parse_statusline(
            r#"{"version":"1","rate_limits":{"five_hour":{"used_percentage":1,"resets_at":9223372036854775807}}}"#,
            now,
        )
        .is_err());
    }

    #[test]
    fn freshness_boundary_and_clock_skew_remain_ready() {
        let observed = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
        let snapshot = parse_statusline(
            include_str!("../../tests/fixtures/claude-statusline.json"),
            observed,
        )
        .unwrap();
        assert_eq!(
            apply_freshness(snapshot.clone(), observed + Duration::minutes(30))
                .unwrap()
                .status,
            ProviderStatus::Ready
        );
        assert_eq!(
            apply_freshness(snapshot, observed - Duration::minutes(1))
                .unwrap()
                .status,
            ProviderStatus::Ready
        );
    }

    #[test]
    fn store_persists_only_reduced_provider_snapshot() {
        let dir = tempdir().unwrap();
        let store = ClaudeSnapshotStore::new(dir.path()).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
        let snapshot = parse_statusline(
            include_str!("../../tests/fixtures/claude-statusline.json"),
            now,
        )
        .unwrap();

        store.persist(&snapshot).unwrap();

        let value: Value = serde_json::from_slice(&std::fs::read(store.path()).unwrap()).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(object.len(), 10);
        for private in ["cwd", "session_id", "transcript_path", "rate_limits"] {
            assert!(!object.contains_key(private));
        }
        assert_eq!(store.load().unwrap(), Some(snapshot.clone()));

        let mut replacement = snapshot;
        replacement.limits[0].used_percentage = 64.0;
        store.persist(&replacement).unwrap();
        assert_eq!(store.load().unwrap(), Some(replacement));
    }

    #[tokio::test]
    async fn adapter_missing_file_waits_for_data_and_uses_file_events() {
        let dir = tempdir().unwrap();
        let adapter = ClaudeAdapter::new(ClaudeSnapshotStore::new(dir.path()).unwrap());
        assert_eq!(adapter.id(), "claude");
        assert_eq!(adapter.mode(), RefreshMode::FileEvent);
        let snapshot = adapter
            .refresh_at(Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap())
            .await
            .unwrap();
        assert_eq!(snapshot.status, ProviderStatus::WaitingForData);
        assert!(snapshot.detected);
    }

    #[tokio::test]
    async fn adapter_maps_malformed_reduced_json_to_parse_failed() {
        let dir = tempdir().unwrap();
        let store = ClaudeSnapshotStore::new(dir.path()).unwrap();
        std::fs::write(store.path(), b"{malformed").unwrap();
        let adapter = ClaudeAdapter::new(store);

        assert_eq!(
            adapter
                .refresh_at(Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap())
                .await,
            Err(crate::provider::AdapterError::ParseFailed)
        );
    }

    #[tokio::test]
    async fn supervisor_turns_adapter_parse_failure_into_parse_failed_status() {
        let dir = tempdir().unwrap();
        let store = ClaudeSnapshotStore::new(dir.path()).unwrap();
        std::fs::write(store.path(), b"{malformed").unwrap();
        let supervisor = Supervisor::new(vec![Box::new(ClaudeAdapter::new(store))], 20).unwrap();

        supervisor.refresh_all().await;

        let snapshots = supervisor.snapshots().await;
        let snapshot = snapshots.get("claude").unwrap();
        assert_eq!(snapshot.status, ProviderStatus::ParseFailed);
        assert_eq!(snapshot.diagnostic_code.as_deref(), Some("parse_failed"));
    }

    #[tokio::test]
    async fn atomic_persist_is_ingested_and_watcher_shutdown_returns() {
        let dir = tempdir().unwrap();
        let store = ClaudeSnapshotStore::new(dir.path()).unwrap();
        let adapter = ClaudeAdapter::new(store.clone());
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(adapter)], 20).unwrap());
        let mut updates = supervisor.subscribe();
        let watcher = ClaudeWatcher::start(store.path(), Arc::clone(&supervisor)).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
        let snapshot = parse_statusline(
            include_str!("../../tests/fixtures/claude-statusline.json"),
            now,
        )
        .unwrap();

        store.persist(&snapshot).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                updates.changed().await.unwrap();
                if updates.borrow().contains_key("claude") {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            updates.borrow().get("claude").unwrap().limits[0].used_percentage,
            63.0
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), watcher.shutdown())
            .await
            .unwrap();
    }
}
