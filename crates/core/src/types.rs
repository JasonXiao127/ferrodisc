use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use thiserror::Error;

pub type DriveId = String; // "win:\\\\.\\PhysicalDrive0" | "linux:/dev/nvme0n1"

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BusType {
    Nvme,
    Sata,
    UsbBridge,
    Scsi,
    Virtual,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountTarget {
    pub path: PathBuf,
    pub label: Option<String>,
    pub fs_type: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub is_multi_device: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhysicalDrive {
    pub id: DriveId,
    pub model: String,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    pub capacity_bytes: u64, // Linux: ALWAYS /sys/block/<dev>/size * 512
    pub bus: BusType,
    pub interface_desc: String,
    pub is_rotational: Option<bool>,
    pub is_removable: bool,
    pub logical_block_size: u32,
    pub physical_block_size: Option<u32>,
    pub controller_path: Option<String>, // resolved via sysfs (handles nvme-multipath)
    pub mount_points: Vec<MountTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TelemetrySource {
    UnprivilegedOs,
    DirectIoctl,
    SmartctlFallback,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DegradationReason {
    PermissionDenied,
    UsbBridgeUnsupported,
    DriverUnsupported,
    NoSensorExposed,
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HealthStatus {
    Good,
    Caution,
    Critical,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawSmartAttribute {
    pub id: u16,
    pub name: String,
    pub current: Option<u8>,
    pub worst: Option<u8>,
    pub threshold: Option<u8>, // from optional ATA 0xD1 READ THRESHOLDS
    pub is_prefail: bool,      // ATA: `flags & 1 != 0`; NVMe: false
    pub raw_value: u64,
    pub raw_display: String,
    pub status: HealthStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartSnapshot {
    pub drive_id: DriveId,
    pub sampled_at_epoch_ms: u64,
    pub source: TelemetrySource,
    pub degradation: Option<DegradationReason>,
    pub health_status: HealthStatus,
    pub wear_percent_used: Option<u8>, // counts UP: 0 = new, 100 = worn out
    pub available_spare: Option<u8>,
    pub available_spare_threshold: Option<u8>,
    pub critical_warning_bits: Option<u8>,
    pub temp_celsius: Option<f32>,
    pub temp_warn_c: Option<f32>,
    pub temp_crit_c: Option<f32>,
    pub extra_temps_celsius: Vec<(String, f32)>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub total_bytes_written: Option<u64>, // checked_mul(512_000) from NVMe u128
    pub total_bytes_read: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub media_errors: Option<u64>,
    pub throttle_transitions: Option<u64>,
    pub throttle_time_secs: Option<u64>,
    pub raw_attributes: Vec<RawSmartAttribute>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartReadOptions {
    pub fast_temp_only: bool,
    pub avoid_waking_standby: bool,
    pub allow_smartctl_fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccessPattern {
    Sequential,
    Random,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FillMode {
    Random,
    Zero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DurabilityMode {
    Unbuffered,   // O_DIRECT / FILE_FLAG_NO_BUFFERING + end-of-phase flush
    WriteThrough, // + O_DSYNC / FILE_FLAG_WRITE_THROUGH
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchPhaseSpec {
    pub pattern: AccessPattern,
    pub block_size_bytes: u32, // power-of-two, <= 64 MiB
    pub queue_depth: u32,      // per thread
    pub threads: u32,          // <= 64
    pub read_percent: u8,      // 100 = read, 0 = write, 70 = R70/W30 mix
    pub warmup_ms: u64,
    pub duration_ms: u64,
    pub passes: u32,
}

impl BenchPhaseSpec {
    pub fn short_label(&self) -> String {
        let p = match self.pattern {
            AccessPattern::Sequential => "SEQ",
            AccessPattern::Random => "RND",
        };
        let bs = if self.block_size_bytes >= 1_048_576 {
            format!("{}M", self.block_size_bytes / 1_048_576)
        } else if self.block_size_bytes >= 1_024 {
            format!("{}K", self.block_size_bytes / 1_024)
        } else {
            format!("{}B", self.block_size_bytes)
        };
        format!("{p}{bs} Q{}T{}", self.queue_depth, self.threads)
    }

    pub fn direction_label(&self) -> String {
        match self.read_percent {
            100 => "Read".to_string(),
            0 => "Write".to_string(),
            p => format!("Mix {p}/{}", 100u8.saturating_sub(p)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchConfig {
    pub target_dir: PathBuf,
    pub test_file_size_bytes: u64, // default 1 GiB
    pub fill_mode: FillMode,
    pub durability: DurabilityMode,
    pub alignment_bytes: u32, // >= 512; max(4096 [macOS: 16384], logical_bs, STATX_DIOALIGN)
    pub tick_interval_ms: u64, // >= 20; default 100 ms
    pub thermal_abort_c: Option<f32>, // enforced by ui/cli smart_poller setting `cancel`
    pub phases: Vec<BenchPhaseSpec>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct LatencyStats {
    pub mean_us: f64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub p999_us: u64,
    pub max_us: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchTick {
    pub phase_idx: usize,
    pub pass_idx: u32,
    pub is_warmup: bool, // excluded from PhaseSummary & scored metrics; plotted faded in UI
    pub elapsed_ms: u64, // monotonic ms since `run_start`
    pub phase_elapsed_ms: u64,
    pub interval_mb_s: f64, // finite decimal MB/s (10^6 B/s)
    pub interval_iops: f64,
    pub interval_latency: LatencyStats,
}

/// Compatibility alias for throughput samples carried by [`BenchTick`].
pub type ThroughputSample = BenchTick;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThermalSample {
    pub elapsed_ms: u64, // monotonic ms since `run_start`
    pub temp_celsius: Option<f32>,
    pub extra_temps_celsius: Vec<(String, f32)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhaseSummary {
    pub phase_idx: usize,
    pub spec: BenchPhaseSpec,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub ops_completed: u64,
    pub avg_mb_s: f64,  // mean across timed window (fio / diskspd parity)
    pub best_mb_s: f64, // max pass MB/s (CrystalDiskMark parity)
    pub median_mb_s: f64,
    pub avg_iops: f64,
    pub latency: LatencyStats, // cumulative across timed passes (warmup excluded)
    pub per_pass_mb_s: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchReport {
    pub schema_version: u32, // = 1
    pub privacy_masked: bool,
    pub app_version: String,
    pub os_info: String,
    pub engine_name: String, // "linux-io_uring" | "linux-pread-fallback" | "win-iocp" | "mock"
    pub drive: Option<PhysicalDrive>,
    pub config: BenchConfig,
    pub started_at_epoch_ms: u64,
    pub duration_ms: u64,
    pub smart_before: Option<SmartSnapshot>,
    pub smart_after: Option<SmartSnapshot>,
    pub phases: Vec<PhaseSummary>,
    pub ticks: Vec<BenchTick>,
    pub thermal_samples: Vec<ThermalSample>,
}

/// Progress-only events emitted by `BenchBackend::run`.
#[derive(Debug, Clone)]
pub enum BenchEvent {
    Allocating {
        bytes_written: u64,
        total_bytes: u64,
    },
    Flushing {
        phase_idx: Option<usize>,
        elapsed_ms: u64,
    },
    PhaseStarted {
        phase_idx: usize,
        spec: BenchPhaseSpec,
    },
    WarmupStarted {
        phase_idx: usize,
        pass_idx: u32,
    },
    Tick(BenchTick),
    PhaseCompleted {
        phase_idx: usize,
        summary: PhaseSummary,
    },
}

#[derive(Debug, Error, Clone)]
pub enum DiskError {
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("insufficient disk space: need {required_bytes} B, available {available_bytes} B")]
    InsufficientSpace {
        required_bytes: u64,
        available_bytes: u64,
    },
    #[error("direct I/O unsupported on target filesystem: {0}")]
    DirectIoUnsupported(String),
    #[error("device disconnected or unavailable: {0}")]
    DeviceDisconnected(String),
    #[error("benchmark cancelled")]
    Cancelled,
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("I/O error ({os_code:?}): {message}")]
    Io {
        os_code: Option<i32>,
        message: String,
    },
}

pub trait BenchBackend: Send {
    fn engine_name(&self) -> &'static str;
    /// `run_start` MUST be captured immediately AFTER `smart_before` finishes and shared with
    /// `smart_poller`. Terminal states come from `Result`, never `BenchEvent`.
    fn run(
        &mut self,
        config: &BenchConfig,
        run_start: Instant,
        cancel: &AtomicBool,
        on_event: &mut (dyn FnMut(BenchEvent) + Send),
    ) -> Result<BenchReport, DiskError>;
}

pub trait SmartProvider: Send + Sync {
    fn discover_drives(&self) -> Vec<PhysicalDrive>;
    fn read_smart(&self, drive: &PhysicalDrive, opts: SmartReadOptions) -> SmartSnapshot;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_phase() -> BenchPhaseSpec {
        BenchPhaseSpec {
            pattern: AccessPattern::Sequential,
            block_size_bytes: 1_048_576,
            queue_depth: 8,
            threads: 1,
            read_percent: 100,
            warmup_ms: 1_000,
            duration_ms: 5_000,
            passes: 3,
        }
    }

    #[test]
    fn short_label_and_direction_label_format_all_variants() {
        let mut spec = sample_phase();
        assert_eq!(spec.short_label(), "SEQ1M Q8T1");
        assert_eq!(spec.direction_label(), "Read");

        spec.read_percent = 0;
        assert_eq!(spec.direction_label(), "Write");

        spec.read_percent = 70;
        assert_eq!(spec.direction_label(), "Mix 70/30");

        spec.read_percent = 150;
        assert_eq!(spec.direction_label(), "Mix 150/0");

        spec.pattern = AccessPattern::Random;
        spec.block_size_bytes = 4_096;
        spec.queue_depth = 32;
        spec.threads = 16;
        assert_eq!(spec.short_label(), "RND4K Q32T16");

        spec.block_size_bytes = 131_072;
        spec.queue_depth = 1;
        spec.threads = 1;
        assert_eq!(spec.short_label(), "RND128K Q1T1");

        spec.block_size_bytes = 512;
        assert_eq!(spec.short_label(), "RND512B Q1T1");
    }

    #[test]
    fn smart_read_options_default_and_serde_roundtrip() -> Result<(), Box<dyn std::error::Error>> {
        let opts = SmartReadOptions::default();
        assert!(!opts.fast_temp_only);
        assert!(!opts.avoid_waking_standby);
        assert!(!opts.allow_smartctl_fallback);

        let custom = SmartReadOptions {
            fast_temp_only: true,
            avoid_waking_standby: true,
            allow_smartctl_fallback: true,
        };
        let json = serde_json::to_string(&custom)?;
        let decoded: SmartReadOptions = serde_json::from_str(&json)?;
        assert!(decoded.fast_temp_only);
        assert!(decoded.avoid_waking_standby);
        assert!(decoded.allow_smartctl_fallback);
        Ok(())
    }

    #[test]
    fn raw_smart_attribute_preserves_is_prefail() -> Result<(), Box<dyn std::error::Error>> {
        let attr = RawSmartAttribute {
            id: 5,
            name: "Reallocated_Sector_Ct".to_string(),
            current: Some(100),
            worst: Some(100),
            threshold: Some(10),
            is_prefail: true,
            raw_value: 0,
            raw_display: "0".to_string(),
            status: HealthStatus::Good,
        };
        assert!(attr.is_prefail);
        let json = serde_json::to_string(&attr)?;
        let decoded: RawSmartAttribute = serde_json::from_str(&json)?;
        assert!(decoded.is_prefail);
        assert_eq!(decoded.id, 5);
        Ok(())
    }

    #[test]
    fn throughput_sample_alias_tick_and_flushing_event_carry_contract_fields() {
        let tick = ThroughputSample {
            phase_idx: 1,
            pass_idx: 2,
            is_warmup: true,
            elapsed_ms: 250,
            phase_elapsed_ms: 100,
            interval_mb_s: 123.5,
            interval_iops: 456.0,
            interval_latency: LatencyStats {
                mean_us: 10.0,
                p50_us: 9,
                p95_us: 12,
                p99_us: 15,
                p999_us: 20,
                max_us: 30,
            },
        };
        assert!(tick.is_warmup);
        assert_eq!(tick.phase_idx, 1);

        let none_phase = BenchEvent::Flushing {
            phase_idx: None,
            elapsed_ms: 12,
        };
        match none_phase {
            BenchEvent::Flushing {
                phase_idx,
                elapsed_ms,
            } => {
                assert_eq!(phase_idx, None);
                assert_eq!(elapsed_ms, 12);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let phase_event = BenchEvent::Flushing {
            phase_idx: Some(3),
            elapsed_ms: 99,
        };
        match phase_event {
            BenchEvent::Flushing {
                phase_idx,
                elapsed_ms,
            } => {
                assert_eq!(phase_idx, Some(3));
                assert_eq!(elapsed_ms, 99);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn disk_error_display_messages() {
        let err = DiskError::InsufficientSpace {
            required_bytes: 200,
            available_bytes: 100,
        };
        assert_eq!(
            err.to_string(),
            "insufficient disk space: need 200 B, available 100 B"
        );
        let err = DiskError::InvalidConfig("bad".to_string());
        assert_eq!(err.to_string(), "invalid configuration: bad");
        let err = DiskError::Io {
            os_code: Some(5),
            message: "boom".to_string(),
        };
        assert_eq!(err.to_string(), "I/O error (Some(5)): boom");
    }
}
