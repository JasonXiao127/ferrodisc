//! `14 x 14 px` vector icon primitives painted with `egui::Painter`.
//!
//! Every glyph is drawn from lines, arcs, and filled polygons so the UI never
//! depends on Unicode symbols or emoji fonts.

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2, vec2};

/// Nominal icon box size in logical pixels.
pub const ICON_SIZE: f32 = 14.0;

/// Vector icons used across the ferroDisc shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Play,
    Stop,
    Refresh,
    Eye,
    EyeOff,
    Copy,
    Export,
    Sun,
    Moon,
    Gear,
    Shield,
    Alert,
    Thermometer,
    Close,
}

impl Icon {
    /// All icons, useful for snapshot/accessibility coverage tests.
    pub const ALL: [Icon; 14] = [
        Icon::Play,
        Icon::Stop,
        Icon::Refresh,
        Icon::Eye,
        Icon::EyeOff,
        Icon::Copy,
        Icon::Export,
        Icon::Sun,
        Icon::Moon,
        Icon::Gear,
        Icon::Shield,
        Icon::Alert,
        Icon::Thermometer,
        Icon::Close,
    ];
}

fn map_rect(rect: Rect) -> (Pos2, f32) {
    let side = rect.width().min(rect.height()).max(1.0);
    let scale = side / ICON_SIZE;
    let origin = rect.center() - vec2(side * 0.5, side * 0.5);
    (origin, scale)
}

fn point(origin: Pos2, scale: f32, x: f32, y: f32) -> Pos2 {
    origin + vec2(x * scale, y * scale)
}

fn stroke(scale: f32, color: Color32) -> Stroke {
    Stroke::new((1.5 * scale).max(1.0), color)
}

fn polyline(painter: &Painter, points: &[Pos2], stroke: Stroke) {
    if points.len() >= 2 {
        painter.add(Shape::line(points.to_vec(), stroke));
    }
}

fn arc_points(
    center: Pos2,
    radius: f32,
    start_deg: f32,
    end_deg: f32,
    segments: usize,
) -> Vec<Pos2> {
    let mut points = Vec::with_capacity(segments + 1);
    if segments == 0 {
        return points;
    }
    for step in 0..=segments {
        let t = step as f32 / segments as f32;
        let angle = (start_deg + (end_deg - start_deg) * t).to_radians();
        points.push(center + vec2(angle.cos() * radius, angle.sin() * radius));
    }
    points
}

fn paint_play(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let points = vec![
        point(origin, scale, 4.0, 2.5),
        point(origin, scale, 11.5, 7.0),
        point(origin, scale, 4.0, 11.5),
    ];
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

fn paint_stop(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let min = point(origin, scale, 3.0, 3.0);
    let max = point(origin, scale, 11.0, 11.0);
    let rect = Rect::from_min_max(min, max);
    painter.rect_filled(rect, egui::CornerRadius::same(1), color);
}

fn paint_refresh(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let center = point(origin, scale, 7.0, 7.0);
    let radius = 5.0 * scale;
    let stroke = stroke(scale, color);
    let arc = arc_points(center, radius, 40.0, 320.0, 24);
    polyline(painter, &arc, stroke);
    if let Some(end) = arc.last().copied() {
        let tangent = (-50.0f32).to_radians();
        let head = 2.6 * scale;
        let back = end;
        let left = back + vec2(tangent.cos() * head, tangent.sin() * head);
        let right = back
            + vec2(
                (tangent + std::f32::consts::FRAC_PI_2).cos() * head,
                (tangent + std::f32::consts::FRAC_PI_2).sin() * head,
            );
        polyline(painter, &[left, end, right], stroke);
    }
}

fn paint_eye(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let stroke = stroke(scale, color);
    let upper = arc_points(
        point(origin, scale, 7.0, 9.2),
        5.4 * scale,
        215.0,
        325.0,
        12,
    );
    let lower = arc_points(point(origin, scale, 7.0, 4.8), 5.4 * scale, 35.0, 145.0, 12);
    let mut outline = upper;
    outline.extend(lower.into_iter().skip(1));
    polyline(painter, &outline, stroke);
    let pupil = point(origin, scale, 7.0, 7.0);
    painter.circle_stroke(pupil, 2.0 * scale, stroke);
    painter.circle_filled(pupil, 0.8 * scale, color);
}

fn paint_eye_off(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    paint_eye(painter, origin, scale, color);
    let stroke = stroke(scale, color);
    polyline(
        painter,
        &[
            point(origin, scale, 2.2, 11.8),
            point(origin, scale, 11.8, 2.2),
        ],
        stroke,
    );
}

fn paint_copy(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let stroke = stroke(scale, color);
    let radius = egui::CornerRadius::same(1);
    let back = Rect::from_min_max(
        point(origin, scale, 1.8, 1.8),
        point(origin, scale, 8.2, 8.2),
    );
    let front = Rect::from_min_max(
        point(origin, scale, 5.2, 5.2),
        point(origin, scale, 12.2, 12.2),
    );
    painter.rect_stroke(back, radius, stroke, egui::StrokeKind::Middle);
    painter.rect_stroke(front, radius, stroke, egui::StrokeKind::Middle);
}

fn paint_export(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let stroke = stroke(scale, color);
    let tray = [
        point(origin, scale, 2.2, 8.2),
        point(origin, scale, 2.2, 12.0),
        point(origin, scale, 11.8, 12.0),
        point(origin, scale, 11.8, 8.2),
    ];
    polyline(painter, &tray, stroke);
    polyline(
        painter,
        &[
            point(origin, scale, 7.0, 9.2),
            point(origin, scale, 7.0, 2.4),
        ],
        stroke,
    );
    polyline(
        painter,
        &[
            point(origin, scale, 4.5, 4.9),
            point(origin, scale, 7.0, 2.4),
            point(origin, scale, 9.5, 4.9),
        ],
        stroke,
    );
}

fn paint_sun(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let center = point(origin, scale, 7.0, 7.0);
    let stroke = stroke(scale, color);
    painter.circle_stroke(center, 2.6 * scale, stroke);
    for index in 0..8 {
        let angle = (index as f32 * 45.0).to_radians();
        let inner = center + vec2(angle.cos(), angle.sin()) * (4.2 * scale);
        let outer = center + vec2(angle.cos(), angle.sin()) * (6.2 * scale);
        painter.line_segment([inner, outer], stroke);
    }
}

fn paint_moon(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let stroke = stroke(scale, color);
    let outer_center = point(origin, scale, 7.0, 7.0);
    let outer: Vec<Pos2> = arc_points(outer_center, 5.4 * scale, 55.0, 305.0, 20)
        .into_iter()
        .collect();
    let inner_center = point(origin, scale, 9.4, 7.0);
    let inner: Vec<Pos2> = arc_points(inner_center, 4.6 * scale, 305.0, 55.0, 16)
        .into_iter()
        .rev()
        .collect();
    let mut crescent = outer;
    crescent.extend(inner.into_iter().skip(1));
    polyline(painter, &crescent, stroke);
}

fn paint_gear(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let center = point(origin, scale, 7.0, 7.0);
    let stroke = stroke(scale, color);
    painter.circle_stroke(center, 3.7 * scale, stroke);
    painter.circle_stroke(center, 1.5 * scale, stroke);
    for index in 0..8 {
        let angle = (index as f32 * 45.0).to_radians();
        let inner = center + vec2(angle.cos(), angle.sin()) * (3.7 * scale);
        let outer = center + vec2(angle.cos(), angle.sin()) * (5.9 * scale);
        painter.line_segment([inner, outer], Stroke::new((2.0 * scale).max(1.0), color));
    }
}

fn paint_shield(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let stroke = stroke(scale, color);
    let points = [
        point(origin, scale, 7.0, 1.6),
        point(origin, scale, 12.0, 3.4),
        point(origin, scale, 11.6, 7.4),
        point(origin, scale, 10.2, 10.1),
        point(origin, scale, 7.0, 12.6),
        point(origin, scale, 3.8, 10.1),
        point(origin, scale, 2.4, 7.4),
        point(origin, scale, 2.0, 3.4),
        point(origin, scale, 7.0, 1.6),
    ];
    polyline(painter, &points, stroke);
}

fn paint_alert(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let stroke = stroke(scale, color);
    let triangle = [
        point(origin, scale, 7.0, 1.8),
        point(origin, scale, 12.3, 12.0),
        point(origin, scale, 1.7, 12.0),
        point(origin, scale, 7.0, 1.8),
    ];
    polyline(painter, &triangle, stroke);
    painter.line_segment(
        [
            point(origin, scale, 7.0, 4.8),
            point(origin, scale, 7.0, 8.4),
        ],
        stroke,
    );
    painter.circle_filled(point(origin, scale, 7.0, 10.2), 0.85 * scale, color);
}

fn paint_thermometer(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let stroke = stroke(scale, color);
    let bulb_center = point(origin, scale, 7.0, 10.4);
    painter.circle_filled(bulb_center, 2.5 * scale, color);
    painter.circle_stroke(bulb_center, 2.5 * scale, stroke);

    let tube_left = point(origin, scale, 5.9, 3.2);
    let tube_right = point(origin, scale, 8.1, 3.2);
    let tube_left_bottom = point(origin, scale, 5.9, 8.7);
    let tube_right_bottom = point(origin, scale, 8.1, 8.7);
    let cap = arc_points(
        point(origin, scale, 7.0, 3.2),
        1.1 * scale,
        180.0,
        360.0,
        10,
    );
    let mut outline = Vec::with_capacity(cap.len() + 4);
    outline.push(tube_right_bottom);
    outline.push(tube_right);
    outline.extend(cap);
    outline.push(tube_left);
    outline.push(tube_left_bottom);
    polyline(painter, &outline, stroke);

    let mercury = Stroke::new((1.4 * scale).max(1.0), color);
    painter.line_segment(
        [
            point(origin, scale, 7.0, 4.6),
            point(origin, scale, 7.0, 9.4),
        ],
        mercury,
    );

    painter.line_segment(
        [
            point(origin, scale, 9.4, 4.6),
            point(origin, scale, 11.2, 4.6),
        ],
        stroke,
    );
    painter.line_segment(
        [
            point(origin, scale, 9.4, 6.6),
            point(origin, scale, 11.2, 6.6),
        ],
        stroke,
    );
}

fn paint_close(painter: &Painter, origin: Pos2, scale: f32, color: Color32) {
    let stroke = stroke(scale, color);
    painter.line_segment(
        [
            point(origin, scale, 3.0, 3.0),
            point(origin, scale, 11.0, 11.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            point(origin, scale, 11.0, 3.0),
            point(origin, scale, 3.0, 11.0),
        ],
        stroke,
    );
}

/// Paint `icon` centered inside `rect` using `color`.
pub fn paint_icon(painter: &Painter, icon: Icon, rect: Rect, color: Color32) {
    let (origin, scale) = map_rect(rect);
    match icon {
        Icon::Play => paint_play(painter, origin, scale, color),
        Icon::Stop => paint_stop(painter, origin, scale, color),
        Icon::Refresh => paint_refresh(painter, origin, scale, color),
        Icon::Eye => paint_eye(painter, origin, scale, color),
        Icon::EyeOff => paint_eye_off(painter, origin, scale, color),
        Icon::Copy => paint_copy(painter, origin, scale, color),
        Icon::Export => paint_export(painter, origin, scale, color),
        Icon::Sun => paint_sun(painter, origin, scale, color),
        Icon::Moon => paint_moon(painter, origin, scale, color),
        Icon::Gear => paint_gear(painter, origin, scale, color),
        Icon::Shield => paint_shield(painter, origin, scale, color),
        Icon::Alert => paint_alert(painter, origin, scale, color),
        Icon::Thermometer => paint_thermometer(painter, origin, scale, color),
        Icon::Close => paint_close(painter, origin, scale, color),
    }
}

/// Convenience helper placing a `14 x 14 px` icon at the center of a widget.
pub fn paint_icon_at(painter: &Painter, icon: Icon, center: Pos2, color: Color32) {
    let rect = Rect::from_center_size(center, Vec2::splat(ICON_SIZE));
    paint_icon(painter, icon, rect, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn icon_box_is_fourteen_pixels_square() {
        assert_eq!(ICON_SIZE, 14.0);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(ICON_SIZE, ICON_SIZE));
        let (origin, scale) = map_rect(rect);
        assert_eq!(scale, 1.0);
        assert_eq!(origin, pos2(0.0, 0.0));
    }

    #[test]
    fn icon_enum_covers_expected_glyph_set() {
        assert_eq!(Icon::ALL.len(), 14);
        assert!(Icon::ALL.contains(&Icon::Play));
        assert!(Icon::ALL.contains(&Icon::Thermometer));
        assert!(Icon::ALL.contains(&Icon::Close));
    }
}
