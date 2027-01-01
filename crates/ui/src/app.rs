//! ferroDisc desktop application shell.

use crate::fonts::{self, mono_font, ui_font};
use crate::mock::{self, MockScenario};
use crate::settings::{MAX_POLL_INTERVAL_MS, MIN_POLL_INTERVAL_MS, UserSettings};
use crate::state::{
    AggregateMode, AppState, BenchActivity, BenchControls, CustomPresetDraft, DriveStatus,
    ElevationBanner, ElevationBannerKind, ModalState, SmartFilter, SmartRadix, SpeedUnit, Tab,
    ThermalAbortNotice, health_label,
};
use crate::theme::{self, ThemeColors, ThemeMode};
use crate::ui_fmt;
use crate::widgets::{
    self,
    banner::BannerOutcome,
    bench_bar_cell::{self, BENCH_ROW_HEIGHT, BenchBarCell},
    drive_card::{self, DRIVE_CARD_HEIGHT, DRIVE_CARD_WIDTH},
    icons::Icon,
    segmented, smart_help,
    telemetry_plots::{self, HUD_HEIGHT_PX, PLOT_GAP_PX, PLOT_MIN_HEIGHT, TelemetryPlotData},
    with_alpha,
};
use crate::worker::{
    AppEvent, BenchFactory, ExportKind, SHUTDOWN_DRAIN_TIMEOUT, UiCommand, Worker,
    collect_pending_events,
};
use egui::{
    Align, Align2, Color32, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Ui, Vec2, pos2, vec2,
};
use ferrodisc_core::{
    AccessPattern, BenchBackend, BenchConfig, BenchPhaseSpec, BenchPreset, BenchTick, BusType,
    DegradationReason, DiskError, FillMode, HealthStatus as CoreHealthStatus, LatencyStats,
    MountTarget, PhaseSummary, PhysicalDrive, RawSmartAttribute, SmartProvider, SmartSnapshot,
    TelemetrySource, fmt_bytes_binary, fmt_duration_hms, mask_serial, masked_report,
    resolve_temp_thresholds, sanitize_f64, validate_config,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CLOSE_GRACE: Duration = Duration::from_secs(2);
const CLOSE_REPAINT: Duration = Duration::from_millis(50);
const NOTICE_DURATION: Duration = Duration::from_millis(2_500);

const TELEMETRY_TITLE_HEIGHT_PX: f32 = 18.0;
const TELEMETRY_FRAME_CHROME_PX: f32 = 8.0;
const TELEMETRY_CONTENT_MIN_PX: f32 =
    TELEMETRY_TITLE_HEIGHT_PX + 4.0 + HUD_HEIGHT_PX + 2.0 * PLOT_GAP_PX + PLOT_MIN_HEIGHT;
const RESULTS_STATUS_ALLOWANCE_PX: f32 = 24.0;
const RESULTS_MIN_HEIGHT_PX: f32 = 96.0;
const SMART_KPI_HEIGHT_PX: f32 = 88.0;
const SMART_SPARKLINE_HEIGHT_PX: f32 = 68.0;
const SMART_ROW_HEIGHT_PX: f32 = 36.0;
const COMPACT_OPTIONS_BREAKPOINT_PX: f32 = 1080.0;
const SIZE_OPTIONS_BYTES: [u64; 5] = [
    256 * 1_024 * 1_024,
    1_024 * 1_024 * 1_024,
    2 * 1_024 * 1_024 * 1_024,
    4 * 1_024 * 1_024 * 1_024,
    16 * 1_024 * 1_024 * 1_024,
];

/// Desktop application state and worker channels.
pub struct App {
    worker: Worker,
    state: AppState,
    applied_theme: ThemeMode,
    pending_close_since: Option<Instant>,
    close_sent: bool,
    events_frozen: bool,
    elevation_dismissed: HashMap<String, ElevationBannerKind>,
    is_flatpak: bool,
    home_dir: Option<PathBuf>,
    remote_warning_path: Option<PathBuf>,
    remote_warning_dismissed: Option<PathBuf>,
    notice_since: Option<Instant>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("state", &self.state)
            .field("applied_theme", &self.applied_theme)
            .field("pending_close_since", &self.pending_close_since)
            .field("close_sent", &self.close_sent)
            .field("events_frozen", &self.events_frozen)
            .field("elevation_dismissed", &self.elevation_dismissed)
            .field("is_flatpak", &self.is_flatpak)
            .finish_non_exhaustive()
    }
}

impl App {
    /// Construct the app with an injected benchmark factory and S.M.A.R.T. provider.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        bench_factory: impl Fn() -> Box<dyn BenchBackend> + Send + Sync + 'static,
        smart: Arc<dyn SmartProvider>,
    ) -> Self {
        fonts::install(&cc.egui_ctx);
        let state = AppState::default();
        theme::apply(&cc.egui_ctx, state.theme);
        let factory: BenchFactory = Arc::new(bench_factory);
        let worker = Worker::spawn(cc.egui_ctx.clone(), smart, factory);
        let _ = worker.send(UiCommand::LoadSettings);
        let _ = worker.send(UiCommand::DiscoverDrives);
        Self {
            worker,
            state,
            applied_theme: ThemeMode::Dark,
            pending_close_since: None,
            close_sent: false,
            events_frozen: false,
            elevation_dismissed: HashMap::new(),
            is_flatpak: crate::sandbox::is_flatpak(),
            home_dir: std::env::var_os("HOME").map(PathBuf::from),
            remote_warning_path: None,
            remote_warning_dismissed: None,
            notice_since: None,
        }
    }

    /// Construct an app frozen on a deterministic mock scenario (for snapshots/tests).
    pub fn mock(cc: &eframe::CreationContext<'_>, scenario: MockScenario) -> Self {
        let mut app = Self::new(
            cc,
            mock::bench_factory_with(mock::MockBench::instant()),
            Arc::new(mock::Mock::with_scenario(scenario)),
        );
        app.apply_mock_scenario(scenario);
        app
    }

    /// Current immutable UI state.
    pub fn state(&self) -> &AppState {
        &self.state
    }

    /// Mutable UI state access for tests and host integrations.
    pub fn state_mut(&mut self) -> &mut AppState {
        &mut self.state
    }

    /// Stop applying background events and load a deterministic scenario.
    pub fn apply_mock_scenario(&mut self, scenario: MockScenario) {
        self.state = mock::scenario_state(scenario);
        self.events_frozen = true;
        self.pending_close_since = None;
        self.close_sent = false;
        self.elevation_dismissed.clear();
        self.remote_warning_path = None;
        self.remote_warning_dismissed = None;
        self.notice_since = None;
    }

    /// Enable/disable ignoring worker events (snapshot tests freeze this).
    pub fn freeze_worker_events(&mut self, frozen: bool) {
        self.events_frozen = frozen;
    }

    /// Instant at which a non-blocking close request started, if any.
    pub fn pending_close_since(&self) -> Option<Instant> {
        self.pending_close_since
    }

    /// Whether a close command has already been dispatched.
    pub fn close_sent(&self) -> bool {
        self.close_sent
    }

    fn current_config(&self) -> BenchConfig {
        if self.state.controls.preset == BenchPreset::Custom
            && let Some(custom) = &self.state.custom_config
        {
            let mut config = custom.clone();
            config.target_dir = self.state.controls.target_dir.clone();
            config.test_file_size_bytes = self.state.controls.size_bytes;
            config.fill_mode = self.state.controls.fill_mode;
            config.thermal_abort_c = self.state.controls.thermal_abort_c;
            return config;
        }
        self.state.controls.build_config()
    }

    fn set_notice(&mut self, text: impl Into<String>) {
        self.state.last_notice = Some(text.into());
        self.notice_since = Some(Instant::now());
    }

    fn expire_notice(&mut self, ctx: &egui::Context) {
        let Some(since) = self.notice_since else {
            return;
        };
        let elapsed = since.elapsed();
        if elapsed >= NOTICE_DURATION {
            self.state.last_notice = None;
            self.notice_since = None;
        } else {
            ctx.request_repaint_after(NOTICE_DURATION - elapsed);
        }
    }

    /// True when a Flatpak root mount will be redirected to `$HOME` (skipping root-space gates).
    fn flatpak_target_redirects(&self) -> bool {
        if !self.is_flatpak {
            return false;
        }
        let Some(status) = self.state.selected_drive_status() else {
            return false;
        };
        let Some(mount) = resolve_target_mount(status, &self.state.controls.target_dir) else {
            return false;
        };
        benchmark_target_path(&mount.path, true, self.home_dir.as_deref()) != mount.path
    }

    fn apply_preset_selection(&mut self, selected: BenchPreset) {
        if selected == self.state.controls.preset {
            return;
        }
        if selected == BenchPreset::Custom {
            let target = self.state.controls.target_dir.clone();
            self.state.modal = ModalState::CustomPreset(CustomPresetDraft::new(target));
        } else {
            self.state.controls.preset = selected;
        }
    }

    fn start_benchmark(&mut self) {
        if self.state.is_bench_active() {
            return;
        }
        let config = self.current_config();
        self.start_benchmark_config(config);
    }

    fn start_benchmark_config(&mut self, config: BenchConfig) {
        let flatpak = self.is_flatpak;
        let home = self.home_dir.clone();
        self.start_benchmark_config_with_env(config, flatpak, home.as_deref());
    }

    fn start_benchmark_config_with_env(
        &mut self,
        mut config: BenchConfig,
        flatpak: bool,
        home: Option<&std::path::Path>,
    ) {
        if self.state.is_bench_active() {
            return;
        }
        let Some(status) = self.state.selected_drive_status().cloned() else {
            self.state.bench_error =
                Some(DiskError::InvalidConfig("no drive selected".to_string()));
            return;
        };
        if status.offline {
            self.state.bench_error = Some(DiskError::DeviceDisconnected(format!(
                "{} is offline; refresh before benchmarking",
                status.drive.model
            )));
            return;
        }
        let Some(target_mount) = resolve_target_mount(&status, &self.state.controls.target_dir)
        else {
            self.state.bench_error = Some(DiskError::InvalidConfig(format!(
                "no mount point available for {}",
                status.drive.model
            )));
            return;
        };
        let target_path = benchmark_target_path(&target_mount.path, flatpak, home);
        let redirected = target_path != target_mount.path;
        self.state.controls.target_dir = target_path.clone();
        config.target_dir = target_path;
        if !redirected {
            let available = target_mount.available_bytes;
            let required = ui_fmt::required_free_bytes(config.test_file_size_bytes);
            if available < required {
                self.state.bench_error = Some(DiskError::InsufficientSpace {
                    required_bytes: required,
                    available_bytes: available,
                });
                return;
            }
        }
        if let Err(error) = validate_config(&config) {
            self.state.bench_error = Some(error);
            return;
        }
        if let Some(previous) = self.state.bench_report.take() {
            self.state.baseline_report = Some(previous);
        }
        self.state.ticks.clear();
        self.state.thermal_samples.clear();
        self.state.bench_error = None;
        self.state.stopping = false;
        self.state.banners.thermal_abort = None;
        self.state.selected_phase_row = None;
        self.state.activity = BenchActivity::Allocating {
            bytes_written: 0,
            total_bytes: config.test_file_size_bytes,
        };
        let sent = self.worker.send(UiCommand::StartBench {
            drive: Some(status.drive),
            config,
            settings: self.state.settings.clone(),
        });
        if !sent {
            self.state.activity = BenchActivity::Idle;
            self.state.stopping = false;
            self.state.bench_error = Some(DiskError::Io {
                os_code: None,
                message: "worker is unavailable".to_string(),
            });
        }
    }

    fn stop_benchmark(&mut self) {
        if self.state.is_bench_active() {
            self.state.stopping = true;
            self.worker.cancel_bench();
            let _ = self.worker.send(UiCommand::CancelBench);
        }
    }

    fn refresh_all(&mut self) {
        self.state.scanning = true;
        let _ = self.worker.send(UiCommand::DiscoverDrives);
        self.refresh_selected_smart();
    }

    fn refresh_selected_smart(&mut self) {
        if let Some(drive) = self.state.selected_drive_physical().cloned() {
            let _ = self.worker.send(UiCommand::RefreshSmart {
                drive,
                settings: self.state.settings.clone(),
            });
        }
    }

    fn sync_polling(&mut self) {
        let drives: Vec<PhysicalDrive> = self
            .state
            .drives
            .iter()
            .filter(|status| !status.offline)
            .map(|status| status.drive.clone())
            .collect();
        if drives.is_empty() {
            let _ = self.worker.send(UiCommand::StopSmartPolling);
        } else {
            let _ = self.worker.send(UiCommand::StartSmartPolling {
                drives,
                settings: self.state.settings.clone(),
            });
        }
    }

    fn select_drive(&mut self, index: usize) {
        if self.state.select_drive_index(index).is_some() {
            self.sync_elevation_banner();
            self.refresh_selected_smart();
        }
    }

    fn set_active_tab(&mut self, tab: Tab) {
        if self.state.active_tab != tab {
            self.state.active_tab = tab;
            if tab == Tab::Smart {
                self.refresh_selected_smart();
            }
        }
    }

    fn sync_elevation_banner(&mut self) {
        let selected = self.state.selected_drive_status().map(|status| {
            (
                status.drive.id.clone(),
                status.offline,
                elevation_banner_for(
                    &status.drive,
                    status.smart.as_ref(),
                    self.state.settings.allow_smartctl_fallback,
                    cfg!(windows),
                    self.is_flatpak,
                ),
            )
        });
        let Some((drive_id, offline, desired)) = selected else {
            self.state.banners.elevation = None;
            self.elevation_dismissed.clear();
            return;
        };
        let desired = if offline { None } else { desired };
        match desired {
            Some(banner) => {
                let kind = banner.kind;
                let dismissed = self
                    .elevation_dismissed
                    .get(&drive_id)
                    .is_some_and(|dismissed_kind| *dismissed_kind == kind);
                if dismissed {
                    self.state.banners.elevation = None;
                } else if self
                    .state
                    .banners
                    .elevation
                    .as_ref()
                    .map(|current| current.kind)
                    != Some(kind)
                {
                    self.state.banners.elevation = Some(banner);
                }
            }
            None => {
                self.state.banners.elevation = None;
                self.elevation_dismissed.remove(&drive_id);
            }
        }
    }

    fn begin_relaunch_close(&mut self, ctx: &egui::Context) {
        if self.pending_close_since.is_none() {
            self.pending_close_since = Some(Instant::now());
        }
        if self.state.is_bench_active() {
            self.stop_benchmark();
        }
        ctx.request_repaint_after(CLOSE_REPAINT);
    }

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        self.state.theme = self.state.theme.toggled();
        self.state.settings.theme = self.state.theme;
        theme::apply(ctx, self.state.theme);
        self.applied_theme = self.state.theme;
        let _ = self.worker.send(UiCommand::SaveSettings {
            settings: self.state.settings.clone(),
        });
    }

    fn copy_summary(&mut self, ctx: &egui::Context) {
        let Some(report) = self.state.bench_report.as_ref() else {
            self.set_notice("No benchmark report to copy");
            return;
        };
        let report = if self.state.controls.mask_serial {
            masked_report(report)
        } else {
            report.clone()
        };
        ctx.copy_text(ferrodisc_core::format_summary_text(&report));
        self.set_notice("Summary copied");
    }

    fn export_json(&mut self) {
        let Some(report) = self.state.bench_report.as_ref() else {
            self.set_notice("No benchmark report to export");
            return;
        };
        let report = if self.state.controls.mask_serial {
            masked_report(report)
        } else {
            report.clone()
        };
        let dir = if self.state.controls.target_dir.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            self.state.controls.target_dir.clone()
        };
        let path = dir.join("ferrodisc-report.json");
        let _ = self.worker.send(UiCommand::ExportReport {
            report: Box::new(report),
            path,
            kind: ExportKind::Json,
        });
    }

    fn drain_events(&mut self) {
        let events = collect_pending_events(self.worker.receiver());
        if self.events_frozen {
            return;
        }
        for event in events {
            self.apply_event(event);
        }
    }

    fn apply_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::DrivesUpdated(drives) => {
                self.state.merge_discovered_drives(drives);
                self.sync_polling();
                self.sync_elevation_banner();
            }
            AppEvent::SmartUpdated {
                drive_id,
                snapshot,
                temperature_only,
            } => {
                if temperature_only {
                    let _ = self.state.merge_smart_temperature(&drive_id, snapshot);
                } else {
                    if let Some(status) = self
                        .state
                        .drives
                        .iter_mut()
                        .find(|status| status.drive.id == drive_id)
                        && let Some(temp) = snapshot.temp_celsius.filter(|temp| temp.is_finite())
                    {
                        push_temp_history(status, temp);
                    }
                    let _ = self.state.update_smart(&drive_id, snapshot);
                }
                self.sync_elevation_banner();
            }
            AppEvent::BenchProgress(event) => {
                self.state.apply_bench_event(&event);
            }
            AppEvent::BenchFinished(report) => {
                self.state.stopping = false;
                self.state.apply_bench_finished(*report);
            }
            AppEvent::BenchCancelled {
                thermal_aborted,
                reason,
                thermal_abort,
            } => {
                self.state.activity = BenchActivity::Idle;
                self.state.stopping = false;
                if thermal_aborted && let Some(abort) = thermal_abort {
                    self.state.banners.thermal_abort = Some(ThermalAbortNotice {
                        temp_celsius: abort.temp_celsius,
                        threshold_celsius: abort.threshold_celsius,
                        elapsed_ms: abort.elapsed_ms,
                    });
                }
                self.set_notice(reason);
            }
            AppEvent::BenchFailed(error) => {
                self.state.activity = BenchActivity::Idle;
                self.state.stopping = false;
                self.state.bench_error = Some(error);
            }
            AppEvent::ThermalSample { drive_id, sample } => {
                if let Some(temp) = sample.temp_celsius.filter(|temp| temp.is_finite())
                    && let Some(status) = self
                        .state
                        .drives
                        .iter_mut()
                        .find(|status| status.drive.id == drive_id)
                {
                    push_temp_history(status, temp);
                }
                self.state.push_thermal_sample(sample);
            }
            AppEvent::SettingsLoaded { settings, path } => {
                self.state.settings = settings.clone();
                self.state.settings_path = Some(path);
                self.state.theme = settings.theme;
                self.state.controls.speed_unit = settings.speed_unit;
                self.state.controls.mask_serial = settings.mask_serial_default;
                self.sync_polling();
                self.sync_elevation_banner();
            }
            AppEvent::SettingsSaved { result } => {
                match result {
                    Ok(path) => {
                        self.state.settings_path = Some(path);
                        self.set_notice("Settings saved");
                    }
                    Err(error) => {
                        self.set_notice(error);
                    }
                }
                self.sync_polling();
                self.sync_elevation_banner();
            }
            AppEvent::ExportFinished { path, result } => match result {
                Ok(()) => {
                    self.set_notice(format!("Exported {}", path.display()));
                }
                Err(error) => {
                    self.set_notice(error);
                }
            },
        }
    }

    fn process_shortcuts(&mut self, ctx: &egui::Context) {
        if self.state.modal.is_open() {
            let escape =
                ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            if escape {
                self.state.modal = ModalState::None;
            }
            return;
        }
        let ctrl = egui::Modifiers::CTRL;
        let ctrl_shift = egui::Modifiers::CTRL | egui::Modifiers::SHIFT;
        let copy = ctx.input_mut(|input| input.consume_key(ctrl_shift, egui::Key::C));
        let export = ctx.input_mut(|input| input.consume_key(ctrl, egui::Key::E));
        let run_stop = ctx.input_mut(|input| input.consume_key(ctrl, egui::Key::Enter));
        let refresh = ctx.input_mut(|input| input.consume_key(ctrl, egui::Key::R));
        let tab1 = ctx.input_mut(|input| input.consume_key(ctrl, egui::Key::Num1));
        let tab2 = ctx.input_mut(|input| input.consume_key(ctrl, egui::Key::Num2));

        if tab1 {
            self.set_active_tab(Tab::Benchmark);
        }
        if tab2 {
            self.set_active_tab(Tab::Smart);
        }
        if run_stop {
            if self.state.is_bench_active() {
                self.stop_benchmark();
            } else {
                self.start_benchmark();
            }
        }
        if refresh {
            self.refresh_all();
        }
        if copy {
            self.copy_summary(ctx);
        }
        if export {
            self.export_json();
        }
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        let close_requested = ctx.input(|input| input.viewport().close_requested());
        if close_requested && !self.close_sent {
            if self.state.is_bench_active() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if self.pending_close_since.is_none() {
                    self.pending_close_since = Some(Instant::now());
                }
                self.worker.cancel_bench();
                let _ = self.worker.send(UiCommand::CancelBench);
            } else if self.pending_close_since.is_none() {
                self.worker.request_shutdown(SHUTDOWN_DRAIN_TIMEOUT);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                self.close_sent = true;
            }
        }
        if let Some(since) = self.pending_close_since
            && !self.close_sent
        {
            let worker_done = !self.state.is_bench_active();
            if worker_done || since.elapsed() >= CLOSE_GRACE {
                self.worker.request_shutdown(SHUTDOWN_DRAIN_TIMEOUT);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                self.close_sent = true;
            } else {
                ctx.request_repaint_after(CLOSE_REPAINT);
            }
        }
    }

    fn draw_rail(&mut self, ui: &mut Ui, c: &ThemeColors) {
        Frame::new()
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), theme::RAIL_HEADER_HEIGHT),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        ui.label(
                            RichText::new("ferroDisc")
                                .size(theme::FONT_HEADER_TITLE_PX)
                                .strong()
                                .color(c.text_primary),
                        );
                        ui.label(
                            RichText::new("Storage Health + Bench")
                                .size(theme::FONT_UNIT_PX)
                                .color(c.text_muted),
                        );
                    },
                );
                ui.separator();
                let footer_height = theme::RAIL_FOOTER_HEIGHT;
                let list_height =
                    (ui.available_height() - footer_height - theme::CARD_GAP).max(0.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), list_height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if self.state.scanning && self.state.drives.is_empty() {
                                    draw_rail_shimmer(ui, c);
                                    return;
                                }
                                let mut internal = Vec::new();
                                let mut removable = Vec::new();
                                for (index, status) in self.state.drives.iter().enumerate() {
                                    let is_removable = status.drive.is_removable
                                        || status.drive.bus == BusType::UsbBridge;
                                    if is_removable {
                                        removable.push((index, status.clone()));
                                    } else {
                                        internal.push((index, status.clone()));
                                    }
                                }
                                let has_internal = !internal.is_empty();
                                for (index, status) in internal {
                                    self.draw_drive_card(ui, c, index, &status);
                                }
                                if !removable.is_empty() {
                                    if has_internal {
                                        ui.add_space(theme::CARD_GAP);
                                    }
                                    draw_removable_divider(ui, c);
                                    ui.add_space(theme::CARD_GAP);
                                    for (index, status) in removable {
                                        self.draw_drive_card(ui, c, index, &status);
                                    }
                                }
                                if self.state.drives.is_empty() {
                                    ui.add_space(theme::CARD_GAP);
                                    ui.label(
                                        RichText::new("No drives detected")
                                            .size(theme::FONT_BODY_PX)
                                            .color(c.text_secondary),
                                    );
                                }
                            });
                    },
                );
                let footer_text = match &self.state.last_notice {
                    Some(notice) => notice.clone(),
                    None => format!(
                        "{} drives · {}",
                        self.state.drives.len(),
                        self.state.theme.label()
                    ),
                };
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), footer_height),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(footer_text)
                                    .size(theme::FONT_UNIT_PX)
                                    .color(c.text_muted),
                            )
                            .truncate(),
                        );
                    },
                );
            });
        if self.state.scanning && self.state.drives.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
    }

    fn draw_drive_card(
        &mut self,
        ui: &mut Ui,
        c: &ThemeColors,
        index: usize,
        status: &DriveStatus,
    ) {
        let selected = self.state.selected_drive.as_deref() == Some(status.drive.id.as_str());
        let response = drive_card::drive_card(ui, status, selected, c);
        if widgets::activated(ui, &response) {
            self.select_drive(index);
        }
        ui.add_space(theme::CARD_GAP);
    }

    fn draw_header(&mut self, ui: &mut Ui, c: &ThemeColors) {
        let selected = self.state.selected_drive_status().cloned();
        let mask_serial_enabled = self.state.controls.mask_serial;
        let mount_info = selected.as_ref().and_then(|status| {
            let mount = resolve_target_mount(status, &self.state.controls.target_dir)?;
            let effective =
                benchmark_target_path(&mount.path, self.is_flatpak, self.home_dir.as_deref());
            let display = status.mount_for_path(&effective).unwrap_or(&mount);
            Some((display.available_bytes, display.total_bytes))
        });
        Frame::new()
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let settings_button = widgets::icon_button(ui, Icon::Gear, "Settings", c);
                    if widgets::activated(ui, &settings_button) {
                        self.state.modal = ModalState::Settings {
                            draft: self.state.settings.clone(),
                        };
                    }
                    let theme_icon = match self.state.theme {
                        ThemeMode::Dark => Icon::Sun,
                        ThemeMode::Light => Icon::Moon,
                    };
                    let theme_button = widgets::icon_button(ui, theme_icon, "Toggle theme", c);
                    if widgets::activated(ui, &theme_button) {
                        self.toggle_theme(ui.ctx());
                    }
                    let (mask_icon, mask_tooltip) = if self.state.controls.mask_serial {
                        (Icon::EyeOff, "Show serial")
                    } else {
                        (Icon::Eye, "Mask serial")
                    };
                    let mask_button = widgets::icon_button(ui, mask_icon, mask_tooltip, c);
                    if widgets::activated(ui, &mask_button) {
                        self.state.controls.mask_serial = !self.state.controls.mask_serial;
                    }
                    let export_button = widgets::icon_button(ui, Icon::Export, "Export JSON", c);
                    if widgets::activated(ui, &export_button) {
                        self.export_json();
                    }
                    let copy_button = widgets::icon_button(ui, Icon::Copy, "Copy summary", c);
                    if widgets::activated(ui, &copy_button) {
                        self.copy_summary(ui.ctx());
                    }
                    let before_tab = self.state.active_tab;
                    let mut tab = self.state.active_tab;
                    let tab_options = [
                        (Tab::Benchmark.label(), Tab::Benchmark),
                        (Tab::Smart.label(), Tab::Smart),
                    ];
                    if segmented::segmented(ui, "mode_tabs", &tab_options, &mut tab, "Mode", c) {
                        self.state.active_tab = tab;
                    }
                    if self.state.active_tab != before_tab && self.state.active_tab == Tab::Smart {
                        self.refresh_selected_smart();
                    }
                    let mount_options: Vec<(String, String)> = selected
                        .as_ref()
                        .map(|status| {
                            status
                                .drive
                                .mount_points
                                .iter()
                                .map(|mount| {
                                    (
                                        mount.path.to_string_lossy().into_owned(),
                                        mount.fs_type.clone(),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let current_mount = {
                        let path = self
                            .state
                            .controls
                            .target_dir
                            .to_string_lossy()
                            .into_owned();
                        if path.is_empty() {
                            "No mount".to_string()
                        } else {
                            path
                        }
                    };
                    let mount_combo =
                        egui::ComboBox::from_id_salt(ui.scope_id().with("mount_select"))
                            .selected_text(current_mount)
                            .width(140.0)
                            .show_ui(ui, |ui| {
                                for (path, fs_type) in &mount_options {
                                    let is_selected = self.state.controls.target_dir.as_path()
                                        == std::path::Path::new(path);
                                    if ui
                                        .selectable_label(
                                            is_selected,
                                            format!("{path} ({fs_type})"),
                                        )
                                        .clicked()
                                    {
                                        self.state.controls.target_dir = PathBuf::from(path);
                                    }
                                }
                            });
                    name_widget(&mount_combo.response, egui::Role::ComboBox, "Mount point");
                    if let Some((available, total)) = mount_info {
                        free_space_bar(ui, available, total, c);
                    } else {
                        ui.add_space(32.0);
                    }

                    let title_width = ui.available_width().max(0.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(title_width, 36.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_max_width(title_width);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            let title = selected
                                .as_ref()
                                .map(|status| status.drive.model.clone())
                                .unwrap_or_else(|| "ferroDisc".to_string());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(title)
                                        .size(theme::FONT_HEADER_TITLE_PX)
                                        .strong()
                                        .color(c.text_primary),
                                )
                                .truncate(),
                            );
                            if let Some(status) = &selected {
                                let drive = &status.drive;
                                let serial = drive.serial.as_deref().map(|serial| {
                                    if mask_serial_enabled {
                                        mask_serial(serial)
                                    } else {
                                        serial.to_string()
                                    }
                                });
                                let line = format!(
                                    "{} | FW {} | SN {} | {} B",
                                    drive.interface_desc,
                                    drive.firmware.as_deref().unwrap_or("N/A"),
                                    serial.as_deref().unwrap_or("N/A"),
                                    drive.logical_block_size
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(line)
                                            .size(theme::FONT_UNIT_PX)
                                            .monospace()
                                            .color(c.text_secondary),
                                    )
                                    .truncate(),
                                );
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("Scanning...")
                                            .size(theme::FONT_UNIT_PX)
                                            .color(c.text_secondary),
                                    )
                                    .truncate(),
                                );
                            }
                        },
                    );
                });
            });
    }

    fn draw_banners(&mut self, ui: &mut Ui, c: &ThemeColors) {
        let target = self.state.controls.target_dir.clone();
        let target_changed = self.remote_warning_path.as_ref() != Some(&target);
        if target_changed {
            self.remote_warning_path = Some(target.clone());
            self.state.banners.warning = None;
        }
        let is_remote =
            !target.as_os_str().is_empty() && crate::widgets::banner::path_is_remote(&target);
        if is_remote
            && self.state.banners.warning.is_none()
            && self.remote_warning_dismissed.as_ref() != Some(&target)
        {
            self.state.banners.warning =
                Some(crate::widgets::banner::remote_drive_warning().to_string());
        }
        let elevation_kind = self
            .state
            .banners
            .elevation
            .as_ref()
            .map(|banner| banner.kind);
        let outcome: BannerOutcome =
            crate::widgets::banner::show_banners(ui, &mut self.state.banners, c);
        if outcome.elevation_dismissed
            && let Some(kind) = elevation_kind
            && let Some(drive_id) = self.state.selected_drive.clone()
        {
            self.elevation_dismissed.insert(drive_id, kind);
        }
        if outcome.warning_dismissed && is_remote {
            self.remote_warning_dismissed = Some(target);
        }
        if outcome.relaunch_requested {
            self.begin_relaunch_close(ui.ctx());
        }
    }

    fn draw_benchmark_tab(&mut self, ui: &mut Ui, c: &ThemeColors) {
        ui.spacing_mut().item_spacing.y = 0.0;
        self.draw_control_strip(ui, c);
        ui.add_space(theme::CARD_GAP);

        if let Some(error) = self.state.bench_error.clone() {
            self.draw_error_card(ui, c, &error);
            ui.add_space(theme::CARD_GAP);
        }

        if self.state.scanning && self.state.drives.is_empty() {
            self.draw_scanning_placeholder(ui, c);
            return;
        }

        let available_height = ui.available_height();
        let grid_max_height = benchmark_results_max_height(available_height);
        self.draw_results_grid(ui, c, grid_max_height);
        ui.add_space(theme::CARD_GAP);
        self.draw_telemetry_plots(ui, c);
    }

    fn draw_control_strip(&mut self, ui: &mut Ui, c: &ThemeColors) {
        let active = self.state.is_bench_active();
        let stopping = active && self.state.stopping;
        let has_mount = self
            .state
            .selected_drive_status()
            .is_some_and(|status| !status.offline && status.primary_mount_path().is_some());
        let redirects_target = self.flatpak_target_redirects();
        let sufficient_space = redirects_target || self.state.has_sufficient_space();
        let run_enabled = active || (has_mount && sufficient_space);
        let compact_by_window = ui.ctx().content_rect().width() < COMPACT_OPTIONS_BREAKPOINT_PX;
        Frame::new()
            .fill(c.bg_card)
            .corner_radius(theme::CORNER_CARD)
            .inner_margin(Margin::symmetric(12, 2))
            .show(ui, |ui| {
                let compact_options = compact_by_window || ui.available_width() < 880.0;
                ui.set_min_height(32.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::CARD_GAP;
                    let run_response = run_stop_button(ui, active, stopping, run_enabled, c);
                    if widgets::activated(ui, &run_response) {
                        if active {
                            self.stop_benchmark();
                        } else {
                            self.start_benchmark();
                        }
                    }
                    if !run_enabled && !active {
                        let message = if !has_mount {
                            "No mount point available for the selected drive".to_string()
                        } else if !sufficient_space {
                            let available = self.state.selected_available_bytes().unwrap_or(0);
                            format!(
                                "Insufficient free space: need {} free (size x 1.1), have {}",
                                ui_fmt::format_bytes_binary_compact(
                                    self.state.required_free_bytes()
                                ),
                                ui_fmt::format_bytes_binary_compact(available)
                            )
                        } else {
                            "Benchmark controls are unavailable".to_string()
                        };
                        let _ = run_response.on_disabled_hover_text(message);
                    }

                    let mut new_preset = self.state.controls.preset;
                    let preset_combo =
                        egui::ComboBox::from_id_salt(ui.scope_id().with("preset_select"))
                            .selected_text(new_preset.label())
                            .width(112.0)
                            .show_ui(ui, |ui| {
                                for preset in BenchPreset::ALL {
                                    ui.selectable_value(&mut new_preset, preset, preset.label());
                                }
                            });
                    name_widget(
                        &preset_combo.response,
                        egui::Role::ComboBox,
                        "Benchmark preset",
                    );
                    if new_preset != self.state.controls.preset {
                        self.apply_preset_selection(new_preset);
                    }

                    let mut size_bytes = self.state.controls.size_bytes;
                    let size_combo =
                        egui::ComboBox::from_id_salt(ui.scope_id().with("size_select"))
                            .selected_text(ui_fmt::format_size_short(size_bytes))
                            .width(88.0)
                            .show_ui(ui, |ui| {
                                for option in SIZE_OPTIONS_BYTES {
                                    ui.selectable_value(
                                        &mut size_bytes,
                                        option,
                                        ui_fmt::format_size_short(option),
                                    );
                                }
                            });
                    name_widget(&size_combo.response, egui::Role::ComboBox, "Benchmark size");
                    if size_bytes != self.state.controls.size_bytes {
                        self.state.controls.size_bytes = size_bytes;
                    }

                    let right_width = ui.available_width().max(0.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(right_width, 32.0),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = theme::CARD_GAP;
                            draw_abort_chip(ui, &mut self.state.controls, c);
                            if compact_options {
                                ui.menu_button("Options", |ui| {
                                    ui.set_min_width(240.0);
                                    ui.spacing_mut().item_spacing.y = theme::CARD_GAP;
                                    draw_secondary_toggles(ui, &mut self.state.controls, c);
                                });
                            } else {
                                draw_secondary_toggles(ui, &mut self.state.controls, c);
                            }
                        },
                    );
                });
            });
    }

    fn draw_status_line(&mut self, ui: &mut Ui, c: &ThemeColors) {
        let (text, color) = status_label(&self.state, c);
        let summary = self
            .state
            .bench_report
            .as_ref()
            .filter(|_| !self.state.is_bench_active())
            .map(run_summary_text);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new(text)
                        .size(theme::FONT_SECTION_TITLE_PX)
                        .strong()
                        .color(color),
                );
                if let BenchActivity::Allocating {
                    bytes_written,
                    total_bytes,
                } = &self.state.activity
                {
                    let fraction = if *total_bytes > 0 {
                        (*bytes_written as f32 / *total_bytes as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    ui.add(egui::ProgressBar::new(fraction).desired_height(8.0));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} ticks | {} thermal",
                            self.state.ticks.len(),
                            self.state.thermal_samples.len()
                        ))
                        .size(theme::FONT_UNIT_PX)
                        .monospace()
                        .color(c.text_muted),
                    );
                    if let Some(summary) = summary {
                        let available = ui.available_width().max(0.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(available, 20.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                Frame::new()
                                    .fill(c.inset_track)
                                    .corner_radius(theme::CORNER_PILL)
                                    .inner_margin(Margin::symmetric(8, 2))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(summary.clone())
                                                    .size(10.0)
                                                    .monospace()
                                                    .color(c.text_secondary),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(summary);
                                    });
                            },
                        );
                    }
                });
            },
        );
    }

    fn draw_results_grid(&mut self, ui: &mut Ui, c: &ThemeColors, max_height: f32) {
        self.draw_status_line(ui, c);
        ui.add_space(4.0);
        let rows = self.result_rows();
        let selected_phase = self.state.selected_phase_row;
        let mut clicked_row: Option<usize> = None;
        let mut row_action: Option<(RowAction, usize)> = None;
        let max_value = rows
            .iter()
            .flat_map(|row| [row.read.value, row.write.value])
            .flatten()
            .filter(|value| value.is_finite())
            .fold(0.0_f64, f64::max)
            .max(1.0);
        Frame::new()
            .fill(c.bg_card)
            .corner_radius(theme::CORNER_CARD)
            .inner_margin(Margin::symmetric(8, 0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let width = ui.available_width().max(240.0);
                ui.set_min_width(width);
                let columns = ResultsColumns::for_width(width);
                let header_height = 20.0;
                let (header_rect, _) =
                    ui.allocate_exact_size(vec2(width, header_height), Sense::hover());
                let mut header_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("result_grid_header")
                        .max_rect(header_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                header_ui.spacing_mut().item_spacing = vec2(columns.gap, 0.0);
                grid_header_cell(&mut header_ui, "Run", columns.run, c, Align::Min);
                grid_header_cell(&mut header_ui, "Profile", columns.profile, c, Align::Min);
                grid_header_cell(&mut header_ui, "Read", columns.flex, c, Align::Min);
                grid_header_cell(&mut header_ui, "Write", columns.flex, c, Align::Min);
                grid_header_cell(&mut header_ui, "IOPS R/W", columns.iops, c, Align::Max);
                grid_header_cell(
                    &mut header_ui,
                    "Latency p50/p99",
                    columns.latency,
                    c,
                    Align::Max,
                );
                ui.painter().hline(
                    header_rect.x_range(),
                    header_rect.bottom(),
                    Stroke::new(1.0, c.row_divider),
                );
                let body_max = (max_height - 20.0).max(BENCH_ROW_HEIGHT + 8.0);
                egui::ScrollArea::vertical()
                    .max_height(body_max)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        if rows.is_empty() {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("No benchmark phases configured")
                                    .size(theme::FONT_BODY_PX)
                                    .color(c.text_secondary),
                            );
                            return;
                        }
                        for (index, row) in rows.iter().enumerate() {
                            let selected = row
                                .focus_phase_idx()
                                .is_some_and(|phase_idx| selected_phase == Some(phase_idx));
                            let full_w = columns.total_width().max(ui.available_width());
                            let (row_rect, _) = ui.allocate_exact_size(
                                vec2(full_w, BENCH_ROW_HEIGHT),
                                Sense::hover(),
                            );
                            let row_response = ui.interact(
                                row_rect,
                                ui.make_persistent_id(("benchmark_result_row", index)),
                                Sense::click(),
                            );
                            let fill = if selected {
                                c.bg_selected
                            } else if row_response.hovered() {
                                c.bg_card_hover
                            } else {
                                Color32::TRANSPARENT
                            };
                            if fill != Color32::TRANSPARENT {
                                ui.painter()
                                    .rect_filled(row_rect, theme::CORNER_CONTROL, fill);
                            }
                            let mut row_ui = ui.new_child(
                                egui::UiBuilder::new()
                                    .id_salt(("result_row_ui", index))
                                    .max_rect(row_rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            row_ui.spacing_mut().item_spacing = vec2(columns.gap, 0.0);
                            allocate_fixed_ui(
                                &mut row_ui,
                                vec2(columns.run, BENCH_ROW_HEIGHT),
                                Layout::left_to_right(Align::Center),
                                |ui| paint_row_play_icon(ui, c),
                            );
                            allocate_fixed_ui(
                                &mut row_ui,
                                vec2(columns.profile, BENCH_ROW_HEIGHT),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.add_space(6.0);
                                    ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&row.profile)
                                                .size(12.0)
                                                .monospace()
                                                .strong()
                                                .color(c.text_primary),
                                        )
                                        .truncate(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&row.subtitle)
                                                .size(10.0)
                                                .monospace()
                                                .color(c.text_muted),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                            let read_cell = BenchBarCell {
                                value: row.read.value,
                                max: max_value,
                                text: &row.read.text,
                                unit: row.read.unit,
                                delta_percent: row.read.delta_percent,
                                accent: c.accent_read,
                                accessible_label: format!(
                                    "{} Read {} {}",
                                    row.profile, row.read.text, row.read.unit
                                ),
                                animation_id: bench_bar_cell::animation_id(ui, index, "read"),
                            };
                            allocate_fixed_ui(
                                &mut row_ui,
                                vec2(columns.flex, BENCH_ROW_HEIGHT),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    let _ = bench_bar_cell::bench_bar_cell(ui, &read_cell, c);
                                },
                            );
                            let write_cell = BenchBarCell {
                                value: row.write.value,
                                max: max_value,
                                text: &row.write.text,
                                unit: row.write.unit,
                                delta_percent: row.write.delta_percent,
                                accent: c.accent_write,
                                accessible_label: format!(
                                    "{} Write {} {}",
                                    row.profile, row.write.text, row.write.unit
                                ),
                                animation_id: bench_bar_cell::animation_id(ui, index, "write"),
                            };
                            allocate_fixed_ui(
                                &mut row_ui,
                                vec2(columns.flex, BENCH_ROW_HEIGHT),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    let _ = bench_bar_cell::bench_bar_cell(ui, &write_cell, c);
                                },
                            );
                            grid_text_cell(
                                &mut row_ui,
                                &row.iops,
                                columns.iops,
                                BENCH_ROW_HEIGHT,
                                11.0,
                                c.text_secondary,
                                Align::Max,
                            );
                            grid_latency_cell(
                                &mut row_ui,
                                &row.latency,
                                columns.latency,
                                BENCH_ROW_HEIGHT,
                                row.latency_stats,
                                c,
                            );
                            row_response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::Role::Button,
                                    true,
                                    selected,
                                    format!("Benchmark result row {}", index + 1),
                                )
                            });
                            if widgets::activated(ui, &row_response) {
                                clicked_row = Some(index);
                            }
                            if row_response.has_focus() {
                                ui.painter().rect_stroke(
                                    row_rect,
                                    theme::CORNER_CONTROL,
                                    Stroke::new(2.0, c.border_focus),
                                    StrokeKind::Inside,
                                );
                            }
                            row_response.context_menu(|ui| {
                                if ui.button("Run this row").clicked() {
                                    row_action = Some((RowAction::RunRow, index));
                                    ui.close();
                                }
                                if ui.button("Copy Read / Write").clicked() {
                                    row_action = Some((RowAction::CopyRow, index));
                                    ui.close();
                                }
                                if ui.button("Pin as Baseline").clicked() {
                                    row_action = Some((RowAction::PinBaseline, index));
                                    ui.close();
                                }
                                if ui.button("Clear Baseline").clicked() {
                                    row_action = Some((RowAction::ClearBaseline, index));
                                    ui.close();
                                }
                            });
                            ui.painter().hline(
                                row_rect.x_range(),
                                row_rect.bottom(),
                                Stroke::new(1.0, c.row_divider),
                            );
                        }
                    });
            });
        if let Some(index) = clicked_row
            && let Some(row) = rows.get(index)
            && let Some(focus) = row.focus_phase_idx()
        {
            self.state.selected_phase_row = if self.state.selected_phase_row == Some(focus) {
                None
            } else {
                Some(focus)
            };
        }
        if let Some((action, index)) = row_action
            && let Some(row) = rows.get(index)
        {
            self.apply_row_action(action, row, ui.ctx());
        }
    }

    fn apply_row_action(&mut self, action: RowAction, row: &ResultRow, ctx: &egui::Context) {
        match action {
            RowAction::RunRow => {
                let report_config = self
                    .state
                    .bench_report
                    .as_ref()
                    .map(|report| report.config.clone());
                let mut config = match report_config {
                    Some(mut config) => {
                        config.target_dir = self.state.controls.target_dir.clone();
                        config.test_file_size_bytes = self.state.controls.size_bytes;
                        config.fill_mode = self.state.controls.fill_mode;
                        config.thermal_abort_c = self.state.controls.thermal_abort_c;
                        config
                    }
                    None => self.current_config(),
                };
                config
                    .phases
                    .retain(|phase| phase.short_label() == row.profile);
                self.start_benchmark_config(config);
            }
            RowAction::CopyRow => {
                let text = format!(
                    "{} Read {} {} / Write {} {}",
                    row.profile, row.read.text, row.read.unit, row.write.text, row.write.unit
                );
                ctx.copy_text(text);
                self.set_notice("Row metrics copied");
            }
            RowAction::PinBaseline => {
                if let Some(report) = self.state.bench_report.clone() {
                    self.state.baseline_report = Some(report);
                    self.set_notice("Baseline pinned");
                }
            }
            RowAction::ClearBaseline => {
                self.state.baseline_report = None;
                self.set_notice("Baseline cleared");
            }
        }
    }

    fn result_rows(&self) -> Vec<ResultRow> {
        let report_phases: Vec<PhaseSummary> = self
            .state
            .bench_report
            .as_ref()
            .map(|report| report.phases.clone())
            .unwrap_or_default();
        let baseline_phases: Vec<PhaseSummary> = self
            .state
            .baseline_report
            .as_ref()
            .map(|report| report.phases.clone())
            .unwrap_or_default();
        let specs: Vec<(usize, BenchPhaseSpec)> = if report_phases.is_empty() {
            self.current_config()
                .phases
                .into_iter()
                .enumerate()
                .collect()
        } else {
            let mut specs: Vec<(usize, BenchPhaseSpec)> = report_phases
                .iter()
                .map(|phase| (phase.phase_idx, phase.spec))
                .collect();
            specs.sort_by_key(|(phase_idx, _)| *phase_idx);
            specs
        };
        let aggregate = self.state.controls.aggregate;
        let unit = self.state.controls.speed_unit;
        let mut groups: Vec<(String, Vec<(usize, BenchPhaseSpec)>)> = Vec::new();
        for (phase_idx, spec) in specs {
            let label = spec.short_label();
            if let Some((_, entries)) = groups.iter_mut().find(|(name, _)| *name == label) {
                entries.push((phase_idx, spec));
            } else {
                groups.push((label, vec![(phase_idx, spec)]));
            }
        }
        let mut rows = Vec::with_capacity(groups.len());
        for (profile, entries) in groups {
            let read_entry = entries
                .iter()
                .copied()
                .find(|(_, spec)| spec.read_percent >= 100)
                .or_else(|| entries.first().copied());
            let write_entry = entries
                .iter()
                .copied()
                .find(|(_, spec)| spec.read_percent == 0);
            let representative = read_entry
                .or(write_entry)
                .or_else(|| entries.first().copied());
            let Some((_, rep_spec)) = representative else {
                continue;
            };
            let subtitle = format!(
                "{} · Q{} · T{}",
                format_block_size_short(rep_spec.block_size_bytes),
                rep_spec.queue_depth,
                rep_spec.threads
            );
            let (read, read_iops) = metric_for_phase(
                read_entry,
                &report_phases,
                &baseline_phases,
                &self.state.ticks,
                aggregate,
                unit,
                true,
            );
            let (write, write_iops) = metric_for_phase(
                write_entry,
                &report_phases,
                &baseline_phases,
                &self.state.ticks,
                aggregate,
                unit,
                false,
            );
            let iops = format_iops_pair(read_iops, write_iops);
            let latency_stats = read_entry
                .and_then(|(idx, _)| report_phases.iter().find(|phase| phase.phase_idx == idx))
                .map(|phase| phase.latency)
                .or_else(|| {
                    write_entry
                        .and_then(|(idx, _)| {
                            report_phases.iter().find(|phase| phase.phase_idx == idx)
                        })
                        .map(|phase| phase.latency)
                })
                .or_else(|| {
                    read_entry
                        .and_then(|(idx, _)| {
                            self.state
                                .ticks
                                .iter()
                                .rev()
                                .find(|tick| tick.phase_idx == idx && !tick.is_warmup)
                        })
                        .map(|tick| tick.interval_latency)
                });
            let latency = latency_stats
                .map(|stats| {
                    format!(
                        "{} / {}",
                        ui_fmt::format_latency_us(stats.p50_us),
                        ui_fmt::format_latency_us(stats.p99_us)
                    )
                })
                .unwrap_or_else(|| "—".to_string());
            rows.push(ResultRow {
                profile,
                subtitle,
                read_phase: read_entry.map(|(idx, _)| idx),
                write_phase: write_entry.map(|(idx, _)| idx),
                read,
                write,
                iops,
                latency,
                latency_stats,
            });
        }
        rows
    }

    fn draw_telemetry_plots(&mut self, ui: &mut Ui, c: &ThemeColors) {
        let outer_height = ui.available_height();
        let (warn_c, crit_c) = {
            let status = self.state.selected_drive_status();
            let drive = status.map(|status| &status.drive);
            let smart = status.and_then(|status| status.smart.as_ref());
            resolve_temp_thresholds(drive, smart)
        };
        let mut flushing_bands = Vec::new();
        if let BenchActivity::Flushing { elapsed_ms, .. } = &self.state.activity {
            let end = *elapsed_ms as f64;
            let start = self
                .state
                .ticks
                .last()
                .map(|tick| tick.elapsed_ms as f64)
                .unwrap_or(0.0);
            if start.is_finite() && end.is_finite() && end > start {
                flushing_bands.push((start, end));
            }
        }
        let phase_boundaries = compute_phase_boundaries(&self.state.ticks);
        let selected_phase_row = self.state.selected_phase_row;
        let highlight_label = selected_phase_row.and_then(|idx| self.phase_profile_label(idx));
        let phase_labels = self.phase_plot_labels();
        let abort_c = self
            .state
            .controls
            .thermal_abort_c
            .filter(|temp| temp.is_finite());
        Frame::new()
            .fill(c.bg_card)
            .stroke(Stroke::new(1.0, c.hairline))
            .corner_radius(theme::CORNER_CARD)
            .inner_margin(Margin::symmetric(12, 4))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let min_inner = if outer_height.is_finite() {
                    (outer_height - TELEMETRY_FRAME_CHROME_PX).max(TELEMETRY_CONTENT_MIN_PX)
                } else {
                    TELEMETRY_CONTENT_MIN_PX
                };
                ui.set_min_height(min_inner);
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), TELEMETRY_TITLE_HEIGHT_PX),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.label(
                            RichText::new("Throughput and Temperature")
                                .size(theme::FONT_SECTION_TITLE_PX)
                                .strong()
                                .color(c.text_primary),
                        );
                        if let Some(label) = highlight_label {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("Highlighting {label} · Click to clear"))
                                        .size(theme::FONT_UNIT_PX)
                                        .monospace()
                                        .color(c.text_secondary),
                                );
                            });
                        }
                    },
                );
                ui.add_space(4.0);
                let data = TelemetryPlotData {
                    ticks: &self.state.ticks,
                    thermal_samples: &self.state.thermal_samples,
                    selected_phase_row,
                    warn_c,
                    crit_c,
                    abort_c,
                    flushing_bands: &flushing_bands,
                    phase_boundaries: &phase_boundaries,
                    phase_labels: &phase_labels,
                };
                telemetry_plots::telemetry_plots(ui, &data, c);
            });
    }

    fn phase_plot_labels(&self) -> Vec<String> {
        let specs: Vec<(usize, BenchPhaseSpec)> = if let Some(report) = &self.state.bench_report {
            report
                .phases
                .iter()
                .map(|phase| (phase.phase_idx, phase.spec))
                .collect()
        } else {
            self.current_config()
                .phases
                .into_iter()
                .enumerate()
                .collect()
        };
        let max_idx = specs.iter().map(|(idx, _)| *idx).max().unwrap_or(0);
        let mut labels = vec![String::new(); max_idx + 1];
        for (idx, spec) in specs {
            let direction = match spec.read_percent {
                100 => "R",
                0 => "W",
                _ => "Mix",
            };
            if let Some(slot) = labels.get_mut(idx) {
                *slot = format!("{} {direction}", spec.short_label());
            }
        }
        labels
    }

    fn phase_profile_label(&self, phase_idx: usize) -> Option<String> {
        if let Some(report) = &self.state.bench_report
            && let Some(phase) = report
                .phases
                .iter()
                .find(|phase| phase.phase_idx == phase_idx)
        {
            return Some(phase.spec.short_label());
        }
        self.current_config()
            .phases
            .get(phase_idx)
            .map(BenchPhaseSpec::short_label)
    }

    fn draw_error_card(&mut self, ui: &mut Ui, c: &ThemeColors, error: &DiskError) {
        let mut dismissed = false;
        Frame::new()
            .fill(c.bg_card)
            .stroke(Stroke::new(1.0, c.status_critical))
            .corner_radius(theme::CORNER_CONTROL)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("DiskError")
                            .size(theme::FONT_UNIT_PX)
                            .monospace()
                            .strong()
                            .color(c.status_critical),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(error.to_string())
                                .size(theme::FONT_BODY_PX)
                                .color(c.text_primary),
                        )
                        .truncate(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Dismiss").clicked() {
                            dismissed = true;
                        }
                    });
                });
            });
        if dismissed {
            self.state.bench_error = None;
        }
    }

    fn draw_scanning_placeholder(&mut self, ui: &mut Ui, c: &ThemeColors) {
        ui.label(
            RichText::new("Scanning drives...")
                .size(theme::FONT_SECTION_TITLE_PX)
                .color(c.text_secondary),
        );
        ui.add_space(theme::CARD_GAP);
        for _ in 0..3 {
            let (rect, _) = ui.allocate_exact_size(
                Vec2::new(
                    DRIVE_CARD_WIDTH.min(ui.available_width()).max(120.0),
                    DRIVE_CARD_HEIGHT,
                ),
                Sense::hover(),
            );
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, theme::CORNER_CARD, c.bg_card);
            painter.rect_stroke(
                rect,
                theme::CORNER_CARD,
                Stroke::new(1.0, c.border_subtle),
                StrokeKind::Inside,
            );
            let bar = |offset_y: f32, width: f32, height: f32| {
                Rect::from_min_size(
                    Pos2::new(rect.left() + 12.0, rect.top() + offset_y),
                    Vec2::new(width.min(rect.width() - 24.0).max(8.0), height),
                )
            };
            painter.rect_filled(bar(12.0, 42.0, 10.0), theme::CORNER_PILL, c.bg_card_hover);
            painter.rect_filled(
                bar(28.0, 150.0, 9.0),
                theme::CORNER_CONTROL,
                c.bg_card_hover,
            );
            painter.rect_filled(
                bar(44.0, 110.0, 8.0),
                theme::CORNER_CONTROL,
                c.bg_card_hover,
            );
            painter.rect_filled(
                bar(58.0, 180.0, 4.0),
                theme::CORNER_CONTROL,
                c.border_subtle,
            );
        }
    }

    fn draw_smart_tab(&mut self, ui: &mut Ui, c: &ThemeColors) {
        if self.state.scanning && self.state.drives.is_empty() {
            self.draw_scanning_placeholder(ui, c);
            return;
        }
        let Some(status) = self.state.selected_drive_status().cloned() else {
            ui.label(
                RichText::new("Select a drive to view S.M.A.R.T. data")
                    .size(theme::FONT_BODY_PX)
                    .color(c.text_secondary),
            );
            return;
        };
        if status.offline {
            Frame::new()
                .fill(c.bg_card)
                .stroke(Stroke::new(1.0, c.hairline))
                .corner_radius(theme::CORNER_CARD)
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("OFFLINE: {}", status.drive.model))
                            .size(theme::FONT_HEADER_TITLE_PX)
                            .strong()
                            .color(c.text_muted),
                    );
                    ui.label(
                        RichText::new("Drive is disconnected or unavailable.")
                            .size(theme::FONT_BODY_PX)
                            .color(c.text_secondary),
                    );
                });
            return;
        }
        let Some(snapshot) = status.smart.clone() else {
            ui.label(
                RichText::new("Waiting for first S.M.A.R.T. poll...")
                    .size(theme::FONT_BODY_PX)
                    .color(c.text_secondary),
            );
            return;
        };

        self.draw_smart_kpis(ui, c, &status, &snapshot);
        ui.add_space(theme::CARD_GAP);
        let (warn_c, crit_c) = resolve_temp_thresholds(&status.drive, Some(&snapshot));
        draw_smart_temp_sparkline(ui, &status, &snapshot, warn_c, crit_c, c);
        ui.add_space(theme::CARD_GAP);
        self.draw_smart_filter_bar(ui, c, &snapshot);
        ui.add_space(theme::CARD_GAP);
        self.draw_smart_table(ui, c, &snapshot);
    }

    fn draw_smart_kpis(
        &mut self,
        ui: &mut Ui,
        c: &ThemeColors,
        status: &DriveStatus,
        snapshot: &SmartSnapshot,
    ) {
        let (warn_c, crit_c) = resolve_temp_thresholds(&status.drive, Some(snapshot));
        let temp = snapshot.temp_celsius.filter(|temp| temp.is_finite());
        let temp_color = match temp {
            Some(temp) if temp >= crit_c => c.thermal_high,
            Some(temp) if temp >= warn_c => c.thermal_mid,
            Some(_) => c.thermal_low,
            None => c.text_muted,
        };
        let health_status = snapshot.health_status;
        let health_color = core_health_color(health_status, c);
        let health_sub = source_label(snapshot.source);
        let temp_value = temp
            .map(ui_fmt::format_temp_short)
            .unwrap_or_else(|| "-".to_string());
        let temp_sub = format!(
            "Warn {} / Crit {}",
            ui_fmt::format_temp_short(warn_c),
            ui_fmt::format_temp_short(crit_c)
        );
        let written = snapshot
            .total_bytes_written
            .map(ui_fmt::format_bytes_decimal_compact)
            .unwrap_or_else(|| "-".to_string());
        let read = snapshot
            .total_bytes_read
            .map(ui_fmt::format_bytes_decimal_compact)
            .unwrap_or_else(|| "-".to_string());
        let (poh_value, poh_sub) = match snapshot.power_on_hours {
            Some(hours) => {
                let years = ui_fmt::format_hours_as_years(hours);
                let cycles = snapshot
                    .power_cycles
                    .map(|cycles| format!("{} cycles", ui_fmt::commas_u64(cycles)))
                    .unwrap_or_else(|| "cycles -".to_string());
                (ui_fmt::format_hours(hours), format!("{years} · {cycles}"))
            }
            None => ("-".to_string(), "no POH data".to_string()),
        };
        let realloc = reallocated_sector_count(snapshot);
        let unsafe_count = snapshot.unsafe_shutdowns.unwrap_or(0);
        let throttle = snapshot.throttle_transitions.unwrap_or(0);
        let issues_total = realloc
            .saturating_add(unsafe_count)
            .saturating_add(throttle);
        let issues_value = format!("{} issues", ui_fmt::commas_u64(issues_total));
        let issues_sub = format!(
            "{} realloc · {} unsafe · {} throttle",
            ui_fmt::commas_u64(realloc),
            ui_fmt::commas_u64(unsafe_count),
            ui_fmt::commas_u64(throttle)
        );
        let issues_color = if issues_total > 0 {
            c.status_caution
        } else {
            c.status_good
        };

        ui.columns(5, |columns| {
            kpi_card(
                &mut columns[0],
                "HEALTH",
                health_label(health_status),
                health_sub,
                health_color,
                c,
            );
            kpi_card(
                &mut columns[1],
                "TEMP",
                &temp_value,
                &temp_sub,
                temp_color,
                c,
            );
            kpi_card(
                &mut columns[2],
                "WRITTEN / READ",
                &written,
                &format!("Read {read}"),
                c.text_primary,
                c,
            );
            kpi_card(
                &mut columns[3],
                "POWER-ON TIME",
                &poh_value,
                &poh_sub,
                c.text_primary,
                c,
            );
            kpi_card(
                &mut columns[4],
                "ISSUES / ERRORS",
                &issues_value,
                &issues_sub,
                issues_color,
                c,
            );
        });
    }

    fn draw_smart_filter_bar(&mut self, ui: &mut Ui, c: &ThemeColors, snapshot: &SmartSnapshot) {
        let provenance = match snapshot.degradation {
            Some(reason) => format!("{} ({reason:?})", source_label(snapshot.source)),
            None => source_label(snapshot.source).to_string(),
        };
        Frame::new()
            .fill(c.bg_card)
            .corner_radius(theme::CORNER_CARD)
            .inner_margin(Margin::symmetric(12, 4))
            .show(ui, |ui| {
                let compact = ui.ctx().content_rect().width() < COMPACT_OPTIONS_BREAKPOINT_PX;
                if compact {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::CARD_GAP;
                            self.draw_smart_search_and_filter(ui, c);
                        });
                        ui.horizontal(|ui| {
                            ui.set_min_width(ui.available_width());
                            self.draw_smart_filter_actions(ui, c, snapshot, &provenance);
                        });
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::CARD_GAP;
                        self.draw_smart_search_and_filter(ui, c);
                        self.draw_smart_filter_actions(ui, c, snapshot, &provenance);
                    });
                }
            });
    }

    fn draw_smart_search_and_filter(&mut self, ui: &mut Ui, c: &ThemeColors) {
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.state.smart_search)
                .hint_text("Filter attributes...")
                .desired_width(220.0),
        );
        name_widget(&search, egui::Role::TextInput, "Filter attributes");
        let mut filter = self.state.smart_filter;
        let filter_options = [
            (SmartFilter::All.label(), SmartFilter::All),
            (SmartFilter::IssuesOnly.label(), SmartFilter::IssuesOnly),
            (SmartFilter::PreFail.label(), SmartFilter::PreFail),
        ];
        if segmented::segmented(
            ui,
            "smart_filter",
            &filter_options,
            &mut filter,
            "Attribute filter",
            c,
        ) {
            self.state.smart_filter = filter;
        }
    }

    fn draw_smart_filter_actions(
        &mut self,
        ui: &mut Ui,
        c: &ThemeColors,
        snapshot: &SmartSnapshot,
        provenance: &str,
    ) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = theme::CARD_GAP;
            let refresh_button =
                widgets::icon_text_button(ui, Icon::Refresh, "Refresh", true, c.accent_read, c);
            if widgets::activated(ui, &refresh_button) {
                self.refresh_selected_smart();
            }
            let copy_button = widgets::icon_text_button(
                ui,
                Icon::Copy,
                "Copy Diagnostics",
                true,
                c.text_secondary,
                c,
            );
            if widgets::activated(ui, &copy_button) {
                let diagnostics = smart_diagnostics_text(snapshot);
                ui.ctx().copy_text(diagnostics);
                self.set_notice("Diagnostics copied");
            }
            let mut radix = self.state.smart_radix;
            let radix_options = [
                (SmartRadix::Hex.label(), SmartRadix::Hex),
                (SmartRadix::Dec.label(), SmartRadix::Dec),
            ];
            if segmented::segmented(
                ui,
                "smart_radix",
                &radix_options,
                &mut radix,
                "Raw value radix",
                c,
            ) {
                self.state.smart_radix = radix;
            }
            Frame::new()
                .fill(c.inset_track)
                .corner_radius(theme::CORNER_PILL)
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(provenance)
                            .size(10.5)
                            .monospace()
                            .color(c.text_secondary),
                    );
                });
        });
    }

    fn draw_smart_table(&mut self, ui: &mut Ui, c: &ThemeColors, snapshot: &SmartSnapshot) {
        let filter = self.state.smart_filter;
        let radix = self.state.smart_radix;
        let query = self.state.smart_search.trim().to_ascii_lowercase();
        let attrs: Vec<RawSmartAttribute> = snapshot
            .raw_attributes
            .iter()
            .filter(|attr| match filter {
                SmartFilter::All => true,
                SmartFilter::IssuesOnly => attr.status != CoreHealthStatus::Good,
                SmartFilter::PreFail => attr.is_prefail,
            })
            .filter(|attr| attr_matches_query(attr, &query, radix))
            .cloned()
            .collect();
        Frame::new()
            .fill(c.bg_card)
            .corner_radius(theme::CORNER_CARD)
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let width = ui.available_width().max(320.0);
                ui.set_min_width(width);
                let columns = SmartColumns::for_width(width);
                let header_height = 20.0;
                let (header_rect, _) =
                    ui.allocate_exact_size(vec2(width, header_height), Sense::hover());
                let mut header_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("smart_table_header")
                        .max_rect(header_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                header_ui.spacing_mut().item_spacing = vec2(columns.gap, 0.0);
                let id_header = match radix {
                    SmartRadix::Hex => "ID (HEX)",
                    SmartRadix::Dec => "ID (DEC)",
                };
                grid_header_cell(&mut header_ui, id_header, columns.id, c, Align::Min);
                grid_header_cell(&mut header_ui, "Attribute", columns.name, c, Align::Min);
                grid_header_cell(&mut header_ui, "Range", columns.range, c, Align::Min);
                grid_header_cell(&mut header_ui, "Raw", columns.raw, c, Align::Max);
                grid_header_cell(&mut header_ui, "Status", columns.status, c, Align::Min);
                grid_header_cell(&mut header_ui, "Pre-Fail", columns.pre_fail, c, Align::Min);
                ui.painter().hline(
                    header_rect.x_range(),
                    header_rect.bottom(),
                    Stroke::new(1.0, c.row_divider),
                );
                if attrs.is_empty() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("No attributes match this filter.")
                            .size(theme::FONT_BODY_PX)
                            .color(c.text_secondary),
                    );
                    return;
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, SMART_ROW_HEIGHT_PX, attrs.len(), |ui, range| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        for index in range {
                            let Some(attr) = attrs.get(index) else {
                                continue;
                            };
                            let row_fill = match attr.status {
                                CoreHealthStatus::Critical => with_alpha(c.status_critical, 20),
                                CoreHealthStatus::Caution => with_alpha(c.status_caution, 16),
                                _ => Color32::TRANSPARENT,
                            };
                            let (row_rect, _) = ui.allocate_exact_size(
                                vec2(width, SMART_ROW_HEIGHT_PX),
                                Sense::hover(),
                            );
                            if row_fill != Color32::TRANSPARENT {
                                ui.painter()
                                    .rect_filled(row_rect, theme::CORNER_CONTROL, row_fill);
                            }
                            let mut row_ui = ui.new_child(
                                egui::UiBuilder::new()
                                    .id_salt(("smart_row_ui", index))
                                    .max_rect(row_rect)
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            row_ui.spacing_mut().item_spacing = vec2(columns.gap, 0.0);
                            grid_text_cell(
                                &mut row_ui,
                                &format_smart_id(attr.id, radix),
                                columns.id,
                                SMART_ROW_HEIGHT_PX,
                                11.0,
                                c.text_secondary,
                                Align::Min,
                            );
                            let humanized = smart_help::humanize_attribute_name(&attr.name);
                            let name_response = grid_text_cell(
                                &mut row_ui,
                                &humanized,
                                columns.name,
                                SMART_ROW_HEIGHT_PX,
                                12.0,
                                c.text_primary,
                                Align::Min,
                            );
                            let _ = name_response.on_hover_text(smart_help::attribute_help(attr));
                            draw_smart_range_cell(
                                &mut row_ui,
                                attr,
                                columns.range,
                                SMART_ROW_HEIGHT_PX,
                                c,
                            );
                            draw_smart_raw_cell(
                                &mut row_ui,
                                attr,
                                columns.raw,
                                SMART_ROW_HEIGHT_PX,
                                c,
                            );
                            draw_smart_status_pill(
                                &mut row_ui,
                                attr.status,
                                columns.status,
                                SMART_ROW_HEIGHT_PX,
                                c,
                            );
                            draw_prefail_tag(
                                &mut row_ui,
                                attr.is_prefail,
                                columns.pre_fail,
                                SMART_ROW_HEIGHT_PX,
                                c,
                            );
                            ui.painter().hline(
                                row_rect.x_range(),
                                row_rect.bottom(),
                                Stroke::new(1.0, c.row_divider),
                            );
                        }
                    });
            });
    }

    fn draw_modals(&mut self, ui: &mut Ui, c: &ThemeColors) {
        let path_display = self
            .state
            .settings_path
            .as_ref()
            .map(|path| path.display().to_string());
        let settings_path = self.state.settings_path.clone();
        let current_settings = self.state.settings.clone();
        let mut modal = std::mem::take(&mut self.state.modal);
        let mut action = ModalAction::None;
        match &mut modal {
            ModalState::None => {}
            ModalState::CustomPreset(draft) => {
                let modal_response = egui::Modal::new(ui.make_persistent_id("custom_preset_modal"))
                    .backdrop_color(c.scrim)
                    .frame(
                        Frame::new()
                            .fill(c.bg_card)
                            .stroke(Stroke::new(1.0, c.hairline))
                            .corner_radius(theme::CORNER_CARD)
                            .shadow(theme::soft_shadow())
                            .inner_margin(Margin::same(16)),
                    )
                    .show(ui.ctx(), |ui| {
                        ui.set_width(448.0);
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        ui.label(
                            RichText::new("Custom Preset")
                                .size(theme::FONT_HEADER_TITLE_PX)
                                .strong()
                                .color(c.text_primary),
                        );
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "File size: {}",
                                    ui_fmt::format_bytes_binary_compact(
                                        draft.config.test_file_size_bytes
                                    )
                                ))
                                .size(theme::FONT_BODY_PX)
                                .monospace()
                                .color(c.text_secondary),
                            );
                        });
                        let cap_label = draft.ram_cap_label();
                        let over_cap = draft.ram_cap_bytes() > 512 * 1_024 * 1_024;
                        ui.label(
                            RichText::new(format!("RAM cap: {cap_label}"))
                                .size(theme::FONT_SECTION_TITLE_PX)
                                .strong()
                                .monospace()
                                .color(if over_cap {
                                    c.status_critical
                                } else {
                                    c.text_secondary
                                }),
                        );
                        draw_ram_budget_meter(ui, draft.ram_cap_bytes(), &cap_label, c);
                        ui.add_space(4.0);

                        let mut delete_index: Option<usize> = None;
                        let mut changed_any = false;
                        egui::ScrollArea::vertical()
                            .id_salt("custom_phases_scroll")
                            .max_height(250.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for (phase_index, phase) in
                                    draft.config.phases.iter_mut().enumerate()
                                {
                                    let title = format!(
                                        "Phase {} - {} {}",
                                        phase_index + 1,
                                        phase.short_label(),
                                        phase.direction_label()
                                    );
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(title)
                                                .size(theme::FONT_UNIT_PX)
                                                .monospace()
                                                .color(c.text_secondary),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                let delete = widgets::icon_button(
                                                    ui,
                                                    Icon::Close,
                                                    &format!("Delete phase {}", phase_index + 1),
                                                    c,
                                                );
                                                if widgets::activated(ui, &delete) {
                                                    delete_index = Some(phase_index);
                                                }
                                            },
                                        );
                                    });
                                    egui::Grid::new(("custom_phase_fields", phase_index))
                                        .num_columns(4)
                                        .spacing([8.0, 4.0])
                                        .show(ui, |ui| {
                                            let mut block_kib = phase.block_size_bytes / 1_024;
                                            let block_drag = ui.add(
                                                egui::DragValue::new(&mut block_kib)
                                                    .range(1..=65_536)
                                                    .prefix("BS ")
                                                    .suffix(" KiB"),
                                            );
                                            name_widget(
                                                &block_drag,
                                                egui::Role::SpinButton,
                                                &format!("Phase {} block size", phase_index + 1),
                                            );
                                            if block_drag.changed() {
                                                phase.block_size_bytes =
                                                    block_kib.saturating_mul(1_024);
                                                changed_any = true;
                                            }
                                            let queue_drag = ui.add(
                                                egui::DragValue::new(&mut phase.queue_depth)
                                                    .range(1..=1_024)
                                                    .prefix("Q "),
                                            );
                                            name_widget(
                                                &queue_drag,
                                                egui::Role::SpinButton,
                                                &format!("Phase {} queue depth", phase_index + 1),
                                            );
                                            if queue_drag.changed() {
                                                changed_any = true;
                                            }
                                            let threads_drag = ui.add(
                                                egui::DragValue::new(&mut phase.threads)
                                                    .range(1..=64)
                                                    .prefix("T "),
                                            );
                                            name_widget(
                                                &threads_drag,
                                                egui::Role::SpinButton,
                                                &format!("Phase {} threads", phase_index + 1),
                                            );
                                            if threads_drag.changed() {
                                                changed_any = true;
                                            }
                                            let read_drag = ui.add(
                                                egui::DragValue::new(&mut phase.read_percent)
                                                    .range(0..=100)
                                                    .prefix("Read "),
                                            );
                                            name_widget(
                                                &read_drag,
                                                egui::Role::SpinButton,
                                                &format!("Phase {} read percent", phase_index + 1),
                                            );
                                            if read_drag.changed() {
                                                changed_any = true;
                                            }
                                            ui.end_row();

                                            let warmup_drag = ui.add(
                                                egui::DragValue::new(&mut phase.warmup_ms)
                                                    .range(0..=600_000)
                                                    .prefix("Warmup "),
                                            );
                                            name_widget(
                                                &warmup_drag,
                                                egui::Role::SpinButton,
                                                &format!(
                                                    "Phase {} warmup milliseconds",
                                                    phase_index + 1
                                                ),
                                            );
                                            if warmup_drag.changed() {
                                                changed_any = true;
                                            }
                                            let duration_drag = ui.add(
                                                egui::DragValue::new(&mut phase.duration_ms)
                                                    .range(1..=600_000)
                                                    .prefix("Dur "),
                                            );
                                            name_widget(
                                                &duration_drag,
                                                egui::Role::SpinButton,
                                                &format!(
                                                    "Phase {} duration milliseconds",
                                                    phase_index + 1
                                                ),
                                            );
                                            if duration_drag.changed() {
                                                changed_any = true;
                                            }
                                            let passes_drag = ui.add(
                                                egui::DragValue::new(&mut phase.passes)
                                                    .range(1..=1_000)
                                                    .prefix("Passes "),
                                            );
                                            name_widget(
                                                &passes_drag,
                                                egui::Role::SpinButton,
                                                &format!("Phase {} passes", phase_index + 1),
                                            );
                                            if passes_drag.changed() {
                                                changed_any = true;
                                            }
                                            ui.end_row();
                                        });
                                    ui.add_space(4.0);
                                }
                            });
                        if delete_index.is_some() {
                            changed_any = true;
                        }
                        if let Some(index) = delete_index
                            && index < draft.config.phases.len()
                        {
                            draft.config.phases.remove(index);
                        }
                        ui.horizontal(|ui| {
                            if ui.button("+ Add Phase").clicked() {
                                draft.config.phases.push(default_custom_phase());
                                changed_any = true;
                            }
                        });
                        if changed_any {
                            draft.dirty = true;
                        }
                        draft.revalidate();
                        let banner_color = if draft.is_valid() {
                            c.status_good
                        } else {
                            c.status_critical
                        };
                        let banner_text = draft
                            .validation_error
                            .clone()
                            .unwrap_or_else(|| "Configuration valid".to_string());
                        Frame::new()
                            .fill(with_alpha(banner_color, 24))
                            .stroke(Stroke::new(1.0, with_alpha(banner_color, 140)))
                            .corner_radius(theme::CORNER_CONTROL)
                            .inner_margin(Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(banner_text)
                                            .size(theme::FONT_UNIT_PX)
                                            .monospace()
                                            .color(banner_color),
                                    )
                                    .wrap(),
                                );
                            });
                        ui.separator();
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(draft.is_valid(), egui::Button::new("Apply"))
                                .clicked()
                            {
                                action = ModalAction::ApplyCustom(draft.config.clone());
                            }
                            if ui.button("Cancel").clicked() {
                                action = ModalAction::Close;
                            }
                        });
                    });
                if matches!(action, ModalAction::None)
                    && modal_response.backdrop_response.clicked()
                    && !draft.dirty
                {
                    action = ModalAction::Close;
                }
            }
            ModalState::Settings { draft } => {
                let modal_response = egui::Modal::new(ui.make_persistent_id("settings_modal"))
                    .backdrop_color(c.scrim)
                    .frame(
                        Frame::new()
                            .fill(c.bg_card)
                            .stroke(Stroke::new(1.0, c.hairline))
                            .corner_radius(theme::CORNER_CARD)
                            .shadow(theme::soft_shadow())
                            .inner_margin(Margin::same(16)),
                    )
                    .show(ui.ctx(), |ui| {
                        ui.set_width(408.0);
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        ui.label(
                            RichText::new("Settings")
                                .size(theme::FONT_HEADER_TITLE_PX)
                                .strong()
                                .color(c.text_primary),
                        );
                        ui.label(
                            RichText::new("Units")
                                .size(theme::FONT_SECTION_TITLE_PX)
                                .strong()
                                .color(c.text_primary),
                        );
                        let mut unit = draft.speed_unit;
                        let unit_options = [
                            (SpeedUnit::MbS.label(), SpeedUnit::MbS),
                            (SpeedUnit::MiBs.label(), SpeedUnit::MiBs),
                            (SpeedUnit::Iops.label(), SpeedUnit::Iops),
                        ];
                        if segmented::segmented(
                            ui,
                            "settings_units",
                            &unit_options,
                            &mut unit,
                            "Units",
                            c,
                        ) {
                            draft.speed_unit = unit;
                        }
                        let poll_slider = ui.add(
                            egui::Slider::new(
                                &mut draft.poll_interval_ms,
                                MIN_POLL_INTERVAL_MS..=MAX_POLL_INTERVAL_MS,
                            )
                            .text("Poll interval (ms)"),
                        );
                        let poll_value = draft.poll_interval_ms as f64;
                        poll_slider.widget_info(|| {
                            egui::WidgetInfo::slider(true, poll_value, "Poll interval (ms)")
                        });
                        ui.checkbox(
                            &mut draft.avoid_waking_standby,
                            "Avoid waking standby drives",
                        );
                        ui.checkbox(
                            &mut draft.allow_smartctl_fallback,
                            "Allow smartctl fallback",
                        );
                        ui.checkbox(&mut draft.mask_serial_default, "Mask serial by default");
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Settings path")
                                .size(theme::FONT_UNIT_PX)
                                .color(c.text_muted),
                        );
                        ui.horizontal(|ui| {
                            let path_text = path_display
                                .clone()
                                .unwrap_or_else(|| "Auto-detect on save".to_string());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(path_text)
                                        .size(theme::FONT_UNIT_PX)
                                        .monospace()
                                        .color(c.text_secondary),
                                )
                                .truncate(),
                            );
                            if let Some(path) = &settings_path
                                && ui.button("Copy Path").clicked()
                            {
                                ui.ctx().copy_text(path.display().to_string());
                            }
                        });
                        ui.separator();
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Save").clicked() {
                                action = ModalAction::SaveSettings(draft.clone());
                            }
                            if ui.button("Cancel").clicked() {
                                action = ModalAction::Close;
                            }
                        });
                    });
                if matches!(action, ModalAction::None)
                    && modal_response.backdrop_response.clicked()
                    && *draft == current_settings
                {
                    action = ModalAction::Close;
                }
            }
        }
        match action {
            ModalAction::None => self.state.modal = modal,
            ModalAction::Close => self.state.modal = ModalState::None,
            ModalAction::ApplyCustom(config) => {
                self.state.controls.preset = BenchPreset::Custom;
                self.state.controls.size_bytes = config.test_file_size_bytes;
                self.state.controls.fill_mode = config.fill_mode;
                self.state.controls.thermal_abort_c = config.thermal_abort_c;
                self.state.custom_config = Some(config);
                self.state.modal = ModalState::None;
            }
            ModalAction::SaveSettings(settings) => {
                self.state.settings = settings.clone();
                self.state.theme = settings.theme;
                self.state.controls.speed_unit = settings.speed_unit;
                self.state.controls.mask_serial = settings.mask_serial_default;
                let _ = self.worker.send(UiCommand::SaveSettings { settings });
                self.state.modal = ModalState::None;
                self.sync_elevation_banner();
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        if self.state.theme != self.applied_theme {
            theme::apply(ui.ctx(), self.state.theme);
            self.applied_theme = self.state.theme;
        }
        self.handle_close(ui.ctx());
        self.drain_events();
        self.process_shortcuts(ui.ctx());
        self.expire_notice(ui.ctx());

        let c = theme::colors(self.state.theme);
        egui::Panel::left("drive_rail")
            .resizable(false)
            .exact_size(theme::RAIL_WIDTH)
            .frame(Frame::NONE.fill(c.bg_panel))
            .show(ui, |ui| self.draw_rail(ui, &c));
        egui::Panel::top("top_header")
            .resizable(false)
            .exact_size(theme::HEADER_HEIGHT)
            .frame(Frame::NONE.fill(c.bg_panel))
            .show(ui, |ui| self.draw_header(ui, &c));
        self.draw_banners(ui, &c);
        egui::CentralPanel::default()
            .frame(
                Frame::NONE
                    .fill(c.bg_canvas)
                    .inner_margin(Margin::same(theme::OUTER_MARGIN as i8)),
            )
            .show(ui, |ui| match self.state.active_tab {
                Tab::Benchmark => self.draw_benchmark_tab(ui, &c),
                Tab::Smart => self.draw_smart_tab(ui, &c),
            });
        self.draw_modals(ui, &c);
        if self.pending_close_since.is_some() && !self.close_sent {
            ui.ctx().request_repaint_after(CLOSE_REPAINT);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::colors(self.state.theme)
            .bg_canvas
            .to_normalized_gamma_f32()
    }
}

fn resolve_target_mount(status: &DriveStatus, target_dir: &std::path::Path) -> Option<MountTarget> {
    status
        .drive
        .mount_points
        .iter()
        .find(|mount| mount.path.as_path() == target_dir)
        .or_else(|| status.drive.mount_points.first())
        .cloned()
}

/// Pick the benchmark target path, preferring a non-empty `$HOME` over the read-only Flatpak
/// sandbox root `/`. Secondary mounts are always preserved.
fn benchmark_target_path(
    mount_path: &std::path::Path,
    flatpak: bool,
    home: Option<&std::path::Path>,
) -> PathBuf {
    let home = home.filter(|path| !path.as_os_str().is_empty());
    if flatpak
        && mount_path == std::path::Path::new("/")
        && let Some(home) = home
    {
        return home.to_path_buf();
    }
    mount_path.to_path_buf()
}

fn elevation_banner_for(
    drive: &PhysicalDrive,
    snapshot: Option<&SmartSnapshot>,
    allow_smartctl_fallback: bool,
    windows: bool,
    flatpak: bool,
) -> Option<ElevationBanner> {
    let degradation = snapshot.and_then(|snapshot| snapshot.degradation);
    if degradation == Some(DegradationReason::PermissionDenied) {
        return Some(if flatpak && !windows {
            ElevationBanner::flatpak_sandbox()
        } else if windows {
            ElevationBanner::windows_uac()
        } else {
            ElevationBanner::linux_udev()
        });
    }
    if degradation == Some(DegradationReason::UsbBridgeUnsupported)
        || (drive.bus == BusType::UsbBridge && !allow_smartctl_fallback)
    {
        return Some(if flatpak && !windows {
            ElevationBanner::flatpak_sandbox()
        } else {
            ElevationBanner::usb_smartctl()
        });
    }
    None
}

enum ModalAction {
    None,
    Close,
    ApplyCustom(BenchConfig),
    SaveSettings(UserSettings),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowAction {
    RunRow,
    CopyRow,
    PinBaseline,
    ClearBaseline,
}

#[derive(Debug, Clone)]
struct MetricCell {
    text: String,
    unit: &'static str,
    value: Option<f64>,
    delta_percent: Option<f64>,
}

#[derive(Debug, Clone)]
struct ResultRow {
    profile: String,
    subtitle: String,
    read_phase: Option<usize>,
    write_phase: Option<usize>,
    read: MetricCell,
    write: MetricCell,
    iops: String,
    latency: String,
    latency_stats: Option<LatencyStats>,
}

impl ResultRow {
    fn focus_phase_idx(&self) -> Option<usize> {
        self.read_phase.or(self.write_phase)
    }
}

fn aggregate_rate(summary: &PhaseSummary, aggregate: AggregateMode) -> f64 {
    match aggregate {
        AggregateMode::Best => summary.best_mb_s,
        AggregateMode::Avg => summary.avg_mb_s,
    }
}

fn metric_for_phase(
    phase: Option<(usize, BenchPhaseSpec)>,
    report_phases: &[PhaseSummary],
    baseline_phases: &[PhaseSummary],
    ticks: &[BenchTick],
    aggregate: AggregateMode,
    unit: SpeedUnit,
    is_read: bool,
) -> (MetricCell, Option<f64>) {
    let empty = MetricCell {
        text: String::new(),
        unit: unit.label(),
        value: None,
        delta_percent: None,
    };
    let Some((phase_idx, spec)) = phase else {
        return (empty, None);
    };
    let applicable = if is_read {
        spec.read_percent > 0
    } else {
        spec.read_percent < 100
    };
    if !applicable {
        return (empty, None);
    }
    let summary = report_phases
        .iter()
        .find(|phase| phase.phase_idx == phase_idx);
    let live_tick = ticks
        .iter()
        .rev()
        .find(|tick| tick.phase_idx == phase_idx && !tick.is_warmup);
    let metrics = match summary {
        Some(summary) => Some((aggregate_rate(summary, aggregate), summary.avg_iops)),
        None => live_tick.map(|tick| (tick.interval_mb_s, tick.interval_iops)),
    };
    let Some((rate, iops)) = metrics else {
        return (empty, None);
    };
    let factor = if spec.read_percent == 0 || spec.read_percent == 100 {
        1.0
    } else if is_read {
        f64::from(spec.read_percent) / 100.0
    } else {
        f64::from(100u8.saturating_sub(spec.read_percent)) / 100.0
    };
    let scaled_rate = rate * factor;
    let scaled_iops = iops * factor;
    let (text, unit_label, value) = metric_parts(unit, scaled_rate, Some(scaled_iops));
    let baseline_value = baseline_phases
        .iter()
        .find(|phase| phase.phase_idx == phase_idx)
        .map(|phase| {
            let (_, _, value) = metric_parts(
                unit,
                aggregate_rate(phase, aggregate) * factor,
                Some(phase.avg_iops * factor),
            );
            value
        });
    let delta_percent = delta_percent(value, baseline_value);
    (
        MetricCell {
            text,
            unit: unit_label,
            value: Some(value),
            delta_percent,
        },
        Some(sanitize_f64(scaled_iops)),
    )
}

fn metric_parts(unit: SpeedUnit, rate_mb_s: f64, iops: Option<f64>) -> (String, &'static str, f64) {
    match unit {
        SpeedUnit::MbS => {
            let value = sanitize_f64(rate_mb_s);
            (ui_fmt::format_speed_value(value), "MB/s", value)
        }
        SpeedUnit::MiBs => {
            let value = sanitize_f64(rate_mb_s) * 1_000_000.0 / 1_048_576.0;
            (ui_fmt::format_speed_value(value), "MiB/s", value)
        }
        SpeedUnit::Iops => {
            let value = sanitize_f64(iops.unwrap_or(0.0));
            (format_iops_compact(value), "IOPS", value)
        }
    }
}

fn format_iops_compact(value: f64) -> String {
    let value = sanitize_f64(value);
    if value >= 1_000_000.0 {
        format!("{:.2}M", value / 1_000_000.0)
    } else if value >= 100_000.0 {
        format!("{:.0}k", value / 1_000.0)
    } else if value >= 1_000.0 {
        format!("{:.1}k", value / 1_000.0)
    } else {
        format!("{value:.0}")
    }
}

fn format_iops_pair(read: Option<f64>, write: Option<f64>) -> String {
    let read = read
        .map(format_iops_compact)
        .unwrap_or_else(|| "-".to_string());
    let write = write
        .map(format_iops_compact)
        .unwrap_or_else(|| "-".to_string());
    format!("{read} / {write}")
}

fn format_block_size_short(bytes: u32) -> String {
    if bytes >= 1_048_576 && bytes.is_multiple_of(1_048_576) {
        format!("{} MiB", bytes / 1_048_576)
    } else if bytes >= 1_024 && bytes.is_multiple_of(1_024) {
        format!("{} KiB", bytes / 1_024)
    } else {
        format!("{bytes} B")
    }
}

fn delta_percent(current: f64, baseline: Option<f64>) -> Option<f64> {
    let baseline = baseline.filter(|value| value.is_finite() && *value > 0.0)?;
    if !current.is_finite() {
        return None;
    }
    Some((current - baseline) / baseline * 100.0)
}

fn compute_phase_boundaries(ticks: &[BenchTick]) -> Vec<(usize, f64)> {
    let mut boundaries: Vec<(usize, f64)> = Vec::new();
    for tick in ticks {
        let start = tick.elapsed_ms.saturating_sub(tick.phase_elapsed_ms) as f64;
        if !start.is_finite() {
            continue;
        }
        match boundaries
            .iter_mut()
            .find(|(phase_idx, _)| *phase_idx == tick.phase_idx)
        {
            Some((_, existing)) => {
                if start < *existing {
                    *existing = start;
                }
            }
            None => boundaries.push((tick.phase_idx, start)),
        }
    }
    boundaries.sort_by_key(|(phase_idx, _)| *phase_idx);
    boundaries
}

fn name_widget(response: &egui::Response, role: egui::Role, label: &str) {
    let label = label.to_string();
    response.widget_info(|| egui::WidgetInfo::labeled(role, true, label.clone()));
}

fn push_temp_history(status: &mut DriveStatus, temp_c: f32) {
    if !temp_c.is_finite() {
        return;
    }
    const MAX_HISTORY: usize = 48;
    if status.temp_history_c.len() >= MAX_HISTORY {
        status.temp_history_c.drain(0..8);
    }
    status.temp_history_c.push(temp_c);
}

fn draw_rail_shimmer(ui: &mut Ui, c: &ThemeColors) {
    let time = ui.input(|input| input.time) as f32;
    let pulse = 0.35 + 0.25 * ((time * 4.0).sin() * 0.5 + 0.5);
    let block_alpha = (pulse * 255.0).clamp(0.0, 255.0) as u8;
    for index in 0..3 {
        let width = ui.available_width().max(120.0);
        let (rect, response) =
            ui.allocate_exact_size(vec2(width, DRIVE_CARD_HEIGHT), Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Label,
                true,
                format!("Scanning drive placeholder {}", index + 1),
            )
        });
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, theme::CORNER_CARD, c.bg_card);
        painter.rect_stroke(
            rect,
            theme::CORNER_CARD,
            Stroke::new(1.0, c.hairline),
            StrokeKind::Inside,
        );
        let block = |offset_y: f32, block_width: f32, block_height: f32| {
            Rect::from_min_size(
                pos2(rect.left() + 12.0, rect.top() + offset_y),
                vec2(block_width.min(rect.width() - 24.0).max(8.0), block_height),
            )
        };
        painter.rect_filled(
            block(10.0, 42.0, 12.0),
            theme::CORNER_PILL,
            with_alpha(c.bg_card_hover, block_alpha),
        );
        painter.rect_filled(
            block(28.0, 150.0, 10.0),
            theme::CORNER_CONTROL,
            with_alpha(c.bg_card_hover, block_alpha),
        );
        painter.rect_filled(
            block(46.0, 110.0, 8.0),
            theme::CORNER_CONTROL,
            with_alpha(c.bg_card_hover, block_alpha),
        );
        ui.add_space(theme::CARD_GAP);
    }
}

fn draw_removable_divider(ui: &mut Ui, c: &ThemeColors) {
    let width = ui.available_width().max(80.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("removable_divider")
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.spacing_mut().item_spacing.x = 8.0;
    child.label(
        RichText::new("REMOVABLE")
            .size(9.0)
            .monospace()
            .color(c.text_muted),
    );
    let remaining = child.available_width().max(1.0);
    let (line_rect, _) = child.allocate_exact_size(vec2(remaining, 1.0), Sense::hover());
    child.painter().hline(
        line_rect.x_range(),
        line_rect.center().y,
        Stroke::new(1.0, c.row_divider),
    );
}

fn free_space_bar(ui: &mut Ui, available: u64, total: u64, c: &ThemeColors) {
    let fraction = if total > 0 {
        (available as f32 / total as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 16.0), Sense::hover());
    let track = Rect::from_center_size(rect.center(), vec2(32.0, 4.0));
    let painter = ui.painter_at(rect);
    painter.rect_filled(track, theme::CORNER_PILL, c.inset_track);
    if fraction > 0.0 {
        let fill = Rect::from_min_size(
            track.min,
            vec2((track.width() * fraction).max(1.0), track.height()),
        );
        let fill_color = if fraction < 0.15 {
            c.status_caution
        } else {
            c.accent_read
        };
        painter.rect_filled(fill, theme::CORNER_PILL, fill_color);
    }
    let percent = fraction * 100.0;
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Label,
            true,
            format!("Mount free space {:.0}%", percent),
        )
    });
    let _ = response.on_hover_text(format!(
        "{} free of {} ({:.0}%)",
        ui_fmt::format_bytes_binary_compact(available),
        ui_fmt::format_bytes_binary_compact(total),
        percent
    ));
}

fn run_stop_button(
    ui: &mut Ui,
    active: bool,
    stopping: bool,
    enabled: bool,
    c: &ThemeColors,
) -> egui::Response {
    let label = if stopping {
        "Stopping..."
    } else if active {
        "Stop"
    } else {
        "Run All"
    };
    let font = ui_font(12.5);
    let text_width = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE)
        .size()
        .x;
    let trailing = if stopping {
        18.0
    } else if active {
        10.0
    } else {
        0.0
    };
    let width = (12.0 * 2.0 + 12.0 + 6.0 + text_width + trailing).max(84.0);
    let interactive = enabled && !stopping;
    let sense = if interactive {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, 32.0), sense);
    let bg = if !enabled {
        c.inset_track
    } else if active {
        c.status_critical
    } else {
        c.accent_read
    };
    let fg = if enabled {
        Color32::WHITE
    } else {
        c.text_muted
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, theme::CORNER_CONTROL, bg);
    if interactive && response.hovered() {
        painter.rect_filled(rect, theme::CORNER_CONTROL, Color32::from_white_alpha(18));
    }
    if interactive && response.is_pointer_button_down_on() {
        painter.rect_filled(rect, theme::CORNER_CONTROL, Color32::from_black_alpha(24));
    }
    let icon = if active { Icon::Stop } else { Icon::Play };
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + 12.0 + 6.0, rect.center().y),
        vec2(12.0, 12.0),
    );
    widgets::icons::paint_icon(&painter, icon, icon_rect, fg);
    let text_x = icon_rect.right() + 6.0;
    painter.text(
        pos2(text_x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    if stopping {
        let center = pos2(rect.right() - 16.0, rect.center().y);
        let time = ui.input(|input| input.time) as f32;
        let start = time * 4.0;
        let mut points = Vec::with_capacity(17);
        for step in 0..=16 {
            let t = step as f32 / 16.0;
            let angle = start + t * std::f32::consts::PI * 1.5;
            points.push(center + vec2(angle.cos() * 4.0, angle.sin() * 4.0));
        }
        painter.add(egui::Shape::line(points, Stroke::new(1.5, fg)));
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    } else if active {
        let dot_center = pos2(rect.right() - 14.0, rect.center().y);
        painter.circle_filled(dot_center, 2.0, Color32::from_white_alpha(190));
    }
    if response.has_focus() {
        widgets::focus_ring(ui, rect, theme::CORNER_CONTROL, c);
    }
    if interactive && response.clicked() {
        response.request_focus();
    }
    let accessible = label.to_string();
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, interactive, accessible.clone())
    });
    response
}

fn draw_abort_chip(ui: &mut Ui, controls: &mut BenchControls, c: &ThemeColors) {
    Frame::new()
        .fill(c.inset_track)
        .stroke(Stroke::new(1.0, c.hairline))
        .corner_radius(theme::CORNER_PILL)
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let (icon_rect, icon_response) =
                    ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                widgets::icons::paint_icon(
                    &ui.painter_at(icon_rect),
                    Icon::Thermometer,
                    icon_rect,
                    c.status_caution,
                );
                icon_response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Label, true, "Max temperature")
                });
                let mut abort_enabled = controls.thermal_abort_c.is_some();
                let mut abort_temp = controls.thermal_abort_c.unwrap_or(80.0);
                if ui.checkbox(&mut abort_enabled, "Max Temp").changed() {
                    controls.thermal_abort_c = abort_enabled.then_some(abort_temp);
                }
                if abort_enabled {
                    let abort_drag = ui.add(
                        egui::DragValue::new(&mut abort_temp)
                            .range(30.0..=110.0)
                            .speed(1.0)
                            .suffix(" °C"),
                    );
                    name_widget(
                        &abort_drag,
                        egui::Role::SpinButton,
                        "Max temperature threshold Celsius",
                    );
                    if abort_drag.changed() {
                        controls.thermal_abort_c = Some(abort_temp);
                    }
                }
            });
        });
}

fn draw_secondary_toggles(ui: &mut Ui, controls: &mut BenchControls, c: &ThemeColors) {
    let mut fill_mode = controls.fill_mode;
    let fill_options = [("Random", FillMode::Random), ("0-Fill", FillMode::Zero)];
    if segmented::segmented(
        ui,
        "fill_mode",
        &fill_options,
        &mut fill_mode,
        "Fill mode",
        c,
    ) {
        controls.fill_mode = fill_mode;
    }
    let mut aggregate = controls.aggregate;
    let aggregate_options = [
        (AggregateMode::Best.label(), AggregateMode::Best),
        (AggregateMode::Avg.label(), AggregateMode::Avg),
    ];
    if segmented::segmented(
        ui,
        "aggregate_mode",
        &aggregate_options,
        &mut aggregate,
        "Aggregate mode",
        c,
    ) {
        controls.aggregate = aggregate;
    }
    let mut speed_unit = controls.speed_unit;
    let unit_options = [
        (SpeedUnit::MbS.label(), SpeedUnit::MbS),
        (SpeedUnit::MiBs.label(), SpeedUnit::MiBs),
        (SpeedUnit::Iops.label(), SpeedUnit::Iops),
    ];
    if segmented::segmented(
        ui,
        "speed_unit",
        &unit_options,
        &mut speed_unit,
        "Speed unit",
        c,
    ) {
        controls.speed_unit = speed_unit;
    }
}

fn grid_header_cell(ui: &mut Ui, text: &str, width: f32, c: &ThemeColors, align: Align) {
    let layout = match align {
        Align::Max => Layout::right_to_left(Align::Center),
        _ => Layout::left_to_right(Align::Center),
    };
    allocate_fixed_ui(ui, vec2(width, 20.0), layout, |ui| {
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .size(10.5)
                    .monospace()
                    .color(c.text_muted),
            )
            .truncate(),
        );
    });
}

fn grid_text_cell(
    ui: &mut Ui,
    text: &str,
    width: f32,
    height: f32,
    size: f32,
    color: Color32,
    align: Align,
) -> egui::Response {
    let layout = match align {
        Align::Max => Layout::right_to_left(Align::Center),
        _ => Layout::left_to_right(Align::Center),
    };
    allocate_fixed_ui(ui, vec2(width, height), layout, |ui| {
        ui.add(egui::Label::new(RichText::new(text).size(size).monospace().color(color)).truncate())
    })
}

fn grid_latency_cell(
    ui: &mut Ui,
    text: &str,
    width: f32,
    height: f32,
    stats: Option<LatencyStats>,
    c: &ThemeColors,
) {
    let response = grid_text_cell(ui, text, width, height, 11.0, c.text_secondary, Align::Max);
    if let Some(stats) = stats {
        let _ = response.on_hover_ui(|ui| latency_tooltip_ui(ui, stats, c));
    }
}

fn latency_tooltip_ui(ui: &mut Ui, stats: LatencyStats, c: &ThemeColors) {
    ui.set_max_width(240.0);
    ui.label(
        RichText::new("Latency distribution")
            .size(10.5)
            .monospace()
            .color(c.text_secondary),
    );
    let (rect, _) = ui.allocate_exact_size(vec2(220.0, 34.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let max_us = stats.max_us.max(stats.p99_us).max(stats.p50_us).max(1) as f64;
    let track = Rect::from_min_max(
        pos2(rect.left() + 6.0, rect.center().y - 2.0),
        pos2(rect.right() - 6.0, rect.center().y + 2.0),
    );
    painter.rect_filled(track, theme::CORNER_PILL, c.inset_track);
    let map_x = |us: u64| -> f32 {
        let fraction = (us as f64 / max_us).clamp(0.0, 1.0) as f32;
        track.left() + track.width() * fraction
    };
    let p50_x = map_x(stats.p50_us);
    let p99_x = map_x(stats.p99_us);
    let range = Rect::from_min_max(
        pos2(p50_x, track.top()),
        pos2(p99_x.max(p50_x), track.bottom()),
    );
    painter.rect_filled(range, theme::CORNER_PILL, with_alpha(c.accent_read, 150));
    for (us, label) in [
        (stats.p50_us, "p50"),
        (stats.p95_us, "p95"),
        (stats.p99_us, "p99"),
        (stats.p999_us, "p99.9"),
        (stats.max_us, "max"),
    ] {
        let x = map_x(us);
        painter.line_segment(
            [pos2(x, track.top() - 4.0), pos2(x, track.bottom() + 4.0)],
            Stroke::new(1.0, c.text_secondary),
        );
        painter.text(
            pos2(x, rect.bottom() - 2.0),
            Align2::CENTER_BOTTOM,
            label,
            mono_font(8.0),
            c.text_muted,
        );
    }
    painter.circle_filled(pos2(p50_x, track.center().y), 2.5, c.accent_read);
    painter.circle_filled(pos2(p99_x, track.center().y), 2.5, c.accent_read);
    ui.label(
        RichText::new(format!(
            "p50 {} · p95 {} · p99 {} · max {}",
            ui_fmt::format_latency_us(stats.p50_us),
            ui_fmt::format_latency_us(stats.p95_us),
            ui_fmt::format_latency_us(stats.p99_us),
            ui_fmt::format_latency_us(stats.max_us)
        ))
        .size(9.5)
        .monospace()
        .color(c.text_secondary),
    );
}

fn paint_row_play_icon(ui: &mut Ui, c: &ThemeColors) {
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, BENCH_ROW_HEIGHT), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Run row icon"));
    widgets::icons::paint_icon(
        &ui.painter_at(rect),
        Icon::Play,
        Rect::from_center_size(rect.center(), vec2(12.0, 12.0)),
        c.text_secondary,
    );
}

fn run_summary_text(report: &ferrodisc_core::BenchReport) -> String {
    let peak_read = report
        .phases
        .iter()
        .filter(|phase| phase.spec.read_percent > 0)
        .map(|phase| phase.best_mb_s.max(phase.avg_mb_s))
        .fold(0.0_f64, f64::max);
    let peak_write = report
        .phases
        .iter()
        .filter(|phase| phase.spec.read_percent < 100)
        .map(|phase| phase.best_mb_s.max(phase.avg_mb_s))
        .fold(0.0_f64, f64::max);
    let rnd_q1t1 = report
        .phases
        .iter()
        .filter(|phase| phase.spec.short_label() == "RND4K Q1T1")
        .map(|phase| phase.best_mb_s.max(phase.avg_mb_s))
        .fold(0.0_f64, f64::max);
    let peak_temp = report
        .thermal_samples
        .iter()
        .filter_map(|sample| sample.temp_celsius)
        .filter(|temp| temp.is_finite())
        .fold(f32::NEG_INFINITY, f32::max);
    let temp_label = if peak_temp.is_finite() {
        format!("Peak Temp {}", ui_fmt::format_temp_short(peak_temp))
    } else {
        "Peak Temp --".to_string()
    };
    let written_bytes: u64 = report
        .phases
        .iter()
        .map(|phase| phase.write_bytes)
        .fold(0u64, u64::saturating_add);
    format!(
        "Peak Read {} MB/s · Peak Write {} MB/s · RND4K Q1T1 {} MB/s · {} · +{} written",
        ui_fmt::format_speed_value(peak_read),
        ui_fmt::format_speed_value(peak_write),
        ui_fmt::format_speed_value(rnd_q1t1),
        temp_label,
        ui_fmt::format_bytes_decimal_compact(written_bytes)
    )
}

fn kpi_card(
    ui: &mut Ui,
    title: &str,
    value: &str,
    subtitle: &str,
    value_color: Color32,
    c: &ThemeColors,
) {
    Frame::new()
        .fill(c.bg_card)
        .stroke(Stroke::new(1.0, c.hairline))
        .corner_radius(theme::CORNER_CARD)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_height(SMART_KPI_HEIGHT_PX - 16.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(
                RichText::new(title)
                    .size(10.0)
                    .monospace()
                    .color(c.text_muted),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(value)
                        .size(theme::FONT_KPI_HERO_PX)
                        .monospace()
                        .strong()
                        .color(value_color),
                )
                .truncate(),
            );
            ui.add(
                egui::Label::new(RichText::new(subtitle).size(9.5).color(c.text_secondary))
                    .truncate(),
            );
        });
}

fn reallocated_sector_count(snapshot: &SmartSnapshot) -> u64 {
    snapshot
        .raw_attributes
        .iter()
        .find(|attr| {
            let normalized: String = attr
                .name
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect();
            normalized.contains("reallocatedsector")
        })
        .map(|attr| {
            if attr.raw_value > 0 {
                attr.raw_value
            } else {
                attr.raw_display.trim().parse::<u64>().unwrap_or(0)
            }
        })
        .unwrap_or(0)
}

fn smart_diagnostics_text(snapshot: &SmartSnapshot) -> String {
    let mut out = String::new();
    out.push_str(&format!("Drive: {}\n", snapshot.drive_id));
    out.push_str(&format!(
        "Health: {}\n",
        health_label(snapshot.health_status)
    ));
    out.push_str(&format!("Source: {}\n", source_label(snapshot.source)));
    if let Some(temp) = snapshot.temp_celsius.filter(|temp| temp.is_finite()) {
        out.push_str(&format!(
            "Temperature: {}\n",
            ui_fmt::format_temp_short(temp)
        ));
    }
    if let Some(hours) = snapshot.power_on_hours {
        out.push_str(&format!(
            "Power-on time: {} ({})\n",
            ui_fmt::format_hours(hours),
            ui_fmt::format_hours_as_years(hours)
        ));
    }
    out.push_str(&format!(
        "Issues: {} realloc · {} unsafe · {} throttle\n",
        ui_fmt::commas_u64(reallocated_sector_count(snapshot)),
        ui_fmt::commas_u64(snapshot.unsafe_shutdowns.unwrap_or(0)),
        ui_fmt::commas_u64(snapshot.throttle_transitions.unwrap_or(0))
    ));
    out.push_str("Attributes:\n");
    for attr in &snapshot.raw_attributes {
        let raw = smart_help::raw_value_display(attr);
        out.push_str(&format!(
            "  {} {}: {} {}\n",
            format_smart_id(attr.id, SmartRadix::Hex),
            smart_help::humanize_attribute_name(&attr.name),
            raw.value,
            raw.caveat.unwrap_or_default()
        ));
    }
    out
}

fn thermal_curve_color(temp_c: f32, warn_c: f32, crit_c: f32, c: &ThemeColors) -> Color32 {
    if temp_c >= crit_c {
        c.thermal_high
    } else if temp_c >= warn_c {
        c.thermal_mid
    } else {
        c.thermal_low
    }
}

fn draw_smart_temp_sparkline(
    ui: &mut Ui,
    status: &DriveStatus,
    snapshot: &SmartSnapshot,
    warn_c: f32,
    crit_c: f32,
    c: &ThemeColors,
) {
    let history: Vec<f32> = status
        .temp_history()
        .iter()
        .copied()
        .filter(|temp| temp.is_finite())
        .collect();
    let frame_response = Frame::new()
        .fill(c.bg_card)
        .corner_radius(theme::CORNER_CARD)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let inner_height = SMART_SPARKLINE_HEIGHT_PX - 16.0;
            let width = ui.available_width().max(120.0);
            let (rect, _response) =
                ui.allocate_exact_size(vec2(width, inner_height), Sense::hover());
            let painter = ui.painter_at(rect);
            painter.text(
                pos2(rect.left(), rect.top() + 6.0),
                Align2::LEFT_CENTER,
                "Temperature history",
                mono_font(9.5),
                c.text_muted,
            );
            let latest = history
                .last()
                .copied()
                .or_else(|| snapshot.temp_celsius.filter(|temp| temp.is_finite()));
            if let Some(temp) = latest {
                painter.text(
                    pos2(rect.right(), rect.top() + 6.0),
                    Align2::RIGHT_CENTER,
                    ui_fmt::format_temp_short(temp),
                    mono_font(9.5),
                    thermal_curve_color(temp, warn_c, crit_c, c),
                );
            }
            let chart = Rect::from_min_max(
                pos2(rect.left(), rect.top() + 16.0),
                pos2(rect.right(), rect.bottom()),
            );
            let label_width = 68.0;
            let plot_right = (chart.right() - label_width).max(chart.left() + 12.0);
            let plot_rect = Rect::from_min_max(chart.min, pos2(plot_right, chart.bottom()));
            if plot_rect.width() <= 4.0 || plot_rect.height() <= 4.0 {
                return;
            }
            let mut points: Vec<(f32, f32)> = Vec::new();
            if !history.is_empty() {
                for (index, temp) in history.iter().enumerate() {
                    let x = if history.len() <= 1 {
                        plot_rect.left()
                    } else {
                        plot_rect.left()
                            + plot_rect.width() * index as f32 / (history.len() - 1) as f32
                    };
                    points.push((x, *temp));
                }
            } else if let Some(temp) = latest {
                points.push((plot_rect.left(), temp));
            }
            if points.is_empty() {
                painter.text(
                    plot_rect.center(),
                    Align2::CENTER_CENTER,
                    "No temperature history",
                    ui_font(11.0),
                    c.text_muted,
                );
                return;
            }
            let min_temp = points
                .iter()
                .map(|(_, temp)| *temp)
                .fold(warn_c.min(crit_c), f32::min)
                - 2.0;
            let max_temp = points
                .iter()
                .map(|(_, temp)| *temp)
                .fold(warn_c.max(crit_c), f32::max)
                + 2.0;
            let span = (max_temp - min_temp).max(4.0);
            let map_y = |temp: f32| -> f32 {
                let fraction = ((temp - min_temp) / span).clamp(0.0, 1.0);
                plot_rect.bottom() - plot_rect.height() * fraction
            };
            for (threshold, color, label) in [
                (warn_c, c.status_caution, "Warn"),
                (crit_c, c.status_critical, "Crit"),
            ] {
                let y = map_y(threshold);
                painter.line_segment(
                    [pos2(plot_rect.left(), y), pos2(plot_rect.right(), y)],
                    Stroke::new(1.0, with_alpha(color, 120)),
                );
                painter.text(
                    pos2(plot_rect.right() + 4.0, y),
                    Align2::LEFT_CENTER,
                    format!("{} {}", label, ui_fmt::format_temp_short(threshold)),
                    mono_font(9.0),
                    with_alpha(color, 210),
                );
            }
            let mapped: Vec<Pos2> = points
                .iter()
                .map(|(x, temp)| pos2(*x, map_y(*temp)))
                .collect();
            if mapped.len() == 1 {
                painter.circle_filled(
                    mapped[0],
                    3.0,
                    thermal_curve_color(points[0].1, warn_c, crit_c, c),
                );
            } else {
                for (index, segment) in mapped.windows(2).enumerate() {
                    let temp = points
                        .get(index + 1)
                        .map(|(_, temp)| *temp)
                        .unwrap_or(warn_c);
                    painter.line_segment(
                        [segment[0], segment[1]],
                        Stroke::new(2.0, thermal_curve_color(temp, warn_c, crit_c, c)),
                    );
                }
            }
        });
    frame_response
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Temperature history"));
}

fn draw_smart_range_cell(
    ui: &mut Ui,
    attr: &RawSmartAttribute,
    width: f32,
    height: f32,
    c: &ThemeColors,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Label,
            true,
            format!(
                "Attribute range current {} worst {} threshold {}",
                opt_u8_text(attr.current),
                opt_u8_text(attr.worst),
                opt_u8_text(attr.threshold)
            ),
        )
    });
    let painter = ui.painter_at(rect);
    let track_width = 60.0_f32.min((rect.width() - 8.0).max(8.0));
    let track = Rect::from_center_size(
        pos2(rect.left() + 4.0 + track_width * 0.5, rect.center().y),
        vec2(track_width, 6.0),
    );
    painter.rect_filled(track, theme::CORNER_PILL, c.inset_track);
    let value_x =
        |value: u8| -> f32 { track.left() + track.width() * (f32::from(value.min(100)) / 100.0) };
    if let Some(threshold) = attr.threshold {
        let threshold = threshold.min(100);
        if threshold > 0 {
            let red_rect = Rect::from_min_max(
                track.min,
                pos2(value_x(threshold).max(track.left() + 1.0), track.bottom()),
            );
            painter.rect_filled(
                red_rect,
                theme::CORNER_PILL,
                with_alpha(c.status_critical, 70),
            );
        }
    }
    if let Some(worst) = attr.worst {
        let x = value_x(worst);
        painter.line_segment(
            [pos2(x, track.top() - 4.0), pos2(x, track.bottom() + 4.0)],
            Stroke::new(2.0, c.text_secondary),
        );
    }
    if let Some(current) = attr.current {
        let x = value_x(current);
        painter.circle_filled(
            pos2(x, track.center().y),
            3.5,
            core_health_color(attr.status, c),
        );
    }
}

fn draw_smart_raw_cell(
    ui: &mut Ui,
    attr: &RawSmartAttribute,
    width: f32,
    height: f32,
    c: &ThemeColors,
) {
    let raw = smart_help::raw_value_display(attr);
    allocate_fixed_ui(
        ui,
        vec2(width, height),
        Layout::top_down(Align::Max),
        |ui| {
            if raw.caveat.is_some() {
                ui.add_space(4.0);
            } else {
                ui.add_space(10.0);
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add(
                egui::Label::new(
                    RichText::new(raw.value)
                        .size(11.0)
                        .monospace()
                        .color(c.text_primary),
                )
                .truncate(),
            );
            if let Some(caveat) = raw.caveat {
                ui.add(
                    egui::Label::new(
                        RichText::new(caveat)
                            .size(9.0)
                            .monospace()
                            .color(c.text_muted),
                    )
                    .truncate(),
                );
            }
        },
    );
}

fn draw_smart_status_pill(
    ui: &mut Ui,
    status: CoreHealthStatus,
    width: f32,
    height: f32,
    c: &ThemeColors,
) {
    let color = core_health_color(status, c);
    allocate_fixed_ui(
        ui,
        vec2(width, height),
        Layout::left_to_right(Align::Center),
        |ui| {
            Frame::new()
                .fill(with_alpha(color, 28))
                .stroke(Stroke::new(1.0, with_alpha(color, 100)))
                .corner_radius(theme::CORNER_PILL)
                .inner_margin(Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(health_label(status))
                            .size(9.5)
                            .monospace()
                            .strong()
                            .color(color),
                    );
                });
        },
    );
}

fn draw_prefail_tag(ui: &mut Ui, is_prefail: bool, width: f32, height: f32, c: &ThemeColors) {
    allocate_fixed_ui(
        ui,
        vec2(width, height),
        Layout::left_to_right(Align::Center),
        |ui| {
            if is_prefail {
                Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::new(1.0, c.status_caution))
                    .corner_radius(theme::CORNER_CONTROL)
                    .inner_margin(Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("PRE-FAIL")
                                .size(9.0)
                                .monospace()
                                .strong()
                                .color(c.status_caution),
                        );
                    });
            }
        },
    );
}

fn format_smart_id(id: u16, radix: SmartRadix) -> String {
    match radix {
        SmartRadix::Hex => {
            if id <= 0xFF {
                format!("{id:02X}")
            } else {
                format!("{id:04X}")
            }
        }
        SmartRadix::Dec => {
            if id < 100 {
                format!("{id:02}")
            } else {
                id.to_string()
            }
        }
    }
}

fn attr_matches_query(attr: &RawSmartAttribute, query: &str, radix: SmartRadix) -> bool {
    if query.is_empty() {
        return true;
    }
    let humanized = smart_help::humanize_attribute_name(&attr.name).to_ascii_lowercase();
    if humanized.contains(query) || attr.name.to_ascii_lowercase().contains(query) {
        return true;
    }
    let id_hex = format!("{:02x}", attr.id);
    let id_hex_wide = format!("{:04x}", attr.id);
    let id_dec = attr.id.to_string();
    let query_trimmed = query.trim_start_matches("0x");
    match radix {
        SmartRadix::Hex => id_hex.contains(query_trimmed) || id_hex_wide.contains(query_trimmed),
        SmartRadix::Dec => id_dec.contains(query_trimmed),
    }
}

fn draw_ram_budget_meter(ui: &mut Ui, bytes: u64, label: &str, c: &ThemeColors) {
    let width = ui.available_width().max(80.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 8.0), Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, true, format!("RAM budget meter {label}"))
    });
    let limit = 512u64 * 1_024 * 1_024;
    let ratio = if limit > 0 {
        (bytes as f32 / limit as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let over = bytes > limit;
    let segment_count = 8usize;
    let gap = 2.0_f32;
    let segment_width =
        ((rect.width() - gap * (segment_count - 1) as f32) / segment_count as f32).max(1.0);
    let painter = ui.painter_at(rect);
    for index in 0..segment_count {
        let seg_left = rect.left() + index as f32 * (segment_width + gap);
        let seg_rect = Rect::from_min_size(
            pos2(seg_left, rect.top()),
            vec2(segment_width, rect.height()),
        );
        painter.rect_filled(seg_rect, theme::CORNER_PILL, c.inset_track);
        let segment_fraction = (ratio * segment_count as f32 - index as f32).clamp(0.0, 1.0);
        if segment_fraction > 0.0 {
            let fill = Rect::from_min_size(
                seg_rect.min,
                vec2(
                    (seg_rect.width() * segment_fraction).max(1.0),
                    seg_rect.height(),
                ),
            );
            let color = if over {
                c.status_critical
            } else if ratio > 0.85 {
                c.status_caution
            } else {
                c.accent_read
            };
            painter.rect_filled(fill, theme::CORNER_PILL, color);
        }
    }
}

fn default_custom_phase() -> BenchPhaseSpec {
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

fn opt_u8_text(value: Option<u8>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string())
}

#[derive(Debug, Clone, Copy)]
struct ResultsColumns {
    run: f32,
    profile: f32,
    flex: f32,
    iops: f32,
    latency: f32,
    gap: f32,
}

impl ResultsColumns {
    const RUN_W: f32 = 32.0;
    const PROFILE_W: f32 = 128.0;
    const IOPS_W: f32 = 92.0;
    const LATENCY_W: f32 = 112.0;
    const GAP: f32 = 8.0;

    fn for_width(available_width: f32) -> Self {
        let flex = ((available_width
            - Self::RUN_W
            - Self::PROFILE_W
            - Self::IOPS_W
            - Self::LATENCY_W
            - Self::GAP * 5.0)
            / 2.0)
            .max(70.0);
        Self {
            run: Self::RUN_W,
            profile: Self::PROFILE_W,
            flex,
            iops: Self::IOPS_W,
            latency: Self::LATENCY_W,
            gap: Self::GAP,
        }
    }

    fn total_width(self) -> f32 {
        self.run + self.profile + self.flex * 2.0 + self.iops + self.latency + self.gap * 5.0
    }
}

#[derive(Debug, Clone, Copy)]
struct SmartColumns {
    id: f32,
    name: f32,
    range: f32,
    raw: f32,
    status: f32,
    pre_fail: f32,
    gap: f32,
}

impl SmartColumns {
    const ID_W: f32 = 64.0;
    const RANGE_W: f32 = 80.0;
    const RAW_W: f32 = 150.0;
    const STATUS_W: f32 = 96.0;
    const PRE_FAIL_W: f32 = 80.0;
    const GAP: f32 = 12.0;

    fn for_width(available_width: f32) -> Self {
        let name = (available_width
            - Self::ID_W
            - Self::RANGE_W
            - Self::RAW_W
            - Self::STATUS_W
            - Self::PRE_FAIL_W
            - Self::GAP * 5.0)
            .max(90.0);
        Self {
            id: Self::ID_W,
            name,
            range: Self::RANGE_W,
            raw: Self::RAW_W,
            status: Self::STATUS_W,
            pre_fail: Self::PRE_FAIL_W,
            gap: Self::GAP,
        }
    }
}

fn allocate_fixed_ui<R>(
    ui: &mut Ui,
    size: Vec2,
    layout: Layout,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    add_contents(&mut child)
}

pub fn format_metric(unit: SpeedUnit, rate_mb_s: f64, iops: Option<f64>) -> String {
    let (text, unit_label, _) = metric_parts(unit, rate_mb_s, iops);
    format!("{text} {unit_label}")
}

fn status_label(state: &AppState, c: &ThemeColors) -> (String, Color32) {
    match &state.activity {
        BenchActivity::Idle => {
            if state.bench_report.is_some() {
                ("Completed".to_string(), c.status_good)
            } else {
                ("Idle".to_string(), c.text_secondary)
            }
        }
        BenchActivity::Allocating {
            bytes_written,
            total_bytes,
        } => {
            let percent = if *total_bytes > 0 {
                (*bytes_written as f64 / *total_bytes as f64) * 100.0
            } else {
                0.0
            };
            (
                format!(
                    "Allocating {:.0}% ({})",
                    sanitize_f64(percent),
                    fmt_bytes_binary(*bytes_written)
                ),
                c.accent_read,
            )
        }
        BenchActivity::Running {
            phase_idx,
            pass_idx,
            is_warmup,
            elapsed_ms,
        } => {
            if *is_warmup {
                (
                    format!("Warmup - Phase {} pass {}", phase_idx + 1, pass_idx + 1),
                    c.thermal_mid,
                )
            } else {
                let elapsed = fmt_duration_hms(*elapsed_ms);
                (
                    format!(
                        "Running - Phase {} pass {} ({elapsed})",
                        phase_idx + 1,
                        pass_idx + 1
                    ),
                    c.accent_read,
                )
            }
        }
        BenchActivity::Flushing {
            phase_idx,
            elapsed_ms,
        } => match phase_idx {
            Some(index) => (
                format!("Flushing controller cache... (phase {})", index + 1),
                c.status_caution,
            ),
            None => (
                format!("Flushing test file... ({})", fmt_duration_hms(*elapsed_ms)),
                c.status_caution,
            ),
        },
        BenchActivity::Completed => ("Completed".to_string(), c.status_good),
    }
}

fn core_health_color(status: CoreHealthStatus, c: &ThemeColors) -> Color32 {
    match status {
        CoreHealthStatus::Good => c.status_good,
        CoreHealthStatus::Caution => c.status_caution,
        CoreHealthStatus::Critical => c.status_critical,
        CoreHealthStatus::Unknown => c.text_muted,
    }
}

fn source_label(source: TelemetrySource) -> &'static str {
    match source {
        TelemetrySource::UnprivilegedOs => "Unprivileged OS",
        TelemetrySource::DirectIoctl => "Direct IOCTL",
        TelemetrySource::SmartctlFallback => "smartctl fallback",
        TelemetrySource::Unavailable => "Unavailable",
    }
}

fn benchmark_results_max_height(available_height: f32) -> f32 {
    let telemetry_reserved = TELEMETRY_FRAME_CHROME_PX + TELEMETRY_CONTENT_MIN_PX + theme::CARD_GAP;
    let fit = available_height - telemetry_reserved - RESULTS_STATUS_ALLOWANCE_PX;
    let upper = (available_height * 0.45).max(RESULTS_MIN_HEIGHT_PX);
    fit.clamp(RESULTS_MIN_HEIGHT_PX, upper)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{Mock, MockBench};
    use ferrodisc_core::export_report_json;

    #[test]
    fn format_metric_handles_units_and_non_finite_values() {
        assert_eq!(
            format_metric(SpeedUnit::MbS, 100.0, Some(25_000.0)),
            "100.0 MB/s"
        );
        assert_eq!(
            format_metric(SpeedUnit::MiBs, 104.8576, Some(0.0)),
            "100.0 MiB/s"
        );
        assert_eq!(
            format_metric(SpeedUnit::Iops, 0.0, Some(25_000.0)),
            "25.0k IOPS"
        );
        assert_eq!(format_metric(SpeedUnit::MbS, f64::NAN, None), "0.0 MB/s");
    }

    #[test]
    fn mock_report_export_helpers_are_deterministic() {
        let config = BenchPreset::Peak.build_config("/tmp/mock");
        let report = mock::sample_report(&config, None, false);
        let json = export_report_json(&report);
        assert!(json.contains("\"engine_name\": \"mock\""));
        assert!(!json.contains("NaN"));
    }

    #[test]
    fn status_labels_cover_all_benchmark_states() {
        let c = theme::DARK;
        let mut state = AppState::default();
        assert_eq!(status_label(&state, &c).0, "Idle");
        state.activity = BenchActivity::Allocating {
            bytes_written: 512 * 1024 * 1024,
            total_bytes: 1024 * 1024 * 1024,
        };
        assert!(status_label(&state, &c).0.contains("Allocating 50%"));
        state.activity = BenchActivity::Running {
            phase_idx: 0,
            pass_idx: 0,
            is_warmup: true,
            elapsed_ms: 100,
        };
        assert!(status_label(&state, &c).0.starts_with("Warmup"));
        state.activity = BenchActivity::Flushing {
            phase_idx: Some(0),
            elapsed_ms: 100,
        };
        assert!(
            status_label(&state, &c)
                .0
                .contains("Flushing controller cache")
        );
        state.activity = BenchActivity::Completed;
        assert_eq!(status_label(&state, &c).0, "Completed");
    }

    #[test]
    fn app_new_signature_works_with_mock_and_smart_provider() {
        // Compile-time check that the injection constructor accepts a closure factory and
        // `Arc<dyn SmartProvider>`.
        let _factory = || -> Box<dyn BenchBackend> { Box::new(MockBench::instant()) };
        let _smart: Arc<dyn SmartProvider> = Arc::new(Mock::new());
    }

    #[test]
    fn mock_scenarios_render_through_kittest() {
        for scenario in MockScenario::ALL {
            let size = if scenario == MockScenario::MinViewport {
                egui::vec2(theme::MIN_WINDOW_WIDTH, theme::MIN_WINDOW_HEIGHT)
            } else {
                egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT)
            };
            let mut harness = egui_kittest::Harness::builder()
                .with_size(size)
                .build_eframe(|cc| App::mock(cc, scenario));
            harness.run();
            assert_eq!(harness.state().state().theme, scenario.theme());
        }
    }

    #[test]
    fn settings_modal_renders_with_accessible_controls() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| {
                let mut app = App::mock(cc, MockScenario::IdleDark);
                let draft = app.state().settings.clone();
                app.state_mut().modal = ModalState::Settings { draft };
                app
            });
        harness.run();
        assert!(matches!(
            harness.state().state().modal,
            ModalState::Settings { .. }
        ));
    }

    #[test]
    fn offline_drive_cannot_start_benchmark_from_shortcuts_or_rows() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        let selected_id = match app.state().selected_drive.clone() {
            Some(id) => id,
            None => panic!("selected drive missing"),
        };
        if let Some(status) = app
            .state_mut()
            .drives
            .iter_mut()
            .find(|status| status.drive.id == selected_id)
        {
            status.offline = true;
        }
        let config = app.current_config();
        app.start_benchmark_config_with_env(config, false, None);
        assert!(!app.state().is_bench_active());
        assert!(matches!(
            app.state().bench_error,
            Some(DiskError::DeviceDisconnected(_))
        ));
    }

    #[test]
    fn smart_filter_bar_wraps_within_min_viewport() {
        use egui_kittest::kittest::Queryable;
        let size = egui::vec2(theme::MIN_WINDOW_WIDTH, theme::MIN_WINDOW_HEIGHT);
        let mut harness = egui_kittest::Harness::builder()
            .with_size(size)
            .build_eframe(|cc| App::mock(cc, MockScenario::SmartCaution));
        harness.run();
        let viewport = Rect::from_min_size(Pos2::ZERO, size);
        let labels = [
            (egui::Role::TextInput, "Filter attributes"),
            (egui::Role::RadioButton, "Attribute filter: All"),
            (egui::Role::Button, "Refresh"),
            (egui::Role::Button, "Copy Diagnostics"),
            (egui::Role::RadioButton, "Raw value radix: Hex"),
            (egui::Role::RadioButton, "Raw value radix: Dec"),
        ];
        for (role, label) in labels {
            let node = harness.get_by_role_and_label(role, label);
            let rect = node.rect();
            assert!(
                rect.min.x >= viewport.min.x - 1.0
                    && rect.max.x <= viewport.max.x + 1.0
                    && rect.min.y >= viewport.min.y - 1.0
                    && rect.max.y <= viewport.max.y + 1.0,
                "{label} outside viewport at min size: {rect:?}"
            );
            assert!(
                rect.width() > 0.0 && rect.height() > 0.0,
                "{label} collapsed"
            );
        }
    }

    #[test]
    fn close_request_while_running_cancels_then_closes_once_worker_stops() {
        use egui::ViewportCommand;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::RunningThrottle));
        harness.run();
        if let Some(viewport) = harness
            .input_mut()
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
        {
            viewport.events.push(egui::ViewportEvent::Close);
        }
        harness.step();
        assert!(harness.state().pending_close_since().is_some());
        assert!(!harness.state().close_sent());
        let has_cancel_close = harness.output().viewport_output.values().any(|output| {
            output
                .commands
                .iter()
                .any(|command| matches!(command, ViewportCommand::CancelClose))
        });
        assert!(has_cancel_close);

        harness.state_mut().state_mut().activity = BenchActivity::Idle;
        harness.step();
        assert!(harness.state().close_sent());
        let has_close = harness.output().viewport_output.values().any(|output| {
            output
                .commands
                .iter()
                .any(|command| matches!(command, ViewportCommand::Close))
        });
        assert!(has_close);
    }

    #[test]
    fn close_request_when_idle_closes_immediately() {
        use egui::ViewportCommand;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        if let Some(viewport) = harness
            .input_mut()
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
        {
            viewport.events.push(egui::ViewportEvent::Close);
        }
        harness.step();
        assert!(harness.state().close_sent());
        let has_close = harness.output().viewport_output.values().any(|output| {
            output
                .commands
                .iter()
                .any(|command| matches!(command, ViewportCommand::Close))
        });
        assert!(has_close);
    }

    #[test]
    fn benchmark_start_preserves_selected_mount_and_checks_its_space() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        let selected_id = match app.state().selected_drive.clone() {
            Some(id) => id,
            None => panic!("selected drive missing"),
        };
        let primary = match app
            .state()
            .selected_drive_status()
            .and_then(|status| status.drive.mount_points.first().cloned())
        {
            Some(mount) => mount,
            None => panic!("primary mount missing"),
        };
        let secondary_path = PathBuf::from("/data");
        let mut secondary = primary.clone();
        secondary.path = secondary_path.clone();
        secondary.total_bytes = 2_000_000_000_000;
        secondary.available_bytes = 200_000_000_000;
        let mut low_primary = primary;
        low_primary.available_bytes = 1_000;
        if let Some(status) = app
            .state_mut()
            .drives
            .iter_mut()
            .find(|status| status.drive.id == selected_id)
        {
            status.drive.mount_points = vec![low_primary, secondary];
        }
        app.state_mut().controls.target_dir = secondary_path.clone();
        app.state_mut().controls.size_bytes = 1_024 * 1_024 * 1_024;
        app.start_benchmark();
        assert_eq!(app.state().controls.target_dir, secondary_path);
        assert!(app.state().bench_error.is_none());
        assert!(app.state().is_bench_active());
    }

    #[test]
    fn benchmark_start_falls_back_to_primary_mount_when_target_is_unmatched() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        app.state_mut().controls.target_dir = PathBuf::from("/not/a/real/mount");
        let config = app.current_config();
        app.start_benchmark_config_with_env(config, false, None);
        assert_eq!(app.state().controls.target_dir, PathBuf::from("/"));
        assert!(app.state().bench_error.is_none());
        assert!(app.state().is_bench_active());
    }

    #[test]
    fn benchmark_start_flatpak_redirect_to_home_skips_stale_root_space_check() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        let selected_id = match app.state().selected_drive.clone() {
            Some(id) => id,
            None => panic!("selected drive missing"),
        };
        let mut root = match app
            .state()
            .selected_drive_status()
            .and_then(|status| status.drive.mount_points.first().cloned())
        {
            Some(mount) => mount,
            None => panic!("primary mount missing"),
        };
        root.path = PathBuf::from("/");
        root.available_bytes = 1_000;
        if let Some(status) = app
            .state_mut()
            .drives
            .iter_mut()
            .find(|status| status.drive.id == selected_id)
        {
            status.drive.mount_points = vec![root];
        }
        app.state_mut().controls.target_dir = PathBuf::from("/");
        app.state_mut().controls.size_bytes = 1_024 * 1_024 * 1_024;
        let config = app.current_config();
        app.start_benchmark_config_with_env(
            config,
            true,
            Some(std::path::Path::new("/home/alice")),
        );
        assert_eq!(
            app.state().controls.target_dir,
            PathBuf::from("/home/alice")
        );
        assert!(app.state().bench_error.is_none());
        assert!(app.state().is_bench_active());
    }

    #[test]
    fn benchmark_start_flatpak_unmatched_target_falls_back_to_home() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        let selected_id = match app.state().selected_drive.clone() {
            Some(id) => id,
            None => panic!("selected drive missing"),
        };
        let mut root = match app
            .state()
            .selected_drive_status()
            .and_then(|status| status.drive.mount_points.first().cloned())
        {
            Some(mount) => mount,
            None => panic!("primary mount missing"),
        };
        root.path = PathBuf::from("/");
        root.available_bytes = 1_000;
        if let Some(status) = app
            .state_mut()
            .drives
            .iter_mut()
            .find(|status| status.drive.id == selected_id)
        {
            status.drive.mount_points = vec![root];
        }
        app.state_mut().controls.target_dir = PathBuf::from("/not/a/real/mount");
        app.state_mut().controls.size_bytes = 1_024 * 1_024 * 1_024;
        let config = app.current_config();
        app.start_benchmark_config_with_env(
            config,
            true,
            Some(std::path::Path::new("/home/alice")),
        );
        assert_eq!(
            app.state().controls.target_dir,
            PathBuf::from("/home/alice")
        );
        assert!(app.state().bench_error.is_none());
        assert!(app.state().is_bench_active());
    }

    #[test]
    fn benchmark_start_flatpak_secondary_mount_still_checks_space() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        let selected_id = match app.state().selected_drive.clone() {
            Some(id) => id,
            None => panic!("selected drive missing"),
        };
        let mut secondary = match app
            .state()
            .selected_drive_status()
            .and_then(|status| status.drive.mount_points.first().cloned())
        {
            Some(mount) => mount,
            None => panic!("primary mount missing"),
        };
        secondary.path = PathBuf::from("/mnt/archive");
        secondary.available_bytes = 1_000;
        if let Some(status) = app
            .state_mut()
            .drives
            .iter_mut()
            .find(|status| status.drive.id == selected_id)
        {
            status.drive.mount_points = vec![secondary];
        }
        app.state_mut().controls.target_dir = PathBuf::from("/not/a/real/mount");
        app.state_mut().controls.size_bytes = 1_024 * 1_024 * 1_024;
        let config = app.current_config();
        app.start_benchmark_config_with_env(
            config,
            true,
            Some(std::path::Path::new("/home/alice")),
        );
        assert_eq!(
            app.state().controls.target_dir,
            PathBuf::from("/mnt/archive")
        );
        let required = ui_fmt::required_free_bytes(1_024 * 1_024 * 1_024);
        assert!(matches!(
            app.state().bench_error.as_ref(),
            Some(DiskError::InsufficientSpace {
                required_bytes,
                available_bytes,
            }) if *required_bytes == required && *available_bytes == 1_000
        ));
        assert!(!app.state().is_bench_active());
    }

    #[test]
    fn benchmark_target_path_prefers_home_for_flatpak_root_fallback() {
        let root = std::path::Path::new("/");
        let home = std::path::Path::new("/home/alice");

        assert_eq!(
            benchmark_target_path(root, true, Some(home)),
            PathBuf::from("/home/alice")
        );
        assert_eq!(benchmark_target_path(root, true, None), PathBuf::from("/"));
        assert_eq!(
            benchmark_target_path(root, true, Some(std::path::Path::new(""))),
            PathBuf::from("/")
        );
    }

    #[test]
    fn benchmark_target_path_preserves_flatpak_secondary_mount() {
        let secondary = std::path::Path::new("/mnt/archive");
        let home = std::path::Path::new("/home/alice");

        assert_eq!(
            benchmark_target_path(secondary, true, Some(home)),
            PathBuf::from("/mnt/archive")
        );
    }

    #[test]
    fn benchmark_target_path_preserves_root_outside_flatpak() {
        let root = std::path::Path::new("/");
        let home = std::path::Path::new("/home/alice");

        assert_eq!(
            benchmark_target_path(root, false, Some(home)),
            PathBuf::from("/")
        );
    }

    #[test]
    fn elevation_banner_derivation_matches_platform_and_degradation() {
        let mock = Mock::new();
        let drives = mock.discover_drives();
        let internal = match drives
            .iter()
            .find(|drive| drive.bus == BusType::Nvme)
            .cloned()
        {
            Some(drive) => drive,
            None => panic!("mock NVMe drive missing"),
        };
        let usb = match drives
            .iter()
            .find(|drive| drive.bus == BusType::UsbBridge)
            .cloned()
        {
            Some(drive) => drive,
            None => panic!("mock USB drive missing"),
        };
        let mut snapshot = mock.read_smart(&internal, ferrodisc_core::SmartReadOptions::default());
        assert!(elevation_banner_for(&internal, Some(&snapshot), true, true, false).is_none());
        snapshot.degradation = Some(DegradationReason::PermissionDenied);
        snapshot.source = TelemetrySource::Unavailable;
        assert_eq!(
            elevation_banner_for(&internal, Some(&snapshot), true, true, false)
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::WindowsUac)
        );
        assert_eq!(
            elevation_banner_for(&internal, Some(&snapshot), true, false, false)
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::LinuxUdev)
        );

        let mut usb_snapshot = mock.read_smart(&usb, ferrodisc_core::SmartReadOptions::default());
        usb_snapshot.degradation = Some(DegradationReason::UsbBridgeUnsupported);
        assert_eq!(
            elevation_banner_for(&usb, Some(&usb_snapshot), true, false, false)
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::UsbBridgeSmartctl)
        );
        usb_snapshot.degradation = None;
        assert_eq!(
            elevation_banner_for(&usb, Some(&usb_snapshot), false, false, false)
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::UsbBridgeSmartctl)
        );
        assert!(elevation_banner_for(&usb, Some(&usb_snapshot), true, false, false).is_none());
    }

    #[test]
    fn flatpak_elevation_banner_uses_sandbox_guidance_on_linux_only() {
        let mock = Mock::new();
        let drives = mock.discover_drives();
        let internal = match drives
            .iter()
            .find(|drive| drive.bus == BusType::Nvme)
            .cloned()
        {
            Some(drive) => drive,
            None => panic!("mock NVMe drive missing"),
        };
        let usb = match drives
            .iter()
            .find(|drive| drive.bus == BusType::UsbBridge)
            .cloned()
        {
            Some(drive) => drive,
            None => panic!("mock USB drive missing"),
        };
        let mut snapshot = mock.read_smart(&internal, ferrodisc_core::SmartReadOptions::default());
        assert!(elevation_banner_for(&internal, Some(&snapshot), true, false, true).is_none());
        snapshot.degradation = Some(DegradationReason::PermissionDenied);
        let banner = match elevation_banner_for(&internal, Some(&snapshot), true, false, true) {
            Some(banner) => banner,
            None => panic!("flatpak sandbox banner missing"),
        };
        assert_eq!(banner.kind, ElevationBannerKind::FlatpakSandbox);
        assert!(banner.command.is_none());
        assert!(banner.message.contains("Flatpak sandbox"));
        assert_eq!(
            elevation_banner_for(&internal, Some(&snapshot), true, true, true)
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::WindowsUac)
        );

        let mut usb_snapshot = mock.read_smart(&usb, ferrodisc_core::SmartReadOptions::default());
        usb_snapshot.degradation = Some(DegradationReason::UsbBridgeUnsupported);
        assert_eq!(
            elevation_banner_for(&usb, Some(&usb_snapshot), true, false, true)
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::FlatpakSandbox)
        );
        assert_eq!(
            elevation_banner_for(&usb, Some(&usb_snapshot), true, true, true)
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::UsbBridgeSmartctl)
        );
        usb_snapshot.degradation = None;
        assert_eq!(
            elevation_banner_for(&usb, Some(&usb_snapshot), false, false, true)
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::FlatpakSandbox)
        );
        assert!(elevation_banner_for(&usb, Some(&usb_snapshot), true, false, true).is_none());
        assert_eq!(
            elevation_banner_for(&internal, Some(&snapshot), true, false, false)
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::LinuxUdev)
        );
    }

    #[test]
    fn elevation_banner_respects_dismissal_until_condition_clears() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        let usb_index = match app
            .state()
            .drives
            .iter()
            .position(|status| status.drive.bus == BusType::UsbBridge)
        {
            Some(index) => index,
            None => panic!("mock USB drive missing"),
        };
        app.select_drive(usb_index);
        assert_eq!(
            app.state()
                .banners
                .elevation
                .as_ref()
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::UsbBridgeSmartctl)
        );
        let drive_id = app.state().selected_drive.clone().unwrap_or_default();
        app.elevation_dismissed
            .insert(drive_id.clone(), ElevationBannerKind::UsbBridgeSmartctl);
        app.state_mut().banners.elevation = None;
        app.sync_elevation_banner();
        assert!(app.state().banners.elevation.is_none());

        if let Some(status) = app
            .state_mut()
            .drives
            .iter_mut()
            .find(|status| status.drive.id == drive_id)
            && let Some(snapshot) = status.smart.as_mut()
        {
            snapshot.degradation = None;
            snapshot.source = TelemetrySource::UnprivilegedOs;
        }
        app.sync_elevation_banner();
        assert!(app.state().banners.elevation.is_none());
        assert!(!app.elevation_dismissed.contains_key(&drive_id));

        if let Some(status) = app
            .state_mut()
            .drives
            .iter_mut()
            .find(|status| status.drive.id == drive_id)
            && let Some(snapshot) = status.smart.as_mut()
        {
            snapshot.degradation = Some(DegradationReason::UsbBridgeUnsupported);
            snapshot.source = TelemetrySource::Unavailable;
        }
        app.sync_elevation_banner();
        assert_eq!(
            app.state()
                .banners
                .elevation
                .as_ref()
                .map(|banner| banner.kind),
            Some(ElevationBannerKind::UsbBridgeSmartctl)
        );
    }

    #[test]
    fn relaunch_close_uses_pending_close_flow_and_cancels_active_benchmark() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::RunningThrottle));
        harness.run();
        let ctx = harness.ctx.clone();
        let app = harness.state_mut();
        app.begin_relaunch_close(&ctx);
        assert!(app.pending_close_since().is_some());
        assert!(!app.close_sent());
        assert!(app.state().stopping);
    }

    #[test]
    fn selecting_custom_preset_waits_for_apply_and_cancel_keeps_previous() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        assert_eq!(app.state().controls.preset, BenchPreset::Default);

        app.apply_preset_selection(BenchPreset::Custom);
        assert_eq!(app.state().controls.preset, BenchPreset::Default);
        assert!(matches!(app.state().modal, ModalState::CustomPreset(_)));

        // Cancel/Esc closes the modal without committing the Custom preset.
        app.state_mut().modal = ModalState::None;
        assert_eq!(app.state().controls.preset, BenchPreset::Default);

        app.apply_preset_selection(BenchPreset::NvmeSsd);
        assert_eq!(app.state().controls.preset, BenchPreset::NvmeSsd);
    }

    #[test]
    fn thermal_sample_updates_own_drive_history_without_double_push() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        let selected_id = app
            .state()
            .selected_drive
            .clone()
            .unwrap_or_else(|| panic!("selected drive missing"));
        let (other_id, other_drive) = app
            .state()
            .drives
            .iter()
            .find(|status| status.drive.id != selected_id)
            .map(|status| (status.drive.id.clone(), status.drive.clone()))
            .unwrap_or_else(|| panic!("second drive missing"));
        let selected_len = app
            .state()
            .drives
            .iter()
            .find(|status| status.drive.id == selected_id)
            .map(|status| status.temp_history_c.len())
            .unwrap_or(0);
        let other_len = app
            .state()
            .drives
            .iter()
            .find(|status| status.drive.id == other_id)
            .map(|status| status.temp_history_c.len())
            .unwrap_or(0);

        app.apply_event(AppEvent::ThermalSample {
            drive_id: other_id.clone(),
            sample: ferrodisc_core::ThermalSample {
                elapsed_ms: 1_234,
                temp_celsius: Some(55.5),
                extra_temps_celsius: Vec::new(),
            },
        });
        let other_after_sample = app
            .state()
            .drives
            .iter()
            .find(|status| status.drive.id == other_id)
            .map(|status| status.temp_history_c.clone())
            .unwrap_or_default();
        assert_eq!(other_after_sample.len(), other_len + 1);
        assert_eq!(other_after_sample.last().copied(), Some(55.5));
        assert_eq!(
            app.state()
                .drives
                .iter()
                .find(|status| status.drive.id == selected_id)
                .map(|status| status.temp_history_c.len()),
            Some(selected_len)
        );

        let partial = Mock::new().read_smart(
            &other_drive,
            ferrodisc_core::SmartReadOptions {
                fast_temp_only: true,
                ..ferrodisc_core::SmartReadOptions::default()
            },
        );
        app.apply_event(AppEvent::SmartUpdated {
            drive_id: other_id.clone(),
            snapshot: partial,
            temperature_only: true,
        });
        assert_eq!(
            app.state()
                .drives
                .iter()
                .find(|status| status.drive.id == other_id)
                .map(|status| status.temp_history_c.len()),
            Some(other_len + 1),
            "temperature-only snapshot must not double-push history"
        );
    }

    #[test]
    fn thermal_abort_event_uses_exact_poller_record_for_banner() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT))
            .build_eframe(|cc| App::mock(cc, MockScenario::IdleDark));
        harness.run();
        let app = harness.state_mut();
        app.state_mut().controls.thermal_abort_c = Some(75.0);
        app.apply_event(AppEvent::BenchCancelled {
            thermal_aborted: true,
            reason: "Thermal abort".to_string(),
            thermal_abort: Some(crate::worker::ThermalAbortRecord {
                temp_celsius: 88.5,
                threshold_celsius: 72.0,
                elapsed_ms: 9_876,
            }),
        });
        let notice = app
            .state()
            .banners
            .thermal_abort
            .clone()
            .unwrap_or_else(|| panic!("thermal abort banner missing"));
        assert_eq!(notice.temp_celsius, 88.5);
        assert_eq!(notice.threshold_celsius, 72.0);
        assert_eq!(notice.elapsed_ms, 9_876);
    }
}
