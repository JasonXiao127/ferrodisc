//! Visual design tokens and egui theme application for ferroDisc.
//!
//! The "Obsidian Hairline" palette uses tonal elevation instead of bright
//! outlines, strict data-accent separation, and a 4-pt spacing grid.

use egui::{Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Accent, surface, and status colors for one UI theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeColors {
    pub bg_canvas: Color32,
    pub bg_panel: Color32,
    pub bg_card: Color32,
    pub bg_card_hover: Color32,
    pub bg_selected: Color32,
    pub inset_track: Color32,
    pub active_pill: Color32,
    pub border_subtle: Color32,
    pub hairline: Color32,
    pub row_divider: Color32,
    pub border_focus: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent_read: Color32,
    pub accent_write: Color32,
    pub accent_mix: Color32,
    pub status_good: Color32,
    pub status_caution: Color32,
    pub status_critical: Color32,
    pub thermal_low: Color32,
    pub thermal_mid: Color32,
    pub thermal_high: Color32,
    pub delta_good: Color32,
    pub scrim: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    let red = ((hex >> 16) & 0xFF) as u8;
    let green = ((hex >> 8) & 0xFF) as u8;
    let blue = (hex & 0xFF) as u8;
    Color32::from_rgb(red, green, blue)
}

const fn rgba(red: u8, green: u8, blue: u8, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied_const(red, green, blue, alpha)
}

/// Dark theme (default) "Obsidian Hairline" tokens.
pub const DARK: ThemeColors = ThemeColors {
    bg_canvas: rgb(0x090C11),
    bg_panel: rgb(0x0D1118),
    bg_card: rgb(0x121721),
    bg_card_hover: rgb(0x171E2B),
    bg_selected: rgb(0x172235),
    inset_track: rgb(0x19202D),
    active_pill: rgb(0x243044),
    border_subtle: rgba(255, 255, 255, 15),
    hairline: rgba(255, 255, 255, 15),
    row_divider: rgba(255, 255, 255, 10),
    border_focus: rgb(0x4C8DFF),
    text_primary: rgb(0xF1F5F9),
    text_secondary: rgb(0x94A3B8),
    text_muted: rgb(0x64748B),
    accent_read: rgb(0x4C8DFF),
    accent_write: rgb(0xA78BFA),
    accent_mix: rgb(0x2DD4BF),
    status_good: rgb(0x22C55E),
    status_caution: rgb(0xF59E0B),
    status_critical: rgb(0xEF4444),
    thermal_low: rgb(0xF59E0B),
    thermal_mid: rgb(0xF97316),
    thermal_high: rgb(0xEF4444),
    delta_good: rgb(0x22C55E),
    scrim: rgba(0, 0, 0, 140),
};

/// Light theme "Obsidian Hairline" tokens.
pub const LIGHT: ThemeColors = ThemeColors {
    bg_canvas: rgb(0xF5F6F8),
    bg_panel: rgb(0xFFFFFF),
    bg_card: rgb(0xFFFFFF),
    bg_card_hover: rgb(0xF1F5F9),
    bg_selected: rgb(0xE0ECFF),
    inset_track: rgb(0xEEF1F5),
    active_pill: rgb(0xFFFFFF),
    border_subtle: rgba(15, 23, 42, 20),
    hairline: rgba(15, 23, 42, 20),
    row_divider: rgba(15, 23, 42, 10),
    border_focus: rgb(0x4C8DFF),
    text_primary: rgb(0x0F172A),
    text_secondary: rgb(0x475569),
    text_muted: rgb(0x94A3B8),
    accent_read: rgb(0x4C8DFF),
    accent_write: rgb(0xA78BFA),
    accent_mix: rgb(0x2DD4BF),
    status_good: rgb(0x16A34A),
    status_caution: rgb(0xD97706),
    status_critical: rgb(0xDC2626),
    thermal_low: rgb(0xF59E0B),
    thermal_mid: rgb(0xF97316),
    thermal_high: rgb(0xEF4444),
    delta_good: rgb(0x15803D),
    scrim: rgba(0, 0, 0, 140),
};

/// Selected theme mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Dark => "Dark",
            ThemeMode::Light => "Light",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        }
    }
}

/// Resolve the full token set for `mode`.
pub fn colors(mode: ThemeMode) -> ThemeColors {
    match mode {
        ThemeMode::Dark => DARK,
        ThemeMode::Light => LIGHT,
    }
}

/// Format a color as uppercase `#RRGGBB` (useful for diagnostics and tests).
pub fn color_to_hex(color: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
}

/// Window and layout dimensions snapped to the 4-pt grid.
pub const WINDOW_WIDTH: f32 = 1220.0;
pub const WINDOW_HEIGHT: f32 = 780.0;
pub const MIN_WINDOW_WIDTH: f32 = 960.0;
pub const MIN_WINDOW_HEIGHT: f32 = 640.0;
pub const OUTER_MARGIN: f32 = 12.0;
pub const CARD_GAP: f32 = 8.0;
pub const CARD_PADDING_X: f32 = 12.0;
pub const CARD_PADDING_Y: f32 = 8.0;
pub const RAIL_WIDTH: f32 = 256.0;
pub const RAIL_HEADER_HEIGHT: f32 = 36.0;
pub const RAIL_FOOTER_HEIGHT: f32 = 32.0;
pub const HEADER_HEIGHT: f32 = 56.0;
pub const BANNER_HEIGHT: f32 = 36.0;
pub const CONTROL_STRIP_HEIGHT: f32 = 36.0;
pub const DRIVE_CARD_HEIGHT: f32 = 72.0;
pub const RESULTS_ROW_HEIGHT: f32 = 44.0;
pub const TOOLTIP_DELAY_S: f32 = 0.3;
pub const POPUP_SHADOW_ALPHA: u8 = 115;

/// Corner radii: cards `6 px`, controls `4 px`, pills `999 px`.
pub const CARD_RADIUS_PX: f32 = 6.0;
pub const CONTROL_RADIUS_PX: f32 = 4.0;
pub const PILL_RADIUS_PX: f32 = 999.0;
pub const CORNER_CARD: CornerRadius = CornerRadius::same(6);
pub const CORNER_CONTROL: CornerRadius = CornerRadius::same(4);
pub const CORNER_PILL: CornerRadius = CornerRadius::same(255);

/// Type scale from `docs/ui-spec.md` Section 7.2.
pub const FONT_PRIMARY_BENCH_PX: f32 = 20.0;
pub const FONT_KPI_HERO_PX: f32 = 22.0;
pub const FONT_HEADER_TITLE_PX: f32 = 16.0;
pub const FONT_SECTION_TITLE_PX: f32 = 13.0;
pub const FONT_BODY_PX: f32 = 12.5;
pub const FONT_UNIT_PX: f32 = 11.0;

/// Soft modal/popover shadow: offset `[0, 8]`, blur `24`, black `@ 45%`.
pub fn soft_shadow() -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(POPUP_SHADOW_ALPHA),
    }
}

/// Build the [`Visuals`] for `mode` using the tonal palette.
pub fn visuals(mode: ThemeMode) -> Visuals {
    let c = colors(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };
    visuals.dark_mode = matches!(mode, ThemeMode::Dark);
    visuals.override_text_color = Some(c.text_primary);
    visuals.panel_fill = c.bg_canvas;
    visuals.window_fill = c.bg_card;
    visuals.window_stroke = Stroke::new(1.0, c.hairline);
    visuals.window_corner_radius = CORNER_CARD;
    visuals.menu_corner_radius = CORNER_CARD;
    visuals.window_shadow = soft_shadow();
    visuals.popup_shadow = soft_shadow();
    visuals.extreme_bg_color = c.inset_track;
    visuals.faint_bg_color = c.bg_card_hover;
    visuals.hyperlink_color = c.border_focus;
    visuals.warn_fg_color = c.status_caution;
    visuals.error_fg_color = c.status_critical;
    visuals.selection.bg_fill = c.bg_selected;
    visuals.selection.stroke = Stroke::new(1.0, c.border_focus);

    visuals.widgets.noninteractive.bg_fill = c.bg_card;
    visuals.widgets.noninteractive.weak_bg_fill = c.bg_panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, c.hairline);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, c.text_primary);
    visuals.widgets.noninteractive.corner_radius = CORNER_CONTROL;

    visuals.widgets.inactive.bg_fill = c.bg_card;
    visuals.widgets.inactive.weak_bg_fill = c.bg_card;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, c.hairline);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, c.text_primary);
    visuals.widgets.inactive.corner_radius = CORNER_CONTROL;

    visuals.widgets.hovered.bg_fill = c.bg_card_hover;
    visuals.widgets.hovered.weak_bg_fill = c.bg_card_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, c.hairline);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, c.text_primary);
    visuals.widgets.hovered.corner_radius = CORNER_CONTROL;

    visuals.widgets.active.bg_fill = c.active_pill;
    visuals.widgets.active.weak_bg_fill = c.active_pill;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, c.hairline);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, c.text_primary);
    visuals.widgets.active.corner_radius = CORNER_CONTROL;

    visuals.widgets.open.bg_fill = c.bg_card;
    visuals.widgets.open.weak_bg_fill = c.bg_card;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, c.hairline);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, c.text_primary);
    visuals.widgets.open.corner_radius = CORNER_CONTROL;

    visuals
}

/// Configure both text styles and 4-pt grid spacing for the requested mode.
fn style_for(mode: ThemeMode) -> egui::Style {
    let c = colors(mode);
    let mut style = egui::Style {
        visuals: visuals(mode),
        ..egui::Style::default()
    };
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 4.0);
    style.spacing.window_margin = egui::Margin::same(12);
    style.spacing.menu_margin = egui::Margin::symmetric(8, 8);
    style.spacing.interact_size = egui::vec2(36.0, 24.0);
    style.spacing.scroll.floating = true;
    style.spacing.scroll.bar_width = 6.0;
    style.interaction.tooltip_delay = TOOLTIP_DELAY_S;
    style.animation_time = 0.15;
    let mut text_styles = BTreeMap::new();
    text_styles.insert(
        TextStyle::Heading,
        FontId::new(FONT_HEADER_TITLE_PX, FontFamily::Proportional),
    );
    text_styles.insert(
        TextStyle::Body,
        FontId::new(FONT_BODY_PX, FontFamily::Proportional),
    );
    text_styles.insert(
        TextStyle::Button,
        FontId::new(FONT_BODY_PX, FontFamily::Proportional),
    );
    text_styles.insert(
        TextStyle::Small,
        FontId::new(FONT_UNIT_PX, FontFamily::Monospace),
    );
    text_styles.insert(
        TextStyle::Monospace,
        FontId::new(FONT_BODY_PX, FontFamily::Monospace),
    );
    style.text_styles = text_styles;
    style.visuals.override_text_color = Some(c.text_primary);
    style
}

/// Apply the palette, spacing, radii, and type scale to an egui context.
pub fn apply(ctx: &egui::Context, mode: ThemeMode) {
    let egui_theme = match mode {
        ThemeMode::Dark => egui::Theme::Dark,
        ThemeMode::Light => egui::Theme::Light,
    };
    ctx.set_theme(egui_theme);
    ctx.set_style_of(egui_theme, style_for(mode));
    ctx.set_style_of(
        match mode {
            ThemeMode::Dark => egui::Theme::Light,
            ThemeMode::Light => egui::Theme::Dark,
        },
        style_for(mode.toggled()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_tokens_match_obsidian_hairline_values() {
        assert_eq!(color_to_hex(DARK.bg_canvas), "#090C11");
        assert_eq!(color_to_hex(DARK.bg_panel), "#0D1118");
        assert_eq!(color_to_hex(DARK.bg_card), "#121721");
        assert_eq!(color_to_hex(DARK.bg_card_hover), "#171E2B");
        assert_eq!(color_to_hex(DARK.bg_selected), "#172235");
        assert_eq!(color_to_hex(DARK.inset_track), "#19202D");
        assert_eq!(color_to_hex(DARK.active_pill), "#243044");
        assert_eq!(DARK.hairline, rgba(255, 255, 255, 15));
        assert_eq!(DARK.row_divider, rgba(255, 255, 255, 10));
        assert_eq!(color_to_hex(DARK.accent_read), "#4C8DFF");
        assert_eq!(color_to_hex(DARK.accent_write), "#A78BFA");
        assert_eq!(color_to_hex(DARK.accent_mix), "#2DD4BF");
        assert_eq!(color_to_hex(DARK.thermal_low), "#F59E0B");
        assert_eq!(color_to_hex(DARK.thermal_mid), "#F97316");
        assert_eq!(color_to_hex(DARK.thermal_high), "#EF4444");
        assert_eq!(color_to_hex(DARK.status_critical), "#EF4444");
    }

    #[test]
    fn light_tokens_match_obsidian_hairline_values() {
        assert_eq!(color_to_hex(LIGHT.bg_canvas), "#F5F6F8");
        assert_eq!(color_to_hex(LIGHT.bg_panel), "#FFFFFF");
        assert_eq!(color_to_hex(LIGHT.bg_card), "#FFFFFF");
        assert_eq!(color_to_hex(LIGHT.inset_track), "#EEF1F5");
        assert_eq!(color_to_hex(LIGHT.active_pill), "#FFFFFF");
        assert_eq!(LIGHT.hairline, rgba(15, 23, 42, 20));
        assert_eq!(color_to_hex(LIGHT.delta_good), "#15803D");
        assert_eq!(color_to_hex(LIGHT.accent_read), "#4C8DFF");
        assert_eq!(color_to_hex(LIGHT.accent_write), "#A78BFA");
        assert_eq!(color_to_hex(LIGHT.accent_mix), "#2DD4BF");
    }

    #[test]
    fn data_accents_are_distinct_from_status_and_thermal_colors() {
        for palette in [DARK, LIGHT] {
            let accents = [
                palette.accent_read,
                palette.accent_write,
                palette.accent_mix,
            ];
            let statuses = [
                palette.status_good,
                palette.status_caution,
                palette.status_critical,
                palette.thermal_low,
                palette.thermal_mid,
                palette.thermal_high,
            ];
            for accent in accents {
                for status in statuses {
                    assert_ne!(accent, status);
                }
            }
            assert_ne!(palette.thermal_low, palette.accent_mix);
            assert_ne!(palette.thermal_mid, palette.accent_mix);
            assert_ne!(palette.thermal_high, palette.accent_mix);
        }
    }

    #[test]
    fn theme_style_uses_overlay_scrollbars_tooltips_and_soft_shadow() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let style = style_for(mode);
            assert!(style.spacing.scroll.floating);
            assert_eq!(style.spacing.scroll.bar_width, 6.0);
            assert_eq!(style.interaction.tooltip_delay, TOOLTIP_DELAY_S);
            let shadow = style.visuals.popup_shadow;
            assert_eq!(shadow.offset, [0, 8]);
            assert_eq!(shadow.blur, 24);
            assert_eq!(shadow.color.a(), POPUP_SHADOW_ALPHA);
        }
    }

    #[test]
    fn theme_modes_default_dark_and_toggle() {
        assert_eq!(ThemeMode::default(), ThemeMode::Dark);
        assert_eq!(ThemeMode::Dark.toggled(), ThemeMode::Light);
        assert_eq!(ThemeMode::Light.toggled(), ThemeMode::Dark);
        assert_eq!(colors(ThemeMode::Dark), DARK);
        assert_eq!(colors(ThemeMode::Light), LIGHT);
    }

    #[test]
    fn layout_constants_snap_to_four_point_grid() {
        const GRID: [f32; 11] = [
            4.0, 8.0, 12.0, 16.0, 20.0, 24.0, 32.0, 36.0, 44.0, 56.0, 72.0,
        ];
        for value in [
            OUTER_MARGIN,
            CARD_GAP,
            CARD_PADDING_X,
            CARD_PADDING_Y,
            RAIL_HEADER_HEIGHT,
            RAIL_FOOTER_HEIGHT,
            HEADER_HEIGHT,
            BANNER_HEIGHT,
            CONTROL_STRIP_HEIGHT,
            DRIVE_CARD_HEIGHT,
            RESULTS_ROW_HEIGHT,
        ] {
            assert!(GRID.contains(&value), "off-grid spacing value: {value}");
        }
        assert_eq!((WINDOW_WIDTH, WINDOW_HEIGHT), (1220.0, 780.0));
        assert_eq!((MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT), (960.0, 640.0));
        assert_eq!(RAIL_WIDTH, 256.0);
        assert_eq!(CARD_RADIUS_PX, 6.0);
        assert_eq!(CONTROL_RADIUS_PX, 4.0);
        assert_eq!(PILL_RADIUS_PX, 999.0);
    }
}
