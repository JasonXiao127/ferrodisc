//! Background thermal polling for CLI benchmarks.

use ferrodisc_core::{
    BusType, PhysicalDrive, SmartReadOptions, SmartSnapshot, TelemetrySource, ThermalSample,
};
use ferrodisc_smart::SmartOrchestrator;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const THERMAL_POLL_FAST_MS: u64 = 500;
const THERMAL_POLL_SATA_PASSTHROUGH_MS: u64 = 2000;

/// Periodic polls only fetch temperature; SATA pass-through is throttled and smartctl is not
/// spawned on the hot path.
const POLL_READ_OPTIONS: SmartReadOptions = SmartReadOptions {
    fast_temp_only: true,
    avoid_waking_standby: false,
    allow_smartctl_fallback: false,
};

/// Recorded reason for cancelling a benchmark when a temperature threshold was crossed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ThermalAbort {
    pub(crate) temp_celsius: f32,
    pub(crate) threshold_celsius: f32,
    pub(crate) elapsed_ms: u64,
}

impl ThermalAbort {
    pub(crate) fn message(&self) -> String {
        format!(
            "thermal abort: {:.1} °C reached threshold {:.1} °C at {} ms",
            self.temp_celsius, self.threshold_celsius, self.elapsed_ms
        )
    }
}

#[derive(Debug, Default)]
struct SharedThermalState {
    samples: Mutex<Vec<ThermalSample>>,
    abort: Mutex<Option<ThermalAbort>>,
}

/// Handle to the background thermal polling thread.
pub(crate) struct ThermalPoller {
    stop_tx: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
    shared: Arc<SharedThermalState>,
}

impl ThermalPoller {
    pub(crate) fn start(
        orchestrator: Arc<SmartOrchestrator>,
        drive: PhysicalDrive,
        run_start: Instant,
        cancel: Arc<AtomicBool>,
        thermal_abort_c: Option<f32>,
    ) -> Option<Self> {
        let shared = Arc::new(SharedThermalState::default());
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread_shared = Arc::clone(&shared);
        let spawn = thread::Builder::new()
            .name("thermal-poll".to_string())
            .spawn(move || {
                thermal_poll_loop(
                    orchestrator,
                    drive,
                    run_start,
                    cancel,
                    thermal_abort_c,
                    stop_rx,
                    thread_shared,
                );
            });
        match spawn {
            Ok(handle) => Some(Self {
                stop_tx: Some(stop_tx),
                handle: Some(handle),
                shared,
            }),
            Err(err) => {
                eprintln!("warning: failed to start thermal poller: {err}");
                None
            }
        }
    }

    /// Stop polling, join the worker, and return collected samples plus any abort reason.
    pub(crate) fn stop(mut self) -> (Vec<ThermalSample>, Option<ThermalAbort>) {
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

fn thermal_poll_loop(
    orchestrator: Arc<SmartOrchestrator>,
    drive: PhysicalDrive,
    run_start: Instant,
    cancel: Arc<AtomicBool>,
    thermal_abort_c: Option<f32>,
    stop_rx: Receiver<()>,
    shared: Arc<SharedThermalState>,
) {
    loop {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let snapshot = orchestrator.read_smart(&drive, POLL_READ_OPTIONS);
        let elapsed_ms = elapsed_ms_since(run_start);
        lock(&shared.samples).push(ThermalSample {
            elapsed_ms,
            temp_celsius: snapshot.temp_celsius,
            extra_temps_celsius: snapshot.extra_temps_celsius.clone(),
        });

        if let Some(threshold) = thermal_abort_c
            && let Some(temp_celsius) = hottest_temp(&snapshot)
            && temp_celsius >= threshold
        {
            let abort = ThermalAbort {
                temp_celsius,
                threshold_celsius: threshold,
                elapsed_ms,
            };
            let mut abort_slot = lock(&shared.abort);
            if abort_slot.is_none() {
                eprintln!("{}; cancelling benchmark", abort.message());
                *abort_slot = Some(abort);
            }
            drop(abort_slot);
            cancel.store(true, Ordering::SeqCst);
            break;
        }

        let interval = poll_interval(&drive, snapshot.source);
        let deadline = Instant::now() + interval;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match stop_rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn poll_interval(drive: &PhysicalDrive, source: TelemetrySource) -> Duration {
    if drive.bus == BusType::Nvme || source == TelemetrySource::UnprivilegedOs {
        Duration::from_millis(THERMAL_POLL_FAST_MS)
    } else {
        Duration::from_millis(THERMAL_POLL_SATA_PASSTHROUGH_MS)
    }
}

fn hottest_temp(snapshot: &SmartSnapshot) -> Option<f32> {
    let mut hottest = snapshot.temp_celsius.filter(|value| value.is_finite());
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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisc_core::HealthStatus;

    fn sample_drive(bus: BusType) -> PhysicalDrive {
        PhysicalDrive {
            id: "linux:/dev/test0".to_string(),
            model: "Test".to_string(),
            serial: None,
            firmware: None,
            capacity_bytes: 1_000,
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

    fn sample_snapshot(
        temp: Option<f32>,
        extras: Vec<(String, f32)>,
        source: TelemetrySource,
    ) -> SmartSnapshot {
        SmartSnapshot {
            drive_id: "linux:/dev/test0".to_string(),
            sampled_at_epoch_ms: 0,
            source,
            degradation: None,
            health_status: HealthStatus::Good,
            wear_percent_used: None,
            available_spare: None,
            available_spare_threshold: None,
            critical_warning_bits: None,
            temp_celsius: temp,
            temp_warn_c: None,
            temp_crit_c: None,
            extra_temps_celsius: extras,
            power_on_hours: None,
            power_cycles: None,
            total_bytes_written: None,
            total_bytes_read: None,
            unsafe_shutdowns: None,
            media_errors: None,
            throttle_transitions: None,
            throttle_time_secs: None,
            raw_attributes: Vec::new(),
        }
    }

    #[test]
    fn poll_interval_uses_fast_path_for_nvme_and_hwmon() {
        let nvme = sample_drive(BusType::Nvme);
        let sata = sample_drive(BusType::Sata);
        assert_eq!(
            poll_interval(&nvme, TelemetrySource::DirectIoctl),
            Duration::from_millis(500)
        );
        assert_eq!(
            poll_interval(&sata, TelemetrySource::UnprivilegedOs),
            Duration::from_millis(500)
        );
        assert_eq!(
            poll_interval(&sata, TelemetrySource::DirectIoctl),
            Duration::from_millis(2000)
        );
        assert_eq!(
            poll_interval(&sata, TelemetrySource::Unavailable),
            Duration::from_millis(2000)
        );
    }

    #[test]
    fn hottest_temp_considers_primary_and_extra_sensors() {
        let snapshot = sample_snapshot(
            Some(40.0),
            vec![
                ("Sensor 2".to_string(), f32::NAN),
                ("Sensor 3".to_string(), 55.0),
            ],
            TelemetrySource::UnprivilegedOs,
        );
        assert_eq!(hottest_temp(&snapshot), Some(55.0));

        let snapshot = sample_snapshot(None, Vec::new(), TelemetrySource::Unavailable);
        assert_eq!(hottest_temp(&snapshot), None);
    }
}
