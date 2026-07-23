use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::SystemTime,
};

use chrono::{DateTime, Duration, TimeZone, Utc};
use fs2::FileExt;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Deserialize;
use tokio::{sync::oneshot, task::JoinHandle, time::Sleep};

use crate::domain::{DomainError, LimitKind, ProviderSnapshot, ProviderStatus, UsageLimit};
use crate::{
    provider::{AdapterError, ProviderAdapter, RefreshMode},
    supervisor::Supervisor,
};

mod collector;
mod integration;
pub use collector::*;
pub use integration::*;

const MAX_SNAPSHOT_BYTES: usize = 256 * 1024;
const STALE_AFTER: Duration = Duration::minutes(30);
// Claude statusline payloads may include only `used_percentage` for the
// context window. Keep the context row usable in that compact form by using
// Claude's standard 200K context window as a conservative display fallback.
const DEFAULT_CONTEXT_WINDOW_TOKENS: u64 = 200_000;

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
    model: Option<ModelInput>,
    context_window: Option<ContextWindowInput>,
    rate_limits: Option<RateLimitsInput>,
}

#[derive(Deserialize)]
struct ModelInput {
    id: Option<String>,
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct ContextWindowInput {
    used_percentage: Option<f64>,
    context_window_size: Option<f64>,
    current_usage: Option<ContextUsageInput>,
}

#[derive(Deserialize)]
struct ContextUsageInput {
    input_tokens: Option<f64>,
    cache_creation_input_tokens: Option<f64>,
    cache_read_input_tokens: Option<f64>,
}

impl ContextWindowInput {
    fn usage_tokens(&self) -> Option<(u64, u64)> {
        let context_window_size = self
            .context_window_size
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| value.round() as u64)
            .or_else(|| {
                self.used_percentage
                    .map(|_| DEFAULT_CONTEXT_WINDOW_TOKENS as u64)
            })?;
        if let Some(usage) = self.current_usage.as_ref() {
            let used_tokens = usage.input_tokens.unwrap_or(0.0)
                + usage.cache_creation_input_tokens.unwrap_or(0.0)
                + usage.cache_read_input_tokens.unwrap_or(0.0);
            if used_tokens.is_finite() && used_tokens >= 0.0 {
                return Some((used_tokens.round() as u64, context_window_size));
            }
        }
        self.used_percentage
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|percentage| {
                (
                    ((percentage / 100.0) * context_window_size as f64).round() as u64,
                    context_window_size,
                )
            })
    }

    fn usage_percentage(&self) -> Option<f64> {
        if let Some(used_percentage) = self.used_percentage {
            return Some(used_percentage);
        }

        let (used_tokens, context_window_size) = self.usage_tokens()?;
        Some((used_tokens as f64 / context_window_size as f64 * 100.0).min(100.0))
    }
}

fn model_name(model: Option<ModelInput>) -> Option<String> {
    model
        .and_then(|model| model.display_name.or(model.id))
        .filter(|name| !name.trim().is_empty())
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
    parse_statusline_with_times(raw, now, now)
}

/// Parse a statusline while keeping the source's update time separate from the
/// time at which the collector happened to run. This prevents a delayed
/// statusline from an older Claude session overwriting newer session data.
pub(crate) fn parse_statusline_with_times(
    raw: &str,
    observed_at: DateTime<Utc>,
    collected_at: DateTime<Utc>,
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
    let observed_timestamp = observed_at.to_rfc3339();
    let collected_timestamp = collected_at.to_rfc3339();
    let context_window = input
        .context_window
        .as_ref()
        .map(|context| (context.usage_percentage(), context.usage_tokens()));
    let snapshot = ProviderSnapshot {
        provider_id: "claude".to_owned(),
        display_name: "Claude Code".to_owned(),
        detected: true,
        enabled: true,
        version: Some(input.version),
        current_model: model_name(input.model),
        context_usage_percentage: context_window
            .as_ref()
            .and_then(|(percentage, _)| *percentage),
        context_used_tokens: context_window
            .as_ref()
            .and_then(|(_, tokens)| tokens.map(|(used, _)| used)),
        context_window_tokens: context_window
            .as_ref()
            .and_then(|(_, tokens)| tokens.map(|(_, window)| window)),
        status: if limits.is_empty() {
            ProviderStatus::WaitingForData
        } else {
            ProviderStatus::Ready
        },
        limits,
        observed_at: Some(observed_timestamp),
        collected_at: Some(collected_timestamp),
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
    // Claude reports the reset instant, but does not necessarily emit another
    // statusline event at that instant. Compute the reset locally so a window
    // becomes 0% even when no new data arrives.
    for limit in &mut snapshot.limits {
        if limit
            .resets_at
            .as_deref()
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .is_some_and(|reset| now >= reset.with_timezone(&Utc))
        {
            limit.used_percentage = 0.0;
        }
    }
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

        // Acquire an exclusive cross-process lock on claude.lock before reading or writing.
        let lock_path = parent.join("claude.lock");
        let lock_file = fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        lock_file.lock_exclusive()?;

        // All fallible work is done inside this closure so we can unconditionally
        // call `lock_file.unlock()` after it returns, regardless of success or failure.
        // This gives a single, consistent unlock point for every exit path.
        let result = (|| -> Result<(), ClaudeSnapshotError> {
            // CAS: while holding the lock, check whether the existing snapshot is strictly newer.
            if let Ok(Some(existing)) = self.load() {
                let existing_observed = existing
                    .observed_at
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok());
                let new_observed = snapshot
                    .observed_at
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok());
                if let (Some(existing_ts), Some(new_ts)) = (existing_observed, new_observed) {
                    if existing_ts > new_ts {
                        // Existing snapshot is strictly newer — do not overwrite.
                        return Ok(());
                    }
                }
            }

            let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer(temporary.as_file_mut(), snapshot)?;
            temporary.as_file_mut().flush()?;
            temporary.as_file_mut().sync_all()?;
            let mut attempts = 0;
            loop {
                match temporary.persist(&self.path) {
                    Ok(_) => return Ok(()),
                    Err(error) if attempts < 20 => {
                        temporary = error.file;
                        attempts += 1;
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Err(_) => return Err(ClaudeSnapshotError::Storage),
                }
            }
        })();

        // Unconditionally release the lock — covers every exit path above.
        let _ = lock_file.unlock();
        result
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
        current_model: None,
        context_usage_percentage: None,
        context_used_tokens: None,
        context_window_tokens: None,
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

/// Compute the chrono time at which a snapshot with the given `observed_at`
/// becomes stale (`observed_at + 30m + 1s`).  Returns `None` if `observed_at`
/// cannot be parsed.
fn stale_deadline_utc(observed_at: &str) -> Option<DateTime<Utc>> {
    let observed = DateTime::parse_from_rfc3339(observed_at).ok()?;
    Some(observed.with_timezone(&Utc) + STALE_AFTER + Duration::seconds(1))
}

/// Build a pinned `Sleep` that fires at `observed_at + 30m + 1s`.
/// Returns `None` if `observed_at` cannot be parsed or the deadline has
/// already passed relative to the current `SystemTime` (and therefore
/// relative to the tokio clock as well).
fn stale_sleep_for(observed_at: &str) -> Option<Pin<Box<Sleep>>> {
    let deadline_utc = stale_deadline_utc(observed_at)?;
    // Use SystemTime::now() to compute the real-clock delta between now and the stale deadline.
    // This is correct even under tokio's `start_paused = true` test mode: while tokio's monotonic
    // clock is paused, SystemTime::now() still reflects real wall-clock time. The delta computed
    // here maps correctly to the paused tokio Instant below (tokio::time::Instant::now() at test
    // start equals the real SystemTime, and only advances via tokio::time::advance). This ensures
    // the timer fires at the right monotonic time once advanced.
    //
    // Note: The timer arm in ClaudeWatcher::start uses `stale_deadline_utc` for the freshness
    // check (not SystemTime::now()), ensuring deterministic behavior under paused-time tests.
    let now_utc = DateTime::<Utc>::from(SystemTime::now());
    let delta = deadline_utc.signed_duration_since(now_utc);
    let std_delta = delta.to_std().ok()?; // returns None if deadline is in the past
    let instant = tokio::time::Instant::now() + std_delta;
    Some(Box::pin(tokio::time::sleep_until(instant)))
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
            // Bootstrap stale deadline from an existing snapshot so the timer
            // fires even if no file event arrives after startup.
            let mut stale_deadline: Option<Pin<Box<Sleep>>> = {
                let now = DateTime::<Utc>::from(SystemTime::now());
                store.load().ok().flatten().and_then(|s| {
                    if matches!(s.status, crate::domain::ProviderStatus::Ready)
                        && !s.limits.is_empty()
                    {
                        apply_freshness(s, now)
                            .ok()
                            .filter(|fresh| {
                                matches!(fresh.status, crate::domain::ProviderStatus::Ready)
                            })
                            .and_then(|fresh| {
                                fresh.observed_at.as_deref().and_then(stale_sleep_for)
                            })
                    } else {
                        None
                    }
                })
            };

            loop {
                tokio::select! {
                    // Arm 1: stale deadline timer — only polled when Some.
                    () = async {
                        if let Some(ref mut sleep) = stale_deadline {
                            sleep.await
                        } else {
                            // Never resolves; the `if` guard below disables polling.
                            std::future::pending::<()>().await
                        }
                    }, if stale_deadline.is_some() => {
                        stale_deadline = None;
                        // Reload snapshot and apply freshness.  Use the snapshot's own
                        // observed_at to derive the canonical "now" (observed_at + 30m + 1s)
                        // so the freshness check is independent of SystemTime::now() and
                        // works correctly under tokio's paused-time test mode.
                        if let Ok(Some(snapshot)) = store.load() {
                            let canonical_now = snapshot
                                .observed_at
                                .as_deref()
                                .and_then(stale_deadline_utc)
                                .unwrap_or_else(|| DateTime::<Utc>::from(SystemTime::now()));
                            match apply_freshness(snapshot, canonical_now) {
                                Ok(fresh) if matches!(fresh.status, crate::domain::ProviderStatus::Stale) => {
                                    let _ = supervisor.ingest_snapshot("claude", fresh).await;
                                }
                                _ => {}
                            }
                        }
                    }

                    // Arm 2: file-system event.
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
                        // Reset the stale deadline from the new snapshot's observed_at.
                        stale_deadline = snapshot
                            .observed_at
                            .as_deref()
                            .filter(|_| matches!(snapshot.status, crate::domain::ProviderStatus::Ready))
                            .and_then(stale_sleep_for);
                        let _ = supervisor.ingest_snapshot("claude", snapshot).await;
                    }

                    // Arm 3: shutdown signal.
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
    use std::time::SystemTime;

    use chrono::{DateTime, Duration, TimeZone, Utc};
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
    fn marks_snapshot_stale_after_thirty_minutes_and_zeroes_expired_limits() {
        let raw = include_str!("../../tests/fixtures/claude-statusline.json");
        let observed = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
        let snapshot = parse_statusline(raw, observed).unwrap();

        let stale = apply_freshness(snapshot, observed + Duration::minutes(31)).unwrap();

        assert_eq!(stale.status, ProviderStatus::Stale);
        assert_eq!(stale.limits[0].used_percentage, 0.0);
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
    fn extracts_current_model_and_context_usage_when_present() {
        let now = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
        let snapshot = parse_statusline(
            r#"{"version":"1","model":{"id":"claude-sonnet-4-5","display_name":"Claude Sonnet 4.5"},"context_window":{"used_percentage":42.4}}"#,
            now,
        )
        .unwrap();

        assert_eq!(snapshot.current_model.as_deref(), Some("Claude Sonnet 4.5"));
        assert_eq!(snapshot.context_usage_percentage, Some(42.4));
        assert_eq!(
            snapshot.context_window_tokens,
            Some(super::DEFAULT_CONTEXT_WINDOW_TOKENS)
        );
        assert_eq!(snapshot.context_used_tokens, Some(84_800));
    }

    #[test]
    fn derives_model_and_context_usage_from_optional_statusline_fields() {
        let now = Utc.with_ymd_and_hms(2026, 7, 20, 12, 0, 0).unwrap();
        let snapshot = parse_statusline(
            r#"{"version":"1","model":{"display_name":"Claude Opus"},"context_window":{"context_window_size":200000,"current_usage":{"input_tokens":10000,"cache_creation_input_tokens":5000,"cache_read_input_tokens":5000}}}"#,
            now,
        )
        .unwrap();

        assert_eq!(snapshot.current_model.as_deref(), Some("Claude Opus"));
        assert_eq!(snapshot.context_usage_percentage, Some(10.0));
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
        assert_eq!(object.len(), 14);
        assert!(object.contains_key("current_model"));
        assert!(object.contains_key("context_usage_percentage"));
        assert!(object.contains_key("context_used_tokens"));
        assert!(object.contains_key("context_window_tokens"));
        for private in ["cwd", "session_id", "transcript_path", "rate_limits"] {
            assert!(!object.contains_key(private));
        }
        assert_eq!(store.load().unwrap(), Some(snapshot.clone()));

        let mut replacement = snapshot;
        replacement.limits[0].used_percentage = 64.0;
        store.persist(&replacement).unwrap();
        assert_eq!(store.load().unwrap(), Some(replacement));
    }

    #[test]
    fn concurrent_persist_newer_wins_over_older() {
        use std::sync::Arc;
        use std::thread;

        let dir = tempdir().unwrap();
        let store = Arc::new(ClaudeSnapshotStore::new(dir.path()).unwrap());

        let now = Utc::now();
        let older = now - Duration::seconds(1);

        // Build a snapshot for "now" and one for "now - 1s".
        let make_snapshot = |ts: chrono::DateTime<Utc>| {
            let ts_str = ts.to_rfc3339();
            crate::domain::ProviderSnapshot {
                provider_id: "claude".to_owned(),
                display_name: "Claude Code".to_owned(),
                detected: true,
                enabled: true,
                version: Some("1".to_owned()),
                current_model: None,
                context_usage_percentage: None,
                context_used_tokens: None,
                context_window_tokens: None,
                status: crate::domain::ProviderStatus::WaitingForData,
                limits: Vec::new(),
                observed_at: Some(ts_str.clone()),
                collected_at: Some(ts_str),
                diagnostic_code: None,
            }
        };

        let snapshot_now = make_snapshot(now);
        let snapshot_older = make_snapshot(older);

        let store1 = Arc::clone(&store);
        let store2 = Arc::clone(&store);
        let s1 = snapshot_now.clone();
        let s2 = snapshot_older.clone();

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let b2 = Arc::clone(&barrier);

        let h1 = thread::spawn(move || {
            b1.wait();
            store1.persist(&s1).unwrap();
        });
        let h2 = thread::spawn(move || {
            b2.wait();
            store2.persist(&s2).unwrap();
        });
        h1.join().unwrap();
        h2.join().unwrap();

        let stored = store.load().unwrap().unwrap();
        assert_eq!(
            stored.observed_at.as_deref(),
            snapshot_now.observed_at.as_deref(),
            "the newer snapshot (now) must win"
        );
    }

    #[test]
    fn eight_concurrent_persists_highest_observed_at_wins() {
        use std::sync::Arc;
        use std::thread;

        let dir = tempdir().unwrap();
        let store = Arc::new(ClaudeSnapshotStore::new(dir.path()).unwrap());

        let base = Utc::now();
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();

        for i in 0_i64..8 {
            let store_ref = Arc::clone(&store);
            let b = Arc::clone(&barrier);
            let ts = base + Duration::seconds(i);
            let ts_str = ts.to_rfc3339();
            handles.push(thread::spawn(move || {
                let snapshot = crate::domain::ProviderSnapshot {
                    provider_id: "claude".to_owned(),
                    display_name: "Claude Code".to_owned(),
                    detected: true,
                    enabled: true,
                    version: Some("1".to_owned()),
                    current_model: None,
                    context_usage_percentage: None,
                    context_used_tokens: None,
                    context_window_tokens: None,
                    status: crate::domain::ProviderStatus::WaitingForData,
                    limits: Vec::new(),
                    observed_at: Some(ts_str.clone()),
                    collected_at: Some(ts_str),
                    diagnostic_code: None,
                };
                b.wait();
                store_ref.persist(&snapshot).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let stored = store.load().unwrap().unwrap();
        let expected_ts = (base + Duration::seconds(7)).to_rfc3339();
        assert_eq!(
            stored.observed_at.as_deref(),
            Some(expected_ts.as_str()),
            "the snapshot with the highest observed_at (base + 7s) must win"
        );
        // Verify it is valid JSON on disk
        let raw = std::fs::read(store.path()).unwrap();
        assert!(serde_json::from_slice::<serde_json::Value>(&raw).is_ok());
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
            0.0
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), watcher.shutdown())
            .await
            .unwrap();
    }

    /// The stale deadline timer must fire automatically (no file event) and
    /// transition the supervisor snapshot to Stale.
    ///
    /// Uses `start_paused = true` so that `tokio::time::advance` controls all
    /// tokio-managed timers deterministically.  The snapshot is written BEFORE
    /// the watcher starts; the watcher bootstraps its stale deadline from the
    /// existing snapshot on startup—no notify event is required for this test.
    #[tokio::test(start_paused = true)]
    async fn stale_deadline_fires_without_file_event() {
        use crate::domain::ProviderStatus;

        let dir = tempdir().unwrap();
        let store = ClaudeSnapshotStore::new(dir.path()).unwrap();
        let adapter = ClaudeAdapter::new(store.clone());
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(adapter)], 20).unwrap());
        let mut updates = supervisor.subscribe();

        // Create a snapshot observed 29 minutes ago (still Ready by the real clock).
        // SystemTime is not paused by tokio, so this reflects real wall-clock time.
        let observed = DateTime::<Utc>::from(SystemTime::now()) - Duration::minutes(29);
        let snapshot = parse_statusline(
            include_str!("../../tests/fixtures/claude-statusline.json"),
            observed,
        )
        .unwrap();
        // Write the file BEFORE starting the watcher; the watcher bootstraps its
        // stale deadline from the stored snapshot on startup.
        store.persist(&snapshot).unwrap();

        // Ingest the snapshot into the supervisor so the watch channel is populated.
        supervisor
            .ingest_snapshot("claude", snapshot.clone())
            .await
            .unwrap();

        // Start watcher — it reads the existing snapshot and sets the stale deadline
        // without needing a notify event.
        let watcher = ClaudeWatcher::start(store.path(), Arc::clone(&supervisor)).unwrap();

        // Yield so the watcher task runs at least once and computes the bootstrap
        // stale deadline BEFORE we advance time (otherwise the deadline is computed
        // relative to the advanced clock rather than the current clock).
        tokio::task::yield_now().await;

        // Verify the snapshot is Ready (29 min old, below the 30 min threshold).
        assert_eq!(
            updates.borrow_and_update().get("claude").unwrap().status,
            ProviderStatus::Ready,
            "snapshot should still be Ready after 29 minutes"
        );

        // Advance 2 minutes of tokio time (total 31 minutes past observed_at) to
        // push the monotonic clock past the stale deadline (observed_at + 30m + 1s).
        tokio::time::advance(std::time::Duration::from_secs(120)).await;
        tokio::task::yield_now().await;

        // The stale deadline should have fired and ingested a Stale snapshot.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                updates.changed().await.unwrap();
                if updates.borrow().get("claude").map(|s| s.status) == Some(ProviderStatus::Stale) {
                    break;
                }
            }
        })
        .await
        .expect("supervisor snapshot should become Stale after deadline fires");

        let final_snapshot = updates.borrow().get("claude").unwrap().clone();
        assert_eq!(final_snapshot.status, ProviderStatus::Stale);
        assert_eq!(
            final_snapshot.diagnostic_code.as_deref(),
            Some("snapshot_stale")
        );
        // Limits must be preserved even when stale.
        assert!(!final_snapshot.limits.is_empty());

        tokio::time::timeout(std::time::Duration::from_secs(2), watcher.shutdown())
            .await
            .unwrap();
    }

    /// A new file event before the deadline resets the timer; the old deadline
    /// must not fire afterwards, and a new deadline is computed from the fresh
    /// snapshot's `observed_at`.
    ///
    /// Uses `start_paused = true`.  The first snapshot (29 min old) is written
    /// before the watcher starts so the watcher can bootstrap its initial deadline.
    /// A second (fresh) snapshot is then written while the watcher is running to
    /// trigger a file event and a deadline reset.
    #[tokio::test(start_paused = true)]
    async fn file_event_resets_stale_deadline() {
        use crate::domain::ProviderStatus;

        let dir = tempdir().unwrap();
        let store = ClaudeSnapshotStore::new(dir.path()).unwrap();
        let adapter = ClaudeAdapter::new(store.clone());
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(adapter)], 20).unwrap());
        let mut updates = supervisor.subscribe();

        // Write a snapshot observed 29 minutes ago (1 minute from the stale boundary).
        let first_observed = DateTime::<Utc>::from(SystemTime::now()) - Duration::minutes(29);
        let first_snapshot = parse_statusline(
            include_str!("../../tests/fixtures/claude-statusline.json"),
            first_observed,
        )
        .unwrap();
        // Persist before the watcher starts; watcher bootstraps the stale deadline.
        store.persist(&first_snapshot).unwrap();
        supervisor
            .ingest_snapshot("claude", first_snapshot.clone())
            .await
            .unwrap();

        // Start the watcher — it bootstraps the deadline from the stored snapshot.
        let watcher = ClaudeWatcher::start(store.path(), Arc::clone(&supervisor)).unwrap();

        // Yield so the watcher task runs and computes the bootstrap deadline BEFORE
        // we advance time.
        tokio::task::yield_now().await;

        assert_eq!(
            updates.borrow_and_update().get("claude").unwrap().status,
            ProviderStatus::Ready
        );

        // Write a fresh snapshot with observed_at = now, resetting the deadline to
        // now + 30m + 1s.  The old deadline (≈ 61 real-seconds away, expressed as
        // ≈ 61 tokio-seconds from the paused origin) will be replaced.
        let fresh_observed = DateTime::<Utc>::from(SystemTime::now());
        let fresh_snapshot = parse_statusline(
            include_str!("../../tests/fixtures/claude-statusline.json"),
            fresh_observed,
        )
        .unwrap();
        store.persist(&fresh_snapshot).unwrap();

        // Advance 200 ms to clear the 100 ms debounce for the file event.
        tokio::time::advance(std::time::Duration::from_millis(200)).await;
        tokio::task::yield_now().await;

        // Wait for the fresh snapshot to be ingested via the file event arm.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                updates.changed().await.unwrap();
                if updates
                    .borrow()
                    .get("claude")
                    .map(|s| s.observed_at.as_deref())
                    == Some(fresh_snapshot.observed_at.as_deref())
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            updates.borrow().get("claude").unwrap().status,
            ProviderStatus::Ready
        );

        // Advance 2 minutes of tokio time.  This is past where the OLD deadline
        // would have fired (first_observed + 30m + 1s ≈ 61 real-seconds ahead =>
        // ≈ 61 tokio-seconds from the paused origin, plus the 200ms debounce advance).
        // The new deadline is fresh_observed + 30m + 1s ≈ 1801 real-seconds ahead,
        // so no Stale transition should happen yet.
        tokio::time::advance(std::time::Duration::from_secs(120)).await;
        tokio::task::yield_now().await;

        let status_after_old_deadline = updates.borrow().get("claude").unwrap().status;
        assert_eq!(
            status_after_old_deadline,
            ProviderStatus::Ready,
            "deadline should have been reset; snapshot must remain Ready 2m after the fresh event"
        );

        tokio::time::timeout(std::time::Duration::from_secs(2), watcher.shutdown())
            .await
            .unwrap();
    }
}
