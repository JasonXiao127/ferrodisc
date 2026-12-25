//! Deterministic mock drives, S.M.A.R.T. snapshots, benchmark data, and UI scenarios.

use crate::settings::UserSettings;
use crate::state::{
    AppState, BannerState, BenchActivity, BenchControls, CustomPresetDraft, DriveStatus,
    ElevationBanner, ModalState, SmartFilter, SmartRadix, Tab, ThermalAbortNotice,
};
use crate::theme::ThemeMode;
use ferrodisc_core::{
    AccessPattern, BenchBackend, BenchConfig, BenchEvent, BenchPhaseSpec, BenchPreset, BenchReport,
    BenchTick, BusType, DegradationReason, DiskError, FillMode, HealthStatus, LatencyStats,
    MountTarget, PhaseSummary, PhysicalDrive, RawSmartAttribute, SmartProvider, SmartReadOptions,
    SmartSnapshot, TelemetrySource, ThermalSample, sanitize_f64, validate_config,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Deterministic timestamp used in mock reports.
pub const MOCK_TIMESTAMP_MS: u64 = 1_700_000_000_000;
/// Identifier of the primary mock NVMe drive.
pub const MOCK_NVME0_ID: &str = "linux:/dev/nvme0n1";
/// Identifier of the secondary mock NVMe drive.
pub const MOCK_NVME1_ID: &str = "linux:/dev/nvme1n1";
/// Identifier of the caution-state mock SATA HDD.
pub const MOCK_SATA_ID: &str = "linux:/dev/sda";
/// Identifier of the mock USB bridge drive.
pub const MOCK_USB_ID: &str = "linux:/dev/sdb";

/// Named deterministic UI states matching the T3.3 snapshot matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockScenario {
    IdleDark,
    RunningThrottle,
    CompletedLight,
    SmartCaution,
    ElevationAbortBanners,
    CustomModalValidation,
    MinViewport,
}

impl MockScenario {
    pub const ALL: [MockScenario; 7] = [
        MockScenario::IdleDark,
        MockScenario::RunningThrottle,
        MockScenario::CompletedLight,
        MockScenario::SmartCaution,
        MockScenario::ElevationAbortBanners,
        MockScenario::CustomModalValidation,
        MockScenario::MinViewport,
    ];

    pub fn snapshot_name(self) -> &'static str {
        match self {
            MockScenario::IdleDark => "01_bench_idle_dark",
            MockScenario::RunningThrottle => "02_bench_running_throttle",
            MockScenario::CompletedLight => "03_bench_completed_light",
            MockScenario::SmartCaution => "04_smart_tab_caution",
            MockScenario::ElevationAbortBanners => "05_elevation_and_abort_banners",
            MockScenario::CustomModalValidation => "06_custom_modal_validation",
            MockScenario::MinViewport => "07_min_viewport_960x640",
        }
    }

    pub fn theme(self) -> ThemeMode {
        match self {
            MockScenario::CompletedLight => ThemeMode::Light,
            _ => ThemeMode::Dark,
        }
    }

    pub fn state(self) -> AppState {
        scenario_state(self)
    }
}

/// Deterministic mock S.M.A.R.T. provider.
#[derive(Debug, Clone)]
pub struct Mock {
    drives: Vec<PhysicalDrive>,
    snapshots: BTreeMap<String, SmartSnapshot>,
}

impl Default for Mock {
    fn default() -> Self {
        Self::new()
    }
}

impl Mock {
    pub fn new() -> Self {
        let drives = mock_drives();
        let snapshots = mock_snapshots();
        Self { drives, snapshots }
    }

    pub fn with_scenario(scenario: MockScenario) -> Self {
        let state = scenario_state(scenario);
        let drives: Vec<PhysicalDrive> = state
            .drives
            .iter()
            .map(|status| status.drive.clone())
            .collect();
        let snapshots = state
            .drives
            .iter()
            .filter_map(|status| {
                status
                    .smart
                    .as_ref()
                    .map(|snapshot| (status.drive.id.clone(), snapshot.clone()))
            })
            .collect();
        Self { drives, snapshots }
    }

    pub fn drives(&self) -> &[PhysicalDrive] {
        &self.drives
    }

    pub fn smart_snapshot(&self, drive_id: &str) -> Option<&SmartSnapshot> {
        self.snapshots.get(drive_id)
    }
}

impl SmartProvider for Mock {
    fn discover_drives(&self) -> Vec<PhysicalDrive> {
        self.drives.clone()
    }

    fn read_smart(&self, drive: &PhysicalDrive, opts: SmartReadOptions) -> SmartSnapshot {
        let full = if let Some(snapshot) = self.snapshots.get(&drive.id) {
            let mut snapshot = snapshot.clone();
            snapshot.drive_id = drive.id.clone();
            snapshot
        } else {
            match drive.bus {
                BusType::UsbBridge | BusType::Unknown => {
                    unavailable_snapshot(&drive.id, Some(DegradationReason::UsbBridgeUnsupported))
                }
                _ => good_snapshot(&drive.id, 40.0, 2, 1_000, 0, 0),
            }
        };
        if opts.fast_temp_only {
            temperature_only_snapshot(full)
        } else {
            full
        }
    }
}

fn temperature_only_snapshot(snapshot: SmartSnapshot) -> SmartSnapshot {
    SmartSnapshot {
        drive_id: snapshot.drive_id,
        sampled_at_epoch_ms: snapshot.sampled_at_epoch_ms,
        source: snapshot.source,
        degradation: snapshot.degradation,
        health_status: HealthStatus::Unknown,
        wear_percent_used: None,
        available_spare: None,
        available_spare_threshold: None,
        critical_warning_bits: None,
        temp_celsius: snapshot.temp_celsius,
        temp_warn_c: snapshot.temp_warn_c,
        temp_crit_c: snapshot.temp_crit_c,
        extra_temps_celsius: snapshot.extra_temps_celsius,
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

fn mount(
    path: &str,
    label: &str,
    fs_type: &str,
    total_bytes: u64,
    available_bytes: u64,
) -> MountTarget {
    MountTarget {
        path: PathBuf::from(path),
        label: Some(label.to_string()),
        fs_type: fs_type.to_string(),
        total_bytes,
        available_bytes,
        is_multi_device: false,
    }
}

/// Four deterministic physical drives: two NVMe, one caution HDD, one USB bridge.
pub fn mock_drives() -> Vec<PhysicalDrive> {
    vec![
        PhysicalDrive {
            id: MOCK_NVME0_ID.to_string(),
            model: "Samsung SSD 990 PRO 2TB".to_string(),
            serial: Some("S6Z1NJ0T123456".to_string()),
            firmware: Some("4B2QJXD7".to_string()),
            capacity_bytes: 2_000_398_934_016,
            bus: BusType::Nvme,
            interface_desc: "NVMe PCIe 4.0 x4".to_string(),
            is_rotational: Some(false),
            is_removable: false,
            logical_block_size: 512,
            physical_block_size: Some(512),
            controller_path: Some("/sys/class/nvme/nvme0".to_string()),
            mount_points: vec![mount(
                "/",
                "System",
                "ext4",
                2_000_398_934_016,
                1_100_000_000_000,
            )],
        },
        PhysicalDrive {
            id: MOCK_NVME1_ID.to_string(),
            model: "WD_BLACK SN850X 2TB".to_string(),
            serial: Some("WD00012345678".to_string()),
            firmware: Some("620311WD".to_string()),
            capacity_bytes: 2_000_398_934_016,
            bus: BusType::Nvme,
            interface_desc: "NVMe PCIe 4.0 x4".to_string(),
            is_rotational: Some(false),
            is_removable: false,
            logical_block_size: 512,
            physical_block_size: Some(512),
            controller_path: Some("/sys/class/nvme/nvme1".to_string()),
            mount_points: vec![mount(
                "/home",
                "Home",
                "btrfs",
                2_000_398_934_016,
                1_400_000_000_000,
            )],
        },
        PhysicalDrive {
            id: MOCK_SATA_ID.to_string(),
            model: "ST4000VN006-3CW104".to_string(),
            serial: Some("ZC123456".to_string()),
            firmware: Some("SC60".to_string()),
            capacity_bytes: 4_000_787_030_016,
            bus: BusType::Sata,
            interface_desc: "SATA 6.0 Gb/s".to_string(),
            is_rotational: Some(true),
            is_removable: false,
            logical_block_size: 512,
            physical_block_size: Some(4096),
            controller_path: None,
            mount_points: vec![mount(
                "/mnt/archive",
                "Archive",
                "ext4",
                4_000_787_030_016,
                2_200_000_000_000,
            )],
        },
        PhysicalDrive {
            id: MOCK_USB_ID.to_string(),
            model: "SanDisk Ultra USB 3.0".to_string(),
            serial: Some("4C530001234567".to_string()),
            firmware: Some("1.00".to_string()),
            capacity_bytes: 64_000_000_000,
            bus: BusType::UsbBridge,
            interface_desc: "USB 3.0".to_string(),
            is_rotational: Some(false),
            is_removable: true,
            logical_block_size: 512,
            physical_block_size: Some(512),
            controller_path: None,
            mount_points: vec![mount(
                "/media/usb",
                "USB",
                "exfat",
                64_000_000_000,
                32_000_000_000,
            )],
        },
    ]
}

fn raw_attr(
    id: u16,
    name: &str,
    levels: [Option<u8>; 3],
    is_prefail: bool,
    raw_value: u64,
    raw_display: &str,
    status: HealthStatus,
) -> RawSmartAttribute {
    let [current, worst, threshold] = levels;
    RawSmartAttribute {
        id,
        name: name.to_string(),
        current,
        worst,
        threshold,
        is_prefail,
        raw_value,
        raw_display: raw_display.to_string(),
        status,
    }
}

fn nvme_attributes(base_temp: f32) -> Vec<RawSmartAttribute> {
    vec![
        raw_attr(
            1,
            "Critical Warning",
            [Some(0), None, None],
            false,
            0,
            "0x00",
            HealthStatus::Good,
        ),
        raw_attr(
            2,
            "Composite Temperature",
            [Some(base_temp as u8), None, Some(75)],
            false,
            base_temp as u64,
            &format!("{base_temp:.0} °C"),
            HealthStatus::Good,
        ),
        raw_attr(
            3,
            "Available Spare",
            [Some(100), None, Some(10)],
            false,
            100,
            "100%",
            HealthStatus::Good,
        ),
        raw_attr(
            4,
            "Percentage Used",
            [Some(3), None, None],
            false,
            3,
            "3%",
            HealthStatus::Good,
        ),
        raw_attr(
            5,
            "Data Units Read",
            [None, None, None],
            false,
            121_093_750,
            "121093750",
            HealthStatus::Good,
        ),
        raw_attr(
            6,
            "Data Units Written",
            [None, None, None],
            false,
            93_750_000,
            "93750000",
            HealthStatus::Good,
        ),
        raw_attr(
            7,
            "Power On Hours",
            [None, None, None],
            false,
            12_345,
            "12345",
            HealthStatus::Good,
        ),
        raw_attr(
            8,
            "Unsafe Shutdowns",
            [None, None, None],
            false,
            2,
            "2",
            HealthStatus::Good,
        ),
        raw_attr(
            9,
            "Media Errors",
            [None, None, None],
            false,
            0,
            "0",
            HealthStatus::Good,
        ),
    ]
}

fn good_snapshot(
    drive_id: &str,
    temp: f32,
    wear: u8,
    power_on_hours: u64,
    total_bytes_written: u64,
    total_bytes_read: u64,
) -> SmartSnapshot {
    SmartSnapshot {
        drive_id: drive_id.to_string(),
        sampled_at_epoch_ms: MOCK_TIMESTAMP_MS,
        source: TelemetrySource::UnprivilegedOs,
        degradation: None,
        health_status: HealthStatus::Good,
        wear_percent_used: Some(wear),
        available_spare: Some(100),
        available_spare_threshold: Some(10),
        critical_warning_bits: Some(0),
        temp_celsius: Some(temp),
        temp_warn_c: Some(65.0),
        temp_crit_c: Some(75.0),
        extra_temps_celsius: vec![
            ("Sensor 2".to_string(), temp + 2.5),
            ("Sensor 3".to_string(), temp + 1.0),
        ],
        power_on_hours: Some(power_on_hours),
        power_cycles: Some(120),
        total_bytes_written: Some(total_bytes_written),
        total_bytes_read: Some(total_bytes_read),
        unsafe_shutdowns: Some(2),
        media_errors: Some(0),
        throttle_transitions: Some(0),
        throttle_time_secs: Some(0),
        raw_attributes: nvme_attributes(temp),
    }
}

fn caution_hdd_snapshot(drive_id: &str) -> SmartSnapshot {
    let attrs = vec![
        raw_attr(
            1,
            "Raw_Read_Error_Rate",
            [Some(100), Some(100), Some(44)],
            true,
            0,
            "0",
            HealthStatus::Good,
        ),
        raw_attr(
            5,
            "Reallocated_Sector_Ct",
            [Some(100), Some(100), Some(10)],
            true,
            2,
            "2",
            HealthStatus::Caution,
        ),
        raw_attr(
            9,
            "Power_On_Hours",
            [Some(76), Some(76), Some(0)],
            false,
            21_456,
            "21456",
            HealthStatus::Good,
        ),
        raw_attr(
            10,
            "Spin_Retry_Count",
            [Some(100), Some(100), Some(97)],
            true,
            0,
            "0",
            HealthStatus::Good,
        ),
        raw_attr(
            12,
            "Power_Cycle_Count",
            [Some(99), Some(99), Some(20)],
            false,
            418,
            "418",
            HealthStatus::Good,
        ),
        raw_attr(
            187,
            "Reported_Uncorrect",
            [Some(100), Some(100), Some(0)],
            false,
            0,
            "0",
            HealthStatus::Good,
        ),
        raw_attr(
            194,
            "Temperature_Celsius",
            [Some(53), Some(47), Some(0)],
            false,
            47,
            "47",
            HealthStatus::Caution,
        ),
        raw_attr(
            197,
            "Current_Pending_Sector",
            [Some(100), Some(100), Some(0)],
            false,
            1,
            "1",
            HealthStatus::Caution,
        ),
        raw_attr(
            198,
            "Offline_Uncorrectable",
            [Some(100), Some(100), Some(0)],
            false,
            1,
            "1",
            HealthStatus::Caution,
        ),
        raw_attr(
            199,
            "UDMA_CRC_Error_Count",
            [Some(200), Some(200), Some(0)],
            false,
            0,
            "0",
            HealthStatus::Good,
        ),
        raw_attr(
            241,
            "Total_LBAs_Written",
            [Some(100), Some(100), Some(0)],
            false,
            48_000_000_000,
            "48000000000",
            HealthStatus::Good,
        ),
    ];
    SmartSnapshot {
        drive_id: drive_id.to_string(),
        sampled_at_epoch_ms: MOCK_TIMESTAMP_MS,
        source: TelemetrySource::DirectIoctl,
        degradation: None,
        health_status: HealthStatus::Caution,
        wear_percent_used: None,
        available_spare: Some(100),
        available_spare_threshold: Some(10),
        critical_warning_bits: Some(0),
        temp_celsius: Some(47.0),
        temp_warn_c: Some(45.0),
        temp_crit_c: Some(55.0),
        extra_temps_celsius: vec![("Drive Air".to_string(), 46.0)],
        power_on_hours: Some(21_456),
        power_cycles: Some(418),
        total_bytes_written: Some(24_576_000_000_000),
        total_bytes_read: Some(31_420_000_000_000),
        unsafe_shutdowns: Some(4),
        media_errors: Some(2),
        throttle_transitions: Some(1),
        throttle_time_secs: Some(12),
        raw_attributes: attrs,
    }
}

fn unavailable_snapshot(drive_id: &str, degradation: Option<DegradationReason>) -> SmartSnapshot {
    SmartSnapshot {
        drive_id: drive_id.to_string(),
        sampled_at_epoch_ms: MOCK_TIMESTAMP_MS,
        source: TelemetrySource::Unavailable,
        degradation,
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

/// Deterministic S.M.A.R.T. snapshots for all mock drives.
pub fn mock_snapshots() -> BTreeMap<String, SmartSnapshot> {
    let mut map = BTreeMap::new();
    map.insert(
        MOCK_NVME0_ID.to_string(),
        good_snapshot(
            MOCK_NVME0_ID,
            41.0,
            3,
            12_345,
            48_000_000_000_000,
            62_000_000_000_000,
        ),
    );
    map.insert(
        MOCK_NVME1_ID.to_string(),
        good_snapshot(
            MOCK_NVME1_ID,
            39.5,
            5,
            8_910,
            21_000_000_000_000,
            29_000_000_000_000,
        ),
    );
    map.insert(MOCK_SATA_ID.to_string(), caution_hdd_snapshot(MOCK_SATA_ID));
    map.insert(
        MOCK_USB_ID.to_string(),
        unavailable_snapshot(MOCK_USB_ID, Some(DegradationReason::UsbBridgeUnsupported)),
    );
    map
}

/// Mock benchmark backend producing deterministic reports and progress events.
#[derive(Debug, Clone)]
pub struct MockBench {
    pub step_delay: Duration,
    pub throttle: bool,
}

impl Default for MockBench {
    fn default() -> Self {
        Self {
            step_delay: Duration::from_millis(12),
            throttle: true,
        }
    }
}

impl MockBench {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn instant() -> Self {
        Self {
            step_delay: Duration::ZERO,
            throttle: false,
        }
    }

    pub fn throttled() -> Self {
        Self::default()
    }

    pub fn with_throttle(mut self, throttle: bool) -> Self {
        self.throttle = throttle;
        self
    }

    pub fn with_step_delay(mut self, step_delay: Duration) -> Self {
        self.step_delay = step_delay;
        self
    }
}

impl BenchBackend for MockBench {
    fn engine_name(&self) -> &'static str {
        "mock"
    }

    fn run(
        &mut self,
        config: &BenchConfig,
        _run_start: Instant,
        cancel: &AtomicBool,
        on_event: &mut (dyn FnMut(BenchEvent) + Send),
    ) -> Result<BenchReport, DiskError> {
        simulate_report(
            config,
            self.throttle,
            Some(cancel),
            on_event,
            self.step_delay,
        )
    }
}

/// Factory used by `ferrodisc-ui --mock` and tests.
pub fn bench_factory() -> impl Fn() -> Box<dyn BenchBackend> + Send + Sync + 'static {
    || Box::new(MockBench::new())
}

/// Factory producing a configured [`MockBench`] per run.
pub fn bench_factory_with(
    bench: MockBench,
) -> impl Fn() -> Box<dyn BenchBackend> + Send + Sync + 'static {
    move || Box::new(bench.clone())
}

/// Zero-delay, non-throttled factory for fast tests.
pub fn instant_bench_factory() -> impl Fn() -> Box<dyn BenchBackend> + Send + Sync + 'static {
    || Box::new(MockBench::instant())
}

/// Build a deterministic report for `config` without waiting or emitting events.
pub fn sample_report(
    config: &BenchConfig,
    drive: Option<&PhysicalDrive>,
    throttle: bool,
) -> BenchReport {
    let mut no_events = |_event: BenchEvent| {};
    match simulate_report(config, throttle, None, &mut no_events, Duration::ZERO) {
        Ok(mut report) => {
            report.drive = drive.cloned();
            report
        }
        Err(_) => empty_report(config, drive),
    }
}

fn empty_report(config: &BenchConfig, drive: Option<&PhysicalDrive>) -> BenchReport {
    BenchReport {
        schema_version: 1,
        privacy_masked: false,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        os_info: "mock".to_string(),
        engine_name: "mock".to_string(),
        drive: drive.cloned(),
        config: config.clone(),
        started_at_epoch_ms: MOCK_TIMESTAMP_MS,
        duration_ms: 0,
        smart_before: None,
        smart_after: None,
        phases: Vec::new(),
        ticks: Vec::new(),
        thermal_samples: Vec::new(),
    }
}

fn simulate_report(
    config: &BenchConfig,
    throttle: bool,
    cancel: Option<&AtomicBool>,
    on_event: &mut (dyn FnMut(BenchEvent) + Send),
    step_delay: Duration,
) -> Result<BenchReport, DiskError> {
    validate_config(config)?;
    check_cancel(cancel)?;

    let total_bytes = config.test_file_size_bytes.max(1);
    for step in 1..=4u64 {
        check_cancel(cancel)?;
        let bytes_written = total_bytes.saturating_mul(step) / 4;
        on_event(BenchEvent::Allocating {
            bytes_written,
            total_bytes,
        });
        sleep_step(step_delay, cancel)?;
    }

    let mut elapsed_ms = 0u64;
    on_event(BenchEvent::Flushing {
        phase_idx: None,
        elapsed_ms,
    });

    let tick_ms = config.tick_interval_ms.max(20);
    let mut phases = Vec::with_capacity(config.phases.len());
    let mut ticks = Vec::new();
    let mut thermal_samples = Vec::new();

    for (phase_idx, spec) in config.phases.iter().copied().enumerate() {
        check_cancel(cancel)?;
        on_event(BenchEvent::PhaseStarted { phase_idx, spec });
        let mut phase_elapsed_ms = 0u64;

        if spec.warmup_ms > 0 {
            on_event(BenchEvent::WarmupStarted {
                phase_idx,
                pass_idx: 0,
            });
            elapsed_ms = elapsed_ms.saturating_add(tick_ms);
            phase_elapsed_ms = phase_elapsed_ms.saturating_add(tick_ms);
            let rate = throttle_adjusted_rate(
                phase_rate_mb_s(spec, phase_idx, throttle) * 0.88,
                elapsed_ms,
                throttle,
            );
            let tick = make_tick(phase_idx, 0, true, elapsed_ms, phase_elapsed_ms, rate, spec);
            emit_tick(&tick, throttle, &mut ticks, &mut thermal_samples, on_event);
            sleep_step(step_delay, cancel)?;
        }

        let simulated_passes = spec.passes.clamp(1, 16);
        for pass_idx in 0..simulated_passes {
            check_cancel(cancel)?;
            for tick_index in 0..2u32 {
                elapsed_ms = elapsed_ms.saturating_add(tick_ms);
                phase_elapsed_ms = phase_elapsed_ms.saturating_add(tick_ms);
                let pass_factor = 0.97 + 0.03 * f64::from(pass_idx % 4);
                let tick_factor = 1.0 - 0.006 * f64::from(tick_index);
                let rate = throttle_adjusted_rate(
                    phase_rate_mb_s(spec, phase_idx, throttle) * pass_factor * tick_factor,
                    elapsed_ms,
                    throttle,
                );
                let tick = make_tick(
                    phase_idx,
                    pass_idx,
                    false,
                    elapsed_ms,
                    phase_elapsed_ms,
                    rate,
                    spec,
                );
                emit_tick(&tick, throttle, &mut ticks, &mut thermal_samples, on_event);
                sleep_step(step_delay, cancel)?;
            }
        }

        check_cancel(cancel)?;
        elapsed_ms = elapsed_ms.saturating_add(tick_ms);
        on_event(BenchEvent::Flushing {
            phase_idx: Some(phase_idx),
            elapsed_ms,
        });
        sleep_step(step_delay, cancel)?;

        let summary = phase_summary(phase_idx, spec, throttle);
        phases.push(summary.clone());
        on_event(BenchEvent::PhaseCompleted { phase_idx, summary });
    }

    Ok(BenchReport {
        schema_version: 1,
        privacy_masked: false,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        os_info: format!("{} {} (mock)", std::env::consts::OS, std::env::consts::ARCH),
        engine_name: "mock".to_string(),
        drive: None,
        config: config.clone(),
        started_at_epoch_ms: MOCK_TIMESTAMP_MS,
        duration_ms: elapsed_ms,
        smart_before: None,
        smart_after: None,
        phases,
        ticks,
        thermal_samples,
    })
}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), DiskError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        Err(DiskError::Cancelled)
    } else {
        Ok(())
    }
}

fn sleep_step(delay: Duration, cancel: Option<&AtomicBool>) -> Result<(), DiskError> {
    if delay.is_zero() {
        return check_cancel(cancel);
    }
    let slice_len = Duration::from_millis(2);
    let mut remaining = delay;
    while !remaining.is_zero() {
        check_cancel(cancel)?;
        let slice = remaining.min(slice_len);
        std::thread::sleep(slice);
        remaining = remaining.saturating_sub(slice);
    }
    check_cancel(cancel)
}

fn emit_tick(
    tick: &BenchTick,
    throttle: bool,
    ticks: &mut Vec<BenchTick>,
    thermal_samples: &mut Vec<ThermalSample>,
    on_event: &mut (dyn FnMut(BenchEvent) + Send),
) {
    ticks.push(tick.clone());
    let temp = temperature_at(tick.elapsed_ms, throttle);
    thermal_samples.push(ThermalSample {
        elapsed_ms: tick.elapsed_ms,
        temp_celsius: Some(temp),
        extra_temps_celsius: vec![("Sensor 2".to_string(), temp + 1.5)],
    });
    on_event(BenchEvent::Tick(tick.clone()));
}

fn temperature_at(elapsed_ms: u64, throttle: bool) -> f32 {
    let seconds = elapsed_ms as f32 / 1_000.0;
    let throttle_bump = if throttle {
        8.0 * ((elapsed_ms.saturating_sub(12_000)) as f32 / 12_000.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    sanitize_f32_value((38.0 + seconds * 1.1 + throttle_bump).min(76.0))
}

fn sanitize_f32_value(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

fn phase_rate_mb_s(spec: BenchPhaseSpec, phase_idx: usize, throttle: bool) -> f64 {
    let base = match (spec.pattern, spec.block_size_bytes) {
        (AccessPattern::Sequential, block_size) if block_size >= 1_048_576 => 5_200.0,
        (AccessPattern::Sequential, _) => 4_700.0,
        (AccessPattern::Random, block_size) if block_size >= 131_072 => 3_600.0,
        (AccessPattern::Random, _) => 880.0,
    };
    let direction = match spec.read_percent {
        100 => 1.0,
        0 => 0.84,
        _ => 0.93,
    };
    let queue_boost = 1.0 + ((spec.queue_depth.min(32)) as f64).ln_1p() * 0.015;
    let jitter = 1.0 - ((phase_idx % 5) as f64) * 0.007;
    let throttle_factor = if throttle && phase_idx >= 2 {
        0.82
    } else {
        1.0
    };
    sanitize_f64(base * direction * queue_boost * jitter * throttle_factor)
}

fn throttle_adjusted_rate(rate_mb_s: f64, elapsed_ms: u64, throttle: bool) -> f64 {
    let factor = if throttle && elapsed_ms >= 18_000 {
        0.78
    } else {
        1.0
    };
    sanitize_f64(rate_mb_s * factor)
}

fn make_tick(
    phase_idx: usize,
    pass_idx: u32,
    is_warmup: bool,
    elapsed_ms: u64,
    phase_elapsed_ms: u64,
    rate_mb_s: f64,
    spec: BenchPhaseSpec,
) -> BenchTick {
    let interval_mb_s = sanitize_f64(rate_mb_s);
    BenchTick {
        phase_idx,
        pass_idx,
        is_warmup,
        elapsed_ms,
        phase_elapsed_ms,
        interval_mb_s,
        interval_iops: sanitize_f64(
            interval_mb_s * 1_000_000.0 / f64::from(spec.block_size_bytes.max(1)),
        ),
        interval_latency: latency_for(spec, phase_idx),
    }
}

fn phase_summary(phase_idx: usize, spec: BenchPhaseSpec, throttle: bool) -> PhaseSummary {
    let base = phase_rate_mb_s(spec, phase_idx, throttle);
    let pass_count = spec.passes.clamp(1, 16);
    let mut per_pass_mb_s = Vec::with_capacity(pass_count as usize);
    for pass_idx in 0..pass_count {
        let factor = if throttle && phase_idx >= 2 {
            0.82 + 0.02 * f64::from(pass_idx % 3)
        } else {
            0.98 + 0.02 * f64::from(pass_idx % 3)
        };
        per_pass_mb_s.push(sanitize_f64(base * factor));
    }
    let avg_mb_s =
        sanitize_f64(per_pass_mb_s.iter().sum::<f64>() / per_pass_mb_s.len().max(1) as f64);
    let mut sorted = per_pass_mb_s.clone();
    sorted.sort_by(f64::total_cmp);
    let best_mb_s = sorted.last().copied().map(sanitize_f64).unwrap_or(0.0);
    let median_mb_s = if sorted.is_empty() {
        0.0
    } else if sorted.len() % 2 == 1 {
        sanitize_f64(sorted[sorted.len() / 2])
    } else {
        sanitize_f64((sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0)
    };

    let duration_s = spec.duration_ms as f64 / 1_000.0;
    let total_bytes = sanitize_f64(avg_mb_s * 1_000_000.0 * duration_s * f64::from(spec.passes));
    let total_bytes_u64 = f64_to_u64_saturating(total_bytes);
    let read_percent = u64::from(spec.read_percent.min(100));
    let read_bytes = total_bytes_u64.saturating_mul(read_percent) / 100;
    let write_bytes = total_bytes_u64.saturating_sub(read_bytes);
    let ops_completed = total_bytes_u64 / u64::from(spec.block_size_bytes.max(1));

    PhaseSummary {
        phase_idx,
        spec,
        read_bytes,
        write_bytes,
        ops_completed,
        avg_mb_s,
        best_mb_s,
        median_mb_s,
        avg_iops: sanitize_f64(avg_mb_s * 1_000_000.0 / f64::from(spec.block_size_bytes.max(1))),
        latency: latency_for(spec, phase_idx),
        per_pass_mb_s,
    }
}

fn latency_for(spec: BenchPhaseSpec, phase_idx: usize) -> LatencyStats {
    let base_us = match (spec.pattern, spec.block_size_bytes) {
        (AccessPattern::Sequential, block_size) if block_size >= 1_048_576 => {
            65.0 + phase_idx as f64 * 11.0
        }
        (AccessPattern::Sequential, _) => 95.0 + phase_idx as f64 * 12.0,
        (AccessPattern::Random, block_size) if block_size >= 131_072 => {
            150.0 + phase_idx as f64 * 14.0
        }
        (AccessPattern::Random, _) => 240.0 + phase_idx as f64 * 18.0,
    };
    let queue_factor = 1.0 + (spec.queue_depth.min(32) as f64) * 0.007;
    let mean = sanitize_f64(base_us * queue_factor);
    LatencyStats {
        mean_us: mean,
        p50_us: f64_to_u64_saturating(mean * 0.8),
        p95_us: f64_to_u64_saturating(mean * 1.5),
        p99_us: f64_to_u64_saturating(mean * 2.2),
        p999_us: f64_to_u64_saturating(mean * 3.8),
        max_us: f64_to_u64_saturating(mean * 6.0),
    }
}

fn f64_to_u64_saturating(value: f64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        0
    } else if value >= u64::MAX as f64 {
        u64::MAX
    } else {
        value.round() as u64
    }
}

/// Deterministic idle temperature history used by drive-card and S.M.A.R.T. sparklines.
fn idle_temp_history(base_temp: f32, seed: u32) -> Vec<f32> {
    const SAMPLES: u32 = 24;
    let mut history = Vec::with_capacity(SAMPLES as usize);
    for index in 0..SAMPLES {
        let t = index as f32;
        let phase = seed as f32 * 0.73;
        let wobble = (t * 0.55 + phase).sin() * 0.7 + (t * 0.23 + phase * 0.5).cos() * 0.35;
        let warming = (t - (SAMPLES as f32 - 1.0) * 0.5) * 0.025;
        history.push(sanitize_f32_value((base_temp + wobble + warming).max(0.0)));
    }
    history
}

fn base_statuses() -> Vec<DriveStatus> {
    let snapshots = mock_snapshots();
    mock_drives()
        .into_iter()
        .enumerate()
        .map(|(index, drive)| {
            let smart = snapshots.get(&drive.id).cloned();
            let mut status = DriveStatus::new(drive, smart);
            if let Some(temp) = status.temp_celsius() {
                status.temp_history_c = idle_temp_history(temp, index as u32 + 1);
            }
            status
        })
        .collect()
}

fn base_state(theme: ThemeMode, tab: Tab) -> AppState {
    let settings = UserSettings {
        theme,
        ..UserSettings::default()
    };
    let drives = base_statuses();
    let selected_drive = drives.first().map(|status| status.drive.id.clone());
    let target_dir = drives
        .first()
        .and_then(DriveStatus::primary_mount_path)
        .unwrap_or_default();
    let controls = BenchControls {
        speed_unit: settings.speed_unit,
        mask_serial: settings.mask_serial_default,
        target_dir,
        ..BenchControls::default()
    };
    AppState {
        theme,
        active_tab: tab,
        drives,
        selected_drive,
        scanning: false,
        activity: BenchActivity::Idle,
        ticks: Vec::new(),
        thermal_samples: Vec::new(),
        bench_report: None,
        baseline_report: None,
        bench_error: None,
        banners: BannerState::default(),
        modal: ModalState::None,
        controls,
        custom_config: None,
        smart_filter: SmartFilter::All,
        smart_radix: SmartRadix::Hex,
        smart_search: String::new(),
        selected_phase_row: None,
        stopping: false,
        settings,
        settings_path: Some(PathBuf::from(
            "/home/example/.config/ferrodisc/settings.json",
        )),
        last_notice: None,
    }
}

fn baseline_factor(phase_idx: usize) -> f64 {
    // Varied, realistic baseline gaps instead of one hardcoded percentage.
    const FACTORS: [f64; 8] = [0.972, 0.941, 0.918, 0.955, 0.963, 0.932, 0.905, 0.948];
    FACTORS[phase_idx % FACTORS.len()]
}

fn scaled_baseline(report: &BenchReport) -> BenchReport {
    let mut baseline = report.clone();
    for phase in &mut baseline.phases {
        let factor = baseline_factor(phase.phase_idx);
        phase.avg_mb_s = sanitize_f64(phase.avg_mb_s * factor);
        phase.best_mb_s = sanitize_f64(phase.best_mb_s * factor);
        phase.median_mb_s = sanitize_f64(phase.median_mb_s * factor);
        phase.avg_iops = sanitize_f64(phase.avg_iops * factor);
        for pass in &mut phase.per_pass_mb_s {
            *pass = sanitize_f64(*pass * factor);
        }
    }
    for tick in &mut baseline.ticks {
        let factor = baseline_factor(tick.phase_idx);
        tick.interval_mb_s = sanitize_f64(tick.interval_mb_s * factor);
        tick.interval_iops = sanitize_f64(tick.interval_iops * factor);
    }
    baseline
}

fn completed_state(theme: ThemeMode) -> AppState {
    let mut state = base_state(theme, Tab::Benchmark);
    let config = state.controls.build_config();
    let drive = state.selected_drive_physical().cloned();
    let mut report = sample_report(&config, drive.as_ref(), false);
    if let Some(status) = state.selected_drive_status()
        && let Some(snapshot) = &status.smart
    {
        let mut before = snapshot.clone();
        before.temp_celsius = Some(40.0);
        let mut after = snapshot.clone();
        after.temp_celsius = Some(45.0);
        report.smart_before = Some(before);
        report.smart_after = Some(after);
    }
    state.baseline_report = Some(scaled_baseline(&report));
    state.ticks = report.ticks.clone();
    state.thermal_samples = report.thermal_samples.clone();
    state.bench_report = Some(report);
    state.activity = BenchActivity::Completed;
    state
}

fn running_ticks(config: &BenchConfig, throttle: bool) -> (Vec<BenchTick>, Vec<ThermalSample>) {
    let mut ticks = Vec::new();
    let mut thermal_samples = Vec::new();
    let phase_count = config.phases.len().max(1);
    for index in 0..36u64 {
        let phase_idx = ((index / 12) as usize).min(phase_count - 1);
        let spec = config
            .phases
            .get(phase_idx)
            .copied()
            .unwrap_or(BenchPhaseSpec {
                pattern: AccessPattern::Sequential,
                block_size_bytes: 1_048_576,
                queue_depth: 8,
                threads: 1,
                read_percent: 100,
                warmup_ms: 1_000,
                duration_ms: 5_000,
                passes: 3,
            });
        let elapsed_ms = (index + 1) * 600;
        let phase_elapsed_ms = ((index % 12) + 1) * 600;
        let pass_idx = u32::try_from((index / 4) % 3).unwrap_or(0);
        let rate = throttle_adjusted_rate(
            phase_rate_mb_s(spec, phase_idx, throttle) * (1.0 - 0.04 * f64::from(pass_idx)),
            elapsed_ms,
            throttle,
        );
        let tick = make_tick(
            phase_idx,
            pass_idx,
            false,
            elapsed_ms,
            phase_elapsed_ms,
            rate,
            spec,
        );
        let temp = temperature_at(elapsed_ms, throttle);
        thermal_samples.push(ThermalSample {
            elapsed_ms,
            temp_celsius: Some(temp),
            extra_temps_celsius: vec![("Sensor 2".to_string(), temp + 1.5)],
        });
        ticks.push(tick);
    }
    (ticks, thermal_samples)
}

/// Deterministic full [`AppState`] for one of the T3.3 snapshot scenarios.
pub fn scenario_state(scenario: MockScenario) -> AppState {
    match scenario {
        MockScenario::IdleDark => base_state(ThemeMode::Dark, Tab::Benchmark),
        MockScenario::RunningThrottle => {
            let mut state = base_state(ThemeMode::Dark, Tab::Benchmark);
            state.controls.preset = BenchPreset::NvmeSsd;
            state.controls.size_bytes = 2 * 1_024 * 1_024 * 1_024;
            let config = state.controls.build_config();
            let (ticks, thermal_samples) = running_ticks(&config, true);
            let last_elapsed = ticks.last().map(|tick| tick.elapsed_ms).unwrap_or(0);
            let last_phase = ticks.last().map(|tick| tick.phase_idx).unwrap_or(0);
            let last_pass = ticks.last().map(|tick| tick.pass_idx).unwrap_or(0);
            state.activity = BenchActivity::Running {
                phase_idx: last_phase,
                pass_idx: last_pass,
                is_warmup: false,
                elapsed_ms: last_elapsed,
            };
            state.ticks = ticks;
            state.thermal_samples = thermal_samples;
            state.selected_phase_row = Some(last_phase);
            state
        }
        MockScenario::CompletedLight => completed_state(ThemeMode::Light),
        MockScenario::SmartCaution => {
            let mut state = base_state(ThemeMode::Dark, Tab::Smart);
            if let Some(index) = state
                .drives
                .iter()
                .position(|status| status.drive.id == MOCK_SATA_ID)
            {
                let _ = state.select_drive_index(index);
            }
            state.smart_filter = SmartFilter::All;
            state.smart_radix = SmartRadix::Hex;
            state
        }
        MockScenario::ElevationAbortBanners => {
            let mut state = base_state(ThemeMode::Dark, Tab::Benchmark);
            if let Some(usb) = state
                .drives
                .iter_mut()
                .find(|status| status.drive.id == MOCK_USB_ID)
            {
                usb.offline = true;
            }
            state.banners.elevation = Some(ElevationBanner::linux_udev());
            state.banners.thermal_abort = Some(ThermalAbortNotice {
                temp_celsius: 82.0,
                threshold_celsius: 80.0,
                elapsed_ms: 42_300,
            });
            state
        }
        MockScenario::CustomModalValidation => {
            let mut state = base_state(ThemeMode::Dark, Tab::Benchmark);
            state.controls.preset = BenchPreset::Custom;
            let target = state.controls.target_dir.clone();
            let mut draft = CustomPresetDraft::new(target);
            if let Some(phase) = draft.config.phases.first_mut() {
                phase.block_size_bytes = 2 * 1_024 * 1_024;
                phase.queue_depth = 64;
                phase.threads = 8;
            }
            draft.config.test_file_size_bytes = 1_024 * 1_024 * 1_024;
            draft.revalidate();
            state.modal = ModalState::CustomPreset(draft);
            state
        }
        MockScenario::MinViewport => completed_state(ThemeMode::Dark),
    }
}

/// Populate a state for `--mock` interactive mode.
pub fn demo_state() -> AppState {
    let mut state = base_state(ThemeMode::Dark, Tab::Benchmark);
    state.controls.fill_mode = FillMode::Random;
    state.settings_path = None;
    state
}

/// Add S.M.A.R.T. before/after snapshots to an existing sample report (helper for tests).
pub fn attach_smart(
    report: &mut BenchReport,
    before: Option<SmartSnapshot>,
    after: Option<SmartSnapshot>,
) {
    report.smart_before = before;
    report.smart_after = after;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_drives_and_snapshots_are_complete_and_deterministic() {
        let drives = mock_drives();
        assert_eq!(drives.len(), 4);
        assert!(drives.iter().any(|drive| drive.bus == BusType::Nvme));
        assert!(drives.iter().any(|drive| drive.bus == BusType::Sata));
        assert!(drives.iter().any(|drive| drive.bus == BusType::UsbBridge));
        assert!(drives.iter().all(|drive| !drive.mount_points.is_empty()));

        let snapshots = mock_snapshots();
        assert_eq!(snapshots.len(), 4);
        let caution = snapshots
            .get(MOCK_SATA_ID)
            .map(|snapshot| snapshot.health_status);
        assert_eq!(caution, Some(HealthStatus::Caution));
        let hdd = snapshots.get(MOCK_SATA_ID);
        assert!(hdd.is_some_and(|snapshot| {
            snapshot
                .raw_attributes
                .iter()
                .any(|attribute| attribute.is_prefail && attribute.status == HealthStatus::Caution)
        }));

        let mock = Mock::new();
        let first = mock.discover_drives();
        let again = mock.discover_drives();
        assert_eq!(first.len(), again.len());
        assert_eq!(first.len(), 4);
    }

    #[test]
    fn sample_report_has_phases_ticks_and_bounded_numbers() {
        let config = BenchPreset::Peak.build_config("/tmp/mock");
        let drive = mock_drives().into_iter().next();
        let report = sample_report(&config, drive.as_ref(), false);
        assert_eq!(report.engine_name, "mock");
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.phases.len(), config.phases.len());
        assert!(!report.ticks.is_empty());
        assert!(!report.thermal_samples.is_empty());
        for phase in &report.phases {
            assert!(phase.avg_mb_s.is_finite() && phase.avg_mb_s > 0.0);
            assert!(phase.best_mb_s >= phase.median_mb_s);
            assert!(phase.latency.p99_us >= phase.latency.p50_us);
        }
        assert!(report.duration_ms > 0);
    }

    #[test]
    fn mock_bench_runs_and_reports_events() {
        let config = BenchPreset::Peak.build_config("/tmp/mock");
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let mut on_event = |event: BenchEvent| events.push(event);
        let mut bench = MockBench::instant();
        let report = bench.run(&config, Instant::now(), &cancel, &mut on_event);
        assert!(report.is_ok());
        assert!(
            events
                .iter()
                .any(|event| matches!(event, BenchEvent::PhaseStarted { .. }))
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, BenchEvent::Tick(_)))
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, BenchEvent::PhaseCompleted { .. }))
        );
    }

    #[test]
    fn mock_bench_honors_cancellation_and_validation() {
        let mut config = BenchPreset::Peak.build_config("/tmp/mock");
        config.phases.clear();
        let cancel = AtomicBool::new(false);
        let mut on_event = |_event: BenchEvent| {};
        let mut bench = MockBench::instant();
        assert!(matches!(
            bench.run(&config, Instant::now(), &cancel, &mut on_event),
            Err(DiskError::InvalidConfig(_))
        ));

        let config = BenchPreset::Peak.build_config("/tmp/mock");
        let cancel = AtomicBool::new(true);
        assert!(matches!(
            bench.run(&config, Instant::now(), &cancel, &mut on_event),
            Err(DiskError::Cancelled)
        ));
    }

    #[test]
    fn scenarios_cover_snapshot_matrix() {
        for scenario in MockScenario::ALL {
            let state = scenario.state();
            assert!(!state.drives.is_empty(), "scenario {scenario:?}");
            assert!(!state.scanning);
            assert_eq!(state.theme, scenario.theme());
            assert!(!scenario.snapshot_name().is_empty());
        }

        let running = scenario_state(MockScenario::RunningThrottle);
        assert!(running.activity.is_active());
        assert!(running.ticks.len() >= 30);
        assert!(
            running
                .thermal_samples
                .iter()
                .filter_map(|sample| sample.temp_celsius)
                .any(|temp| temp >= 65.0)
        );

        let light = scenario_state(MockScenario::CompletedLight);
        assert_eq!(light.theme, ThemeMode::Light);
        assert!(light.bench_report.is_some());
        assert!(light.baseline_report.is_some());
        assert!(light.activity.is_completed());

        let caution = scenario_state(MockScenario::SmartCaution);
        assert_eq!(caution.active_tab, Tab::Smart);
        assert_eq!(
            caution
                .selected_drive_status()
                .map(DriveStatus::health_status),
            Some(HealthStatus::Caution)
        );

        let banners = scenario_state(MockScenario::ElevationAbortBanners);
        assert!(banners.banners.elevation.is_some());
        assert!(banners.banners.thermal_abort.is_some());
        assert!(
            banners
                .drives
                .iter()
                .any(|status| status.drive.id == MOCK_USB_ID && status.offline)
        );

        let modal = scenario_state(MockScenario::CustomModalValidation);
        match modal.modal {
            ModalState::CustomPreset(draft) => {
                assert!(!draft.is_valid());
                assert!(draft.ram_cap_bytes() > 512 * 1_024 * 1_024);
                assert!(draft.ram_cap_label().contains("/ 512 MiB"));
            }
            other => panic!("expected custom preset modal, got {other:?}"),
        }
    }

    #[test]
    fn mock_provider_reads_caution_and_unavailable_snapshots() {
        let mock = Mock::new();
        let drives = mock.discover_drives();
        let hdd = drives
            .iter()
            .find(|drive| drive.id == MOCK_SATA_ID)
            .cloned()
            .unwrap_or_else(|| panic!("SATA drive missing"));
        let snapshot = mock.read_smart(&hdd, SmartReadOptions::default());
        assert_eq!(snapshot.health_status, HealthStatus::Caution);
        assert_eq!(snapshot.media_errors, Some(2));
        let thermal = mock.read_smart(
            &hdd,
            SmartReadOptions {
                fast_temp_only: true,
                ..SmartReadOptions::default()
            },
        );
        assert_eq!(thermal.temp_celsius, snapshot.temp_celsius);
        assert_eq!(thermal.health_status, HealthStatus::Unknown);
        assert!(thermal.raw_attributes.is_empty());
        assert_eq!(thermal.power_on_hours, None);

        let usb = drives
            .iter()
            .find(|drive| drive.id == MOCK_USB_ID)
            .cloned()
            .unwrap_or_else(|| panic!("USB drive missing"));
        let snapshot = mock.read_smart(&usb, SmartReadOptions::default());
        assert_eq!(snapshot.source, TelemetrySource::Unavailable);
        assert_eq!(
            snapshot.degradation,
            Some(DegradationReason::UsbBridgeUnsupported)
        );
    }
}
