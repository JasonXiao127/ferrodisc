//! Custom-painted UI widgets and vector icons shared by the ferroDisc shell.

pub mod banner;
pub mod bench_bar_cell;
pub mod drive_card;
pub mod icons;
pub mod segmented;
pub mod smart_help;
pub mod telemetry_plots;

use crate::theme::{CORNER_CONTROL, FONT_BODY_PX, ThemeColors};
use egui::{
    Color32, CornerRadius, FontId, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

/// Apply `alpha` (0-255) to `color`, preserving its RGB channels.
pub fn with_alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// Draw the shared `2 px` focus ring (`border_focus`) inside `rect`.
pub fn focus_ring(ui: &Ui, rect: Rect, radius: CornerRadius, c: &ThemeColors) {
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(2.0, c.border_focus),
        StrokeKind::Inside,
    );
}

/// Whether a focused custom widget should activate on Enter or Space.
pub fn activate_on_key(ui: &Ui, response: &Response) -> bool {
    response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        })
}

/// Pointer click or keyboard Enter/Space activation for custom-painted controls.
pub fn activated(ui: &Ui, response: &Response) -> bool {
    response.clicked() || activate_on_key(ui, response)
}

/// A compact `28 x 24 px` icon button with AccessKit labeling and focus ring.
///
/// Icons are painted by [`icons::paint_icon`]; no Unicode glyphs are used.
pub fn icon_button(ui: &mut Ui, icon: icons::Icon, label: &str, c: &ThemeColors) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(28.0, 24.0), Sense::click());
    let fill = if response.is_pointer_button_down_on() {
        c.bg_selected
    } else if response.hovered() {
        c.bg_card_hover
    } else {
        c.bg_card
    };
    let border = if response.has_focus() {
        Stroke::new(2.0, c.border_focus)
    } else {
        Stroke::new(1.0, c.border_subtle)
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CORNER_CONTROL, fill);
    painter.rect_stroke(rect, CORNER_CONTROL, border, StrokeKind::Inside);
    let icon_rect = Rect::from_center_size(
        rect.center(),
        egui::vec2(icons::ICON_SIZE, icons::ICON_SIZE),
    );
    let icon_color = if response.hovered() || response.has_focus() {
        c.text_primary
    } else {
        c.text_secondary
    };
    icons::paint_icon(&painter, icon, icon_rect, icon_color);
    let accessible = label.to_string();
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, accessible.clone()));
    if response.clicked() {
        response.request_focus();
    }
    response.on_hover_text(label)
}

/// A compact `28 px` tall button with a painted icon followed by a text label.
///
/// Disabled buttons still attach an AccessKit label with `enabled = false`.
pub fn icon_text_button(
    ui: &mut Ui,
    icon: icons::Icon,
    label: &str,
    enabled: bool,
    accent: Color32,
    c: &ThemeColors,
) -> Response {
    let text_color = if enabled {
        c.text_primary
    } else {
        c.text_muted
    };
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(
        label.to_string(),
        FontId::proportional(FONT_BODY_PX),
        text_color,
    );
    let text_size = galley.size();
    let size = vec2(
        (12.0 + icons::ICON_SIZE + 6.0 + text_size.x + 12.0).max(36.0),
        28.0,
    );
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let fill = if !enabled {
        c.bg_card
    } else if response.is_pointer_button_down_on() {
        c.bg_selected
    } else if response.hovered() {
        c.bg_card_hover
    } else {
        c.bg_card
    };
    let border = if response.has_focus() {
        Stroke::new(2.0, c.border_focus)
    } else {
        Stroke::new(1.0, c.border_subtle)
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CORNER_CONTROL, fill);
    painter.rect_stroke(rect, CORNER_CONTROL, border, StrokeKind::Inside);
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + 12.0 + icons::ICON_SIZE * 0.5, rect.center().y),
        vec2(icons::ICON_SIZE, icons::ICON_SIZE),
    );
    let icon_color = if enabled { accent } else { c.text_muted };
    icons::paint_icon(&painter, icon, icon_rect, icon_color);
    let text_pos = pos2(icon_rect.right() + 6.0, rect.center().y - text_size.y * 0.5);
    painter.galley(text_pos, galley, text_color);
    let accessible = label.to_string();
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, accessible.clone()));
    if enabled && response.clicked() {
        response.request_focus();
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_alpha_preserves_rgb_and_sets_alpha() {
        let opaque = Color32::from_rgb(0x3B, 0x82, 0xF6);
        assert_eq!(with_alpha(opaque, 255), opaque);
        assert_eq!(with_alpha(opaque, 51).a(), 51);
        assert_eq!(with_alpha(opaque, 0).a(), 0);
    }
}
