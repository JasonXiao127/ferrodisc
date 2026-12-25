//! Segmented capsule selector widget.

use crate::fonts::ui_font;
use crate::theme::{CORNER_PILL, ThemeColors};
use egui::{
    Align2, Color32, FontId, Key, Painter, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};

const SEGMENT_HEIGHT: f32 = 24.0;
const CONTAINER_PAD: f32 = 2.0;
const TEXT_PAD_X: f32 = 12.0;
const MIN_SEGMENT_WIDTH: f32 = 32.0;
const FONT_SIZE: f32 = 12.5;

/// Paint a horizontal segmented capsule control.
///
/// The selected segment uses an elevated neutral pill fill (no blue outline).
/// Returns `true` only when the selected value changed this frame.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    id_salt: &str,
    options: &[(&str, T)],
    selected: &mut T,
    accessible_label: &str,
    c: &ThemeColors,
) -> bool {
    if options.is_empty() {
        return false;
    }

    let font = ui_font(FONT_SIZE);
    let measure_painter = ui.painter().clone();
    let mut seg_widths = Vec::with_capacity(options.len());
    let mut total_width = CONTAINER_PAD * 2.0;
    for (label, _) in options {
        let width = segment_width(&measure_painter, label, &font);
        seg_widths.push(width);
        total_width += width;
    }

    let (outer_rect, _) = ui.allocate_exact_size(vec2(total_width, SEGMENT_HEIGHT), Sense::hover());
    let inner_height = SEGMENT_HEIGHT - CONTAINER_PAD * 2.0;
    let mut seg_rects: Vec<Rect> = Vec::with_capacity(options.len());
    let mut cursor_x = outer_rect.left() + CONTAINER_PAD;
    for width in &seg_widths {
        let seg_rect = Rect::from_min_size(
            pos2(cursor_x, outer_rect.top() + CONTAINER_PAD),
            vec2(*width, inner_height),
        );
        seg_rects.push(seg_rect);
        cursor_x += *width;
    }

    let mut changed = false;
    let mut responses: Vec<Response> = Vec::with_capacity(options.len());
    for (index, ((_, value), seg_rect)) in options.iter().zip(seg_rects.iter().copied()).enumerate()
    {
        let is_selected = *value == *selected;
        let id = ui.scope_id().with((id_salt, index));
        let response = ui.interact(seg_rect, id, Sense::click());
        let keyboard_activate = response.has_focus()
            && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
        if response.clicked() || keyboard_activate {
            response.request_focus();
            if !is_selected {
                *selected = *value;
                changed = true;
            }
        }
        responses.push(response);
    }

    let painter = ui.painter_at(outer_rect);
    painter.rect_filled(outer_rect, CORNER_PILL, c.inset_track);
    painter.rect_stroke(
        outer_rect,
        CORNER_PILL,
        Stroke::new(1.0, c.hairline),
        StrokeKind::Inside,
    );

    for ((label, value), (seg_rect, response)) in options
        .iter()
        .zip(seg_rects.iter().copied().zip(responses.iter()))
    {
        let label: &str = label;
        let is_selected = *value == *selected;
        if is_selected {
            painter.rect_filled(seg_rect, CORNER_PILL, c.active_pill);
        } else if response.hovered() {
            painter.rect_filled(seg_rect, CORNER_PILL, c.bg_card_hover);
        }
        let text_color = if is_selected {
            c.text_primary
        } else {
            c.text_secondary
        };
        painter.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            label,
            font.clone(),
            text_color,
        );
        if response.has_focus() {
            crate::widgets::focus_ring(ui, seg_rect, CORNER_PILL, c);
        }
        let accessible = option_accessible_label(accessible_label, label);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::RadioButton,
                true,
                is_selected,
                accessible.clone(),
            )
        });
    }

    changed
}

fn segment_width(painter: &Painter, label: &str, font: &FontId) -> f32 {
    let text_w = painter
        .layout_no_wrap(label.to_string(), font.clone(), Color32::WHITE)
        .size()
        .x;
    segment_width_for_text(text_w)
}

fn segment_width_for_text(text_width: f32) -> f32 {
    (text_width + TEXT_PAD_X * 2.0).max(MIN_SEGMENT_WIDTH)
}

fn option_accessible_label(accessible_label: &str, label: &str) -> String {
    format!("{accessible_label}: {label}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_accessible_label_combines_group_and_option() {
        assert_eq!(
            option_accessible_label("Tab", "Benchmark"),
            "Tab: Benchmark"
        );
        assert_eq!(
            option_accessible_label("Aggregate", "Best"),
            "Aggregate: Best"
        );
    }

    #[test]
    fn segment_metrics_snap_to_four_point_grid() {
        const GRID: [f32; 11] = [
            4.0, 8.0, 12.0, 16.0, 20.0, 24.0, 32.0, 36.0, 44.0, 56.0, 72.0,
        ];
        assert!(GRID.contains(&SEGMENT_HEIGHT));
        assert_eq!(SEGMENT_HEIGHT, 24.0);
        assert_eq!(TEXT_PAD_X, 12.0);
        assert_eq!(MIN_SEGMENT_WIDTH, 32.0);
        assert_eq!(segment_width_for_text(0.0), 32.0);
        assert_eq!(segment_width_for_text(40.0), 64.0);
    }
}
