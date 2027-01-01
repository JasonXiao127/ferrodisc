//! Per-drive detached worker orchestration with deadline, in-flight guard, and backoff.

use crate::backend::{BackendError, SmartBackend};
use crate::smartctl;
use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError, bounded};
use ferrodisc_core::{
    BusType, DegradationReason, DriveId, HealthStatus, PhysicalDrive, SmartProvider,
    SmartReadOptions, SmartSnapshot, TelemetrySource,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const DEFAULT_DEADLINE_MS: u64 = 1500;
const DEFAULT_BACKOFF_INITIAL_SECS: u64 = 15;
const DEFAULT_BACKOFF_MAX_SECS: u64 = 60;

type WorkerReply = Result<SmartSnapshot, BackendError>;
type LateReceivers = HashMap<DriveId, LateEntry>;

struct LateEntry {
    generation: u64,
    receiver: Receiver<WorkerReply>,
    opts: SmartReadOptions,
}

/// Orchestrator deadline and per-drive backoff configuration.
#[derive(Debug, Clone, Copy)]
pub struct OrchestratorConfig {
    pub deadline: Duration,
    pub backoff_initial: Duration,
    pub backoff_max: Duration,
}

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            deadline: Duration::from_millis(DEFAULT_DEADLINE_MS),
            backoff_initial: Duration::from_secs(DEFAULT_BACKOFF_INITIAL_SECS),
            backoff_max: Duration::from_secs(DEFAULT_BACKOFF_MAX_SECS),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FailureState {
    consecutive_failures: u32,
    retry_after: Instant,
    last_degradation: Option<DegradationReason>,
}

#[derive(Debug, Default)]
struct SharedState {
    failures: HashMap<DriveId, FailureState>,
    disconnected: HashSet<DriveId>,
}

enum LateReply {
    None,
    Pending,
    Closed {
        generation: u64,
    },
    Stale {
        generation: u64,
    },
    Ready {
        result: Box<WorkerReply>,
        generation: u64,
    },
}

struct InFlightGuard {
    in_flight: Arc<Mutex<HashMap<DriveId, u64>>>,
    drive_id: DriveId,
    generation: u64,
}

impl InFlightGuard {
    fn new(
        in_flight: Arc<Mutex<HashMap<DriveId, u64>>>,
        drive_id: DriveId,
        generation: u64,
    ) -> Self {
        Self {
            in_flight,
            drive_id,
            generation,
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        remove_in_flight_generation(&self.in_flight, &self.drive_id, self.generation);
    }
}

/// Detached named-worker orchestrator implementing [`SmartProvider`].
pub struct SmartOrchestrator {
    backend: Arc<dyn SmartBackend>,
    config: OrchestratorConfig,
    in_flight: Arc<Mutex<HashMap<DriveId, u64>>>,
    next_generation: AtomicU64,
    state: Arc<Mutex<SharedState>>,
    late_receivers: Arc<Mutex<LateReceivers>>,
    refresh_requested: Arc<AtomicBool>,
}

impl std::fmt::Debug for SmartOrchestrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmartOrchestrator")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl SmartOrchestrator {
    /// Create an orchestrator with the default 1500 ms deadline and 15 s -> 60 s backoff.
    pub fn new(backend: Arc<dyn SmartBackend>) -> Self {
        Self::with_config(backend, OrchestratorConfig::default())
    }

    /// Create an orchestrator wired to the host platform backend.
    pub fn system_default() -> Self {
        Self::new(crate::platform_backend())
    }

    /// Create an orchestrator with custom deadline/backoff timings.
    pub fn with_config(backend: Arc<dyn SmartBackend>, config: OrchestratorConfig) -> Self {
        Self {
            backend,
            config,
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            next_generation: AtomicU64::new(1),
            state: Arc::new(Mutex::new(SharedState::default())),
            late_receivers: Arc::new(Mutex::new(HashMap::new())),
            refresh_requested: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Active orchestrator configuration.
    pub fn config(&self) -> OrchestratorConfig {
        self.config
    }

    /// Refresh the drive list through the backend and clear the refresh request flag.
    pub fn discover_drives(&self) -> Vec<PhysicalDrive> {
        self.refresh_requested.store(false, Ordering::SeqCst);
        let drives = self.backend.discover_drives();
        {
            let mut state = lock(&self.state);
            let present: HashSet<DriveId> = drives.iter().map(|drive| drive.id.clone()).collect();
            state.disconnected.retain(|id| present.contains(id));
            let mut receivers = lock(&self.late_receivers);
            receivers.retain(|id, _| present.contains(id));
        }
        drives
    }

    /// Read S.M.A.R.T. data with a hard deadline; late replies are accepted on the next call.
    pub fn read_smart(&self, drive: &PhysicalDrive, opts: SmartReadOptions) -> SmartSnapshot {
        let id = drive.id.clone();
        let mut stale_discarded = false;

        match self.poll_late(&id, opts) {
            LateReply::Ready { result, generation } => {
                remove_in_flight_generation(&self.in_flight, &id, generation);
                return self.finish_result(drive, *result);
            }
            LateReply::Pending => {
                return unavailable_snapshot(drive, Some(DegradationReason::TimedOut));
            }
            LateReply::Closed { generation } | LateReply::Stale { generation } => {
                remove_in_flight_generation(&self.in_flight, &id, generation);
                stale_discarded = true;
            }
            LateReply::None => {}
        }

        if lock(&self.in_flight).contains_key(&id) {
            return unavailable_snapshot(drive, Some(DegradationReason::TimedOut));
        }

        if !stale_discarded {
            let blocked_degradation = {
                let state = lock(&self.state);
                match state.failures.get(&id) {
                    Some(failure) if Instant::now() < failure.retry_after => {
                        Some(failure.last_degradation)
                    }
                    _ => None,
                }
            };
            if let Some(degradation) = blocked_degradation {
                return unavailable_snapshot(drive, degradation);
            }
        }

        let generation = self.next_generation.fetch_add(1, Ordering::SeqCst);
        {
            let mut in_flight = lock(&self.in_flight);
            if in_flight.contains_key(&id) {
                return unavailable_snapshot(drive, Some(DegradationReason::TimedOut));
            }
            in_flight.insert(id.clone(), generation);
        }

        let (tx, rx) = bounded(1);
        let guard = InFlightGuard::new(Arc::clone(&self.in_flight), id.clone(), generation);
        let backend = Arc::clone(&self.backend);
        let drive_for_worker = drive.clone();
        let spawn_result = std::thread::Builder::new()
            .name(worker_thread_name(&id))
            .spawn(move || {
                let _guard = guard;
                let result = perform_read(backend.as_ref(), &drive_for_worker, opts);
                let _ = tx.send(result);
            });
        if spawn_result.is_err() {
            remove_in_flight_generation(&self.in_flight, &id, generation);
            self.record_failure(&id, Some(DegradationReason::DriverUnsupported), false);
            return unavailable_snapshot(drive, Some(DegradationReason::DriverUnsupported));
        }

        match rx.recv_timeout(self.config.deadline) {
            Ok(result) => {
                remove_in_flight_generation(&self.in_flight, &id, generation);
                self.finish_result(drive, result)
            }
            Err(RecvTimeoutError::Timeout) => {
                {
                    let mut receivers = lock(&self.late_receivers);
                    let in_flight = lock(&self.in_flight);
                    if in_flight.get(&id) == Some(&generation) {
                        receivers.insert(
                            id.clone(),
                            LateEntry {
                                generation,
                                receiver: rx,
                                opts,
                            },
                        );
                    }
                }
                self.record_failure(&id, Some(DegradationReason::TimedOut), false);
                unavailable_snapshot(drive, Some(DegradationReason::TimedOut))
            }
            Err(RecvTimeoutError::Disconnected) => {
                remove_in_flight_generation(&self.in_flight, &id, generation);
                self.record_failure(&id, Some(DegradationReason::DriverUnsupported), false);
                unavailable_snapshot(drive, Some(DegradationReason::DriverUnsupported))
            }
        }
    }

    /// Whether a worker for `drive_id` is still running or its late reply is unclaimed.
    pub fn is_in_flight(&self, drive_id: &str) -> bool {
        lock(&self.in_flight).contains_key(drive_id)
            || lock(&self.late_receivers).contains_key(drive_id)
    }

    /// Whether the last backend error for `drive_id` indicated a disconnected device.
    pub fn is_disconnected(&self, drive_id: &str) -> bool {
        lock(&self.state).disconnected.contains(drive_id)
    }

    /// Whether a disconnect requested a fresh `discover_drives()` pass.
    pub fn needs_refresh(&self) -> bool {
        self.refresh_requested.load(Ordering::SeqCst)
    }

    /// Consume and clear the refresh request flag.
    pub fn take_refresh_request(&self) -> bool {
        self.refresh_requested.swap(false, Ordering::SeqCst)
    }

    fn poll_late(&self, drive_id: &str, opts: SmartReadOptions) -> LateReply {
        let mut receivers = lock(&self.late_receivers);
        let outcome = {
            let Some(entry) = receivers.get(drive_id) else {
                return LateReply::None;
            };
            if entry.opts != opts {
                match entry.receiver.try_recv() {
                    Ok(_) => LateReply::Stale {
                        generation: entry.generation,
                    },
                    Err(TryRecvError::Empty) => LateReply::Pending,
                    Err(TryRecvError::Disconnected) => LateReply::Stale {
                        generation: entry.generation,
                    },
                }
            } else {
                match entry.receiver.try_recv() {
                    Ok(result) => LateReply::Ready {
                        result: Box::new(result),
                        generation: entry.generation,
                    },
                    Err(TryRecvError::Empty) => LateReply::Pending,
                    Err(TryRecvError::Disconnected) => LateReply::Closed {
                        generation: entry.generation,
                    },
                }
            }
        };
        if !matches!(outcome, LateReply::Pending) {
            receivers.remove(drive_id);
        }
        outcome
    }

    fn finish_result(&self, drive: &PhysicalDrive, result: WorkerReply) -> SmartSnapshot {
        match result {
            Ok(snapshot) => {
                self.clear_failure(&drive.id);
                snapshot
            }
            Err(error) => {
                let disconnect = error.is_disconnect();
                let degradation = error.degradation_reason();
                self.record_failure(&drive.id, degradation, disconnect);
                unavailable_snapshot(drive, degradation)
            }
        }
    }

    fn record_failure(
        &self,
        drive_id: &str,
        degradation: Option<DegradationReason>,
        disconnect: bool,
    ) {
        let now = Instant::now();
        let mut state = lock(&self.state);
        if disconnect {
            state.disconnected.insert(drive_id.to_string());
            self.refresh_requested.store(true, Ordering::SeqCst);
        }
        let failure = state
            .failures
            .entry(drive_id.to_string())
            .or_insert(FailureState {
                consecutive_failures: 0,
                retry_after: now,
                last_degradation: degradation,
            });
        failure.consecutive_failures = failure.consecutive_failures.saturating_add(1);
        failure.last_degradation = degradation;
        let delay = backoff_delay(
            failure.consecutive_failures,
            self.config.backoff_initial,
            self.config.backoff_max,
        );
        failure.retry_after = now.checked_add(delay).unwrap_or(now);
    }

    fn clear_failure(&self, drive_id: &str) {
        let mut state = lock(&self.state);
        state.failures.remove(drive_id);
        state.disconnected.remove(drive_id);
    }
}

impl SmartProvider for SmartOrchestrator {
    fn discover_drives(&self) -> Vec<PhysicalDrive> {
        SmartOrchestrator::discover_drives(self)
    }

    fn read_smart(&self, drive: &PhysicalDrive, opts: SmartReadOptions) -> SmartSnapshot {
        SmartOrchestrator::read_smart(self, drive, opts)
    }
}

/// Exponential backoff (`15 s -> 30 s -> 60 s` with defaults, capped at `max`).
pub fn backoff_delay(consecutive_failures: u32, initial: Duration, max: Duration) -> Duration {
    if initial >= max {
        return max;
    }
    let mut delay = initial;
    let mut remaining = consecutive_failures.saturating_sub(1);
    while remaining > 0 && delay < max {
        delay = delay.saturating_mul(2);
        remaining -= 1;
    }
    delay.min(max)
}

fn perform_read(
    backend: &dyn SmartBackend,
    drive: &PhysicalDrive,
    opts: SmartReadOptions,
) -> WorkerReply {
    match backend.read_smart(drive, opts) {
        Ok(snapshot) => {
            if opts.allow_smartctl_fallback
                && matches!(drive.bus, BusType::UsbBridge | BusType::Unknown)
                && !crate::health::has_full_smart_telemetry(&snapshot)
                && let Some(mut fallback) = smartctl::read_via_smartctl(drive, opts)
            {
                crate::health::merge_temperature_fallback(&mut fallback, &snapshot);
                return Ok(fallback);
            }
            Ok(snapshot)
        }
        Err(error) => {
            if !error.is_disconnect()
                && opts.allow_smartctl_fallback
                && matches!(drive.bus, BusType::UsbBridge | BusType::Unknown)
                && let Some(snapshot) = smartctl::read_via_smartctl(drive, opts)
            {
                Ok(snapshot)
            } else {
                Err(error)
            }
        }
    }
}

fn unavailable_snapshot(
    drive: &PhysicalDrive,
    degradation: Option<DegradationReason>,
) -> SmartSnapshot {
    let mut snapshot = crate::blank_snapshot(&drive.id, TelemetrySource::Unavailable);
    snapshot.degradation = degradation;
    snapshot.health_status = HealthStatus::Unknown;
    snapshot
}

fn remove_in_flight_generation(
    in_flight: &Mutex<HashMap<DriveId, u64>>,
    drive_id: &str,
    generation: u64,
) -> bool {
    let mut entries = lock(in_flight);
    if entries.get(drive_id) == Some(&generation) {
        entries.remove(drive_id);
        true
    } else {
        false
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn worker_thread_name(drive_id: &str) -> String {
    let mut name = String::from("smart-");
    for character in drive_id.chars() {
        if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
            name.push(character);
        } else {
            name.push('_');
        }
        if name.len() >= 32 {
            break;
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[derive(Debug, Clone)]
    enum MockAction {
        Ok {
            delay: Duration,
            temp: f32,
        },
        Fail {
            delay: Duration,
            error: BackendError,
        },
    }

    struct MockBackend {
        calls: AtomicUsize,
        action: MockAction,
    }

    impl MockBackend {
        fn new(action: MockAction) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                action,
            })
        }
    }

    impl SmartBackend for MockBackend {
        fn discover_drives(&self) -> Vec<PhysicalDrive> {
            Vec::new()
        }

        fn read_smart(
            &self,
            drive: &PhysicalDrive,
            _opts: SmartReadOptions,
        ) -> Result<SmartSnapshot, BackendError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match &self.action {
                MockAction::Ok { delay, temp } => {
                    if !delay.is_zero() {
                        std::thread::sleep(*delay);
                    }
                    let mut snapshot =
                        crate::blank_snapshot(&drive.id, TelemetrySource::DirectIoctl);
                    snapshot.temp_celsius = Some(*temp);
                    snapshot.health_status = HealthStatus::Good;
                    Ok(snapshot)
                }
                MockAction::Fail { delay, error } => {
                    if !delay.is_zero() {
                        std::thread::sleep(*delay);
                    }
                    Err(error.clone())
                }
            }
        }
    }

    fn sample_drive(bus: BusType) -> PhysicalDrive {
        PhysicalDrive {
            id: "linux:/dev/test0".to_string(),
            model: "Test".to_string(),
            serial: None,
            firmware: None,
            capacity_bytes: 0,
            bus,
            interface_desc: String::new(),
            is_rotational: Some(false),
            is_removable: false,
            logical_block_size: 512,
            physical_block_size: None,
            controller_path: None,
            mount_points: Vec::new(),
        }
    }

    fn orchestrator(backend: &Arc<MockBackend>, config: OrchestratorConfig) -> SmartOrchestrator {
        let backend_arc = Arc::clone(backend);
        let backend_dyn: Arc<dyn SmartBackend> = backend_arc;
        SmartOrchestrator::with_config(backend_dyn, config)
    }

    #[test]
    fn timeout_returns_timed_out_and_accepts_late_reply() {
        let backend = MockBackend::new(MockAction::Ok {
            delay: Duration::from_millis(80),
            temp: 41.0,
        });
        let orch = orchestrator(
            &backend,
            OrchestratorConfig {
                deadline: Duration::from_millis(15),
                backoff_initial: Duration::from_secs(60),
                backoff_max: Duration::from_secs(60),
            },
        );
        let drive = sample_drive(BusType::Unknown);
        let opts = SmartReadOptions::default();

        let first = orch.read_smart(&drive, opts);
        assert_eq!(first.source, TelemetrySource::Unavailable);
        assert_eq!(first.degradation, Some(DegradationReason::TimedOut));
        assert_eq!(first.health_status, HealthStatus::Unknown);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
        assert!(orch.is_in_flight(&drive.id));

        let second = orch.read_smart(&drive, opts);
        assert_eq!(second.source, TelemetrySource::Unavailable);
        assert_eq!(second.degradation, Some(DegradationReason::TimedOut));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);

        std::thread::sleep(Duration::from_millis(130));
        let third = orch.read_smart(&drive, opts);
        assert_eq!(third.source, TelemetrySource::DirectIoctl);
        assert_eq!(third.temp_celsius, Some(41.0));
        assert_eq!(third.health_status, HealthStatus::Good);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
        assert!(!orch.is_in_flight(&drive.id));
    }

    #[test]
    fn backoff_blocks_retries_and_grows_to_cap() {
        let initial = Duration::from_secs(15);
        let max = Duration::from_secs(60);
        assert_eq!(backoff_delay(0, initial, max), initial);
        assert_eq!(backoff_delay(1, initial, max), initial);
        assert_eq!(backoff_delay(2, initial, max), Duration::from_secs(30));
        assert_eq!(backoff_delay(3, initial, max), max);
        assert_eq!(backoff_delay(4, initial, max), max);

        let backend = MockBackend::new(MockAction::Fail {
            delay: Duration::ZERO,
            error: BackendError::Io {
                os_code: Some(5),
                message: "boom".to_string(),
            },
        });
        let orch = orchestrator(
            &backend,
            OrchestratorConfig {
                deadline: Duration::from_millis(100),
                backoff_initial: Duration::from_millis(80),
                backoff_max: Duration::from_millis(160),
            },
        );
        let drive = sample_drive(BusType::Sata);
        let opts = SmartReadOptions::default();

        let first = orch.read_smart(&drive, opts);
        assert_eq!(first.source, TelemetrySource::Unavailable);
        assert_eq!(first.degradation, None);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);

        let second = orch.read_smart(&drive, opts);
        assert_eq!(second.source, TelemetrySource::Unavailable);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);

        std::thread::sleep(Duration::from_millis(120));
        let third = orch.read_smart(&drive, opts);
        assert_eq!(third.source, TelemetrySource::Unavailable);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 2);

        let fourth = orch.read_smart(&drive, opts);
        assert_eq!(fourth.source, TelemetrySource::Unavailable);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn disconnect_errors_mark_disconnected_and_request_refresh() {
        let errors = [
            BackendError::Io {
                os_code: Some(19),
                message: "ENODEV".to_string(),
            },
            BackendError::Io {
                os_code: Some(1167),
                message: "ERROR_DEVICE_NOT_CONNECTED".to_string(),
            },
            BackendError::Io {
                os_code: None,
                message: "org.freedesktop.DBus.Error.UnknownObject".to_string(),
            },
            BackendError::Disconnected {
                os_code: None,
                message: "gone".to_string(),
            },
        ];
        for error in errors {
            let backend = MockBackend::new(MockAction::Fail {
                delay: Duration::ZERO,
                error,
            });
            let orch = orchestrator(
                &backend,
                OrchestratorConfig {
                    deadline: Duration::from_millis(100),
                    backoff_initial: Duration::from_secs(60),
                    backoff_max: Duration::from_secs(60),
                },
            );
            let drive = sample_drive(BusType::Unknown);
            let snapshot = orch.read_smart(&drive, SmartReadOptions::default());
            assert_eq!(snapshot.source, TelemetrySource::Unavailable);
            assert_eq!(snapshot.health_status, HealthStatus::Unknown);
            assert!(orch.is_disconnected(&drive.id));
            assert!(orch.needs_refresh());
            assert!(orch.take_refresh_request());
            assert!(!orch.needs_refresh());
        }
    }

    #[test]
    fn late_reply_with_different_options_is_discarded() {
        let backend = MockBackend::new(MockAction::Ok {
            delay: Duration::from_millis(80),
            temp: 41.0,
        });
        let orch = orchestrator(
            &backend,
            OrchestratorConfig {
                deadline: Duration::from_millis(15),
                backoff_initial: Duration::from_secs(60),
                backoff_max: Duration::from_secs(60),
            },
        );
        let drive = sample_drive(BusType::Unknown);
        let fast_opts = SmartReadOptions {
            fast_temp_only: true,
            ..SmartReadOptions::default()
        };
        let full_opts = SmartReadOptions::default();

        let first = orch.read_smart(&drive, fast_opts);
        assert_eq!(first.degradation, Some(DegradationReason::TimedOut));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);

        std::thread::sleep(Duration::from_millis(130));
        let second = orch.read_smart(&drive, full_opts);
        assert_eq!(second.degradation, Some(DegradationReason::TimedOut));
        assert_eq!(
            backend.calls.load(Ordering::SeqCst),
            2,
            "stale fast reply must not be returned for a full read"
        );
    }

    #[test]
    fn stale_worker_guard_does_not_remove_newer_generation() {
        let in_flight = Arc::new(Mutex::new(HashMap::new()));
        {
            let mut entries = lock(&in_flight);
            entries.insert("drive".to_string(), 1);
        }
        let old_guard = InFlightGuard::new(Arc::clone(&in_flight), "drive".to_string(), 1);
        assert!(remove_in_flight_generation(&in_flight, "drive", 1));
        lock(&in_flight).insert("drive".to_string(), 2);

        drop(old_guard);
        assert_eq!(lock(&in_flight).get("drive"), Some(&2));
        assert!(!remove_in_flight_generation(&in_flight, "drive", 1));
        assert_eq!(lock(&in_flight).get("drive"), Some(&2));
        assert!(remove_in_flight_generation(&in_flight, "drive", 2));
        assert!(!lock(&in_flight).contains_key("drive"));
    }

    #[test]
    fn success_clears_failure_state_and_in_flight_guard() {
        let backend = MockBackend::new(MockAction::Ok {
            delay: Duration::ZERO,
            temp: 35.0,
        });
        let orch = orchestrator(&backend, OrchestratorConfig::default());
        let drive = sample_drive(BusType::Nvme);
        let snapshot = orch.read_smart(&drive, SmartReadOptions::default());
        assert_eq!(snapshot.source, TelemetrySource::DirectIoctl);
        assert_eq!(snapshot.temp_celsius, Some(35.0));
        assert_eq!(snapshot.health_status, HealthStatus::Good);
        assert!(!orch.is_in_flight(&drive.id));
        assert!(!orch.is_disconnected(&drive.id));
        assert_eq!(orch.config().deadline, Duration::from_millis(1500));
    }
}
