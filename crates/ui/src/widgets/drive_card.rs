//! Left-rail drive card widget (`232 x 72 px`).
//!
//! Pure widget: never reads the clock and always paints deterministically from
//! the supplied [`DriveStatus`] and [`ThemeColors`].

use crate::fonts::{mono_font, ui_font};
use crate::state::DriveStatus;
use crate::theme::{CARD_PADDING_X, CARD_PADDING_Y, CORNER_CARD, CORNER_PILL, ThemeColors};
use crate::widgets::icons::{Icon, paint_icon};
use crate::widgets::{focus_ring, with_alpha};
use egui::{
    Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    pos2, vec2,
};
use ferrodisc_core::{BusType, HealthStatus, fmt_bytes_binary};

/// Fixed width of a drive card in logical pixels.
pub const DRIVE_CARD_WIDTH: f32 = 232.0;
/// Fixed height of a drive card in logical pixels.
pub const DRIVE_CARD_HEIGHT: f32 = 72.0;

const OFFLINE_ALPHA: u8 = 140;
const SELECTED_BAR_WIDTH: f32 = 3.0;
const CAPSULE_HEIGHT: f32 = 16.0;
const LIFE_BAR_HEIGHT: f32 = 2.0;
const LIFE_BAR_BOTTOM_INSET: f32 = 4.0;
const SPARKLINE_WIDTH: f32 = 36.0;
const SPARKLINE_HEIGHT: f32 = 14.0;
const SPARKLINE_GAP: f32 = 8.0;
const MIN_HEALTH_WIDTH_WITH_SPARKLINE: f32 = 24.0;
const INLINE_GAP: f32 = 8.0;

/// Paint a drive card inside `ui` and return its click response.
pub fn drive_card(
    ui: &mut Ui,
    status: &DriveStatus,
    selected: bool,
    c: &ThemeColors,
) -> egui::Response {
    let available = ui.available_width();
    let width = if available.is_finite() {
        DRIVE_CARD_WIDTH.min(available.max(1.0))
    } else {
        DRIVE_CARD_WIDTH
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, DRIVE_CARD_HEIGHT), Sense::click());
    if response.clicked() {
        response.request_focus();
    }

    let offline = status.offline;
    let hovered = response.hovered();
    let focused = response.has_focus();
    let painter = ui.painter_at(rect);

    let bg = if selected {
        c.bg_selected
    } else if hovered {
        c.bg_card_hover
    } else {
        c.bg_card
    };
    painter.rect_filled(rect, CORNER_CARD, fade(bg, offline));
    if !selected {
        painter.rect_stroke(
            rect,
            CORNER_CARD,
            Stroke::new(1.0, fade(c.hairline, offline)),
            StrokeKind::Inside,
        );
    }

    if selected {
        let bar = Rect::from_min_max(
            pos2(rect.left() + 2.0, rect.top() + CARD_PADDING_Y),
            pos2(
                rect.left() + 2.0 + SELECTED_BAR_WIDTH,
                rect.bottom() - CARD_PADDING_Y,
            ),
        );
        painter.rect_filled(bar, CornerRadius::same(2), fade(c.border_focus, offline));
    }

    let left = rect.left() + CARD_PADDING_X + if selected { 4.0 } else { 0.0 };
    let right = rect.right() - CARD_PADDING_X;
    let content_w = (right - left).max(0.0);
    let top = rect.top() + CARD_PADDING_Y;
    let row1_cy = top + 8.0;
    let row2_cy = top + 28.0;
    let row3_cy = top + 48.0;

    // Row 1: protocol capsule + model (+ OFFLINE pill when disconnected).
    let badge_font = mono_font(10.0);
    let badge_text = bus_label(status.drive.bus);
    let badge_w = (text_width(&painter, badge_text, &badge_font) + INLINE_GAP).min(content_w);
    let badge_rect = Rect::from_min_size(
        pos2(left, row1_cy - CAPSULE_HEIGHT * 0.5),
        vec2(badge_w.max(0.0), CAPSULE_HEIGHT),
    );
    painter.rect_filled(badge_rect, CORNER_PILL, fade(c.inset_track, offline));
    painter.rect_stroke(
        badge_rect,
        CORNER_PILL,
        Stroke::new(1.0, fade(c.hairline, offline)),
        StrokeKind::Inside,
    );
    painter.text(
        badge_rect.center(),
        Align2::CENTER_CENTER,
        badge_text,
        badge_font,
        fade(c.text_secondary, offline),
    );

    let offline_w = if offline {
        let pill_font = mono_font(8.5);
        let pill_w = (text_width(&painter, "OFFLINE", &pill_font) + INLINE_GAP).min(content_w);
        let pill_rect = Rect::from_min_size(
            pos2(right - pill_w, row1_cy - CAPSULE_HEIGHT * 0.5),
            vec2(pill_w, CAPSULE_HEIGHT),
        );
        painter.rect_filled(pill_rect, CORNER_PILL, c.inset_track);
        painter.rect_stroke(
            pill_rect,
            CORNER_PILL,
            Stroke::new(1.0, c.hairline),
            StrokeKind::Inside,
        );
        painter.text(
            pill_rect.center(),
            Align2::CENTER_CENTER,
            "OFFLINE",
            pill_font,
            c.text_secondary,
        );
        pill_w + INLINE_GAP
    } else {
        0.0
    };

    let model_font = ui_font(12.5);
    let model_left = left + badge_rect.width() + INLINE_GAP;
    let model_max = (right - offline_w - model_left).max(0.0);
    let model = elide_text(&painter, &status.drive.model, &model_font, model_max);
    if !model.is_empty() {
        painter.text(
            pos2(model_left, row1_cy),
            Align2::LEFT_CENTER,
            model.as_str(),
            model_font,
            fade(c.text_primary, offline),
        );
    }

    // Row 2: capacity + ellipsized primary mount path.
    let cap_font = mono_font(10.5);
    let capacity = fmt_bytes_binary(status.drive.capacity_bytes);
    let cap_w = text_width(&painter, &capacity, &cap_font);
    painter.text(
        pos2(left, row2_cy),
        Align2::LEFT_CENTER,
        capacity.as_str(),
        cap_font,
        fade(c.text_secondary, offline),
    );
    let mount_left = left + cap_w + INLINE_GAP;
    let mount_font = ui_font(10.5);
    let mount_max = (right - mount_left).max(0.0);
    let mount_raw = status
        .primary_mount_path()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "no mount".to_string());
    let mount = elide_text(&painter, &mount_raw, &mount_font, mount_max);
    if !mount.is_empty() {
        painter.text(
            pos2(mount_left, row2_cy),
            Align2::LEFT_CENTER,
            mount.as_str(),
            mount_font,
            fade(c.text_muted, offline),
        );
    }

    // Row 3: health percentage/label, idle temp sparkline, temp capsule.
    let life = status.life_remaining_percent();
    let health_font = mono_font(10.5);
    let health_text = life_label(status.health_label(), life);

    let temp_font = mono_font(10.0);
    let temp_text = temp_capsule_text(status.temp_celsius());
    let temp_text_w = text_width(&painter, &temp_text, &temp_font);
    let temp_cap_w = (10.0 + 4.0 + temp_text_w + 12.0).min(content_w);
    let temp_rect = Rect::from_min_size(
        pos2(right - temp_cap_w, row3_cy - CAPSULE_HEIGHT * 0.5),
        vec2(temp_cap_w, CAPSULE_HEIGHT),
    );
    let temp_col = fade(temp_color(status, c), offline);
    painter.rect_filled(temp_rect, CORNER_PILL, fade(c.inset_track, offline));
    painter.rect_stroke(
        temp_rect,
        CORNER_PILL,
        Stroke::new(1.0, fade(c.hairline, offline)),
        StrokeKind::Inside,
    );
    let icon_rect = Rect::from_center_size(
        pos2(temp_rect.left() + 10.0, temp_rect.center().y),
        vec2(9.0, 9.0),
    );
    paint_icon(&painter, Icon::Thermometer, icon_rect, temp_col);
    painter.text(
        pos2(temp_rect.left() + 17.0, temp_rect.center().y),
        Align2::LEFT_CENTER,
        temp_text.as_str(),
        temp_font,
        temp_col,
    );

    let spark_rect = sparkline_rect(row3_cy, temp_rect.left());
    let spark_points = sparkline_points(status.temp_history(), spark_rect);
    let show_sparkline = !spark_points.is_empty()
        && spark_rect.left() - SPARKLINE_GAP - left >= MIN_HEALTH_WIDTH_WITH_SPARKLINE;
    let health_max = if show_sparkline {
        (spark_rect.left() - SPARKLINE_GAP - left).max(0.0)
    } else {
        (temp_rect.left() - SPARKLINE_GAP - left).max(0.0)
    };
    let health_color = fade(health_color(status, c), offline);
    let health_drawn = elide_text(&painter, &health_text, &health_font, health_max);
    if !health_drawn.is_empty() {
        painter.text(
            pos2(left, row3_cy),
            Align2::LEFT_CENTER,
            health_drawn.as_str(),
            health_font,
            health_color,
        );
    }

    if show_sparkline {
        let spark_col = fade(temp_color(status, c), offline);
        let last = spark_points.last().copied();
        if spark_points.len() >= 2 {
            painter.add(egui::Shape::line(spark_points, Stroke::new(1.5, spark_col)));
        }
        if let Some(last) = last {
            painter.circle_filled(last, 1.5, spark_col);
        }
    }

    // Bottom edge: inset 2 px life-remaining bar (omitted when wear is unavailable).
    if let Some((track, fill_w, pct)) = life_bar_geometry(rect, life) {
        let track_alpha = if offline { 70 } else { 140 };
        let track_color = with_alpha(c.border_subtle, track_alpha);
        painter.rect_filled(track, CornerRadius::same(1), track_color);
        if fill_w > 0.0 {
            let fill = Rect::from_min_max(
                track.min,
                pos2(track.left() + fill_w.min(track.width()), track.bottom()),
            );
            painter.rect_filled(
                fill,
                CornerRadius::same(1),
                fade(life_bar_color(pct, c), offline),
            );
        }
    }

    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            true,
            selected,
            format!("Drive {}", status.drive.model),
        )
    });

    if focused && !selected {
        focus_ring(ui, rect, CORNER_CARD, c);
    }

    response
}

fn bus_label(bus: BusType) -> &'static str {
    match bus {
        BusType::Nvme => "NVME",
        BusType::Sata => "SATA",
        BusType::UsbBridge => "USB",
        BusType::Scsi => "SCSI",
        BusType::Virtual => "VFIRT",
        BusType::Unknown => "UNKN",
    }
}

fn fade(color: Color32, offline: bool) -> Color32 {
    if offline {
        with_alpha(color, OFFLINE_ALPHA)
    } else {
        color
    }
}

fn life_bar_color(remaining_percent: u8, c: &ThemeColors) -> Color32 {
    if remaining_percent <= 10 {
        c.status_critical
    } else if remaining_percent <= 25 {
        c.status_caution
    } else {
        c.status_good
    }
}

fn health_color(status: &DriveStatus, c: &ThemeColors) -> Color32 {
    if status.offline {
        return c.text_muted;
    }
    match status.health_status() {
        HealthStatus::Good => c.status_good,
        HealthStatus::Caution => c.status_caution,
        HealthStatus::Critical => c.status_critical,
        HealthStatus::Unknown => c.text_secondary,
    }
}

fn temp_color(status: &DriveStatus, c: &ThemeColors) -> Color32 {
    let Some(temp) = status.temp_celsius() else {
        return c.text_muted;
    };
    if let Some(smart) = status.smart.as_ref() {
        if let Some(crit) = smart.temp_crit_c.filter(|value| value.is_finite())
            && temp >= crit
        {
            return c.thermal_high;
        }
        if let Some(warn) = smart.temp_warn_c.filter(|value| value.is_finite())
            && temp >= warn
        {
            return c.thermal_mid;
        }
    }
    c.text_secondary
}

fn life_label(health: &str, life_remaining_percent: Option<u8>) -> String {
    match life_remaining_percent {
        Some(pct) => format!("{health} {pct}%"),
        None => health.to_string(),
    }
}

fn temp_capsule_text(temp_celsius: Option<f32>) -> String {
    match temp_celsius {
        Some(temp) => crate::ui_fmt::format_temp_short(temp),
        None => "-".to_string(),
    }
}

fn sparkline_rect(row_center_y: f32, temp_capsule_left: f32) -> Rect {
    let right = temp_capsule_left - SPARKLINE_GAP;
    let left = right - SPARKLINE_WIDTH;
    Rect::from_min_max(
        pos2(left, row_center_y - SPARKLINE_HEIGHT * 0.5),
        pos2(right, row_center_y + SPARKLINE_HEIGHT * 0.5),
    )
}

fn sparkline_points(samples: &[f32], rect: Rect) -> Vec<Pos2> {
    let finite: Vec<f32> = samples
        .iter()
        .copied()
        .filter(|sample| sample.is_finite())
        .collect();
    if finite.is_empty() {
        return Vec::new();
    }
    if finite.len() == 1 {
        return vec![rect.center()];
    }
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    for &sample in &finite {
        min = min.min(sample);
        max = max.max(sample);
    }
    let raw_span = max - min;
    let span = if raw_span.is_finite() {
        raw_span.max(1.0)
    } else {
        1.0
    };
    let mid = min + (max - min) * 0.5;
    let base = if mid.is_finite() {
        mid - span * 0.5
    } else {
        0.0
    };
    let pad_y = (rect.height() * 0.5).min(1.5);
    let top = rect.top() + pad_y;
    let bottom = rect.bottom() - pad_y;
    let inner_h = (bottom - top).max(0.0);
    let denom = finite.len() as f32 - 1.0;
    finite
        .iter()
        .enumerate()
        .map(|(index, &sample)| {
            let x = rect.left() + (index as f32 / denom) * rect.width();
            let normalized = ((sample - base) / span).clamp(0.0, 1.0);
            let y = bottom - normalized * inner_h;
            pos2(x, y)
        })
        .collect()
}

fn life_bar_geometry(card: Rect, remaining_percent: Option<u8>) -> Option<(Rect, f32, u8)> {
    let pct = remaining_percent?;
    let left = card.left() + CARD_PADDING_X;
    let right = (card.right() - CARD_PADDING_X).max(left);
    let bottom = card.bottom() - LIFE_BAR_BOTTOM_INSET;
    let top = bottom - LIFE_BAR_HEIGHT;
    let track = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
    let fill_w = track.width() * (f32::from(pct.min(100)) / 100.0);
    Some((track, fill_w, pct))
}

fn text_width(painter: &Painter, text: &str, font: &FontId) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    painter
        .layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
        .size()
        .x
}

fn elide_text(painter: &Painter, text: &str, font: &FontId, max_width: f32) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    if text_width(painter, text, font) <= max_width {
        return text.to_string();
    }
    let suffix = "...";
    let suffix_width = text_width(painter, suffix, font);
    if suffix_width > max_width {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push_str(suffix);
        if text_width(painter, &candidate, font) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push_str(suffix);
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{DARK, LIGHT};

    #[test]
    fn bus_labels_match_spec() {
        assert_eq!(bus_label(BusType::Nvme), "NVME");
        assert_eq!(bus_label(BusType::Sata), "SATA");
        assert_eq!(bus_label(BusType::UsbBridge), "USB");
        assert_eq!(bus_label(BusType::Scsi), "SCSI");
        assert_eq!(bus_label(BusType::Virtual), "VFIRT");
        assert_eq!(bus_label(BusType::Unknown), "UNKN");
    }

    #[test]
    fn life_bar_colors_follow_wear_thresholds() {
        assert_eq!(life_bar_color(0, &DARK), DARK.status_critical);
        assert_eq!(life_bar_color(10, &DARK), DARK.status_critical);
        assert_eq!(life_bar_color(11, &DARK), DARK.status_caution);
        assert_eq!(life_bar_color(25, &DARK), DARK.status_caution);
        assert_eq!(life_bar_color(26, &DARK), DARK.status_good);
        assert_eq!(life_bar_color(100, &LIGHT), LIGHT.status_good);
    }

    #[test]
    fn offline_fade_uses_55_percent_alpha() {
        assert_eq!(
            fade(DARK.text_primary, true),
            with_alpha(DARK.text_primary, 140)
        );
        assert_eq!(fade(DARK.text_primary, false), DARK.text_primary);
    }

    #[test]
    fn card_dimensions_match_four_point_grid() {
        assert_eq!(DRIVE_CARD_WIDTH, 232.0);
        assert_eq!(DRIVE_CARD_HEIGHT, 72.0);
        assert_eq!(DRIVE_CARD_HEIGHT, crate::theme::DRIVE_CARD_HEIGHT);
    }

    #[test]
    fn life_label_omits_percent_when_wear_is_unavailable() {
        assert_eq!(life_label("GOOD", Some(97)), "GOOD 97%");
        assert_eq!(life_label("CAUTION", None), "CAUTION");
        assert!(!life_label("CAUTION", None).contains('%'));
    }

    #[test]
    fn temp_capsule_text_drops_tenths() {
        assert_eq!(temp_capsule_text(Some(41.0)), "41 °C");
        assert_eq!(temp_capsule_text(Some(47.4)), "47 °C");
        assert_eq!(temp_capsule_text(None), "-");
    }

    #[test]
    fn life_bar_geometry_is_inset_and_omitted_without_wear() {
        let card = Rect::from_min_size(pos2(10.0, 20.0), vec2(DRIVE_CARD_WIDTH, DRIVE_CARD_HEIGHT));
        assert!(life_bar_geometry(card, None).is_none());
        let Some((track, fill_w, pct)) = life_bar_geometry(card, Some(80)) else {
            panic!("expected life bar geometry for available wear");
        };
        assert_eq!(pct, 80);
        assert!((track.left() - (card.left() + CARD_PADDING_X)).abs() < 1e-4);
        assert!((track.right() - (card.right() - CARD_PADDING_X)).abs() < 1e-4);
        assert!((track.height() - 2.0).abs() < 1e-4);
        assert!((track.bottom() - (card.bottom() - 4.0)).abs() < 1e-4);
        assert!(track.top() > card.top());
        assert!(track.bottom() < card.bottom());
        assert!((fill_w - track.width() * 0.8).abs() < 1e-3);
    }

    #[test]
    fn sparkline_points_ignore_non_finite_and_stay_in_bounds() {
        let rect = Rect::from_min_size(pos2(100.0, 44.0), vec2(SPARKLINE_WIDTH, SPARKLINE_HEIGHT));
        assert!(sparkline_points(&[], rect).is_empty());
        assert!(sparkline_points(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY], rect).is_empty());

        let points = sparkline_points(&[30.0, f32::NAN, 40.0, 35.0], rect);
        assert_eq!(points.len(), 3);
        assert!((points[0].x - rect.left()).abs() < 1e-4);
        assert!((points[2].x - rect.right()).abs() < 1e-4);
        for point in &points {
            assert!(point.x >= rect.left() - 1e-4 && point.x <= rect.right() + 1e-4);
            assert!(point.y >= rect.top() - 1e-4 && point.y <= rect.bottom() + 1e-4);
            assert!(point.x.is_finite() && point.y.is_finite());
        }

        let flat = sparkline_points(&[41.0, 41.0, 41.0], rect);
        assert_eq!(flat.len(), 3);
        for point in &flat {
            assert!(point.y.is_finite());
            assert!((point.y - rect.center().y).abs() < 1e-4);
        }

        let single = sparkline_points(&[41.0], rect);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0], rect.center());
    }

    #[test]
    fn sparkline_rect_is_compact_and_clears_temp_capsule() {
        let rect = sparkline_rect(56.0, 200.0);
        assert!((rect.width() - 36.0).abs() < 1e-4);
        assert!((rect.height() - 14.0).abs() < 1e-4);
        assert!((rect.right() - (200.0 - SPARKLINE_GAP)).abs() < 1e-4);
        assert!((rect.center().y - 56.0).abs() < 1e-4);
    }
}
