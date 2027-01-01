//! Background worker threads and channel contracts.
//!
//! All discovery, S.M.A.R.T. polling, settings I/O, exports, and benchmark execution happen off
//! the UI thread. The UI sends [`UiCommand`] values and drains [`AppEvent`] values.

use crate::settings::{MAX_POLL_INTERVAL_MS, MIN_POLL_INTERVAL_MS, SettingsStore, UserSettings};
use crate::state::merge_smart_temperature_fields;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, unbounded};
use egui::Context;
use ferrodisc_core::{
    BenchBackend, BenchConfig, BenchEvent, BenchReport, BusType, DiskError, DriveId, PhysicalDrive,
    SmartProvider, SmartReadOptions, SmartSnapshot, TelemetrySource, ThermalSample,
    export_phases_csv, export_report_json, export_ticks_csv,
};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const POLL_FAST_MS: u64 = 500;
const POLL_SATA_MS: u64 = 2_000;
const SPAWN_RETRY_LOG_PREFIX: &str = "ferrodisc worker: failed to spawn";
pub const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
static EXPORT_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Factory creating a fresh benchmark backend for each run.
pub type BenchFactory = Arc<dyn Fn() -> Box<dyn BenchBackend> + Send + Sync>;

/// Export formats available from the UI worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    Json,
    PhasesCsv,
    TicksCsv,
}

/// Commands sent from the UI thread to background workers.
#[derive(Debug, Clone)]
pub enum UiCommand {
    LoadSettings,
    SaveSettings {
        settings: UserSettings,
    },
    DiscoverDrives,
    StartSmartPolling {
        drives: Vec<PhysicalDrive>,
        settings: UserSettings,
    },
    StopSmartPolling,
    RefreshSmart {
        drive: PhysicalDrive,
        settings: UserSettings,
    },
    StartBench {
        drive: Option<PhysicalDrive>,
        config: BenchConfig,
        settings: UserSettings,
    },
    CancelBench,
    ExportReport {
        report: Box<BenchReport>,
        path: PathBuf,
        kind: ExportKind,
    },
    Shutdown {
        drain_timeout: Duration,
    },
}

/// Events emitted from background workers to the UI thread.
#[derive(Debug, Clone)]
pub enum AppEvent {
    DrivesUpdated(Vec<PhysicalDrive>),
    SmartUpdated {
        drive_id: DriveId,
        snapshot: SmartSnapshot,
        temperature_only: bool,
    },
    BenchProgress(BenchEvent),
    BenchFinished(Box<BenchReport>),
    BenchCancelled {
        thermal_aborted: bool,
        reason: String,
        thermal_abort: Option<ThermalAbortRecord>,
    },
    BenchFailed(DiskError),
    ThermalSample {
        drive_id: DriveId,
        sample: ThermalSample,
    },
    SettingsLoaded {
        settings: UserSettings,
        path: PathBuf,
    },
    SettingsSaved {
        result: Result<PathBuf, String>,
    },
    ExportFinished {
        path: PathBuf,
        result: Result<(), String>,
    },
}

/// Handle to the background worker subsystem.
pub struct Worker {
    cmd_tx: Sender<UiCommand>,
    evt_rx: Receiver<AppEvent>,
    cancel_bench: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker")
            .field("cancel_bench", &self.cancel_bench.load(Ordering::Relaxed))
            .field("handle_attached", &self.handle.is_some())
            .finish_non_exhaustive()
    }
}

impl Worker {
    /// Spawn the worker manager thread and return channels for the UI.
    pub fn spawn(ctx: Context, smart: Arc<dyn SmartProvider>, bench_factory: BenchFactory) -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<UiCommand>();
        let (evt_tx, evt_rx) = unbounded::<AppEvent>();
        let cancel_bench = Arc::new(AtomicBool::new(false));
        let bench_running = Arc::new(AtomicBool::new(false));
        let sink = EventSink { tx: evt_tx, ctx };
        let thread_cancel = Arc::clone(&cancel_bench);
        let thread_running = Arc::clone(&bench_running);
        let handle = thread::Builder::new()
            .name("ferrodisc-worker".to_string())
            .spawn(move || {
                manager_loop(
                    smart,
                    bench_factory,
                    cmd_rx,
                    sink,
                    thread_cancel,
                    thread_running,
                );
            })
            .ok();
        Self {
            cmd_tx,
            evt_rx,
            cancel_bench,
            handle,
        }
    }

    /// Send a command; returns `false` if the worker thread has exited.
    pub fn send(&self, command: UiCommand) -> bool {
        self.cmd_tx.send(command).is_ok()
    }

    /// Event receiver drained by the UI each frame.
    pub fn receiver(&self) -> &Receiver<AppEvent> {
        &self.evt_rx
    }

    /// Request cancellation of the active benchmark immediately.
    pub fn cancel_bench(&self) {
        self.cancel_bench.store(true, Ordering::SeqCst);
    }

    /// Ask the manager thread to stop and wait for it (tests/shutdown).
    pub fn shutdown(mut self) {
        self.shutdown_with_timeout(SHUTDOWN_DRAIN_TIMEOUT);
    }

    /// Request an asynchronous shutdown without blocking the caller.
    pub fn request_shutdown(&mut self, drain_timeout: Duration) {
        if let Some(handle) = self.handle.take() {
            let _ = self.cmd_tx.send(UiCommand::Shutdown { drain_timeout });
            drop(handle);
        }
    }

    /// Drain pending worker writes for up to `drain_timeout`, then stop the manager thread.
    pub fn shutdown_with_timeout(&mut self, drain_timeout: Duration) {
        if let Some(handle) = self.handle.take() {
            let _ = self.cmd_tx.send(UiCommand::Shutdown { drain_timeout });
            let _ = handle.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = self.cmd_tx.send(UiCommand::Shutdown {
                drain_timeout: Duration::ZERO,
            });
            // Detach the manager thread so dropping the UI never blocks window close.
            drop(handle);
        }
    }
}

#[derive(Debug, Default)]
struct PendingWrites {
    count: Mutex<usize>,
    condvar: Condvar,
}

impl PendingWrites {
    fn begin(self: &Arc<Self>) -> PendingWriteGuard {
        let mut count = lock(&self.count);
        *count = count.saturating_add(1);
        drop(count);
        PendingWriteGuard {
            pending: Arc::clone(self),
        }
    }

    fn wait_drained(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        let mut count = lock(&self.count);
        while *count > 0 {
            let elapsed = start.elapsed();
            if elapsed >= timeout {
                return false;
            }
            let remaining = timeout - elapsed;
            let (guard, wait) = match self.condvar.wait_timeout(count, remaining) {
                Ok(result) => result,
                Err(poisoned) => poisoned.into_inner(),
            };
            count = guard;
            if wait.timed_out() && *count > 0 {
                return false;
            }
        }
        true
    }
}

struct PendingWriteGuard {
    pending: Arc<PendingWrites>,
}

impl Drop for PendingWriteGuard {
    fn drop(&mut self) {
        {
            let mut count = lock(&self.pending.count);
            *count = count.saturating_sub(1);
        }
        self.pending.condvar.notify_all();
    }
}

fn write_export_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ferrodisc-export".to_string());
    for _ in 0..8 {
        let sequence = EXPORT_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!(
            ".{file_name}.{}.{sequence}.tmp",
            std::process::id()
        ));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!("failed to write {}: {err}", path.display()));
            }
        };
        let write_result = file.write_all(bytes).and_then(|_| file.sync_all());
        drop(file);
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!("failed to write {}: {err}", path.display()));
        }
        if let Err(err) = std::fs::rename(&temp_path, path) {
            if path.exists()
                && std::fs::remove_file(path).is_ok()
                && std::fs::rename(&temp_path, path).is_ok()
            {
                return Ok(());
            }
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!("failed to write {}: {err}", path.display()));
        }
        return Ok(());
    }
    Err(format!(
        "failed to write {}: could not create a unique temporary file",
        path.display()
    ))
}

/// Drain all currently queued events, coalescing `SmartUpdated` per [`DriveId`].
///
/// Full snapshots replace older full snapshots and are never replaced by a queued
/// temperature-only poll; temperature-only updates merge into a retained full snapshot.
pub fn collect_pending_events(rx: &Receiver<AppEvent>) -> Vec<AppEvent> {
    let mut ordered: Vec<AppEvent> = Vec::new();
    let mut smart_slots: HashMap<DriveId, usize> = HashMap::new();
    for event in rx.try_iter() {
        match event {
            AppEvent::SmartUpdated {
                drive_id,
                snapshot,
                temperature_only,
            } => {
                if let Some(index) = smart_slots.get(&drive_id).copied() {
                    let existing_temperature_only = match &ordered[index] {
                        AppEvent::SmartUpdated {
                            temperature_only, ..
                        } => *temperature_only,
                        _ => false,
                    };
                    if !existing_temperature_only && temperature_only {
                        if let AppEvent::SmartUpdated {
                            snapshot: existing, ..
                        } = &mut ordered[index]
                        {
                            merge_smart_temperature_fields(existing, &snapshot);
                        }
                    } else {
                        ordered[index] = AppEvent::SmartUpdated {
                            drive_id,
                            snapshot,
                            temperature_only,
                        };
                    }
                } else {
                    let index = ordered.len();
                    smart_slots.insert(drive_id.clone(), index);
                    ordered.push(AppEvent::SmartUpdated {
                        drive_id,
                        snapshot,
                        temperature_only,
                    });
                }
            }
            other => ordered.push(other),
        }
    }
    ordered
}

#[derive(Clone)]
struct EventSink {
    tx: Sender<AppEvent>,
    ctx: Context,
}

impl EventSink {
    fn emit(&self, event: AppEvent) {
        if self.tx.send(event).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

#[derive(Debug, Default)]
struct PollState {
    drives: Vec<PhysicalDrive>,
    settings: UserSettings,
    next_due: HashMap<DriveId, Instant>,
}

fn manager_loop(
    smart: Arc<dyn SmartProvider>,
    bench_factory: BenchFactory,
    cmd_rx: Receiver<UiCommand>,
    sink: EventSink,
    cancel_bench: Arc<AtomicBool>,
    bench_running: Arc<AtomicBool>,
) {
    let poll_in_flight: Arc<Mutex<HashSet<DriveId>>> = Arc::new(Mutex::new(HashSet::new()));
    let pending_writes = Arc::new(PendingWrites::default());
    let mut active_bench_drive: Option<DriveId> = None;
    let mut poll = PollState::default();

    loop {
        let wait = next_poll_wait(&poll);
        let command = match wait {
            Some(timeout) => match cmd_rx.recv_timeout(timeout) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match cmd_rx.recv() {
                Ok(command) => Some(command),
                Err(_) => break,
            },
        };

        if let Some(command) = command {
            match command {
                UiCommand::LoadSettings => {
                    let store = SettingsStore::resolve();
                    let (settings, path) = store.load();
                    sink.emit(AppEvent::SettingsLoaded { settings, path });
                }
                UiCommand::SaveSettings { settings } => {
                    let result = {
                        let _pending = pending_writes.begin();
                        let store = SettingsStore::resolve();
                        store.save(&settings)
                    };
                    sink.emit(AppEvent::SettingsSaved { result });
                }
                UiCommand::DiscoverDrives => {
                    let smart_clone = Arc::clone(&smart);
                    let sink_clone = sink.clone();
                    let spawn = thread::Builder::new()
                        .name("ferrodisc-discover".to_string())
                        .spawn(move || {
                            let drives = smart_clone.discover_drives();
                            sink_clone.emit(AppEvent::DrivesUpdated(drives));
                        });
                    if spawn.is_err() {
                        eprintln!("{SPAWN_RETRY_LOG_PREFIX} discovery worker");
                    }
                }
                UiCommand::StartSmartPolling { drives, settings } => {
                    poll.drives = drives;
                    poll.settings = settings;
                    poll.next_due.clear();
                    let now = Instant::now();
                    for drive in &poll.drives {
                        poll.next_due.insert(drive.id.clone(), now);
                    }
                }
                UiCommand::StopSmartPolling => {
                    poll.drives.clear();
                    poll.next_due.clear();
                }
                UiCommand::RefreshSmart { drive, settings } => {
                    spawn_smart_read(
                        Arc::clone(&smart),
                        drive,
                        settings.smart_read_options(),
                        sink.clone(),
                        Arc::clone(&poll_in_flight),
                    );
                }
                UiCommand::StartBench {
                    drive,
                    config,
                    settings,
                } => {
                    if bench_running.swap(true, Ordering::SeqCst) {
                        sink.emit(AppEvent::BenchFailed(DiskError::InvalidConfig(
                            "a benchmark is already running".to_string(),
                        )));
                    } else {
                        cancel_bench.store(false, Ordering::SeqCst);
                        let bench_drive_id = drive.as_ref().map(|drive| drive.id.clone());
                        let guard = BenchRunningGuard {
                            flag: Arc::clone(&bench_running),
                        };
                        let job = BenchJob {
                            smart: Arc::clone(&smart),
                            bench_factory: Arc::clone(&bench_factory),
                            drive,
                            config,
                            settings,
                            cancel: Arc::clone(&cancel_bench),
                            sink: sink.clone(),
                            running: guard,
                        };
                        let spawn = thread::Builder::new()
                            .name("ferrodisc-bench".to_string())
                            .spawn(move || run_bench_worker(job));
                        match spawn {
                            Ok(_) => active_bench_drive = bench_drive_id,
                            Err(err) => {
                                bench_running.store(false, Ordering::SeqCst);
                                sink.emit(AppEvent::BenchFailed(DiskError::Io {
                                    os_code: None,
                                    message: format!("failed to spawn benchmark worker: {err}"),
                                }));
                            }
                        }
                    }
                }
                UiCommand::CancelBench => {
                    cancel_bench.store(true, Ordering::SeqCst);
                }
                UiCommand::ExportReport { report, path, kind } => {
                    let pending = pending_writes.begin();
                    let sink_clone = sink.clone();
                    let spawn = thread::Builder::new()
                        .name("ferrodisc-export".to_string())
                        .spawn(move || {
                            let _pending = pending;
                            let output = match kind {
                                ExportKind::Json => export_report_json(report.as_ref()),
                                ExportKind::PhasesCsv => export_phases_csv(report.as_ref()),
                                ExportKind::TicksCsv => export_ticks_csv(report.as_ref()),
                            };
                            let result = write_export_atomic(&path, output.as_bytes());
                            sink_clone.emit(AppEvent::ExportFinished { path, result });
                        });
                    if spawn.is_err() {
                        eprintln!("{SPAWN_RETRY_LOG_PREFIX} export worker");
                    }
                }
                UiCommand::Shutdown { drain_timeout } => {
                    cancel_bench.store(true, Ordering::SeqCst);
                    let _ = pending_writes.wait_drained(drain_timeout);
                    break;
                }
            }
        }

        spawn_due_polls(
            &mut poll,
            &smart,
            &sink,
            bench_running.load(Ordering::SeqCst),
            active_bench_drive.as_deref(),
            &poll_in_flight,
        );
    }
}

fn next_poll_wait(poll: &PollState) -> Option<Duration> {
    if poll.drives.is_empty() {
        return None;
    }
    let now = Instant::now();
    let next = poll
        .drives
        .iter()
        .filter_map(|drive| poll.next_due.get(&drive.id).copied())
        .map(|due| due.saturating_duration_since(now))
        .min()
        .unwrap_or(Duration::ZERO);
    Some(next)
}

fn spawn_due_polls(
    poll: &mut PollState,
    smart: &Arc<dyn SmartProvider>,
    sink: &EventSink,
    bench_active: bool,
    bench_drive_id: Option<&str>,
    in_flight: &Arc<Mutex<HashSet<DriveId>>>,
) {
    if poll.drives.is_empty() {
        return;
    }
    let now = Instant::now();
    for index in 0..poll.drives.len() {
        let drive = poll.drives[index].clone();
        let due = poll.next_due.get(&drive.id).copied().unwrap_or(now);
        if now < due {
            continue;
        }
        let interval = poll_interval(&drive, &poll.settings, bench_active);
        poll.next_due.insert(drive.id.clone(), now + interval);
        if bench_active && bench_drive_id == Some(drive.id.as_str()) {
            // The benchmark's thermal poller owns S.M.A.R.T. reads for this drive while running.
            continue;
        }
        let options = if bench_active {
            poll.settings.thermal_read_options()
        } else {
            poll.settings.smart_read_options()
        };
        spawn_smart_read(
            Arc::clone(smart),
            drive,
            options,
            sink.clone(),
            Arc::clone(in_flight),
        );
    }
    let active_ids: HashSet<&str> = poll.drives.iter().map(|drive| drive.id.as_str()).collect();
    poll.next_due
        .retain(|drive_id, _| active_ids.contains(drive_id.as_str()));
}

fn poll_interval(drive: &PhysicalDrive, settings: &UserSettings, bench_active: bool) -> Duration {
    if bench_active {
        if drive.bus == BusType::Nvme {
            Duration::from_millis(POLL_FAST_MS)
        } else {
            Duration::from_millis(POLL_SATA_MS)
        }
    } else {
        let interval = settings
            .poll_interval_ms
            .clamp(MIN_POLL_INTERVAL_MS, MAX_POLL_INTERVAL_MS);
        Duration::from_millis(interval)
    }
}

struct InFlightGuard {
    set: Arc<Mutex<HashSet<DriveId>>>,
    drive_id: DriveId,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        lock(&self.set).remove(&self.drive_id);
    }
}

fn spawn_smart_read(
    smart: Arc<dyn SmartProvider>,
    drive: PhysicalDrive,
    options: SmartReadOptions,
    sink: EventSink,
    in_flight: Arc<Mutex<HashSet<DriveId>>>,
) {
    let drive_id = drive.id.clone();
    {
        let mut guard = lock(&in_flight);
        if !guard.insert(drive_id.clone()) {
            return;
        }
    }
    let guard = InFlightGuard {
        set: Arc::clone(&in_flight),
        drive_id: drive_id.clone(),
    };
    let temperature_only = options.fast_temp_only;
    let spawn = thread::Builder::new()
        .name(worker_thread_name("smart", &drive_id))
        .spawn(move || {
            let _guard = guard;
            let snapshot = smart.read_smart(&drive, options);
            sink.emit(AppEvent::SmartUpdated {
                drive_id,
                snapshot,
                temperature_only,
            });
        });
    if spawn.is_err() {
        // Dropping the failed closure runs `InFlightGuard`, clearing the in-flight slot.
        eprintln!("{SPAWN_RETRY_LOG_PREFIX} SMART read worker");
    }
}

struct BenchRunningGuard {
    flag: Arc<AtomicBool>,
}

impl BenchRunningGuard {
    fn finish(&self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

impl Drop for BenchRunningGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

struct BenchJob {
    smart: Arc<dyn SmartProvider>,
    bench_factory: BenchFactory,
    drive: Option<PhysicalDrive>,
    config: BenchConfig,
    settings: UserSettings,
    cancel: Arc<AtomicBool>,
    sink: EventSink,
    running: BenchRunningGuard,
}

fn run_bench_worker(job: BenchJob) {
    let panic_sink = job.sink.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_bench_worker_inner(job);
    }));
    if outcome.is_err() {
        panic_sink.emit(AppEvent::BenchFailed(DiskError::Io {
            os_code: None,
            message: "benchmark worker panicked".to_string(),
        }));
    }
}

fn run_bench_worker_inner(job: BenchJob) {
    let BenchJob {
        smart,
        bench_factory,
        drive,
        config,
        settings,
        cancel,
        sink,
        running,
    } = job;
    let smart_before = drive
        .as_ref()
        .map(|drive| smart.read_smart(drive, settings.smart_read_options()));
    if let (Some(drive), Some(snapshot)) = (&drive, &smart_before) {
        sink.emit(AppEvent::SmartUpdated {
            drive_id: drive.id.clone(),
            snapshot: snapshot.clone(),
            temperature_only: false,
        });
    }

    // `run_start` is captured immediately after `smart_before` finishes and shared with the
    // thermal poller and benchmark engine.
    let run_start = Instant::now();

    let thermal_poller = match drive.as_ref() {
        Some(drive) => ThermalPoller::start(
            Arc::clone(&smart),
            drive.clone(),
            run_start,
            Arc::clone(&cancel),
            config.thermal_abort_c,
            settings.clone(),
            sink.clone(),
        ),
        None => None,
    };
    if drive.is_some() && thermal_poller.is_none() {
        eprintln!("{SPAWN_RETRY_LOG_PREFIX} benchmark thermal poller");
        if config.thermal_abort_c.is_some() {
            running.finish();
            sink.emit(AppEvent::BenchFailed(DiskError::Io {
                os_code: None,
                message: "failed to start thermal abort poller".to_string(),
            }));
            return;
        }
    }
    let poller_started = thermal_poller.is_some();

    let mut backend = (bench_factory)();
    let mut on_event = |event: BenchEvent| {
        sink.emit(AppEvent::BenchProgress(event));
    };
    let result = backend.run(&config, run_start, cancel.as_ref(), &mut on_event);

    let (thermal_samples, thermal_abort) = match thermal_poller {
        Some(poller) => poller.stop(),
        None => (Vec::new(), None),
    };

    match result {
        Ok(mut report) => {
            if let Some(abort) = thermal_abort {
                let reason = abort.message();
                running.finish();
                sink.emit(AppEvent::BenchCancelled {
                    thermal_aborted: true,
                    reason,
                    thermal_abort: Some(abort),
                });
                return;
            }
            let smart_after = drive
                .as_ref()
                .map(|drive| smart.read_smart(drive, settings.smart_read_options()));
            if let (Some(drive), Some(snapshot)) = (&drive, &smart_after) {
                sink.emit(AppEvent::SmartUpdated {
                    drive_id: drive.id.clone(),
                    snapshot: snapshot.clone(),
                    temperature_only: false,
                });
            }
            report.drive = drive;
            report.smart_before = smart_before;
            report.smart_after = smart_after;
            if poller_started {
                report.thermal_samples = thermal_samples;
            }
            running.finish();
            sink.emit(AppEvent::BenchFinished(Box::new(report)));
        }
        Err(error) => {
            let thermal_aborted = thermal_abort.is_some();
            let cancelled = matches!(error, DiskError::Cancelled)
                || cancel.load(Ordering::SeqCst)
                || thermal_aborted;
            if cancelled {
                let reason = match &thermal_abort {
                    Some(abort) => abort.message(),
                    None => "benchmark cancelled".to_string(),
                };
                running.finish();
                sink.emit(AppEvent::BenchCancelled {
                    thermal_aborted,
                    reason,
                    thermal_abort,
                });
            } else {
                running.finish();
                sink.emit(AppEvent::BenchFailed(error));
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThermalAbortRecord {
    pub temp_celsius: f32,
    pub threshold_celsius: f32,
    pub elapsed_ms: u64,
}

impl ThermalAbortRecord {
    pub fn message(&self) -> String {
        format!(
            "Thermal abort: {:.1} °C reached threshold {:.1} °C at {} ms",
            self.temp_celsius, self.threshold_celsius, self.elapsed_ms
        )
    }
}

#[derive(Debug, Default)]
struct ThermalShared {
    samples: Mutex<Vec<ThermalSample>>,
    abort: Mutex<Option<ThermalAbortRecord>>,
}

struct ThermalPoller {
    stop_tx: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
    shared: Arc<ThermalShared>,
}

impl ThermalPoller {
    fn start(
        smart: Arc<dyn SmartProvider>,
        drive: PhysicalDrive,
        run_start: Instant,
        cancel: Arc<AtomicBool>,
        thermal_abort_c: Option<f32>,
        settings: UserSettings,
        sink: EventSink,
    ) -> Option<Self> {
        let shared = Arc::new(ThermalShared::default());
        let (stop_tx, stop_rx) = bounded::<()>(1);
        let thread_shared = Arc::clone(&shared);
        let spawn = thread::Builder::new()
            .name("ferrodisc-thermal".to_string())
            .spawn(move || {
                thermal_loop(ThermalLoopArgs {
                    smart,
                    drive,
                    run_start,
                    cancel,
                    thermal_abort_c,
                    settings,
                    sink,
                    stop_rx,
                    shared: thread_shared,
                });
            });
        match spawn {
            Ok(handle) => Some(Self {
                stop_tx: Some(stop_tx),
                handle: Some(handle),
                shared,
            }),
            Err(_) => None,
        }
    }

    fn stop(mut self) -> (Vec<ThermalSample>, Option<ThermalAbortRecord>) {
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let samples = {
            let mut guard = lock(&self.shared.samples);
            std::mem::take(&mut *guard)
        };
        let abort = lock(&self.shared.abort).clone();
        (samples, abort)
    }
}

impl Drop for ThermalPoller {
    fn drop(&mut self) {
        if let Some(stop_tx) = self.stop_tx.take() {
            let _ = stop_tx.send(());
        }
    }
}

struct ThermalLoopArgs {
    smart: Arc<dyn SmartProvider>,
    drive: PhysicalDrive,
    run_start: Instant,
    cancel: Arc<AtomicBool>,
    thermal_abort_c: Option<f32>,
    settings: UserSettings,
    sink: EventSink,
    stop_rx: Receiver<()>,
    shared: Arc<ThermalShared>,
}

fn thermal_loop(args: ThermalLoopArgs) {
    let ThermalLoopArgs {
        smart,
        drive,
        run_start,
        cancel,
        thermal_abort_c,
        settings,
        sink,
        stop_rx,
        shared,
    } = args;
    loop {
        let snapshot = smart.read_smart(&drive, settings.thermal_read_options());
        let elapsed_ms = elapsed_ms_since(run_start);
        let sample = ThermalSample {
            elapsed_ms,
            temp_celsius: snapshot.temp_celsius,
            extra_temps_celsius: snapshot.extra_temps_celsius.clone(),
        };
        lock(&shared.samples).push(sample.clone());
        sink.emit(AppEvent::ThermalSample {
            drive_id: drive.id.clone(),
            sample,
        });
        sink.emit(AppEvent::SmartUpdated {
            drive_id: drive.id.clone(),
            snapshot: snapshot.clone(),
            temperature_only: true,
        });

        if let Some(threshold) = thermal_abort_c
            && threshold.is_finite()
            && let Some(temp) = hottest_temp(&snapshot)
            && temp >= threshold
        {
            let abort = ThermalAbortRecord {
                temp_celsius: temp,
                threshold_celsius: threshold,
                elapsed_ms,
            };
            let mut slot = lock(&shared.abort);
            if slot.is_none() {
                *slot = Some(abort);
            }
            drop(slot);
            cancel.store(true, Ordering::SeqCst);
            break;
        }

        let interval = thermal_interval(&drive, snapshot.source);
        match stop_rx.recv_timeout(interval) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

fn thermal_interval(drive: &PhysicalDrive, source: TelemetrySource) -> Duration {
    if drive.bus == BusType::Nvme || source == TelemetrySource::UnprivilegedOs {
        Duration::from_millis(POLL_FAST_MS)
    } else {
        Duration::from_millis(POLL_SATA_MS)
    }
}

fn hottest_temp(snapshot: &SmartSnapshot) -> Option<f32> {
    let mut hottest = snapshot.temp_celsius.filter(|temp| temp.is_finite());
    for (_, temp) in &snapshot.extra_temps_celsius {
        if temp.is_finite() && hottest.is_none_or(|current| *temp > current) {
            hottest = Some(*temp);
        }
    }
    hottest
}

fn elapsed_ms_since(origin: Instant) -> u64 {
    u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn worker_thread_name(prefix: &str, drive_id: &str) -> String {
    let mut name = format!("ferrodisc-{prefix}-");
    for character in drive_id.chars() {
        if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
            name.push(character);
        } else {
            name.push('_');
        }
        if name.len() >= 31 {
            break;
        }
    }
    name
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{self, Mock, MockBench};
    use ferrodisc_core::{BenchPreset, HealthStatus, TelemetrySource};

    fn wait_for_event(
        rx: &Receiver<AppEvent>,
        timeout: Duration,
        mut predicate: impl FnMut(&AppEvent) -> bool,
    ) -> Option<AppEvent> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match rx.recv_timeout(remaining) {
                Ok(event) if predicate(&event) => return Some(event),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }

    fn mock_worker() -> Worker {
        let smart: Arc<dyn SmartProvider> = Arc::new(Mock::new());
        let factory: BenchFactory = Arc::new(|| Box::new(MockBench::instant()));
        Worker::spawn(Context::default(), smart, factory)
    }

    #[test]
    fn discovery_emits_drives_updated() {
        let worker = mock_worker();
        assert!(worker.send(UiCommand::DiscoverDrives));
        let event = wait_for_event(worker.receiver(), Duration::from_secs(2), |event| {
            matches!(event, AppEvent::DrivesUpdated(_))
        });
        match event {
            Some(AppEvent::DrivesUpdated(drives)) => {
                assert!(!drives.is_empty());
                assert!(drives.iter().any(|drive| drive.bus == BusType::Nvme));
            }
            other => panic!("expected DrivesUpdated, got {other:?}"),
        }
        worker.shutdown();
    }

    #[test]
    fn benchmark_finishes_with_smart_before_and_after() {
        let worker = mock_worker();
        assert!(worker.send(UiCommand::DiscoverDrives));
        let Some(AppEvent::DrivesUpdated(drives)) =
            wait_for_event(worker.receiver(), Duration::from_secs(2), |event| {
                matches!(event, AppEvent::DrivesUpdated(_))
            })
        else {
            panic!("drives were not discovered");
        };
        let drive = drives
            .into_iter()
            .find(|drive| drive.bus == BusType::Nvme)
            .unwrap_or_else(|| panic!("mock NVMe drive missing"));
        let config = BenchPreset::Peak.build_config(drive.mount_points[0].path.clone());
        assert!(worker.send(UiCommand::StartBench {
            drive: Some(drive),
            config,
            settings: UserSettings::default(),
        }));

        let mut progress_count = 0usize;
        let mut finished: Option<Box<BenchReport>> = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && finished.is_none() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match worker.receiver().recv_timeout(remaining) {
                Ok(AppEvent::BenchProgress(_)) => progress_count += 1,
                Ok(AppEvent::BenchFinished(report)) => finished = Some(report),
                Ok(AppEvent::BenchFailed(error)) => panic!("unexpected failure: {error:?}"),
                Ok(AppEvent::BenchCancelled { reason, .. }) => {
                    panic!("unexpected cancellation: {reason}")
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        let report = finished.unwrap_or_else(|| panic!("benchmark did not finish"));
        assert_eq!(report.engine_name, "mock");
        assert!(progress_count > 0);
        assert!(report.drive.is_some());
        assert!(report.smart_before.is_some());
        assert!(report.smart_after.is_some());
        assert_eq!(
            report
                .smart_before
                .as_ref()
                .map(|snapshot| snapshot.health_status),
            Some(HealthStatus::Good)
        );
        worker.shutdown();
    }

    #[test]
    fn thermal_threshold_breach_cancels_running_benchmark() {
        struct BlockingBench;
        impl BenchBackend for BlockingBench {
            fn engine_name(&self) -> &'static str {
                "blocking-test"
            }

            fn run(
                &mut self,
                config: &BenchConfig,
                _run_start: Instant,
                cancel: &AtomicBool,
                _on_event: &mut (dyn FnMut(BenchEvent) + Send),
            ) -> Result<BenchReport, DiskError> {
                for _ in 0..400 {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(DiskError::Cancelled);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                let mut report = mock::sample_report(config, None, false);
                report.engine_name = self.engine_name().to_string();
                Ok(report)
            }
        }

        let smart: Arc<dyn SmartProvider> = Arc::new(Mock::new());
        let factory: BenchFactory = Arc::new(|| Box::new(BlockingBench));
        let worker = Worker::spawn(Context::default(), smart, factory);
        let drive = Mock::new()
            .discover_drives()
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("mock drive missing"));
        let mut config = BenchPreset::Peak.build_config(drive.mount_points[0].path.clone());
        config.thermal_abort_c = Some(30.0);
        assert!(worker.send(UiCommand::StartBench {
            drive: Some(drive),
            config,
            settings: UserSettings::default(),
        }));
        let event = wait_for_event(worker.receiver(), Duration::from_secs(3), |event| {
            matches!(
                event,
                AppEvent::BenchCancelled { .. }
                    | AppEvent::BenchFinished(_)
                    | AppEvent::BenchFailed(_)
            )
        });
        match event {
            Some(AppEvent::BenchCancelled {
                thermal_aborted,
                reason,
                thermal_abort,
            }) => {
                assert!(thermal_aborted);
                assert!(reason.contains("Thermal abort"));
                let abort = thermal_abort.unwrap_or_else(|| panic!("missing abort record"));
                assert!((abort.threshold_celsius - 30.0).abs() < 1e-4);
                assert!(abort.temp_celsius >= 30.0);
            }
            other => panic!("expected thermal abort cancellation, got {other:?}"),
        }
        worker.shutdown();
    }

    #[test]
    fn thermal_abort_wins_even_when_engine_returns_ok() {
        let smart: Arc<dyn SmartProvider> = Arc::new(Mock::new());
        let factory: BenchFactory = Arc::new(|| Box::new(MockBench::instant()));
        let worker = Worker::spawn(Context::default(), smart, factory);
        let drive = Mock::new()
            .discover_drives()
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("mock drive missing"));
        let mut config = BenchPreset::Peak.build_config(drive.mount_points[0].path.clone());
        config.thermal_abort_c = Some(30.0);
        assert!(worker.send(UiCommand::StartBench {
            drive: Some(drive),
            config,
            settings: UserSettings::default(),
        }));
        let event = wait_for_event(worker.receiver(), Duration::from_secs(3), |event| {
            matches!(
                event,
                AppEvent::BenchCancelled { .. }
                    | AppEvent::BenchFinished(_)
                    | AppEvent::BenchFailed(_)
            )
        });
        match event {
            Some(AppEvent::BenchCancelled {
                thermal_aborted,
                reason,
                thermal_abort,
            }) => {
                assert!(thermal_aborted);
                assert!(reason.contains("Thermal abort"));
                assert!(thermal_abort.is_some());
            }
            other => panic!("expected thermal abort cancellation, got {other:?}"),
        }
        worker.shutdown();
    }

    #[test]
    fn user_cancel_emits_bench_cancelled() {
        struct WaitingBench;
        impl BenchBackend for WaitingBench {
            fn engine_name(&self) -> &'static str {
                "waiting-test"
            }

            fn run(
                &mut self,
                _config: &BenchConfig,
                _run_start: Instant,
                cancel: &AtomicBool,
                _on_event: &mut (dyn FnMut(BenchEvent) + Send),
            ) -> Result<BenchReport, DiskError> {
                for _ in 0..400 {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(DiskError::Cancelled);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                Err(DiskError::Io {
                    os_code: None,
                    message: "timed out".to_string(),
                })
            }
        }
        let smart: Arc<dyn SmartProvider> = Arc::new(Mock::new());
        let factory: BenchFactory = Arc::new(|| Box::new(WaitingBench));
        let worker = Worker::spawn(Context::default(), smart, factory);
        let drive = Mock::new()
            .discover_drives()
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("mock drive missing"));
        let config = BenchPreset::Peak.build_config(drive.mount_points[0].path.clone());
        assert!(worker.send(UiCommand::StartBench {
            drive: Some(drive),
            config,
            settings: UserSettings::default(),
        }));
        thread::sleep(Duration::from_millis(20));
        worker.cancel_bench();
        let event = wait_for_event(worker.receiver(), Duration::from_secs(2), |event| {
            matches!(event, AppEvent::BenchCancelled { .. })
        });
        match event {
            Some(AppEvent::BenchCancelled {
                thermal_aborted,
                reason,
                thermal_abort,
            }) => {
                assert!(!thermal_aborted);
                assert!(thermal_abort.is_none());
                assert_eq!(reason, "benchmark cancelled");
            }
            other => panic!("expected BenchCancelled, got {other:?}"),
        }
        worker.shutdown();
    }

    #[test]
    fn collect_pending_events_coalesces_smart_updates_per_drive() {
        let (tx, rx) = unbounded::<AppEvent>();
        let base = Mock::new().read_smart(
            &Mock::new().discover_drives().remove(0),
            SmartReadOptions::default(),
        );
        for temp in [40.0f32, 41.0, 42.0] {
            let mut snapshot = base.clone();
            snapshot.temp_celsius = Some(temp);
            let _ = tx.send(AppEvent::SmartUpdated {
                drive_id: base.drive_id.clone(),
                snapshot,
                temperature_only: false,
            });
        }
        let mut other = base.clone();
        other.drive_id = "linux:/dev/other".to_string();
        other.temp_celsius = Some(50.0);
        let _ = tx.send(AppEvent::SmartUpdated {
            drive_id: other.drive_id.clone(),
            snapshot: other,
            temperature_only: false,
        });
        let _ = tx.send(AppEvent::BenchFailed(DiskError::Cancelled));
        drop(tx);

        let events = collect_pending_events(&rx);
        let smart: Vec<&SmartSnapshot> = events
            .iter()
            .filter_map(|event| match event {
                AppEvent::SmartUpdated { snapshot, .. } => Some(snapshot),
                _ => None,
            })
            .collect();
        assert_eq!(smart.len(), 2);
        assert_eq!(smart[0].temp_celsius, Some(42.0));
        assert_eq!(smart[1].temp_celsius, Some(50.0));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AppEvent::BenchFailed(DiskError::Cancelled)))
        );
    }

    #[test]
    fn collect_pending_events_keeps_full_snapshot_when_temp_update_follows() {
        let (tx, rx) = unbounded::<AppEvent>();
        let drive = Mock::new()
            .discover_drives()
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("mock drive missing"));
        let full = Mock::new().read_smart(&drive, SmartReadOptions::default());
        let mut temp_only = Mock::new().read_smart(
            &drive,
            SmartReadOptions {
                fast_temp_only: true,
                ..SmartReadOptions::default()
            },
        );
        assert!(temp_only.raw_attributes.is_empty());
        temp_only.temp_celsius = Some(58.0);
        let _ = tx.send(AppEvent::SmartUpdated {
            drive_id: drive.id.clone(),
            snapshot: full.clone(),
            temperature_only: false,
        });
        let _ = tx.send(AppEvent::SmartUpdated {
            drive_id: drive.id.clone(),
            snapshot: temp_only,
            temperature_only: true,
        });
        drop(tx);

        let events = collect_pending_events(&rx);
        assert_eq!(events.len(), 1);
        match &events[0] {
            AppEvent::SmartUpdated {
                snapshot,
                temperature_only,
                ..
            } => {
                assert!(!temperature_only);
                assert_eq!(snapshot.temp_celsius, Some(58.0));
                assert_eq!(snapshot.raw_attributes.len(), full.raw_attributes.len());
                assert_eq!(snapshot.total_bytes_written, full.total_bytes_written);
            }
            other => panic!("expected SmartUpdated, got {other:?}"),
        }
    }

    #[test]
    fn export_command_writes_json_via_worker() {
        let worker = mock_worker();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "ferrodisc-export-{}-{nanos}.json",
            std::process::id()
        ));
        let config = BenchPreset::Peak.build_config("/tmp");
        let report = Box::new(mock::sample_report(&config, None, false));
        assert!(worker.send(UiCommand::ExportReport {
            report,
            path: path.clone(),
            kind: ExportKind::Json,
        }));
        let event = wait_for_event(worker.receiver(), Duration::from_secs(2), |event| {
            matches!(event, AppEvent::ExportFinished { .. })
        });
        match event {
            Some(AppEvent::ExportFinished { path: done, result }) => {
                assert_eq!(done, path);
                assert!(result.is_ok());
                assert!(
                    std::fs::read_to_string(&path)
                        .is_ok_and(|text| text.contains("schema_version"))
                );
            }
            other => panic!("expected ExportFinished, got {other:?}"),
        }
        let _ = std::fs::remove_file(&path);
        worker.shutdown();
    }

    #[test]
    fn smart_snapshot_telemetry_source_from_mock_is_stable() {
        let mock = Mock::new();
        let drive = mock.discover_drives().into_iter().next();
        let Some(drive) = drive else {
            panic!("mock drives missing");
        };
        let snapshot = mock.read_smart(&drive, SmartReadOptions::default());
        assert_eq!(snapshot.source, TelemetrySource::UnprivilegedOs);
        assert_eq!(snapshot.drive_id, drive.id);
    }
}
