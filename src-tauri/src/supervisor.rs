use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use tokio::{
    sync::{watch, Mutex, RwLock},
    task::{JoinHandle, JoinSet},
};

use crate::{
    domain::{ProviderSnapshot, ProviderStatus},
    provider::{AdapterError, ProviderAdapter},
};

const DEFAULT_PROVIDER_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SupervisorError {
    #[error("refresh interval must be 20, 60, or 120 seconds")]
    InvalidInterval,
    #[error("poll scheduler is already running")]
    AlreadyRunning,
    #[error("poll scheduler has been shut down")]
    Shutdown,
    #[error("provider adapter id must not be blank")]
    BlankAdapterId,
    #[error("provider adapter ids must be unique")]
    DuplicateAdapterId,
    #[error("provider is not registered")]
    UnknownProvider,
    #[error("provider does not use file events")]
    NotFileEventProvider,
    #[error("snapshot provider id does not match expected provider")]
    ProviderIdMismatch,
    #[error("provider snapshot is invalid")]
    InvalidSnapshot,
}

pub struct Supervisor {
    adapters: Vec<Arc<dyn ProviderAdapter>>,
    state: Arc<RwLock<SupervisorState>>,
    updates: watch::Sender<HashMap<String, ProviderSnapshot>>,
    provider_timeout: Duration,
    interval: watch::Sender<Duration>,
    shutdown: watch::Sender<bool>,
    scheduler: Mutex<Option<JoinHandle<()>>>,
    #[cfg(test)]
    snapshot_publication_hook: std::sync::Mutex<Option<Arc<TestPublicationHook>>>,
    #[cfg(test)]
    interval_publication_hook: std::sync::Mutex<Option<Arc<TestPublicationHook>>>,
}

#[cfg(test)]
struct TestPublicationHook {
    pause_next: std::sync::atomic::AtomicBool,
    reached: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[cfg(test)]
impl TestPublicationHook {
    fn new() -> Self {
        Self {
            pause_next: std::sync::atomic::AtomicBool::new(true),
            reached: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        }
    }

    async fn pause_once(&self) {
        if self
            .pause_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.reached.notify_one();
            self.release.notified().await;
        }
    }
}

struct SupervisorState {
    snapshots: HashMap<String, ProviderSnapshot>,
    generations: HashMap<String, u64>,
    poll_backoff: HashMap<String, PollBackoff>,
    current_interval: Duration,
}

struct PollBackoff {
    consecutive_failures: u32,
    next_eligible_at: tokio::time::Instant,
}

impl Supervisor {
    pub fn new(
        adapters: Vec<Box<dyn ProviderAdapter>>,
        interval_secs: u64,
    ) -> Result<Self, SupervisorError> {
        Self::with_timeout(adapters, interval_secs, DEFAULT_PROVIDER_TIMEOUT)
    }

    pub fn with_timeout(
        adapters: Vec<Box<dyn ProviderAdapter>>,
        interval_secs: u64,
        provider_timeout: Duration,
    ) -> Result<Self, SupervisorError> {
        validate_interval(interval_secs)?;
        let mut adapter_ids = HashSet::new();
        for adapter in &adapters {
            if adapter.id().trim().is_empty() {
                return Err(SupervisorError::BlankAdapterId);
            }
            if !adapter_ids.insert(adapter.id()) {
                return Err(SupervisorError::DuplicateAdapterId);
            }
        }
        let (interval, _) = watch::channel(Duration::from_secs(interval_secs));
        let (shutdown, _) = watch::channel(false);
        let adapters: Vec<Arc<dyn ProviderAdapter>> = adapters.into_iter().map(Arc::from).collect();
        let snapshots: HashMap<String, ProviderSnapshot> = adapters
            .iter()
            .map(|adapter| {
                (
                    adapter.id().to_owned(),
                    unavailable_placeholder(adapter.id().to_owned()),
                )
            })
            .collect();
        // Keep the publication channel consistent with the in-memory state
        // from the first subscriber. An empty initial channel could otherwise
        // transiently replace the frontend's bootstrap placeholders.
        let (updates, _) = watch::channel(snapshots.clone());
        Ok(Self {
            adapters,
            state: Arc::new(RwLock::new(SupervisorState {
                snapshots,
                generations: HashMap::new(),
                poll_backoff: HashMap::new(),
                current_interval: Duration::from_secs(interval_secs),
            })),
            updates,
            provider_timeout,
            interval,
            shutdown,
            scheduler: Mutex::new(None),
            #[cfg(test)]
            snapshot_publication_hook: std::sync::Mutex::new(None),
            #[cfg(test)]
            interval_publication_hook: std::sync::Mutex::new(None),
        })
    }

    pub async fn refresh_all(&self) {
        refresh_adapters(
            self.adapters.clone(),
            self.provider_timeout,
            Arc::clone(&self.state),
            self.updates.clone(),
            None,
        )
        .await;
    }

    pub async fn snapshots(&self) -> HashMap<String, ProviderSnapshot> {
        self.state.read().await.snapshots.clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<HashMap<String, ProviderSnapshot>> {
        self.updates.subscribe()
    }

    pub async fn ingest_snapshot(
        &self,
        expected_provider_id: &str,
        snapshot: ProviderSnapshot,
    ) -> Result<(), SupervisorError> {
        let adapter = self
            .adapters
            .iter()
            .find(|adapter| adapter.id() == expected_provider_id)
            .ok_or(SupervisorError::UnknownProvider)?;
        if adapter.mode() != crate::provider::RefreshMode::FileEvent {
            return Err(SupervisorError::NotFileEventProvider);
        }

        let validation = if snapshot.provider_id != expected_provider_id {
            Err((SupervisorError::ProviderIdMismatch, "provider_id_mismatch"))
        } else if snapshot.validate().is_err() {
            Err((
                SupervisorError::InvalidSnapshot,
                "invalid_provider_snapshot",
            ))
        } else {
            Ok(())
        };
        {
            let mut state = self.state.write().await;
            let generation = state
                .generations
                .entry(expected_provider_id.to_owned())
                .or_default();
            *generation = generation.saturating_add(1);
            match &validation {
                Ok(()) => {
                    state
                        .snapshots
                        .insert(expected_provider_id.to_owned(), snapshot);
                }
                Err((_, diagnostic_code)) => overlay_failure(
                    &mut state.snapshots,
                    expected_provider_id,
                    ProviderStatus::ParseFailed,
                    diagnostic_code,
                ),
            }
            #[cfg(test)]
            self.pause_snapshot_publication().await;
            self.updates.send_replace(state.snapshots.clone());
        }
        validation.map_err(|(error, _)| error)
    }

    pub async fn update_interval(&self, interval_secs: u64) -> Result<(), SupervisorError> {
        validate_interval(interval_secs)?;
        let interval = Duration::from_secs(interval_secs);
        let now = tokio::time::Instant::now();
        let mut state = self.state.write().await;
        state.current_interval = interval;
        for backoff in state.poll_backoff.values_mut() {
            backoff.next_eligible_at = now + retry_delay(interval, backoff.consecutive_failures);
        }
        #[cfg(test)]
        self.pause_interval_publication().await;
        self.interval.send_replace(interval);
        drop(state);
        Ok(())
    }

    pub async fn start(self: &Arc<Self>) -> Result<(), SupervisorError> {
        let mut scheduler = self.scheduler.lock().await;
        if scheduler.is_some() {
            return Err(SupervisorError::AlreadyRunning);
        }
        if *self.shutdown.borrow() {
            return Err(SupervisorError::Shutdown);
        }

        let adapters: Vec<Arc<dyn ProviderAdapter>> = self
            .adapters
            .iter()
            .filter(|adapter| adapter.mode() == crate::provider::RefreshMode::Poll)
            .cloned()
            .collect();
        let timeout = self.provider_timeout;
        let state = Arc::clone(&self.state);
        let updates = self.updates.clone();
        let mut interval = self.interval.subscribe();
        let mut shutdown = self.shutdown.subscribe();
        *scheduler = Some(tokio::spawn(async move {
            loop {
                let delay = *interval.borrow_and_update();
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {
                        let eligible = eligible_poll_adapters(&state, &adapters).await;
                        refresh_adapters(
                            eligible,
                            timeout,
                            Arc::clone(&state),
                            updates.clone(),
                            Some(shutdown.clone()),
                        ).await;
                        if *shutdown.borrow_and_update() {
                            break;
                        }
                    }
                    changed = interval.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow_and_update() {
                            break;
                        }
                    }
                }
            }
        }));
        drop(scheduler);
        tokio::task::yield_now().await;
        Ok(())
    }

    pub async fn shutdown(&self) {
        self.shutdown.send_replace(true);
        if let Some(handle) = self.scheduler.lock().await.take() {
            let _ = handle.await;
        }
    }

    #[cfg(test)]
    fn install_snapshot_publication_hook(&self, hook: Arc<TestPublicationHook>) {
        *self.snapshot_publication_hook.lock().unwrap() = Some(hook);
    }

    #[cfg(test)]
    fn install_interval_publication_hook(&self, hook: Arc<TestPublicationHook>) {
        *self.interval_publication_hook.lock().unwrap() = Some(hook);
    }

    #[cfg(test)]
    async fn pause_snapshot_publication(&self) {
        let hook = self.snapshot_publication_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook.pause_once().await;
        }
    }

    #[cfg(test)]
    async fn pause_interval_publication(&self) {
        let hook = self.interval_publication_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook.pause_once().await;
        }
    }

    #[cfg(test)]
    async fn current_interval(&self) -> Duration {
        self.state.read().await.current_interval
    }

    #[cfg(test)]
    fn subscribe_interval(&self) -> watch::Receiver<Duration> {
        self.interval.subscribe()
    }
}

async fn refresh_adapters(
    adapters: Vec<Arc<dyn ProviderAdapter>>,
    timeout: Duration,
    state: Arc<RwLock<SupervisorState>>,
    updates: watch::Sender<HashMap<String, ProviderSnapshot>>,
    mut shutdown: Option<watch::Receiver<bool>>,
) {
    let mut tasks = JoinSet::new();
    let mut provider_ids = HashMap::new();
    let generations = {
        let mut state = state.write().await;
        adapters
            .iter()
            .map(|adapter| {
                let generation = state
                    .generations
                    .entry(adapter.id().to_owned())
                    .or_default();
                *generation = generation.saturating_add(1);
                (adapter.id(), *generation)
            })
            .collect::<HashMap<_, _>>()
    };
    for adapter in adapters {
        let provider_id = adapter.id().to_owned();
        let mode = adapter.mode();
        let generation = generations[adapter.id()];
        let abort_handle = tasks.spawn(async move {
            match tokio::time::timeout(timeout, adapter.refresh()).await {
                Ok(result) => result,
                Err(_) => Err(AdapterError::Timeout),
            }
        });
        provider_ids.insert(abort_handle.id(), (provider_id, generation, mode));
    }

    while !tasks.is_empty() {
        let joined = if let Some(shutdown) = shutdown.as_mut() {
            tokio::select! {
                joined = tasks.join_next_with_id() => joined,
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow_and_update() {
                        tasks.abort_all();
                        while tasks.join_next().await.is_some() {}
                        return;
                    }
                    continue;
                }
            }
        } else {
            tasks.join_next_with_id().await
        };

        match joined {
            Some(Ok((task_id, result))) => {
                if let Some((provider_id, generation, mode)) = provider_ids.remove(&task_id) {
                    apply_refresh(
                        &state,
                        &updates,
                        provider_id,
                        generation,
                        mode,
                        result.map_err(AdapterError::diagnostic_code),
                    )
                    .await;
                }
            }
            Some(Err(error)) => {
                if let Some((provider_id, generation, mode)) = provider_ids.remove(&error.id()) {
                    let diagnostic_code = if error.is_panic() {
                        "provider_panicked"
                    } else {
                        "provider_cancelled"
                    };
                    apply_refresh(
                        &state,
                        &updates,
                        provider_id,
                        generation,
                        mode,
                        Err(diagnostic_code),
                    )
                    .await;
                }
            }
            None => break,
        }
    }
}

async fn apply_refresh(
    state: &RwLock<SupervisorState>,
    updates: &watch::Sender<HashMap<String, ProviderSnapshot>>,
    provider_id: String,
    generation: u64,
    mode: crate::provider::RefreshMode,
    result: Result<ProviderSnapshot, &'static str>,
) {
    let outcome = match result {
        Ok(snapshot) if snapshot.provider_id != provider_id => CommitOutcome::Failure {
            status: ProviderStatus::ParseFailed,
            diagnostic_code: "provider_id_mismatch",
        },
        Ok(snapshot) if snapshot.validate().is_err() => CommitOutcome::Failure {
            status: ProviderStatus::ParseFailed,
            diagnostic_code: "invalid_provider_snapshot",
        },
        Ok(snapshot) => CommitOutcome::Snapshot(snapshot),
        Err(diagnostic_code) => CommitOutcome::Failure {
            status: if diagnostic_code == "parse_failed" {
                ProviderStatus::ParseFailed
            } else {
                ProviderStatus::Unavailable
            },
            diagnostic_code,
        },
    };
    {
        let mut state = state.write().await;
        if state.generations.get(&provider_id) != Some(&generation) {
            return;
        }
        let succeeded = match outcome {
            CommitOutcome::Snapshot(snapshot) => {
                state.snapshots.insert(provider_id.clone(), snapshot);
                true
            }
            CommitOutcome::Failure {
                status,
                diagnostic_code,
            } => {
                overlay_failure(&mut state.snapshots, &provider_id, status, diagnostic_code);
                false
            }
        };
        if mode == crate::provider::RefreshMode::Poll {
            update_poll_backoff(&mut state, &provider_id, succeeded);
        }
        updates.send_replace(state.snapshots.clone());
    }
}

enum CommitOutcome {
    Snapshot(ProviderSnapshot),
    Failure {
        status: ProviderStatus,
        diagnostic_code: &'static str,
    },
}

async fn eligible_poll_adapters(
    state: &RwLock<SupervisorState>,
    adapters: &[Arc<dyn ProviderAdapter>],
) -> Vec<Arc<dyn ProviderAdapter>> {
    let state = state.read().await;
    let now = tokio::time::Instant::now();
    adapters
        .iter()
        .filter(|adapter| {
            state
                .poll_backoff
                .get(adapter.id())
                .is_none_or(|backoff| backoff.next_eligible_at <= now)
        })
        .cloned()
        .collect()
}

fn update_poll_backoff(state: &mut SupervisorState, provider_id: &str, succeeded: bool) {
    let base_interval = state.current_interval;
    let backoff = state
        .poll_backoff
        .entry(provider_id.to_owned())
        .or_insert(PollBackoff {
            consecutive_failures: 0,
            next_eligible_at: tokio::time::Instant::now(),
        });
    backoff.consecutive_failures = if succeeded {
        0
    } else {
        backoff.consecutive_failures.saturating_add(1)
    };
    backoff.next_eligible_at =
        tokio::time::Instant::now() + retry_delay(base_interval, backoff.consecutive_failures);
}

fn retry_delay(base_interval: Duration, consecutive_failures: u32) -> Duration {
    let exponent = consecutive_failures.saturating_sub(1).min(6);
    Duration::from_secs(
        base_interval
            .as_secs()
            .saturating_mul(1_u64 << exponent)
            .min(120),
    )
}

fn overlay_failure(
    snapshots: &mut HashMap<String, ProviderSnapshot>,
    provider_id: &str,
    status: ProviderStatus,
    diagnostic_code: &str,
) {
    let snapshot = snapshots
        .entry(provider_id.to_owned())
        .or_insert_with(|| unavailable_placeholder(provider_id.to_owned()));
    snapshot.status = status;
    snapshot.diagnostic_code = Some(diagnostic_code.to_owned());
}

fn validate_interval(interval_secs: u64) -> Result<(), SupervisorError> {
    if matches!(interval_secs, 20 | 60 | 120) {
        Ok(())
    } else {
        Err(SupervisorError::InvalidInterval)
    }
}

fn unavailable_placeholder(provider_id: String) -> ProviderSnapshot {
    ProviderSnapshot {
        display_name: provider_id.clone(),
        provider_id,
        detected: false,
        enabled: true,
        version: None,
        current_model: None,
        context_usage_percentage: None,
        context_used_tokens: None,
        context_window_tokens: None,
        status: ProviderStatus::Unavailable,
        limits: Vec::new(),
        observed_at: None,
        collected_at: None,
        diagnostic_code: None,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        },
        time::Duration,
    };

    use crate::{
        domain::{LimitKind, ProviderSnapshot, ProviderStatus, UsageLimit},
        provider::{AdapterError, ProviderAdapter, RefreshMode},
    };

    use super::{Supervisor, SupervisorError, TestPublicationHook};

    struct FakeAdapter {
        id: &'static str,
        responses: Mutex<VecDeque<Result<ProviderSnapshot, AdapterError>>>,
    }

    struct SlowAdapter;

    struct PanicAfterReadyAdapter {
        calls: AtomicUsize,
    }

    struct DropProbeAdapter {
        started: Arc<tokio::sync::Notify>,
        dropped: Arc<AtomicUsize>,
    }

    struct RacingAdapter {
        id: &'static str,
        mode: RefreshMode,
        calls: AtomicUsize,
        first_started: Arc<tokio::sync::Notify>,
        release_first: Arc<tokio::sync::Notify>,
    }

    struct TimedAdapter {
        id: &'static str,
        mode: RefreshMode,
        origin: tokio::time::Instant,
        responses: Mutex<VecDeque<Result<ProviderSnapshot, AdapterError>>>,
        calls: Mutex<Vec<Duration>>,
    }

    impl TimedAdapter {
        fn calls(&self) -> Vec<Duration> {
            self.calls.lock().unwrap().clone()
        }
    }

    struct DropMarker(Arc<AtomicUsize>);

    impl Drop for DropMarker {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct CountingAdapter {
        id: &'static str,
        mode: RefreshMode,
        calls: AtomicUsize,
    }

    impl CountingAdapter {
        fn new(id: &'static str, mode: RefreshMode) -> Self {
            Self {
                id,
                mode,
                calls: AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for Arc<CountingAdapter> {
        fn id(&self) -> &'static str {
            self.id
        }

        fn mode(&self) -> RefreshMode {
            self.mode
        }

        async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(snapshot(self.id, 1.0))
        }
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for SlowAdapter {
        fn id(&self) -> &'static str {
            "slow"
        }

        fn mode(&self) -> RefreshMode {
            RefreshMode::Poll
        }

        async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError> {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(snapshot("slow", 99.0))
        }
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for PanicAfterReadyAdapter {
        fn id(&self) -> &'static str {
            "panic"
        }

        fn mode(&self) -> RefreshMode {
            RefreshMode::Poll
        }

        async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(snapshot("panic", 33.0))
            } else {
                panic!("test adapter panic")
            }
        }
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for DropProbeAdapter {
        fn id(&self) -> &'static str {
            "pending"
        }

        fn mode(&self) -> RefreshMode {
            RefreshMode::Poll
        }

        async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError> {
            let _marker = DropMarker(Arc::clone(&self.dropped));
            self.started.notify_one();
            std::future::pending().await
        }
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for RacingAdapter {
        fn id(&self) -> &'static str {
            self.id
        }

        fn mode(&self) -> RefreshMode {
            self.mode
        }

        async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.first_started.notify_one();
                self.release_first.notified().await;
                Ok(snapshot(self.id, 10.0))
            } else {
                Ok(snapshot(self.id, 70.0))
            }
        }
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for Arc<TimedAdapter> {
        fn id(&self) -> &'static str {
            self.id
        }

        fn mode(&self) -> RefreshMode {
            self.mode
        }

        async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError> {
            self.calls.lock().unwrap().push(self.origin.elapsed());
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(AdapterError::Unavailable))
        }
    }

    impl FakeAdapter {
        fn ready(id: &'static str, snapshot: ProviderSnapshot) -> Self {
            Self::sequence(id, vec![Ok(snapshot.clone()), Ok(snapshot)])
        }

        fn sequence(
            id: &'static str,
            responses: Vec<Result<ProviderSnapshot, AdapterError>>,
        ) -> Self {
            Self {
                id,
                responses: Mutex::new(responses.into()),
            }
        }
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for FakeAdapter {
        fn id(&self) -> &'static str {
            self.id
        }

        fn mode(&self) -> RefreshMode {
            RefreshMode::Poll
        }

        async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError> {
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Err(AdapterError::Unavailable))
        }
    }

    fn snapshot(id: &str, used_percentage: f64) -> ProviderSnapshot {
        ProviderSnapshot::ready(
            id,
            vec![UsageLimit::new(LimitKind::FiveHour, used_percentage, None, Some(300)).unwrap()],
        )
    }

    #[tokio::test(start_paused = true)]
    async fn one_provider_failure_keeps_other_snapshot_and_last_valid_value() {
        let good = FakeAdapter::ready("gemini", ProviderSnapshot::not_installed("gemini"));
        let flaky = FakeAdapter::sequence(
            "codex",
            vec![Ok(snapshot("codex", 18.0)), Err(AdapterError::Unavailable)],
        );
        let supervisor = Supervisor::new(vec![Box::new(good), Box::new(flaky)], 20).unwrap();

        supervisor.refresh_all().await;
        supervisor.refresh_all().await;

        let state = supervisor.snapshots().await;
        assert_eq!(state["codex"].limits[0].used_percentage, 18.0);
        assert_eq!(state["codex"].status, ProviderStatus::Unavailable);
        assert_eq!(state["gemini"].status, ProviderStatus::NotInstalled);
    }

    #[tokio::test(start_paused = true)]
    async fn independent_timeout_does_not_block_successful_provider() {
        let good = FakeAdapter::ready("gemini", snapshot("gemini", 7.0));
        let supervisor = Supervisor::with_timeout(
            vec![Box::new(SlowAdapter), Box::new(good)],
            20,
            Duration::from_secs(5),
        )
        .unwrap();

        supervisor.refresh_all().await;

        let state = supervisor.snapshots().await;
        assert_eq!(state["gemini"].limits[0].used_percentage, 7.0);
        assert_eq!(state["slow"].status, ProviderStatus::Unavailable);
        assert!(state["slow"].limits.is_empty());
        assert_eq!(
            state["slow"].diagnostic_code.as_deref(),
            Some("provider_timeout")
        );
    }

    #[tokio::test]
    async fn watch_receives_complete_changed_map() {
        let supervisor = Supervisor::new(
            vec![Box::new(FakeAdapter::ready(
                "codex",
                snapshot("codex", 18.0),
            ))],
            20,
        )
        .unwrap();
        let mut updates = supervisor.subscribe();

        supervisor.refresh_all().await;
        updates.changed().await.unwrap();

        assert_eq!(updates.borrow()["codex"].limits[0].used_percentage, 18.0);
    }

    #[tokio::test]
    async fn ingest_file_event_updates_state_and_watch_channel() {
        let file = Arc::new(CountingAdapter::new("claude", RefreshMode::FileEvent));
        let supervisor = Supervisor::new(vec![Box::new(file)], 20).unwrap();
        let mut updates = supervisor.subscribe();

        supervisor
            .ingest_snapshot("claude", snapshot("claude", 44.0))
            .await
            .unwrap();
        updates.changed().await.unwrap();

        assert_eq!(updates.borrow()["claude"].limits[0].used_percentage, 44.0);
    }

    #[test]
    fn invalid_interval_is_rejected() {
        assert!(Supervisor::new(Vec::new(), 21).is_err());
    }

    #[test]
    fn constructor_rejects_blank_and_duplicate_adapter_ids() {
        assert!(matches!(
            Supervisor::new(vec![Box::new(FakeAdapter::sequence(" ", vec![]))], 20),
            Err(SupervisorError::BlankAdapterId)
        ));
        assert!(matches!(
            Supervisor::new(
                vec![
                    Box::new(FakeAdapter::sequence("codex", vec![])),
                    Box::new(FakeAdapter::sequence("codex", vec![])),
                ],
                20,
            ),
            Err(SupervisorError::DuplicateAdapterId)
        ));
    }

    #[tokio::test]
    async fn invalid_and_mismatched_adapter_snapshots_become_parse_failed() {
        let mut invalid = snapshot("codex", 18.0);
        invalid.limits[0].used_percentage = f64::NAN;
        let codex = FakeAdapter::sequence("codex", vec![Ok(snapshot("codex", 18.0)), Ok(invalid)]);
        let mismatch = FakeAdapter::sequence(
            "gemini",
            vec![Ok(snapshot("codex", 99.0)), Ok(snapshot("codex", 99.0))],
        );
        let supervisor = Supervisor::new(vec![Box::new(codex), Box::new(mismatch)], 20).unwrap();

        supervisor.refresh_all().await;
        supervisor.refresh_all().await;

        let state = supervisor.snapshots().await;
        assert_eq!(state["codex"].limits[0].used_percentage, 18.0);
        assert_eq!(state["codex"].status, ProviderStatus::ParseFailed);
        assert_eq!(
            state["codex"].diagnostic_code.as_deref(),
            Some("invalid_provider_snapshot")
        );
        assert_eq!(state["gemini"].status, ProviderStatus::ParseFailed);
        assert!(state["gemini"].limits.is_empty());
        assert_eq!(
            state["gemini"].diagnostic_code.as_deref(),
            Some("provider_id_mismatch")
        );
    }

    #[tokio::test]
    async fn file_event_ingest_enforces_registration_mode_validation_and_identity() {
        let file = Arc::new(CountingAdapter::new("claude", RefreshMode::FileEvent));
        let poll = Arc::new(CountingAdapter::new("codex", RefreshMode::Poll));
        let supervisor = Supervisor::new(vec![Box::new(file), Box::new(poll)], 20).unwrap();

        assert_eq!(
            supervisor
                .ingest_snapshot("unknown", snapshot("unknown", 1.0))
                .await,
            Err(SupervisorError::UnknownProvider)
        );
        assert_eq!(
            supervisor
                .ingest_snapshot("codex", snapshot("codex", 1.0))
                .await,
            Err(SupervisorError::NotFileEventProvider)
        );
        assert_eq!(
            supervisor
                .ingest_snapshot("claude", snapshot("codex", 1.0))
                .await,
            Err(SupervisorError::ProviderIdMismatch)
        );
        assert_eq!(
            supervisor.snapshots().await["claude"].status,
            ProviderStatus::ParseFailed
        );

        let mut invalid = snapshot("claude", 1.0);
        invalid.display_name.clear();
        assert_eq!(
            supervisor.ingest_snapshot("claude", invalid).await,
            Err(SupervisorError::InvalidSnapshot)
        );
        assert_eq!(
            supervisor.snapshots().await["claude"]
                .diagnostic_code
                .as_deref(),
            Some("invalid_provider_snapshot")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn interval_poll_ignores_file_event_adapters() {
        let poll = Arc::new(CountingAdapter::new("codex", RefreshMode::Poll));
        let file = Arc::new(CountingAdapter::new("claude", RefreshMode::FileEvent));
        let supervisor = Arc::new(
            Supervisor::new(vec![Box::new(poll.clone()), Box::new(file.clone())], 20).unwrap(),
        );

        supervisor.start().await.unwrap();
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::task::yield_now().await;

        assert_eq!(poll.calls(), 1);
        assert_eq!(file.calls(), 0);
        supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn manual_refresh_reads_poll_and_file_event_adapters() {
        let poll = Arc::new(CountingAdapter::new("codex", RefreshMode::Poll));
        let file = Arc::new(CountingAdapter::new("claude", RefreshMode::FileEvent));
        let supervisor =
            Supervisor::new(vec![Box::new(poll.clone()), Box::new(file.clone())], 20).unwrap();

        supervisor.refresh_all().await;

        assert_eq!(poll.calls(), 1);
        assert_eq!(file.calls(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn interval_can_be_updated() {
        let poll = Arc::new(CountingAdapter::new("codex", RefreshMode::Poll));
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(poll.clone())], 120).unwrap());
        supervisor.start().await.unwrap();

        supervisor.update_interval(20).await.unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::task::yield_now().await;

        assert_eq!(poll.calls(), 1);
        supervisor.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_stops_future_polls() {
        let poll = Arc::new(CountingAdapter::new("codex", RefreshMode::Poll));
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(poll.clone())], 20).unwrap());
        supervisor.start().await.unwrap();
        supervisor.shutdown().await;

        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;

        assert_eq!(poll.calls(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_cancels_an_in_flight_poll_without_waiting_for_timeout() {
        let supervisor = Arc::new(
            Supervisor::with_timeout(vec![Box::new(SlowAdapter)], 20, Duration::from_secs(5))
                .unwrap(),
        );
        supervisor.start().await.unwrap();
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::task::yield_now().await;
        let shutdown_started = tokio::time::Instant::now();

        supervisor.shutdown().await;

        assert_eq!(shutdown_started.elapsed(), Duration::ZERO);
    }

    #[tokio::test]
    async fn adapter_panic_retains_last_valid_snapshot_and_notifies_watchers() {
        let panic_adapter = PanicAfterReadyAdapter {
            calls: AtomicUsize::new(0),
        };
        let good = FakeAdapter::ready("gemini", snapshot("gemini", 7.0));
        let supervisor =
            Supervisor::new(vec![Box::new(panic_adapter), Box::new(good)], 20).unwrap();
        let mut updates = supervisor.subscribe();
        supervisor.refresh_all().await;
        updates.changed().await.unwrap();

        supervisor.refresh_all().await;
        updates.changed().await.unwrap();

        let state = updates.borrow().clone();
        assert_eq!(state["panic"].limits[0].used_percentage, 33.0);
        assert_eq!(state["panic"].status, ProviderStatus::Unavailable);
        assert_eq!(
            state["panic"].diagnostic_code.as_deref(),
            Some("provider_panicked")
        );
        assert_eq!(state["gemini"].limits[0].used_percentage, 7.0);
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_drops_in_flight_adapter_future() {
        let started = Arc::new(tokio::sync::Notify::new());
        let dropped = Arc::new(AtomicUsize::new(0));
        let probe = DropProbeAdapter {
            started: Arc::clone(&started),
            dropped: Arc::clone(&dropped),
        };
        let supervisor = Arc::new(
            Supervisor::with_timeout(vec![Box::new(probe)], 20, Duration::from_secs(120)).unwrap(),
        );
        supervisor.start().await.unwrap();
        tokio::time::advance(Duration::from_secs(20)).await;
        started.notified().await;

        supervisor.shutdown().await;

        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn older_refresh_result_cannot_overwrite_newer_refresh() {
        let first_started = Arc::new(tokio::sync::Notify::new());
        let release_first = Arc::new(tokio::sync::Notify::new());
        let adapter = RacingAdapter {
            id: "codex",
            mode: RefreshMode::Poll,
            calls: AtomicUsize::new(0),
            first_started: Arc::clone(&first_started),
            release_first: Arc::clone(&release_first),
        };
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(adapter)], 20).unwrap());
        let mut updates = supervisor.subscribe();
        let older = tokio::spawn({
            let supervisor = Arc::clone(&supervisor);
            async move { supervisor.refresh_all().await }
        });
        first_started.notified().await;

        supervisor.refresh_all().await;
        updates.changed().await.unwrap();
        assert_eq!(
            updates.borrow_and_update()["codex"].limits[0].used_percentage,
            70.0
        );
        release_first.notify_one();
        older.await.unwrap();

        assert_eq!(
            supervisor.snapshots().await["codex"].limits[0].used_percentage,
            70.0
        );
        assert!(!updates.has_changed().unwrap());
    }

    #[tokio::test]
    async fn file_event_ingest_supersedes_older_manual_refresh() {
        let first_started = Arc::new(tokio::sync::Notify::new());
        let release_first = Arc::new(tokio::sync::Notify::new());
        let adapter = RacingAdapter {
            id: "claude",
            mode: RefreshMode::FileEvent,
            calls: AtomicUsize::new(0),
            first_started: Arc::clone(&first_started),
            release_first: Arc::clone(&release_first),
        };
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(adapter)], 20).unwrap());
        let mut updates = supervisor.subscribe();
        let older = tokio::spawn({
            let supervisor = Arc::clone(&supervisor);
            async move { supervisor.refresh_all().await }
        });
        first_started.notified().await;

        supervisor
            .ingest_snapshot("claude", snapshot("claude", 80.0))
            .await
            .unwrap();
        updates.changed().await.unwrap();
        assert_eq!(
            updates.borrow_and_update()["claude"].limits[0].used_percentage,
            80.0
        );
        release_first.notify_one();
        older.await.unwrap();

        assert_eq!(
            supervisor.snapshots().await["claude"].limits[0].used_percentage,
            80.0
        );
        assert!(!updates.has_changed().unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn repeated_poll_failures_use_bounded_exponential_backoff() {
        let adapter = Arc::new(TimedAdapter {
            id: "codex",
            mode: RefreshMode::Poll,
            origin: tokio::time::Instant::now(),
            responses: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
        });
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(adapter.clone())], 20).unwrap());
        supervisor.start().await.unwrap();

        for advance in [20, 20, 40, 80, 120] {
            tokio::time::advance(Duration::from_secs(advance)).await;
            tokio::task::yield_now().await;
        }

        assert_eq!(
            adapter.calls(),
            [20, 40, 80, 160, 280].map(Duration::from_secs)
        );
        supervisor.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn poll_success_resets_backoff_to_current_base_interval() {
        let adapter = Arc::new(TimedAdapter {
            id: "codex",
            mode: RefreshMode::Poll,
            origin: tokio::time::Instant::now(),
            responses: Mutex::new(
                vec![
                    Err(AdapterError::Unavailable),
                    Err(AdapterError::Unavailable),
                    Ok(snapshot("codex", 1.0)),
                    Err(AdapterError::Unavailable),
                    Ok(snapshot("codex", 2.0)),
                ]
                .into(),
            ),
            calls: Mutex::new(Vec::new()),
        });
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(adapter.clone())], 20).unwrap());
        supervisor.start().await.unwrap();

        for advance in [20, 20, 40, 20, 20] {
            tokio::time::advance(Duration::from_secs(advance)).await;
            tokio::task::yield_now().await;
        }

        assert_eq!(
            adapter.calls(),
            [20, 40, 80, 100, 120].map(Duration::from_secs)
        );
        supervisor.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn interval_update_recalculates_failed_provider_eligibility() {
        let adapter = Arc::new(TimedAdapter {
            id: "codex",
            mode: RefreshMode::Poll,
            origin: tokio::time::Instant::now(),
            responses: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
        });
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(adapter.clone())], 60).unwrap());
        supervisor.start().await.unwrap();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;

        supervisor.update_interval(20).await.unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::task::yield_now().await;

        assert_eq!(adapter.calls(), [60, 80].map(Duration::from_secs));
        supervisor.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn file_event_manual_failure_never_enters_poll_backoff() {
        let adapter = Arc::new(TimedAdapter {
            id: "claude",
            mode: RefreshMode::FileEvent,
            origin: tokio::time::Instant::now(),
            responses: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
        });
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(adapter.clone())], 20).unwrap());

        supervisor.refresh_all().await;
        supervisor.start().await.unwrap();
        tokio::time::advance(Duration::from_secs(120)).await;
        tokio::task::yield_now().await;

        assert_eq!(adapter.calls().len(), 1);
        supervisor.shutdown().await;
    }

    #[tokio::test]
    async fn snapshot_publication_is_serialized_with_state_commit() {
        let file = Arc::new(CountingAdapter::new("claude", RefreshMode::FileEvent));
        let supervisor = Arc::new(Supervisor::new(vec![Box::new(file)], 20).unwrap());
        let hook = Arc::new(TestPublicationHook::new());
        supervisor.install_snapshot_publication_hook(Arc::clone(&hook));
        let updates = supervisor.subscribe();

        let older = tokio::spawn({
            let supervisor = Arc::clone(&supervisor);
            async move {
                supervisor
                    .ingest_snapshot("claude", snapshot("claude", 10.0))
                    .await
                    .unwrap()
            }
        });
        hook.reached.notified().await;
        let mut newer = tokio::spawn({
            let supervisor = Arc::clone(&supervisor);
            async move {
                supervisor
                    .ingest_snapshot("claude", snapshot("claude", 80.0))
                    .await
                    .unwrap()
            }
        });

        let newer_completed_while_older_paused =
            match tokio::time::timeout(Duration::from_millis(20), &mut newer).await {
                Ok(joined) => {
                    joined.unwrap();
                    true
                }
                Err(_) => false,
            };
        hook.release.notify_one();
        older.await.unwrap();
        if !newer_completed_while_older_paused {
            newer.await.unwrap();
        }

        assert!(!newer_completed_while_older_paused);
        assert_eq!(*updates.borrow(), supervisor.snapshots().await);
    }

    #[tokio::test]
    async fn interval_publication_is_serialized_with_state_commit() {
        let supervisor = Arc::new(Supervisor::new(Vec::new(), 20).unwrap());
        let hook = Arc::new(TestPublicationHook::new());
        supervisor.install_interval_publication_hook(Arc::clone(&hook));
        let interval_updates = supervisor.subscribe_interval();

        let older = tokio::spawn({
            let supervisor = Arc::clone(&supervisor);
            async move { supervisor.update_interval(60).await.unwrap() }
        });
        hook.reached.notified().await;
        let mut newer = tokio::spawn({
            let supervisor = Arc::clone(&supervisor);
            async move { supervisor.update_interval(120).await.unwrap() }
        });

        let newer_completed_while_older_paused =
            match tokio::time::timeout(Duration::from_millis(20), &mut newer).await {
                Ok(joined) => {
                    joined.unwrap();
                    true
                }
                Err(_) => false,
            };
        hook.release.notify_one();
        older.await.unwrap();
        if !newer_completed_while_older_paused {
            newer.await.unwrap();
        }

        assert!(!newer_completed_while_older_paused);
        assert_eq!(
            *interval_updates.borrow(),
            supervisor.current_interval().await
        );
    }
}
