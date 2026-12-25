//! Horizontal proportional bar cell for benchmark result metrics.

use crate::fonts::mono_font;
use crate::theme::{CORNER_CONTROL, CORNER_PILL, ThemeColors};
use crate::widgets::with_alpha;
use egui::{Align2, Color32, FontId, Painter, Rect, Sense, Ui, pos2, vec2};

/// Height of one benchmark result row in logical pixels.
pub const BENCH_ROW_HEIGHT: f32 = 44.0;

const PAD_X: f32 = 12.0;
/// Extra right padding keeps wide bars' right-edge cap clear of the value/unit text.
const PAD_RIGHT: f32 = 16.0;
const PAD_BOTTOM: f32 = 6.0;
/// Minimum horizontal clearance between the cap and overlaid text or delta pill.
const CAP_CLEARANCE: f32 = 5.0;
const UPPER_LINE_CENTER_Y: f32 = 13.0;
const VALUE_FONT_PX: f32 = 18.0;
const MIN_VALUE_FONT_PX: f32 = 10.0;
const UNIT_FONT_PX: f32 = 10.5;
const UNIT_GAP: f32 = 4.0;
/// 75% of an opaque `text_primary` channel.
const FRACTION_ALPHA: u8 = 191;
const DELTA_FONT_PX: f32 = 9.5;
const DELTA_PILL_PAD_X: f32 = 4.0;
const DELTA_PILL_PAD_Y: f32 = 1.5;
const DELTA_PILL_ALPHA: u8 = 32;
/// 12% accent fill at rest and 20% on hover.
const FILL_ALPHA: u8 = 31;
const FILL_HOVER_ALPHA: u8 = 51;
const CAP_WIDTH: f32 = 2.0;
const CAP_ALPHA: u8 = 230;
const ANIMATION_TIME: f32 = 0.15;
const PENDING_DASH: &str = "\u{2014}";

/// One measured metric cell rendered as an inset proportional bar plus value text.
#[derive(Debug, Clone)]
pub struct BenchBarCell<'a> {
    pub value: Option<f64>,
    pub max: f64,
    pub text: &'a str,
    pub unit: &'a str,
    pub delta_percent: Option<f64>,
    pub accent: egui::Color32,
    pub accessible_label: String,
    /// Stable animation key derived from the row and Read/Write side, never the value text.
    pub animation_id: egui::Id,
}

/// Build the stable animation id for a result row side.
pub fn animation_id(ui: &Ui, row_index: usize, side: &'static str) -> egui::Id {
    ui.make_persistent_id(("bench_bar_anim", row_index, side))
}

/// Paint one benchmark result bar cell and return its hover response.
pub fn bench_bar_cell(ui: &mut Ui, cell: &BenchBarCell<'_>, c: &ThemeColors) -> egui::Response {
    let available = ui.available_width();
    let width = if available.is_finite() {
        available.max(48.0)
    } else {
        48.0
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, BENCH_ROW_HEIGHT), Sense::hover());
    let painter = ui.painter_at(rect);
    let hovered = response.hovered();

    if let Some(value) = cell.value {
        let target_fraction = fill_fraction(value, cell.max);
        let fraction = ui
            .ctx()
            .animate_value_with_time(cell.animation_id, target_fraction, ANIMATION_TIME)
            .clamp(0.0, 1.0);

        let track_color = if hovered {
            c.inset_track
        } else {
            with_alpha(c.inset_track, 220)
        };
        painter.rect_filled(rect, CORNER_CONTROL, track_color);

        let fill_w = rect.width() * fraction;

        let (integer_part, fraction_part) = split_value_text(cell.text);
        let max_text_width = (rect.width() - PAD_X - PAD_RIGHT).max(1.0);
        let unit_gap = if cell.unit.is_empty() { 0.0 } else { UNIT_GAP };

        let mut value_size = VALUE_FONT_PX;
        let mut unit_size = UNIT_FONT_PX;
        let mut value_font = mono_font(value_size);
        let mut unit_font = mono_font(unit_size);
        let mut integer_w = text_width(&painter, integer_part, &value_font);
        let mut fraction_w = text_width(&painter, fraction_part, &value_font);
        let mut unit_w = text_width(&painter, cell.unit, &unit_font);
        let mut value_w = integer_w + fraction_w;
        let mut total_w = value_w + unit_gap + unit_w;

        if total_w > max_text_width && total_w > 0.0 {
            let unit_reserve = unit_gap + unit_w;
            let available_for_value = max_text_width - unit_reserve;
            if available_for_value > 0.0 && value_w > 0.0 {
                let min_scale = (MIN_VALUE_FONT_PX / value_size).clamp(0.0, 1.0);
                let scale = (available_for_value / value_w).clamp(min_scale, 1.0);
                value_size *= scale;
                value_font = mono_font(value_size);
                integer_w = text_width(&painter, integer_part, &value_font);
                fraction_w = text_width(&painter, fraction_part, &value_font);
                value_w = integer_w + fraction_w;
                total_w = value_w + unit_gap + unit_w;
            }
            if total_w > max_text_width {
                let scale = (max_text_width / total_w).clamp(0.5, 1.0);
                value_size *= scale;
                unit_size *= scale;
                value_font = mono_font(value_size);
                unit_font = mono_font(unit_size);
                integer_w = text_width(&painter, integer_part, &value_font);
                fraction_w = text_width(&painter, fraction_part, &value_font);
                unit_w = text_width(&painter, cell.unit, &unit_font);
                value_w = integer_w + fraction_w;
                total_w = value_w + unit_gap + unit_w;
            }
        }

        let finite_delta = cell.delta_percent.filter(|delta| delta.is_finite());
        let value_center_y = if finite_delta.is_some() {
            rect.top() + UPPER_LINE_CENTER_Y
        } else {
            rect.center().y
        };
        let unit_center_y = value_center_y + 0.34 * (value_size - unit_size);

        let right_edge = rect.right() - PAD_RIGHT;
        let text_left = (right_edge - total_w).max(rect.left() + PAD_X);
        let text_right = text_left + total_w;

        let delta_visual = finite_delta.map(|delta| {
            let delta_text = format_delta_percent(delta);
            let delta_col = delta_color(delta, c);
            let mut delta_font = mono_font(DELTA_FONT_PX);
            let mut delta_text_size = text_size(&painter, &delta_text, &delta_font);
            let mut pill_size = vec2(
                delta_text_size.x + DELTA_PILL_PAD_X * 2.0,
                delta_text_size.y + DELTA_PILL_PAD_Y * 2.0,
            );
            if pill_size.x > max_text_width && delta_text_size.x > 0.0 {
                let available_text_w = (max_text_width - DELTA_PILL_PAD_X * 2.0).max(1.0);
                let scale = (available_text_w / delta_text_size.x).clamp(0.6, 1.0);
                delta_font = mono_font((DELTA_FONT_PX * scale).max(7.0));
                delta_text_size = text_size(&painter, &delta_text, &delta_font);
                pill_size = vec2(
                    delta_text_size.x + DELTA_PILL_PAD_X * 2.0,
                    delta_text_size.y + DELTA_PILL_PAD_Y * 2.0,
                );
            }
            let pill_rect = Rect::from_min_size(
                pos2(
                    rect.left() + PAD_X,
                    rect.bottom() - PAD_BOTTOM - pill_size.y,
                ),
                pill_size,
            );
            (delta_text, delta_col, delta_font, pill_rect)
        });
        let pill_rect = delta_visual.as_ref().map(|visual| visual.3);

        if fill_w > 0.0 {
            let fill_rect = Rect::from_min_size(rect.min, vec2(fill_w, rect.height()));
            let fill_alpha = if hovered {
                FILL_HOVER_ALPHA
            } else {
                FILL_ALPHA
            };
            painter.rect_filled(
                fill_rect,
                CORNER_CONTROL,
                with_alpha(cell.accent, fill_alpha),
            );
            let cap_w = CAP_WIDTH.min(fill_w);
            let cap_rect = Rect::from_min_max(
                pos2(fill_rect.right() - cap_w, rect.top()),
                pos2(fill_rect.right(), rect.bottom()),
            );
            let overlaps_text = total_w > 0.0
                && cap_rect.left() < text_right + CAP_CLEARANCE
                && cap_rect.right() > text_left - CAP_CLEARANCE;
            if !overlaps_text {
                let mut cap_bottom = cap_rect.bottom();
                if let Some(pill) = pill_rect
                    && cap_rect.left() < pill.right() + CAP_CLEARANCE
                    && cap_rect.right() > pill.left() - CAP_CLEARANCE
                {
                    cap_bottom = cap_bottom.min(pill.top() - CAP_CLEARANCE);
                }
                if cap_bottom > cap_rect.top() {
                    let clipped_cap =
                        Rect::from_min_max(cap_rect.min, pos2(cap_rect.right(), cap_bottom));
                    painter.rect_filled(
                        clipped_cap,
                        CORNER_CONTROL,
                        with_alpha(cell.accent, CAP_ALPHA),
                    );
                }
            }
        }

        let mut x = text_left;
        if !integer_part.is_empty() {
            painter.text(
                pos2(x, value_center_y),
                Align2::LEFT_CENTER,
                integer_part,
                value_font.clone(),
                c.text_primary,
            );
        }
        x += integer_w;
        if !fraction_part.is_empty() {
            painter.text(
                pos2(x, value_center_y),
                Align2::LEFT_CENTER,
                fraction_part,
                value_font,
                fraction_color(c),
            );
            x += fraction_w;
        }
        x += unit_gap;
        if !cell.unit.is_empty() {
            painter.text(
                pos2(x, unit_center_y),
                Align2::LEFT_CENTER,
                cell.unit,
                unit_font,
                c.text_muted,
            );
        }

        if let Some((delta_text, delta_col, delta_font, pill_rect)) = delta_visual {
            painter.rect_filled(
                pill_rect,
                CORNER_PILL,
                with_alpha(delta_col, DELTA_PILL_ALPHA),
            );
            painter.text(
                pill_rect.center(),
                Align2::CENTER_CENTER,
                delta_text,
                delta_font,
                delta_col,
            );
        }
    } else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            PENDING_DASH,
            mono_font(VALUE_FONT_PX),
            c.text_muted,
        );
    }

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, true, cell.accessible_label.clone())
    });
    response
}

/// Format a signed percentage delta such as `"+5.3%"`, `"-2.1%"`, or `"0.0%"`.
pub fn format_delta_percent(delta_percent: f64) -> String {
    let rounded = round_tenth(delta_percent);
    if rounded > 0.0 {
        format!("+{rounded:.1}%")
    } else if rounded < 0.0 {
        format!("{rounded:.1}%")
    } else {
        "0.0%".to_string()
    }
}

/// Split a formatted value such as `"5,478.8"` into its integer and fractional parts.
///
/// The decimal point stays with the fractional part: `("5,478", ".8")`.
fn split_value_text(text: &str) -> (&str, &str) {
    match text.find('.') {
        Some(index) => text.split_at(index),
        None => (text, ""),
    }
}

fn round_tenth(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let scaled = value * 10.0;
    if !scaled.is_finite() {
        return 0.0;
    }
    scaled.round() / 10.0
}

fn fill_fraction(value: f64, max: f64) -> f32 {
    if !value.is_finite() || !max.is_finite() || max <= 0.0 {
        return 0.0;
    }
    (value / max).clamp(0.0, 1.0) as f32
}

fn delta_color(delta: f64, c: &ThemeColors) -> Color32 {
    let rounded = round_tenth(delta);
    if rounded > 0.0 {
        c.delta_good
    } else if rounded < 0.0 {
        c.status_critical
    } else {
        c.text_muted
    }
}

fn fraction_color(c: &ThemeColors) -> Color32 {
    with_alpha(c.text_primary, FRACTION_ALPHA)
}

fn text_size(painter: &Painter, text: &str, font: &FontId) -> egui::Vec2 {
    if text.is_empty() {
        return egui::Vec2::ZERO;
    }
    painter
        .layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
        .size()
}

fn text_width(painter: &Painter, text: &str, font: &FontId) -> f32 {
    text_size(painter, text, font).x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{DARK, LIGHT};

    #[test]
    fn format_delta_percent_formats_signs_and_rounding() {
        assert_eq!(format_delta_percent(5.26), "+5.3%");
        assert_eq!(format_delta_percent(-2.14), "-2.1%");
        assert_eq!(format_delta_percent(0.0), "0.0%");
        assert_eq!(format_delta_percent(-0.0), "0.0%");
        assert_eq!(format_delta_percent(0.04), "0.0%");
        assert_eq!(format_delta_percent(-0.04), "0.0%");
        assert_eq!(format_delta_percent(f64::NAN), "0.0%");
        assert_eq!(format_delta_percent(f64::INFINITY), "0.0%");
        assert_eq!(format_delta_percent(f64::NEG_INFINITY), "0.0%");
    }

    #[test]
    fn split_value_text_keeps_decimal_point_with_fraction() {
        assert_eq!(split_value_text("5,478.8"), ("5,478", ".8"));
        assert_eq!(split_value_text("0.0"), ("0", ".0"));
        assert_eq!(split_value_text("918"), ("918", ""));
        assert_eq!(split_value_text(""), ("", ""));
        assert_eq!(split_value_text(".5"), ("", ".5"));
        assert_eq!(split_value_text("5."), ("5", "."));
    }

    #[test]
    fn fill_fraction_clamps_and_handles_invalid_inputs() {
        assert_eq!(fill_fraction(50.0, 100.0), 0.5);
        assert_eq!(fill_fraction(150.0, 100.0), 1.0);
        assert_eq!(fill_fraction(-10.0, 100.0), 0.0);
        assert_eq!(fill_fraction(10.0, 0.0), 0.0);
        assert_eq!(fill_fraction(10.0, -5.0), 0.0);
        assert_eq!(fill_fraction(f64::NAN, 100.0), 0.0);
        assert_eq!(fill_fraction(10.0, f64::INFINITY), 0.0);
        assert_eq!(fill_fraction(10.0, f64::NAN), 0.0);
    }

    #[test]
    fn delta_color_uses_theme_delta_tokens() {
        for palette in [DARK, LIGHT] {
            assert_eq!(delta_color(1.0, &palette), palette.delta_good);
            assert_eq!(delta_color(-1.0, &palette), palette.status_critical);
            assert_eq!(delta_color(0.0, &palette), palette.text_muted);
            assert_eq!(delta_color(0.01, &palette), palette.text_muted);
            assert_eq!(delta_color(-0.01, &palette), palette.text_muted);
            assert_eq!(delta_color(f64::NAN, &palette), palette.text_muted);
        }
    }

    #[test]
    fn fraction_color_uses_three_quarter_alpha() {
        let color = fraction_color(&DARK);
        assert_eq!(color, with_alpha(DARK.text_primary, FRACTION_ALPHA));
        assert_eq!(color.a(), FRACTION_ALPHA);
    }

    #[test]
    fn bench_row_height_is_forty_four() {
        assert_eq!(BENCH_ROW_HEIGHT, 44.0);
    }

    #[test]
    fn animation_id_is_stable_for_row_and_side_regardless_of_value_text() {
        let ctx = egui::Context::default();
        let mut captured: Vec<egui::Id> = Vec::new();
        for _ in 0..2 {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                captured.push(animation_id(ui, 2, "read"));
                captured.push(animation_id(ui, 2, "write"));
                captured.push(animation_id(ui, 3, "read"));
            });
            output.drop_without_applying_deltas();
        }
        assert_eq!(captured.len(), 6);
        assert_eq!(captured[0], captured[3]);
        assert_eq!(captured[1], captured[4]);
        assert_ne!(captured[0], captured[1]);
        assert_ne!(captured[0], captured[2]);
    }
}
