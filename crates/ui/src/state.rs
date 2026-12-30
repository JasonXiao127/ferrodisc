//! UI state model shared by the application shell, worker events, and mock scenarios.

use crate::settings::UserSettings;
use crate::theme::ThemeMode;
use ferrodisc_core::{
    BenchConfig, BenchEvent, BenchPreset, BenchReport, BenchTick, DiskError, DriveId, FillMode,
    HealthStatus, PhysicalDrive, SmartSnapshot, ThermalSample, validate_config,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Top-level workspace tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Benchmark,
    Smart,
}

impl Tab {
    pub fn label(self) -> &'static str {
        match self {
            Tab::Benchmark => "Benchmark",
            Tab::Smart => "S.M.A.R.T.",
        }
    }
}

/// Throughput metric units shown in the results grid and plots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SpeedUnit {
    #[default]
    MbS,
    MiBs,
    Iops,
}

impl SpeedUnit {
    pub fn label(self) -> &'static str {
        match self {
            SpeedUnit::MbS => "MB/s",
            SpeedUnit::MiBs => "MiB/s",
            SpeedUnit::Iops => "IOPS",
        }
    }

    pub fn next(self) -> Self {
        match self {
            SpeedUnit::MbS => SpeedUnit::MiBs,
            SpeedUnit::MiBs => SpeedUnit::Iops,
            SpeedUnit::Iops => SpeedUnit::MbS,
        }
    }
}

/// Whether result cells prefer the best pass or the average across passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AggregateMode {
    #[default]
    Best,
    Avg,
}

impl AggregateMode {
    pub fn label(self) -> &'static str {
        match self {
            AggregateMode::Best => "Best",
            AggregateMode::Avg => "Avg",
        }
    }

    pub fn toggle(&mut self) {
        *self = match self {
            AggregateMode::Best => AggregateMode::Avg,
            AggregateMode::Avg => AggregateMode::Best,
        };
    }
}

/// S.M.A.R.T. attribute table filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SmartFilter {
    #[default]
    All,
    IssuesOnly,
    PreFail,
}

impl SmartFilter {
    pub fn label(self) -> &'static str {
        match self {
            SmartFilter::All => "All",
            SmartFilter::IssuesOnly => "Issues Only",
            SmartFilter::PreFail => "Pre-Fail",
        }
    }
}

/// Numeric base for raw S.M.A.R.T. attribute IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SmartRadix {
    #[default]
    Hex,
    Dec,
}

impl SmartRadix {
    pub fn label(self) -> &'static str {
        match self {
            SmartRadix::Hex => "Hex",
            SmartRadix::Dec => "Dec",
        }
    }

    pub fn toggle(&mut self) {
        *self = match self {
            SmartRadix::Hex => SmartRadix::Dec,
            SmartRadix::Dec => SmartRadix::Hex,
        };
    }
}

/// A discovered physical drive together with its latest telemetry and connection state.
#[derive(Debug, Clone)]
pub struct DriveStatus {
    pub drive: PhysicalDrive,
    pub smart: Option<SmartSnapshot>,
    pub offline: bool,
    /// Recent idle temperature samples (Celsius), oldest first, used for sparklines.
    pub temp_history_c: Vec<f32>,
}

impl DriveStatus {
    pub fn new(drive: PhysicalDrive, smart: Option<SmartSnapshot>) -> Self {
        Self {
            drive,
            smart,
            offline: false,
            temp_history_c: Vec::new(),
        }
    }

    pub fn temp_history(&self) -> &[f32] {
        &self.temp_history_c
    }

    /// Find the mount target currently selected as the benchmark target directory.
    pub fn mount_for_path(&self, path: &std::path::Path) -> Option<&ferrodisc_core::MountTarget> {
        self.drive
            .mount_points
            .iter()
            .find(|mount| mount.path.as_path() == path)
            .or_else(|| self.drive.mount_points.first())
    }

    pub fn primary_available_bytes(&self) -> Option<u64> {
        self.drive
            .mount_points
            .iter()
            .map(|mount| mount.available_bytes)
            .max()
    }

    pub fn health_status(&self) -> HealthStatus {
        if self.offline {
            return HealthStatus::Unknown;
        }
        self.smart
            .as_ref()
            .map(|snapshot| snapshot.health_status)
            .unwrap_or(HealthStatus::Unknown)
    }

    pub fn health_label(&self) -> &'static str {
        if self.offline {
            return "OFFLINE";
        }
        health_label(self.health_status())
    }

    pub fn temp_celsius(&self) -> Option<f32> {
        self.smart
            .as_ref()
            .and_then(|snapshot| snapshot.temp_celsius)
            .filter(|temp| temp.is_finite())
    }

    pub fn life_remaining_percent(&self) -> Option<u8> {
        self.smart
            .as_ref()
            .and_then(|snapshot| snapshot.wear_percent_used)
            .map(|wear| 100u8.saturating_sub(wear))
    }

    pub fn primary_mount_path(&self) -> Option<PathBuf> {
        self.drive
            .mount_points
            .first()
            .map(|mount| mount.path.clone())
    }
}

/// Human-readable label for a [`HealthStatus`].
pub fn health_label(status: HealthStatus) -> &'static str {
    match status {
        HealthStatus::Good => "GOOD",
        HealthStatus::Caution => "CAUTION",
        HealthStatus::Critical => "CRITICAL",
        HealthStatus::Unknown => "UNKNOWN",
    }
}

/// Current benchmark lifecycle state shown in the workspace.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum BenchActivity {
    #[default]
    Idle,
    Allocating {
        bytes_written: u64,
        total_bytes: u64,
    },
    Running {
        phase_idx: usize,
        pass_idx: u32,
        is_warmup: bool,
        elapsed_ms: u64,
    },
    Flushing {
        phase_idx: Option<usize>,
        elapsed_ms: u64,
    },
    Completed,
}

impl BenchActivity {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            BenchActivity::Allocating { .. }
                | BenchActivity::Running { .. }
                | BenchActivity::Flushing { .. }
        )
    }

    pub fn is_completed(&self) -> bool {
        matches!(self, BenchActivity::Completed)
    }
}

/// A thermal threshold breach recorded by the benchmark thermal poller.
#[derive(Debug, Clone, PartialEq)]
pub struct ThermalAbortNotice {
    pub temp_celsius: f32,
    pub threshold_celsius: f32,
    pub elapsed_ms: u64,
}

impl ThermalAbortNotice {
    pub fn message(&self) -> String {
        crate::ui_fmt::format_thermal_abort(
            self.temp_celsius,
            self.threshold_celsius,
            self.elapsed_ms,
        )
    }
}

/// Kind of elevation/permission guidance banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationBannerKind {
    WindowsUac,
    LinuxUdev,
    UsbBridgeSmartctl,
    FlatpakSandbox,
}

/// Conditional elevation/permission guidance shown under the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElevationBanner {
    pub kind: ElevationBannerKind,
    pub message: String,
    pub command: Option<String>,
}

impl ElevationBanner {
    pub fn windows_uac() -> Self {
        Self {
            kind: ElevationBannerKind::WindowsUac,
            message: "Administrator elevation is required for S.M.A.R.T. pass-through on Windows."
                .to_string(),
            command: Some("Run ferroDisc as administrator".to_string()),
        }
    }

    pub fn linux_udev() -> Self {
        Self {
            kind: ElevationBannerKind::LinuxUdev,
            message: "S.M.A.R.T. needs read access; add a udev rule or run:".to_string(),
            command: Some(
                "SUBSYSTEM==\"block\", KERNEL==\"sd?\", GROUP=\"disk\", MODE=\"0660\"".to_string(),
            ),
        }
    }

    pub fn usb_smartctl() -> Self {
        Self {
            kind: ElevationBannerKind::UsbBridgeSmartctl,
            message: "USB bridge S.M.A.R.T. is limited; enable the smartctl fallback with:"
                .to_string(),
            command: Some("smartctl -a --json=c /dev/sdX".to_string()),
        }
    }

    pub fn flatpak_sandbox() -> Self {
        Self {
            kind: ElevationBannerKind::FlatpakSandbox,
            message: "Flatpak sandbox: using hwmon and cached UDisks2 telemetry; direct S.M.A.R.T. pass-through is unavailable."
                .to_string(),
            command: None,
        }
    }
}

/// Active banners and dismissible errors.
#[derive(Debug, Clone, Default)]
pub struct BannerState {
    pub elevation: Option<ElevationBanner>,
    pub thermal_abort: Option<ThermalAbortNotice>,
    pub disk_error: Option<DiskError>,
    pub warning: Option<String>,
    pub notice: Option<String>,
}

impl BannerState {
    pub fn has_any(&self) -> bool {
        self.elevation.is_some()
            || self.thermal_abort.is_some()
            || self.disk_error.is_some()
            || self.warning.is_some()
            || self.notice.is_some()
    }

    pub fn active_count(&self) -> usize {
        usize::from(self.elevation.is_some())
            + usize::from(self.thermal_abort.is_some())
            + usize::from(self.disk_error.is_some())
            + usize::from(self.warning.is_some())
            + usize::from(self.notice.is_some())
    }
}

/// Editable draft for the Custom Preset modal.
#[derive(Debug, Clone)]
pub struct CustomPresetDraft {
    pub config: BenchConfig,
    pub mix_read_percent: Option<u8>,
    pub validation_error: Option<String>,
    pub dirty: bool,
}

impl CustomPresetDraft {
    pub fn new(target_dir: PathBuf) -> Self {
        let mut config = BenchPreset::Default.build_config(target_dir);
        config.test_file_size_bytes = ferrodisc_core::DEFAULT_TEST_FILE_SIZE_BYTES;
        let mut draft = Self {
            config,
            mix_read_percent: None,
            validation_error: None,
            dirty: false,
        };
        draft.revalidate();
        draft
    }

    /// Re-run pure structural validation and store the first error message.
    pub fn revalidate(&mut self) {
        self.validation_error = validate_config(&self.config)
            .err()
            .map(|err| crate::ui_fmt::humanize_validation_error(&err.to_string()));
    }

    pub fn is_valid(&self) -> bool {
        self.validation_error.is_none()
    }

    /// Largest per-phase in-flight buffer requirement (`block * queue * threads`) in bytes.
    pub fn ram_cap_bytes(&self) -> u64 {
        self.config
            .phases
            .iter()
            .filter_map(|phase| {
                u64::from(phase.block_size_bytes)
                    .checked_mul(u64::from(phase.queue_depth))
                    .and_then(|value| value.checked_mul(u64::from(phase.threads)))
            })
            .max()
            .unwrap_or(0)
    }

    pub fn ram_cap_label(&self) -> String {
        format!(
            "{} / 512 MiB",
            crate::ui_fmt::format_bytes_binary_compact(self.ram_cap_bytes())
        )
    }
}

/// Open modal dialog state.
#[derive(Debug, Clone, Default)]
pub enum ModalState {
    #[default]
    None,
    CustomPreset(CustomPresetDraft),
    Settings {
        draft: UserSettings,
    },
}

impl ModalState {
    pub fn is_open(&self) -> bool {
        !matches!(self, ModalState::None)
    }
}

/// Benchmark control strip selections.
#[derive(Debug, Clone)]
pub struct BenchControls {
    pub preset: BenchPreset,
    pub size_bytes: u64,
    pub fill_mode: FillMode,
    pub aggregate: AggregateMode,
    pub speed_unit: SpeedUnit,
    pub thermal_abort_c: Option<f32>,
    pub mix_read_percent: Option<u8>,
    pub target_dir: PathBuf,
    pub mask_serial: bool,
}

impl Default for BenchControls {
    fn default() -> Self {
        Self {
            preset: BenchPreset::Default,
            size_bytes: ferrodisc_core::DEFAULT_TEST_FILE_SIZE_BYTES,
            fill_mode: FillMode::Random,
            aggregate: AggregateMode::Best,
            speed_unit: SpeedUnit::MbS,
            thermal_abort_c: Some(80.0),
            mix_read_percent: None,
            target_dir: PathBuf::new(),
            mask_serial: true,
        }
    }
}

impl BenchControls {
    /// Build a benchmark configuration from the current controls.
    pub fn build_config(&self) -> BenchConfig {
        let mut config = self
            .preset
            .build_config_with_mix(self.target_dir.clone(), self.mix_read_percent);
        config.test_file_size_bytes = self.size_bytes;
        config.fill_mode = self.fill_mode;
        config.thermal_abort_c = self.thermal_abort_c;
        config
    }
}

/// Complete application state model.
#[derive(Debug, Clone)]
pub struct AppState {
    pub theme: ThemeMode,
    pub active_tab: Tab,
    pub drives: Vec<DriveStatus>,
    pub selected_drive: Option<DriveId>,
    pub scanning: bool,
    pub activity: BenchActivity,
    pub ticks: Vec<BenchTick>,
    pub thermal_samples: Vec<ThermalSample>,
    pub bench_report: Option<BenchReport>,
    pub baseline_report: Option<BenchReport>,
    pub bench_error: Option<DiskError>,
    pub banners: BannerState,
    pub modal: ModalState,
    pub controls: BenchControls,
    pub custom_config: Option<BenchConfig>,
    pub smart_filter: SmartFilter,
    pub smart_radix: SmartRadix,
    pub smart_search: String,
    pub selected_phase_row: Option<usize>,
    pub stopping: bool,
    pub settings: UserSettings,
    pub settings_path: Option<PathBuf>,
    pub last_notice: Option<String>,
}

impl Default for AppState {
    fn default() -> Self {
        let settings = UserSettings::default();
        let controls = BenchControls {
            speed_unit: settings.speed_unit,
            mask_serial: settings.mask_serial_default,
            ..BenchControls::default()
        };
        Self {
            theme: settings.theme,
            active_tab: Tab::Benchmark,
            drives: Vec::new(),
            selected_drive: None,
            scanning: true,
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
            settings_path: None,
            last_notice: None,
        }
    }
}

impl AppState {
    pub fn selected_drive_status(&self) -> Option<&DriveStatus> {
        let selected = self.selected_drive.as_deref()?;
        self.drives
            .iter()
            .find(|status| status.drive.id == selected)
    }

    pub fn selected_drive_physical(&self) -> Option<&PhysicalDrive> {
        self.selected_drive_status().map(|status| &status.drive)
    }

    /// Mount target matching the selected target directory (falls back to the first mount).
    pub fn selected_mount_target(&self) -> Option<&ferrodisc_core::MountTarget> {
        self.selected_drive_status()
            .and_then(|status| status.mount_for_path(&self.controls.target_dir))
    }

    /// Available free bytes on the mount used by the benchmark target directory.
    pub fn selected_available_bytes(&self) -> Option<u64> {
        self.selected_mount_target()
            .map(|mount| mount.available_bytes)
    }

    /// Required free space: `test_file_size * 1.1`.
    pub fn required_free_bytes(&self) -> u64 {
        let size = self.controls.size_bytes;
        size.saturating_add(size / 10)
    }

    /// True when the selected target mount has at least `size * 1.1` bytes free.
    pub fn has_sufficient_space(&self) -> bool {
        self.selected_available_bytes()
            .is_some_and(|available| available >= self.required_free_bytes())
    }

    pub fn is_bench_active(&self) -> bool {
        self.activity.is_active()
    }

    /// Merge a fresh discovery result, preserving telemetry and keeping missing drives as offline.
    pub fn merge_discovered_drives(&mut self, discovered: Vec<PhysicalDrive>) {
        let previous = std::mem::take(&mut self.drives);
        let mut next: Vec<DriveStatus> = Vec::with_capacity(discovered.len() + previous.len());
        for drive in discovered {
            let existing = previous
                .iter()
                .find(|status| status.drive.id == drive.id)
                .cloned();
            let mut status = match existing {
                Some(mut status) => {
                    status.drive = drive;
                    status.offline = false;
                    status
                }
                None => DriveStatus::new(drive, None),
            };
            status.offline = false;
            next.push(status);
        }
        for mut old in previous {
            if !next.iter().any(|status| status.drive.id == old.drive.id) {
                old.offline = true;
                next.push(old);
            }
        }
        let selected_is_live = self.selected_drive.as_deref().is_some_and(|selected| {
            next.iter()
                .any(|status| status.drive.id == selected && !status.offline)
        });
        if !selected_is_live {
            self.selected_drive = next
                .iter()
                .find(|status| !status.offline)
                .map(|status| status.drive.id.clone());
        }
        self.drives = next;
        self.scanning = false;
        self.preserve_target_dir_from_selection();
    }

    /// Choose the drive at `index`, updating the target directory to its primary mount.
    pub fn select_drive_index(&mut self, index: usize) -> Option<DriveId> {
        let id = self.drives.get(index)?.drive.id.clone();
        self.selected_drive = Some(id.clone());
        self.sync_target_dir_from_selection();
        Some(id)
    }

    /// Point the benchmark target directory at the selected drive's primary mount.
    pub fn sync_target_dir_from_selection(&mut self) {
        let path = self
            .selected_drive_status()
            .and_then(DriveStatus::primary_mount_path);
        match path {
            Some(path) => self.controls.target_dir = path,
            None => self.controls.target_dir = PathBuf::new(),
        }
    }

    /// Keep the current target mount across refreshes while it still exists on the selected drive.
    pub fn preserve_target_dir_from_selection(&mut self) {
        let target_exists = self.selected_drive_status().is_some_and(|status| {
            status
                .drive
                .mount_points
                .iter()
                .any(|mount| mount.path.as_path() == self.controls.target_dir.as_path())
        });
        if !target_exists {
            self.sync_target_dir_from_selection();
        }
    }

    /// Store a full S.M.A.R.T. snapshot for a drive if that drive is still present.
    ///
    /// Connectivity is owned by discovery refreshes, so a late snapshot never marks an offline
    /// drive online again.
    pub fn update_smart(&mut self, drive_id: &str, snapshot: SmartSnapshot) -> bool {
        let Some(status) = self
            .drives
            .iter_mut()
            .find(|status| status.drive.id == drive_id)
        else {
            return false;
        };
        status.smart = Some(snapshot);
        true
    }

    /// Merge a temperature-only poll into a cached full snapshot without dropping counters.
    pub fn merge_smart_temperature(&mut self, drive_id: &str, snapshot: SmartSnapshot) -> bool {
        let Some(status) = self
            .drives
            .iter_mut()
            .find(|status| status.drive.id == drive_id)
        else {
            return false;
        };
        match status.smart.as_mut() {
            Some(existing) => {
                existing.sampled_at_epoch_ms = snapshot.sampled_at_epoch_ms;
                existing.temp_celsius = snapshot.temp_celsius;
                existing.temp_warn_c = snapshot.temp_warn_c;
                existing.temp_crit_c = snapshot.temp_crit_c;
                existing.extra_temps_celsius = snapshot.extra_temps_celsius;
            }
            None => status.smart = Some(snapshot),
        }
        true
    }

    /// Apply a benchmark progress event to the live activity/ticks/thermal state.
    pub fn apply_bench_event(&mut self, event: &BenchEvent) {
        match event {
            BenchEvent::Allocating {
                bytes_written,
                total_bytes,
            } => {
                self.activity = BenchActivity::Allocating {
                    bytes_written: *bytes_written,
                    total_bytes: *total_bytes,
                };
            }
            BenchEvent::Flushing {
                phase_idx,
                elapsed_ms,
            } => {
                self.activity = BenchActivity::Flushing {
                    phase_idx: *phase_idx,
                    elapsed_ms: *elapsed_ms,
                };
            }
            BenchEvent::PhaseStarted { phase_idx, .. } => {
                self.activity = BenchActivity::Running {
                    phase_idx: *phase_idx,
                    pass_idx: 0,
                    is_warmup: false,
                    elapsed_ms: current_elapsed_ms(&self.activity),
                };
            }
            BenchEvent::WarmupStarted {
                phase_idx,
                pass_idx,
            } => {
                self.activity = BenchActivity::Running {
                    phase_idx: *phase_idx,
                    pass_idx: *pass_idx,
                    is_warmup: true,
                    elapsed_ms: current_elapsed_ms(&self.activity),
                };
            }
            BenchEvent::Tick(tick) => {
                self.activity = BenchActivity::Running {
                    phase_idx: tick.phase_idx,
                    pass_idx: tick.pass_idx,
                    is_warmup: tick.is_warmup,
                    elapsed_ms: tick.elapsed_ms,
                };
                self.ticks.push(tick.clone());
            }
            BenchEvent::PhaseCompleted { phase_idx, .. } => {
                self.activity = BenchActivity::Running {
                    phase_idx: *phase_idx,
                    pass_idx: 0,
                    is_warmup: false,
                    elapsed_ms: current_elapsed_ms(&self.activity),
                };
            }
        }
    }

    /// Append a live thermal sample, keeping memory bounded for long runs.
    pub fn push_thermal_sample(&mut self, sample: ThermalSample) {
        const MAX_LIVE_SAMPLES: usize = 20_000;
        if self.thermal_samples.len() >= MAX_LIVE_SAMPLES {
            self.thermal_samples.drain(0..5_000);
        }
        self.thermal_samples.push(sample);
    }

    /// Apply a finished report, keeping the previous report as a delta baseline.
    pub fn apply_bench_finished(&mut self, report: BenchReport) {
        if let Some(previous) = self.bench_report.take() {
            self.baseline_report = Some(previous);
        }
        self.ticks = report.ticks.clone();
        self.thermal_samples = report.thermal_samples.clone();
        self.activity = BenchActivity::Completed;
        self.bench_report = Some(report);
        self.bench_error = None;
        self.banners.disk_error = None;
    }
}

fn current_elapsed_ms(activity: &BenchActivity) -> u64 {
    match activity {
        BenchActivity::Allocating { .. } | BenchActivity::Idle => 0,
        BenchActivity::Running { elapsed_ms, .. } | BenchActivity::Flushing { elapsed_ms, .. } => {
            *elapsed_ms
        }
        BenchActivity::Completed => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::Mock;
    use ferrodisc_core::{SmartProvider, SmartReadOptions};

    fn first_mock_drive() -> PhysicalDrive {
        Mock::new()
            .discover_drives()
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("mock drive missing"))
    }

    #[test]
    fn temperature_only_merge_preserves_cached_full_snapshot() {
        let mock = Mock::new();
        let drive = first_mock_drive();
        let full = mock.read_smart(&drive, SmartReadOptions::default());
        let mut partial = mock.read_smart(
            &drive,
            SmartReadOptions {
                fast_temp_only: true,
                ..SmartReadOptions::default()
            },
        );
        assert!(partial.raw_attributes.is_empty());
        partial.temp_celsius = Some(52.5);
        partial.sampled_at_epoch_ms = full.sampled_at_epoch_ms.saturating_add(1_000);

        let mut state = AppState {
            selected_drive: Some(drive.id.clone()),
            drives: vec![DriveStatus::new(drive.clone(), Some(full.clone()))],
            ..AppState::default()
        };

        assert!(state.merge_smart_temperature(&drive.id, partial));
        let stored = state
            .drives
            .first()
            .and_then(|status| status.smart.as_ref());
        assert_eq!(
            stored.and_then(|snapshot| snapshot.temp_celsius),
            Some(52.5)
        );
        assert_eq!(
            stored.map(|snapshot| snapshot.sampled_at_epoch_ms),
            Some(full.sampled_at_epoch_ms.saturating_add(1_000))
        );
        assert_eq!(
            stored.map(|snapshot| snapshot.health_status),
            Some(full.health_status)
        );
        assert_eq!(
            stored.and_then(|snapshot| snapshot.power_on_hours),
            full.power_on_hours
        );
        assert_eq!(
            stored.and_then(|snapshot| snapshot.total_bytes_written),
            full.total_bytes_written
        );
        assert_eq!(
            stored.map(|snapshot| snapshot.raw_attributes.len()),
            Some(full.raw_attributes.len())
        );
    }

    #[test]
    fn discovery_refresh_preserves_selected_mount_when_still_present() {
        let mut drive = first_mock_drive();
        let Some(primary) = drive.mount_points.first().cloned() else {
            panic!("mock mount missing");
        };
        let secondary_path = PathBuf::from("/home");
        let mut secondary = primary;
        secondary.path = secondary_path.clone();
        drive.mount_points.push(secondary);

        let mut state = AppState {
            selected_drive: Some(drive.id.clone()),
            drives: vec![DriveStatus::new(drive.clone(), None)],
            ..AppState::default()
        };
        state.controls.target_dir = secondary_path.clone();

        state.merge_discovered_drives(vec![drive.clone()]);
        assert_eq!(state.controls.target_dir, secondary_path);

        if let Some(first) = drive.mount_points.first().cloned() {
            drive.mount_points = vec![first];
        }
        let primary_path = drive
            .mount_points
            .first()
            .map(|mount| mount.path.clone())
            .unwrap_or_default();
        state.merge_discovered_drives(vec![drive]);
        assert_eq!(state.controls.target_dir, primary_path);
    }

    #[test]
    fn late_smart_update_does_not_clear_offline_until_discovery_refresh() {
        let mock = Mock::new();
        let drive = first_mock_drive();
        let snapshot = mock.read_smart(&drive, SmartReadOptions::default());
        let mut status = DriveStatus::new(drive.clone(), None);
        status.offline = true;
        let mut state = AppState {
            selected_drive: Some(drive.id.clone()),
            drives: vec![status],
            ..AppState::default()
        };

        assert!(state.update_smart(&drive.id, snapshot));
        assert!(
            state.drives.first().is_some_and(|status| status.offline),
            "late snapshot must not resurrect an offline drive"
        );
        assert!(
            state
                .drives
                .first()
                .is_some_and(|status| status.smart.is_some())
        );

        state.merge_discovered_drives(vec![drive]);
        assert!(state.drives.first().is_some_and(|status| !status.offline));
    }
}
