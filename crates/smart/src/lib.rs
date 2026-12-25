//! Parallel drive discovery and S.M.A.R.T. readers for ferroDisc.

pub mod ata_parse;
pub mod backend;
pub mod health;
pub mod nvme_parse;
pub mod orchestrator;
pub mod smartctl;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

pub use ata_parse::{
    AtaPassThroughResult, AtaReturnDescriptor, AtaSmartData, apply_ata_thresholds,
    derive_temps_from_attributes, parse_ata_smart_0xd0, parse_ata_thresholds,
    parse_sat16_ata_result, parse_sat16_sense, read_cstr_at, sat16_response_acceptable,
    wear_percent_from_attributes,
};
pub use backend::{BackendError, SmartBackend, StubBackend};
pub use health::{evaluate_attribute_status, evaluate_health};
pub use nvme_parse::{NvmeIdentify, NvmeLog, parse_nvme_identify, parse_nvme_log};
pub use orchestrator::{OrchestratorConfig, SmartOrchestrator, backoff_delay};
pub use smartctl::{
    SMARTCTL_TIMEOUT_MS, exit_code_acceptable, parse_smartctl_json, read_via_smartctl,
    smartctl_device_arg,
};

use ferrodisc_core::{HealthStatus, SmartSnapshot, TelemetrySource};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Create the host platform S.M.A.R.T. backend as a trait object.
pub fn platform_backend() -> Arc<dyn SmartBackend> {
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux::LinuxBackend::new())
    }
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsBackend::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosBackend::new())
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        Arc::new(StubBackend)
    }
}

/// Current wall-clock time in milliseconds since the Unix epoch (0 on clock error).
pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// An empty snapshot shell with `HealthStatus::Unknown` and no telemetry.
pub(crate) fn blank_snapshot(drive_id: &str, source: TelemetrySource) -> SmartSnapshot {
    SmartSnapshot {
        drive_id: drive_id.to_string(),
        sampled_at_epoch_ms: now_epoch_ms(),
        source,
        degradation: None,
        health_status: HealthStatus::Unknown,
        wear_percent_used: None,
        available_spare: None,
        available_spare_threshold: None,
        critical_warning_bits: None,
        temp_celsius: None,
        temp_warn_c: None,
        temp_crit_c: None,
        extra_temps_celsius: Vec::new(),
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
