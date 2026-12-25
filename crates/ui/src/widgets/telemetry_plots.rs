//! Stacked throughput and temperature telemetry plots for the Benchmark tab.

use crate::theme::{CORNER_CARD, CORNER_CONTROL, CORNER_PILL, ThemeColors};
use crate::ui_fmt::{format_speed_value, format_temp_hud, format_temp_short};
use crate::widgets::with_alpha;
use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Id, Rect, Role, Sense, Stroke, StrokeKind,
    Ui, WidgetInfo, pos2, vec2,
};
use egui_plot::{
    Axis, AxisHints, GridInput, GridMark, HLine, Line, LineStyle, Plot, PlotResponse, PlotUi,
    Polygon, Span, VLine,
};
use ferrodisc_core::{BenchTick, ThermalSample};

/// Minimum combined height of the throughput and temperature plots.
pub const PLOT_MIN_HEIGHT: f32 = 220.0;
/// Vertical gap between the HUD and plots, and between the two plots.
pub const PLOT_GAP_PX: f32 = 6.0;
/// Reserved height of the pinned crosshair readout bar.
pub const HUD_HEIGHT_PX: f32 = 24.0;
/// Share of the stacked plot height given to the throughput plot.
pub const THROUGHPUT_FRACTION: f32 = 0.65;

const MAX_PLOT_POINTS: usize = 2000;
const WARMUP_ALPHA: u8 = 89; // ~35% opacity
const FLUSH_BAND_ALPHA: u8 = 20; // ~8% opacity
const THROUGHPUT_FILL_ALPHA: f32 = 0.10;
const THERMAL_FILL_ALPHA: f32 = 0.06;
const ZONE_WARN_ALPHA: u8 = 10; // ~4% opacity
const ZONE_CRIT_ALPHA: u8 = 18; // ~7% opacity
const HUD_FONT_SIZE_PX: f32 = 11.0;
const AXIS_FONT_SIZE_PX: f32 = 11.0;
const THRESHOLD_LABEL_FONT_SIZE_PX: f32 = 9.0;
const PHASE_PILL_FONT_SIZE_PX: f32 = 9.5;
const PHASE_PILL_HEIGHT_PX: f32 = 16.0;
const PHASE_PILL_PAD_X: f32 = 6.0;
const PHASE_PILL_INSET: f32 = 4.0;
const DEFAULT_WARN_C: f32 = 60.0;
const DEFAULT_CRIT_C: f32 = 70.0;
const DEFAULT_MIN_TEMP_C: f32 = 30.0;
const DEFAULT_MAX_TEMP_C: f32 = 50.0;

/// Inputs for [`telemetry_plots`].
#[derive(Debug, Clone, Copy)]
pub struct TelemetryPlotData<'a> {
    pub ticks: &'a [BenchTick],
    pub thermal_samples: &'a [ThermalSample],
    pub selected_phase_row: Option<usize>,
    pub warn_c: f32,
    pub crit_c: f32,
    pub abort_c: Option<f32>,
    /// Elapsed-ms intervals where controller flush activity occurred: (start_ms, end_ms).
    pub flushing_bands: &'a [(f64, f64)],
    /// Phase boundary vertical markers: (phase_idx, elapsed_ms).
    pub phase_boundaries: &'a [(usize, f64)],
    /// Short phase labels indexed by tick `phase_idx` (for example `"SEQ1M R"`,
    /// `"SEQ1M W"`), painted as subtle pills along the throughput plot's top edge.
    pub phase_labels: &'a [String],
}

#[derive(Debug, Clone, Copy)]
enum YAxisKind {
    Throughput,
    Temperature,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThermalZone {
    BelowWarn,
    WarnToCrit,
    AtOrAboveCrit,
}

impl ThermalZone {
    fn from_temp(temp_c: f64, warn_c: f64, crit_c: f64) -> Self {
        if temp_c >= crit_c {
            Self::AtOrAboveCrit
        } else if temp_c >= warn_c {
            Self::WarnToCrit
        } else {
            Self::BelowWarn
        }
    }

    fn color(self, c: &ThemeColors) -> Color32 {
        match self {
            Self::BelowWarn => c.thermal_low,
            Self::WarnToCrit => c.thermal_mid,
            Self::AtOrAboveCrit => c.thermal_high,
        }
    }
}

#[derive(Debug, Clone)]
struct ThermalRun {
    zone: ThermalZone,
    points: Vec<[f64; 2]>,
}

struct ThroughputSegment {
    phase_idx: usize,
    pass_idx: u32,
    is_warmup: bool,
    points: Vec<[f64; 2]>,
}

/// Draw the stacked throughput (top, 65%) and temperature (bottom, 35%) plots
/// with a pinned monospace crosshair HUD.
pub fn telemetry_plots(ui: &mut Ui, data: &TelemetryPlotData<'_>, c: &ThemeColors) {
    let link_id = ui.scope_id().with("telemetry_x_link");

    let plots_h = {
        let available = ui.available_height();
        if available.is_finite() && available > HUD_HEIGHT_PX + 2.0 * PLOT_GAP_PX {
            (available - HUD_HEIGHT_PX - 2.0 * PLOT_GAP_PX).max(PLOT_MIN_HEIGHT)
        } else {
            PLOT_MIN_HEIGHT
        }
    };
    let throughput_h = plots_h * THROUGHPUT_FRACTION;
    let temperature_h = plots_h - throughput_h;
    let total_h = HUD_HEIGHT_PX + 2.0 * PLOT_GAP_PX + plots_h;

    let available_w = ui.available_width();
    let width = if available_w.is_finite() {
        available_w.max(1.0)
    } else {
        320.0
    };
    let (_widget_id, widget_rect) = ui.allocate_space(vec2(width, total_h));

    let hud_rect = Rect::from_min_size(widget_rect.min, vec2(width, HUD_HEIGHT_PX));
    let throughput_rect = Rect::from_min_size(
        widget_rect.min + vec2(0.0, HUD_HEIGHT_PX + PLOT_GAP_PX),
        vec2(width, throughput_h),
    );
    let temperature_rect = Rect::from_min_size(
        throughput_rect.min + vec2(0.0, throughput_h + PLOT_GAP_PX),
        vec2(width, temperature_h),
    );

    let warn_c = if data.warn_c.is_finite() {
        data.warn_c
    } else {
        DEFAULT_WARN_C
    };
    let crit_c = if data.crit_c.is_finite() {
        data.crit_c
    } else {
        DEFAULT_CRIT_C
    };
    let abort_c = data.abort_c.filter(|value| value.is_finite());

    let mut segments: Vec<ThroughputSegment> = Vec::new();
    let mut min_throughput = f64::INFINITY;
    let mut max_throughput = f64::NEG_INFINITY;
    for tick in data.ticks {
        let x = tick.elapsed_ms as f64;
        let y = tick.interval_mb_s;
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        min_throughput = min_throughput.min(y);
        max_throughput = max_throughput.max(y);
        let key = (tick.phase_idx, tick.pass_idx, tick.is_warmup);
        match segments.last_mut() {
            Some(last) if (last.phase_idx, last.pass_idx, last.is_warmup) == key => {
                last.points.push([x, y]);
            }
            _ => segments.push(ThroughputSegment {
                phase_idx: key.0,
                pass_idx: key.1,
                is_warmup: key.2,
                points: vec![[x, y]],
            }),
        }
    }
    let total_throughput_points: usize = segments.iter().map(|segment| segment.points.len()).sum();
    if total_throughput_points > MAX_PLOT_POINTS {
        for segment in &mut segments {
            let budget =
                ((MAX_PLOT_POINTS * segment.points.len()) / total_throughput_points).max(4);
            if segment.points.len() > budget {
                segment.points = decimate_min_max(&segment.points, budget);
            }
        }
    }
    let has_throughput = !segments.is_empty();
    let (throughput_y_min, throughput_y_max) = throughput_bounds(min_throughput, max_throughput);

    let mut temp_points: Vec<[f64; 2]> = Vec::new();
    let mut min_temp = f32::INFINITY;
    let mut max_temp = f32::NEG_INFINITY;
    for sample in data.thermal_samples {
        let x = sample.elapsed_ms as f64;
        if !x.is_finite() {
            continue;
        }
        let Some(temp) = sample.temp_celsius.filter(|value| value.is_finite()) else {
            continue;
        };
        min_temp = min_temp.min(temp);
        max_temp = max_temp.max(temp);
        temp_points.push([x, f64::from(temp)]);
    }
    if temp_points.len() > MAX_PLOT_POINTS {
        temp_points = decimate_min_max(&temp_points, MAX_PLOT_POINTS);
    }
    let has_thermal = !temp_points.is_empty();
    let (min_temp, max_temp) = if has_thermal {
        (min_temp, max_temp)
    } else {
        (DEFAULT_MIN_TEMP_C, DEFAULT_MAX_TEMP_C)
    };
    // Keep the thermal thresholds inside the plot with headroom so their zone
    // washes and right-edge labels never clip.
    let mut temp_ceiling = max_temp.max(crit_c);
    if let Some(abort) = abort_c {
        temp_ceiling = temp_ceiling.max(abort);
    }
    let (temp_y_min, temp_y_max) = temperature_bounds(min_temp, temp_ceiling, warn_c);
    let clip_rect = ui.clip_rect();

    let throughput_response = if has_throughput {
        let response = {
            let mut plot_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("telemetry_throughput_plot_ui")
                    .max_rect(throughput_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            plot_ui.set_clip_rect(throughput_rect.intersect(clip_rect));
            show_themed_plot(
                &mut plot_ui,
                "telemetry_throughput",
                throughput_h,
                link_id,
                c,
                YAxisKind::Throughput,
                move |plot_ui| {
                    plot_ui.set_plot_bounds_y(throughput_y_min..=throughput_y_max);
                    add_flushing_bands(
                        plot_ui,
                        data.flushing_bands,
                        c,
                        "throughput",
                        throughput_y_min,
                        throughput_y_max,
                    );
                    add_phase_vlines(
                        plot_ui,
                        data.phase_boundaries,
                        data.selected_phase_row,
                        c,
                        "throughput",
                    );
                    for (index, segment) in segments.into_iter().enumerate() {
                        let ThroughputSegment {
                            phase_idx,
                            pass_idx,
                            is_warmup,
                            points,
                        } = segment;
                        let name = format!(
                            "throughput_seg{index}_p{phase_idx}_pass{pass_idx}_{}",
                            if is_warmup { "warmup" } else { "timed" }
                        );
                        let accent = phase_accent(data.phase_labels, phase_idx, c);
                        let line = if is_warmup {
                            Line::new(name, points)
                                .color(with_alpha(accent, WARMUP_ALPHA))
                                .width(1.2)
                        } else {
                            Line::new(name, points)
                                .color(accent)
                                .width(2.0)
                                .fill(0.0)
                                .fill_alpha(THROUGHPUT_FILL_ALPHA)
                        };
                        plot_ui.line(line);
                    }
                },
            )
        };
        response
            .response
            .widget_info(|| WidgetInfo::labeled(Role::Canvas, true, "Throughput plot"));
        Some(response)
    } else {
        paint_empty_plot(
            ui,
            throughput_rect,
            "Throughput plot",
            "Run a benchmark to inspect throughput",
            "telemetry_throughput_empty",
            c,
        );
        None
    };

    let temperature_response = if has_thermal {
        let response = {
            let mut plot_ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("telemetry_temperature_plot_ui")
                    .max_rect(temperature_rect)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            plot_ui.set_clip_rect(temperature_rect.intersect(clip_rect));
            show_themed_plot(
                &mut plot_ui,
                "telemetry_temperature",
                temperature_h,
                link_id,
                c,
                YAxisKind::Temperature,
                move |plot_ui| {
                    plot_ui.set_plot_bounds_y(temp_y_min..=temp_y_max);
                    add_temperature_zone_washes(plot_ui, warn_c, crit_c, c);
                    add_flushing_bands(
                        plot_ui,
                        data.flushing_bands,
                        c,
                        "temperature",
                        temp_y_min,
                        temp_y_max,
                    );
                    add_phase_vlines(
                        plot_ui,
                        data.phase_boundaries,
                        data.selected_phase_row,
                        c,
                        "temperature",
                    );
                    plot_ui.hline(
                        HLine::new("temp_threshold_warn", f64::from(warn_c))
                            .stroke(Stroke::new(1.5, c.status_caution))
                            .style(LineStyle::dashed_dense()),
                    );
                    plot_ui.hline(
                        HLine::new("temp_threshold_crit", f64::from(crit_c))
                            .stroke(Stroke::new(1.5, c.status_critical))
                            .style(LineStyle::dashed_dense()),
                    );
                    if let Some(abort) = abort_c {
                        plot_ui.hline(
                            HLine::new("temp_threshold_abort", f64::from(abort))
                                .stroke(Stroke::new(2.5, c.status_critical))
                                .style(LineStyle::dashed_dense()),
                        );
                    }
                    let runs = split_thermal_runs(&temp_points, warn_c, crit_c);
                    for (index, run) in runs.into_iter().enumerate() {
                        plot_ui.line(
                            Line::new(format!("temperature_zone_{index}"), run.points)
                                .color(run.zone.color(c))
                                .width(2.0)
                                .fill(0.0)
                                .fill_alpha(THERMAL_FILL_ALPHA),
                        );
                    }
                },
            )
        };
        response
            .response
            .widget_info(|| WidgetInfo::labeled(Role::Canvas, true, "Temperature plot"));
        Some(response)
    } else {
        paint_empty_plot(
            ui,
            temperature_rect,
            "Temperature plot",
            "No thermal samples yet",
            "telemetry_temperature_empty",
            c,
        );
        None
    };

    if let Some(response) = temperature_response.as_ref() {
        paint_threshold_labels(ui, response, warn_c, crit_c, abort_c, c);
    }

    if let Some(response) = throughput_response.as_ref() {
        let starts = phase_start_positions(data.ticks, data.phase_boundaries);
        paint_phase_pills(ui, response, &starts, data.phase_labels, c);
    }

    let hover_x = throughput_response
        .as_ref()
        .and_then(plot_hover_x)
        .or_else(|| temperature_response.as_ref().and_then(plot_hover_x));
    let latest_tick = latest_tick(data.ticks);
    let latest_temp = latest_temperature(data.thermal_samples);
    let (hud_time_ms, hud_throughput, hud_temp) = match hover_x {
        Some(x_ms) => (
            Some(x_ms),
            throughput_at_or_before(data.ticks, x_ms),
            temperature_at_or_before(data.thermal_samples, x_ms),
        ),
        None => {
            let latest_time = match (latest_tick, latest_temp) {
                (Some((tick_ms, _)), Some((temp_ms, _))) => Some(tick_ms.max(temp_ms)),
                (Some((tick_ms, _)), None) => Some(tick_ms),
                (None, Some((temp_ms, _))) => Some(temp_ms),
                (None, None) => None,
            };
            (
                latest_time,
                latest_tick.map(|(_, value)| value),
                latest_temp.map(|(_, value)| value),
            )
        }
    };
    let hud_text = format_hud_text(hud_time_ms, hud_throughput, hud_temp);
    let hud_color = if hover_x.is_some() {
        c.text_primary
    } else {
        c.text_secondary
    };
    let hud_painter = ui.painter_at(hud_rect);
    hud_painter.rect_filled(hud_rect, CORNER_CONTROL, c.bg_panel);
    hud_painter.rect_stroke(
        hud_rect,
        CORNER_CONTROL,
        Stroke::new(1.0, c.border_subtle),
        StrokeKind::Inside,
    );
    hud_painter.text(
        hud_rect.left_center() + vec2(8.0, 0.0),
        Align2::LEFT_CENTER,
        hud_text,
        FontId::new(HUD_FONT_SIZE_PX, FontFamily::Monospace),
        hud_color,
    );
}

/// Min/max decimation for series longer than `max_points` (keeps extrema, preserves x order).
pub fn decimate_min_max(points: &[[f64; 2]], max_points: usize) -> Vec<[f64; 2]> {
    let finite: Vec<[f64; 2]> = points
        .iter()
        .copied()
        .filter(|point| point[0].is_finite() && point[1].is_finite())
        .collect();
    if finite.is_empty() || max_points == 0 {
        return Vec::new();
    }
    if finite.len() <= max_points {
        return finite;
    }
    if max_points == 1 {
        return vec![finite[0]];
    }
    if max_points == 2 {
        return vec![finite[0], finite[finite.len() - 1]];
    }
    if max_points == 3 {
        let first = finite[0];
        let last = finite[finite.len() - 1];
        let base = 0.5 * (first[1] + last[1]);
        let mut best_index = 1usize;
        let mut best_score = -1.0_f64;
        for (index, point) in finite.iter().enumerate().take(finite.len() - 1).skip(1) {
            let score = (point[1] - base).abs();
            if score > best_score {
                best_score = score;
                best_index = index;
            }
        }
        return vec![first, finite[best_index], last];
    }

    let last_index = finite.len() - 1;
    let interior = &finite[1..last_index];
    let bucket_count = (max_points - 2) / 2;
    let mut output = Vec::with_capacity(max_points);
    output.push(finite[0]);
    let mut start = 0usize;
    for bucket in 0..bucket_count {
        let end = ((bucket + 1) * interior.len()) / bucket_count;
        if end <= start {
            continue;
        }
        let chunk = &interior[start..end];
        start = end;
        let mut min_index = 0usize;
        let mut max_index = 0usize;
        let mut min_y = chunk[0][1];
        let mut max_y = chunk[0][1];
        for (index, point) in chunk.iter().enumerate().skip(1) {
            if point[1] < min_y {
                min_y = point[1];
                min_index = index;
            }
            if point[1] > max_y {
                max_y = point[1];
                max_index = index;
            }
        }
        if min_index == max_index {
            if chunk.len() == 1 {
                output.push(chunk[0]);
            } else if min_index == 0 {
                output.push(chunk[0]);
                output.push(chunk[chunk.len() - 1]);
            } else {
                output.push(chunk[0]);
                output.push(chunk[min_index]);
            }
        } else if min_index < max_index {
            output.push(chunk[min_index]);
            output.push(chunk[max_index]);
        } else {
            output.push(chunk[max_index]);
            output.push(chunk[min_index]);
        }
    }
    output.push(finite[last_index]);
    output
}

fn show_themed_plot<'a, R>(
    ui: &mut Ui,
    id_salt: &'static str,
    height: f32,
    link_id: Id,
    c: &ThemeColors,
    y_axis: YAxisKind,
    build: impl FnOnce(&mut PlotUi<'a>) -> R + 'a,
) -> PlotResponse<R> {
    let x_hints: AxisHints<'a> = AxisHints::new_x()
        .formatter(|mark, _range| format_elapsed_tick(mark.value))
        .tick_label_font(axis_font())
        .tick_label_color(c.text_secondary);
    let y_hints: AxisHints<'a> = match y_axis {
        YAxisKind::Throughput => AxisHints::new_y()
            .formatter(|mark, _range| format_throughput_tick(mark.value))
            .tick_label_font(axis_font())
            .tick_label_color(c.text_secondary)
            .min_thickness(36.0),
        YAxisKind::Temperature => AxisHints::new_y()
            .formatter(|mark, _range| format_temperature_tick(mark.value))
            .tick_label_font(axis_font())
            .tick_label_color(c.text_secondary)
            .min_thickness(36.0)
            .label_spacing(egui::Rangef::new(11.0, 16.0)),
    };
    let mut plot = Plot::new(id_salt)
        .height(height)
        .auto_bounds([true, false])
        .link_axis(link_id, [true, false])
        .link_cursor(link_id, [true, false])
        .show_background(false)
        .grid_color(c.border_subtle)
        .cursor_color(c.border_focus)
        .show_crosshair(true)
        .allow_zoom([true, false])
        .allow_scroll([true, false])
        .allow_drag([true, false])
        .allow_axis_zoom_drag([true, false])
        .allow_boxed_zoom(false)
        .y_grid_spacer(nice_grid_spacer)
        .custom_x_axes(vec![x_hints])
        .custom_y_axes(vec![y_hints]);
    if matches!(y_axis, YAxisKind::Throughput) {
        // One shared X axis on the bottom temperature plot only.
        plot = plot.show_x(false).show_axes([false, true]);
    }
    plot.show(ui, build)
}

fn add_flushing_bands(
    plot_ui: &mut PlotUi<'_>,
    bands: &[(f64, f64)],
    c: &ThemeColors,
    plot_tag: &str,
    y_min: f64,
    y_max: f64,
) {
    if !y_min.is_finite() || !y_max.is_finite() || y_min >= y_max {
        return;
    }
    let fill = with_alpha(c.status_caution, FLUSH_BAND_ALPHA);
    for (index, &(start, end)) in bands.iter().enumerate() {
        if !start.is_finite() || !end.is_finite() || start >= end {
            continue;
        }
        let points = vec![[start, y_min], [end, y_min], [end, y_max], [start, y_max]];
        let name = format!("flush_{plot_tag}_{index}");
        plot_ui.polygon(
            Polygon::new(name, points)
                .fill_color(fill)
                .stroke(Stroke::NONE),
        );
    }
}

fn add_phase_vlines(
    plot_ui: &mut PlotUi<'_>,
    boundaries: &[(usize, f64)],
    selected_phase_row: Option<usize>,
    c: &ThemeColors,
    plot_tag: &str,
) {
    for (index, &(phase_idx, x)) in boundaries.iter().enumerate() {
        if !x.is_finite() {
            continue;
        }
        let selected = selected_phase_row == Some(phase_idx);
        let (color, width) = if selected {
            (c.border_focus, 2.0)
        } else {
            (c.border_subtle, 1.0)
        };
        let name = format!("phase_{plot_tag}_{index}_{phase_idx}");
        plot_ui.vline(
            VLine::new(name, x)
                .stroke(Stroke::new(width, color))
                .style(LineStyle::dashed_dense()),
        );
    }
}

fn paint_empty_plot(
    ui: &mut Ui,
    rect: Rect,
    canvas_label: &str,
    message: &str,
    id_salt: &str,
    c: &ThemeColors,
) {
    let response = ui.interact(rect, ui.scope_id().with(id_salt), Sense::hover());
    let accessible = canvas_label.to_string();
    response.widget_info(|| WidgetInfo::labeled(Role::Canvas, true, accessible.clone()));
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let frame = rect.shrink(1.0);
    painter.rect_filled(frame, CORNER_CARD, with_alpha(c.inset_track, 90));
    painter.rect_stroke(
        frame,
        CORNER_CARD,
        Stroke::new(1.0, c.hairline),
        StrokeKind::Inside,
    );
    let galley = painter.layout_no_wrap(
        message.to_string(),
        FontId::new(12.0, FontFamily::Proportional),
        c.text_muted,
    );
    let position = frame.center() - galley.size() * 0.5;
    painter.galley(position, galley, c.text_muted);
}

fn add_temperature_zone_washes(
    plot_ui: &mut PlotUi<'_>,
    warn_c: f32,
    crit_c: f32,
    c: &ThemeColors,
) {
    plot_ui.span(
        Span::new("", f64::from(warn_c)..=f64::INFINITY)
            .axis(Axis::Y)
            .fill(with_alpha(c.thermal_mid, ZONE_WARN_ALPHA))
            .border(Stroke::NONE),
    );
    plot_ui.span(
        Span::new("", f64::from(crit_c)..=f64::INFINITY)
            .axis(Axis::Y)
            .fill(with_alpha(c.thermal_high, ZONE_CRIT_ALPHA))
            .border(Stroke::NONE),
    );
}

fn paint_threshold_labels(
    ui: &Ui,
    response: &PlotResponse<()>,
    warn_c: f32,
    crit_c: f32,
    abort_c: Option<f32>,
    c: &ThemeColors,
) {
    let frame = *response.transform.frame();
    if frame.width() <= 0.0 || frame.height() <= 0.0 {
        return;
    }
    let bounds = response.transform.bounds();
    let y_min = bounds.min()[1];
    let y_max = bounds.max()[1];
    let mut entries: Vec<(f32, String, Color32)> = Vec::new();
    for (value, label, color) in [
        (
            warn_c,
            format!("Warn {}", format_temp_short(warn_c)),
            c.status_caution,
        ),
        (
            crit_c,
            format!("Crit {}", format_temp_short(crit_c)),
            c.status_critical,
        ),
    ] {
        let y = f64::from(value);
        if (y_min..=y_max).contains(&y) {
            entries.push((response.transform.position_from_point_y(y), label, color));
        }
    }
    if let Some(abort) = abort_c {
        let y = f64::from(abort);
        if (y_min..=y_max).contains(&y) {
            entries.push((
                response.transform.position_from_point_y(y),
                format!("Abort {}", format_temp_short(abort)),
                c.status_critical,
            ));
        }
    }
    entries.sort_by(|left, right| left.0.total_cmp(&right.0));
    let min_sep = 12.0_f32;
    let mut ys: Vec<f32> = entries.iter().map(|(y, _, _)| *y).collect();
    for index in 1..ys.len() {
        ys[index] = ys[index].max(ys[index - 1] + min_sep);
    }
    let top_limit = frame.top() + 6.0;
    for index in (0..ys.len()).rev() {
        ys[index] = ys[index].min(frame.bottom() - 6.0);
        if index > 0 {
            ys[index - 1] = ys[index - 1].min(ys[index] - min_sep);
        }
    }
    for index in 0..ys.len() {
        ys[index] = ys[index].max(top_limit);
        if index + 1 < ys.len() {
            ys[index + 1] = ys[index + 1].max(ys[index] + min_sep);
        }
    }
    let painter = ui.painter().with_clip_rect(frame.intersect(ui.clip_rect()));
    let font = FontId::new(THRESHOLD_LABEL_FONT_SIZE_PX, FontFamily::Monospace);
    let x = frame.right() - 4.0;
    for ((_, label, color), y) in entries.into_iter().zip(ys) {
        let galley = painter.layout_no_wrap(label, font.clone(), color);
        let size = galley.size();
        let rect = Rect::from_min_size(pos2(x - size.x, y - size.y * 0.5), size);
        painter.rect_filled(
            rect.expand2(vec2(2.0, 1.0)),
            CornerRadius::same(2),
            with_alpha(c.bg_card, 210),
        );
        painter.galley(pos2(x - size.x, y - size.y * 0.5), galley, color);
    }
}

fn paint_phase_pills(
    ui: &Ui,
    response: &PlotResponse<()>,
    starts: &[(usize, f64)],
    labels: &[String],
    c: &ThemeColors,
) {
    let plot_rect = response.response.rect;
    if plot_rect.width() <= 0.0 || plot_rect.height() < PHASE_PILL_HEIGHT_PX {
        return;
    }
    let painter = ui
        .painter()
        .with_clip_rect(plot_rect.intersect(ui.clip_rect()));
    let font = FontId::new(PHASE_PILL_FONT_SIZE_PX, FontFamily::Monospace);
    let text_color = c.text_secondary;
    let pill_top = plot_rect.top() + PHASE_PILL_INSET;
    for (index, &(phase_idx, start_x)) in starts.iter().enumerate() {
        let Some(label) = labels
            .get(phase_idx)
            .map(String::as_str)
            .map(str::trim)
            .filter(|label| !label.is_empty())
        else {
            continue;
        };
        let screen_x = response.transform.position_from_point_x(start_x);
        if !screen_x.is_finite() {
            continue;
        }
        let galley = painter.layout_no_wrap(label.to_string(), font.clone(), text_color);
        let text_size = galley.size();
        let pill_rect = Rect::from_min_size(
            pos2(screen_x + PHASE_PILL_INSET, pill_top),
            vec2(text_size.x + PHASE_PILL_PAD_X * 2.0, PHASE_PILL_HEIGHT_PX),
        );
        if pill_rect.left() < plot_rect.left() + PHASE_PILL_INSET
            || pill_rect.right() > plot_rect.right() - PHASE_PILL_INSET
            || pill_rect.bottom() > plot_rect.bottom() - PHASE_PILL_INSET
        {
            continue;
        }
        let next_screen_x = starts.iter().skip(index + 1).find_map(|&(_, x)| {
            if x > start_x {
                let screen = response.transform.position_from_point_x(x);
                screen.is_finite().then_some(screen)
            } else {
                None
            }
        });
        let section_right = next_screen_x
            .map(|x| x.min(plot_rect.right()))
            .unwrap_or(plot_rect.right());
        if pill_rect.right() > section_right - PHASE_PILL_INSET {
            continue;
        }
        painter.rect_filled(pill_rect, CORNER_PILL, with_alpha(c.active_pill, 200));
        painter.rect_stroke(
            pill_rect,
            CORNER_PILL,
            Stroke::new(1.0, c.hairline),
            StrokeKind::Inside,
        );
        let text_pos = pos2(
            pill_rect.left() + PHASE_PILL_PAD_X,
            pill_rect.center().y - text_size.y * 0.5,
        );
        painter.galley(text_pos, galley, text_color);
    }
}

fn phase_start_positions(ticks: &[BenchTick], boundaries: &[(usize, f64)]) -> Vec<(usize, f64)> {
    let mut starts: Vec<(usize, f64)> = Vec::new();
    for &(phase_idx, x) in boundaries {
        record_phase_start(&mut starts, phase_idx, x);
    }
    for tick in ticks {
        let start = tick.elapsed_ms.saturating_sub(tick.phase_elapsed_ms) as f64;
        record_phase_start(&mut starts, tick.phase_idx, start);
    }
    starts.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    starts
}

fn record_phase_start(starts: &mut Vec<(usize, f64)>, phase_idx: usize, start: f64) {
    if !start.is_finite() {
        return;
    }
    if let Some(entry) = starts.iter_mut().find(|entry| entry.0 == phase_idx) {
        if start < entry.1 {
            entry.1 = start;
        }
    } else {
        starts.push((phase_idx, start));
    }
}

fn phase_accent(labels: &[String], phase_idx: usize, c: &ThemeColors) -> Color32 {
    let Some(label) = labels.get(phase_idx).map(String::as_str).map(str::trim) else {
        return c.accent_read;
    };
    let last_token = label.split_whitespace().last().unwrap_or(label);
    if last_token.eq_ignore_ascii_case("W") || last_token.eq_ignore_ascii_case("Write") {
        c.accent_write
    } else if last_token.eq_ignore_ascii_case("M") || last_token.eq_ignore_ascii_case("Mix") {
        c.accent_mix
    } else {
        c.accent_read
    }
}

fn split_thermal_runs(points: &[[f64; 2]], warn_c: f32, crit_c: f32) -> Vec<ThermalRun> {
    let warn = if warn_c.is_finite() {
        f64::from(warn_c)
    } else {
        f64::from(DEFAULT_WARN_C)
    };
    let crit = if crit_c.is_finite() {
        f64::from(crit_c)
    } else {
        f64::from(DEFAULT_CRIT_C)
    };
    let finite: Vec<[f64; 2]> = points
        .iter()
        .copied()
        .filter(|point| point[0].is_finite() && point[1].is_finite())
        .collect();
    if finite.is_empty() {
        return Vec::new();
    }
    if finite.len() == 1 {
        let point = finite[0];
        return vec![ThermalRun {
            zone: ThermalZone::from_temp(point[1], warn, crit),
            points: vec![point],
        }];
    }

    let mut runs: Vec<ThermalRun> = Vec::new();
    for pair in finite.windows(2) {
        let start = pair[0];
        let end = pair[1];
        let dy = end[1] - start[1];
        let mut cuts: Vec<(f64, [f64; 2])> = Vec::with_capacity(2);
        if dy != 0.0 {
            for threshold in [warn, crit] {
                let t = (threshold - start[1]) / dy;
                if (0.0..1.0).contains(&t) {
                    let point = [start[0] + (end[0] - start[0]) * t, threshold];
                    if !cuts
                        .iter()
                        .any(|(existing, _)| (existing - t).abs() < 1e-12)
                    {
                        cuts.push((t, point));
                    }
                }
            }
        }
        cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut cursor = start;
        for (_, cut) in cuts {
            push_thermal_subsegment(&mut runs, cursor, cut, warn, crit);
            cursor = cut;
        }
        push_thermal_subsegment(&mut runs, cursor, end, warn, crit);
    }
    runs
}

fn push_thermal_subsegment(
    runs: &mut Vec<ThermalRun>,
    start: [f64; 2],
    end: [f64; 2],
    warn: f64,
    crit: f64,
) {
    let mid_temp = 0.5 * (start[1] + end[1]);
    let zone = ThermalZone::from_temp(mid_temp, warn, crit);
    if let Some(last) = runs.last_mut()
        && last.zone == zone
    {
        if last.points.last().copied() != Some(end) {
            last.points.push(end);
        }
        return;
    }
    runs.push(ThermalRun {
        zone,
        points: vec![start, end],
    });
}

fn nice_grid_spacer(input: GridInput) -> Vec<GridMark> {
    let (min, max) = input.bounds;
    if !min.is_finite() || !max.is_finite() || max <= min {
        return Vec::new();
    }
    let step = nice_grid_step((max - min) / 4.0);
    if !step.is_finite() || step <= 0.0 {
        return Vec::new();
    }
    let first = (min / step).ceil() as i64;
    let last = (max / step).ceil() as i64;
    if last <= first {
        return Vec::new();
    }
    let mut marks = Vec::with_capacity((last - first).max(0) as usize);
    for index in first..last {
        let value = index as f64 * step;
        if (min..=max).contains(&value) {
            marks.push(GridMark {
                value,
                step_size: step,
            });
        }
    }
    marks
}

fn nice_grid_step(raw_step: f64) -> f64 {
    if !raw_step.is_finite() || raw_step <= 0.0 {
        return 1.0;
    }
    let magnitude = 10.0_f64.powf(raw_step.log10().floor());
    let normalized = raw_step / magnitude;
    let scale = if normalized <= 1.0 {
        1.0
    } else if normalized <= 2.0 {
        2.0
    } else if normalized <= 5.0 {
        5.0
    } else {
        10.0
    };
    scale * magnitude
}

fn plot_hover_x(response: &PlotResponse<()>) -> Option<f64> {
    let pointer = response.response.hover_pos()?;
    let x = response.transform.value_from_position(pointer).x;
    x.is_finite().then_some(x)
}

fn axis_font() -> FontId {
    FontId::new(AXIS_FONT_SIZE_PX, FontFamily::Monospace)
}

fn throughput_bounds(min_y: f64, max_y: f64) -> (f64, f64) {
    let (min_y, max_y) = if min_y.is_finite() && max_y.is_finite() {
        (min_y, max_y)
    } else {
        (0.0, 100.0)
    };
    let y_min = if min_y < 0.0 { min_y * 1.1 } else { 0.0 };
    let y_max = (max_y.max(1.0) * 1.15).max(y_min + 10.0);
    (y_min, y_max)
}

fn temperature_bounds(min_temp: f32, max_temp: f32, warn_c: f32) -> (f64, f64) {
    let min_temp = if min_temp.is_finite() {
        min_temp
    } else {
        DEFAULT_MIN_TEMP_C
    };
    let max_temp = if max_temp.is_finite() {
        max_temp
    } else {
        DEFAULT_MAX_TEMP_C
    };
    let warn_c = if warn_c.is_finite() {
        warn_c
    } else {
        DEFAULT_WARN_C
    };
    let y_min = (min_temp.min(30.0) - 5.0).max(0.0);
    let y_max = max_temp.max(warn_c).max(50.0) + 8.0;
    (f64::from(y_min), f64::from(y_max))
}

fn latest_tick(ticks: &[BenchTick]) -> Option<(f64, f64)> {
    ticks.iter().rev().find_map(|tick| {
        let x = tick.elapsed_ms as f64;
        let y = tick.interval_mb_s;
        (x.is_finite() && y.is_finite()).then_some((x, y))
    })
}

fn latest_temperature(samples: &[ThermalSample]) -> Option<(f64, f32)> {
    samples.iter().rev().find_map(|sample| {
        let x = sample.elapsed_ms as f64;
        let temp = sample.temp_celsius.filter(|value| value.is_finite())?;
        x.is_finite().then_some((x, temp))
    })
}

fn throughput_at_or_before(ticks: &[BenchTick], x_ms: f64) -> Option<f64> {
    if !x_ms.is_finite() {
        return None;
    }
    let end = ticks.partition_point(|tick| (tick.elapsed_ms as f64) <= x_ms);
    ticks[..end].iter().rev().find_map(|tick| {
        let x = tick.elapsed_ms as f64;
        let y = tick.interval_mb_s;
        (x.is_finite() && y.is_finite()).then_some(y)
    })
}

fn temperature_at_or_before(samples: &[ThermalSample], x_ms: f64) -> Option<f32> {
    if !x_ms.is_finite() {
        return None;
    }
    let end = samples.partition_point(|sample| (sample.elapsed_ms as f64) <= x_ms);
    samples[..end].iter().rev().find_map(|sample| {
        let x = sample.elapsed_ms as f64;
        let temp = sample.temp_celsius.filter(|value| value.is_finite())?;
        x.is_finite().then_some(temp)
    })
}

fn format_hud_text(
    time_ms: Option<f64>,
    throughput_mb_s: Option<f64>,
    temp_c: Option<f32>,
) -> String {
    let time = match time_ms {
        Some(ms) if ms.is_finite() => format!("t={:.1}s", ms / 1000.0),
        _ => "t=--.-s".to_string(),
    };
    let throughput = match throughput_mb_s {
        Some(value) if value.is_finite() => format!("{} MB/s", format_speed_value(value)),
        _ => "--.- MB/s".to_string(),
    };
    let temp = match temp_c {
        Some(value) if value.is_finite() => format_temp_hud(value),
        _ => "--.- °C".to_string(),
    };
    format!("{time}  |  Throughput {throughput}  |  Temp {temp}")
}

fn format_throughput_tick(value: f64) -> String {
    if !value.is_finite() {
        return "--".to_string();
    }
    let abs = value.abs();
    if abs >= 1000.0 {
        let thousands = value / 1000.0;
        let rounded = thousands.round();
        if (thousands - rounded).abs() < 0.05 {
            let normalized = if rounded == 0.0 { 0.0 } else { rounded };
            format!("{normalized:.0}k")
        } else {
            format!("{thousands:.1}k")
        }
    } else if abs >= 1.0 {
        format!("{value:.0}")
    } else if value == 0.0 {
        "0".to_string()
    } else {
        let rounded = (value * 10.0).round() / 10.0;
        if rounded == 0.0 {
            "0".to_string()
        } else {
            format!("{rounded:.1}")
        }
    }
}

fn format_temperature_tick(value: f64) -> String {
    if !value.is_finite() {
        return "-- °C".to_string();
    }
    let rounded = value.round();
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{normalized:.0} °C")
}

fn format_elapsed_tick(ms: f64) -> String {
    if !ms.is_finite() {
        return "--".to_string();
    }
    let seconds = ms / 1000.0;
    let rounded = seconds.round();
    if (seconds - rounded).abs() < 0.05 {
        let normalized = if rounded == 0.0 { 0.0 } else { rounded };
        format!("{normalized:.0}s")
    } else {
        format!("{seconds:.1}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisc_core::LatencyStats;

    fn assert_close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-9);
    }

    fn sample_tick(elapsed_ms: u64, mb_s: f64) -> BenchTick {
        BenchTick {
            phase_idx: 0,
            pass_idx: 0,
            is_warmup: false,
            elapsed_ms,
            phase_elapsed_ms: elapsed_ms,
            interval_mb_s: mb_s,
            interval_iops: 0.0,
            interval_latency: LatencyStats::default(),
        }
    }

    fn sample_temp(elapsed_ms: u64, temp_celsius: Option<f32>) -> ThermalSample {
        ThermalSample {
            elapsed_ms,
            temp_celsius,
            extra_temps_celsius: Vec::new(),
        }
    }

    #[test]
    fn decimate_min_max_passes_short_slices_and_filters_non_finite() {
        let short = [[0.0, 1.0], [1.0, 2.0], [2.0, 3.0]];
        assert_eq!(decimate_min_max(&short, 10), short.to_vec());

        let messy = [
            [f64::NAN, 1.0],
            [1.0, f64::INFINITY],
            [2.0, 4.0],
            [f64::NEG_INFINITY, 2.0],
            [3.0, f64::NAN],
            [4.0, 5.0],
        ];
        assert_eq!(decimate_min_max(&messy, 10), vec![[2.0, 4.0], [4.0, 5.0]]);
        assert!(decimate_min_max(&short, 0).is_empty());
    }

    #[test]
    fn decimate_min_max_caps_length_preserves_extrema_and_order() {
        let mut points = Vec::with_capacity(5001);
        for i in 0..5001u32 {
            let x = f64::from(i);
            let y = f64::from(i % 97) - 48.0;
            points.push([x, y]);
        }
        points[1234][1] = -1000.0;
        points[4321][1] = 2500.0;
        let first_expected = points[0];
        let last_expected = points[points.len() - 1];
        let full_min = points
            .iter()
            .map(|point| point[1])
            .fold(f64::INFINITY, f64::min);
        let full_max = points
            .iter()
            .map(|point| point[1])
            .fold(f64::NEG_INFINITY, f64::max);

        let out = decimate_min_max(&points, 200);
        assert!(out.len() <= 200);
        assert!(out.len() >= 190);
        assert_eq!(out.first(), Some(&first_expected));
        assert_eq!(out.last(), Some(&last_expected));
        assert!(out.contains(&[1234.0, -1000.0]));
        assert!(out.contains(&[4321.0, 2500.0]));
        let out_min = out
            .iter()
            .map(|point| point[1])
            .fold(f64::INFINITY, f64::min);
        let out_max = out
            .iter()
            .map(|point| point[1])
            .fold(f64::NEG_INFINITY, f64::max);
        assert_close(out_min, full_min);
        assert_close(out_max, full_max);
        assert!(out.windows(2).all(|pair| pair[0][0] < pair[1][0]));

        let out_odd = decimate_min_max(&points, 199);
        assert!(out_odd.len() <= 199);
        assert!(out_odd.len() >= 180);
        assert!(out_odd.contains(&[1234.0, -1000.0]));
        assert!(out_odd.contains(&[4321.0, 2500.0]));
        assert!(out_odd.windows(2).all(|pair| pair[0][0] < pair[1][0]));
    }

    #[test]
    fn decimate_min_max_handles_tiny_caps() {
        let points: Vec<[f64; 2]> = (0..10u32).map(|i| [f64::from(i), f64::from(i)]).collect();
        assert!(decimate_min_max(&points, 0).is_empty());
        assert_eq!(decimate_min_max(&points, 1), vec![[0.0, 0.0]]);
        assert_eq!(decimate_min_max(&points, 2), vec![[0.0, 0.0], [9.0, 9.0]]);
        let out = decimate_min_max(&points, 3);
        assert_eq!(out.len(), 3);
        assert_eq!(out.first(), Some(&[0.0, 0.0]));
        assert_eq!(out.last(), Some(&[9.0, 9.0]));
    }

    #[test]
    fn temperature_bounds_follow_spec_formula() {
        let (lo, hi) = temperature_bounds(20.0, 55.0, 60.0);
        assert_close(lo, 15.0);
        assert_close(hi, 68.0);

        let (lo, hi) = temperature_bounds(35.0, 40.0, 50.0);
        assert_close(lo, 25.0);
        assert_close(hi, 58.0);

        let (lo, hi) = temperature_bounds(30.0, 50.0, 60.0);
        assert_close(lo, 25.0);
        assert_close(hi, 68.0);

        let (lo, hi) = temperature_bounds(f32::NAN, f32::NAN, f32::NAN);
        assert!(lo.is_finite() && hi.is_finite() && lo < hi);
    }

    #[test]
    fn throughput_bounds_stay_finite_and_cover_data() {
        let (lo, hi) = throughput_bounds(f64::NAN, f64::INFINITY);
        assert!(lo.is_finite() && hi.is_finite() && lo < hi);
        let (lo, hi) = throughput_bounds(-5.0, 1000.0);
        assert!(lo < -5.0 && hi > 1000.0);
        let (lo, hi) = throughput_bounds(0.0, 0.0);
        assert!(lo.is_finite() && hi.is_finite() && hi > lo);

        let (lo, hi) = throughput_bounds(0.0, 6000.0);
        assert_close(lo, 0.0);
        assert_close(hi, 6000.0_f64.max(1.0) * 1.15);
        assert!(hi > 6000.0);
    }

    #[test]
    fn clean_axis_ticks_and_grid_marks_use_integers() {
        assert_eq!(format_throughput_tick(0.0), "0");
        assert_eq!(format_throughput_tick(500.0), "500");
        assert_eq!(format_throughput_tick(1_500.0), "1.5k");
        assert_eq!(format_throughput_tick(2_000.0), "2k");
        assert_eq!(format_throughput_tick(6_000.0), "6k");
        assert_eq!(format_throughput_tick(f64::NAN), "--");
        assert_eq!(format_temperature_tick(40.0), "40 °C");
        assert_eq!(format_temperature_tick(40.6), "41 °C");
        assert_eq!(format_elapsed_tick(0.0), "0s");
        assert_eq!(format_elapsed_tick(1_000.0), "1s");
        assert_eq!(format_elapsed_tick(1_500.0), "1.5s");

        let throughput_marks = nice_grid_spacer(GridInput {
            bounds: (0.0, 6900.0),
            base_step_size: 1.0,
        });
        let values: Vec<f64> = throughput_marks.iter().map(|mark| mark.value).collect();
        assert_eq!(values, vec![0.0, 2000.0, 4000.0, 6000.0]);
        let labels: Vec<String> = throughput_marks
            .iter()
            .map(|mark| format_throughput_tick(mark.value))
            .collect();
        assert_eq!(
            labels,
            vec![
                "0".to_string(),
                "2k".to_string(),
                "4k".to_string(),
                "6k".to_string(),
            ]
        );

        let temperature_marks = nice_grid_spacer(GridInput {
            bounds: (15.0, 78.0),
            base_step_size: 1.0,
        });
        let temp_values: Vec<f64> = temperature_marks.iter().map(|mark| mark.value).collect();
        assert_eq!(temp_values, vec![20.0, 40.0, 60.0]);
    }

    #[test]
    fn thermal_curve_splits_into_zone_runs_with_interpolated_crossings() {
        let points = [
            [0.0, 30.0],
            [1.0, 50.0],
            [2.0, 70.0],
            [3.0, 90.0],
            [4.0, 70.0],
            [5.0, 30.0],
        ];
        let runs = split_thermal_runs(&points, 60.0, 80.0);
        assert_eq!(runs.len(), 5);
        let zones: Vec<ThermalZone> = runs.iter().map(|run| run.zone).collect();
        assert_eq!(
            zones,
            vec![
                ThermalZone::BelowWarn,
                ThermalZone::WarnToCrit,
                ThermalZone::AtOrAboveCrit,
                ThermalZone::WarnToCrit,
                ThermalZone::BelowWarn,
            ]
        );

        assert_eq!(runs[0].points.first().copied(), Some([0.0, 30.0]));
        assert_eq!(runs[0].points.last().copied(), Some([1.5, 60.0]));
        assert_eq!(runs[1].points.first().copied(), Some([1.5, 60.0]));
        assert_eq!(runs[1].points.last().copied(), Some([2.5, 80.0]));
        assert_eq!(runs[2].points.first().copied(), Some([2.5, 80.0]));
        assert_eq!(runs[2].points.last().copied(), Some([3.5, 80.0]));
        assert_eq!(runs[3].points.first().copied(), Some([3.5, 80.0]));
        assert_eq!(runs[3].points.last().copied(), Some([4.25, 60.0]));
        assert_eq!(runs[4].points.first().copied(), Some([4.25, 60.0]));
        assert_eq!(runs[4].points.last().copied(), Some([5.0, 30.0]));

        let dark = crate::theme::DARK;
        assert_eq!(ThermalZone::BelowWarn.color(&dark), dark.thermal_low);
        assert_eq!(ThermalZone::WarnToCrit.color(&dark), dark.thermal_mid);
        assert_eq!(ThermalZone::AtOrAboveCrit.color(&dark), dark.thermal_high);
        assert_ne!(ThermalZone::WarnToCrit.color(&dark), dark.accent_mix);
        assert!(split_thermal_runs(&[], 60.0, 80.0).is_empty());
        assert!(split_thermal_runs(&[[f64::NAN, 30.0]], 60.0, 80.0).is_empty());
    }

    #[test]
    fn phase_accent_follows_direction_suffix() {
        let dark = crate::theme::DARK;
        let labels = vec![
            "SEQ1M R".to_string(),
            "SEQ1M W".to_string(),
            "RND4K M".to_string(),
        ];
        assert_eq!(phase_accent(&labels, 0, &dark), dark.accent_read);
        assert_eq!(phase_accent(&labels, 1, &dark), dark.accent_write);
        assert_eq!(phase_accent(&labels, 2, &dark), dark.accent_mix);
        assert_eq!(phase_accent(&labels, 9, &dark), dark.accent_read);
        assert_eq!(phase_accent(&[], 0, &dark), dark.accent_read);
    }

    #[test]
    fn cursor_samples_use_partition_point_and_skip_non_finite() {
        let ticks = [
            sample_tick(0, 100.0),
            sample_tick(100, 200.0),
            sample_tick(150, f64::NAN),
            sample_tick(200, 300.0),
        ];
        assert_eq!(throughput_at_or_before(&ticks, -1.0), None);
        assert_eq!(throughput_at_or_before(&ticks, 50.0), Some(100.0));
        assert_eq!(throughput_at_or_before(&ticks, 160.0), Some(200.0));
        assert_eq!(throughput_at_or_before(&ticks, 250.0), Some(300.0));
        assert_eq!(throughput_at_or_before(&ticks, f64::NAN), None);

        let samples = [
            sample_temp(0, Some(30.0)),
            sample_temp(100, None),
            sample_temp(200, Some(45.0)),
        ];
        assert_eq!(temperature_at_or_before(&samples, 50.0), Some(30.0));
        assert_eq!(temperature_at_or_before(&samples, 150.0), Some(30.0));
        assert_eq!(temperature_at_or_before(&samples, 250.0), Some(45.0));
        assert_eq!(temperature_at_or_before(&samples, -5.0), None);

        assert_eq!(latest_tick(&ticks), Some((200.0, 300.0)));
        assert_eq!(latest_temperature(&samples), Some((200.0, 45.0)));
    }

    #[test]
    fn hud_text_formats_placeholders_and_values() {
        assert_eq!(
            format_hud_text(None, None, None),
            "t=--.-s  |  Throughput --.- MB/s  |  Temp --.- °C"
        );
        assert_eq!(
            format_hud_text(Some(1500.0), Some(1234.5), Some(45.5)),
            "t=1.5s  |  Throughput 1,234.5 MB/s  |  Temp 45.5 °C"
        );
        assert_eq!(
            format_hud_text(Some(5478.81), Some(5478.81), Some(47.0)),
            "t=5.5s  |  Throughput 5,478.8 MB/s  |  Temp 47.0 °C"
        );
    }
}
