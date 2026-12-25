//! Procedural 64x64 `ferroDisc` application icon.
//!
//! Rendered without external assets or crates: an Obsidian Hairline dark squircle
//! (`#090C11`) with a subtle `#4C8DFF` to `#A78BFA` gauge arc and center dot.

use egui::IconData;

/// Edge length of the generated icon in pixels.
pub const ICON_SIZE: u32 = 64;

const SAMPLES: u32 = 8;
const CENTER: f32 = ICON_SIZE as f32 * 0.5;
const TAU: f32 = std::f32::consts::TAU;

const BACKGROUND: [f32; 3] = [0x09 as f32, 0x0C as f32, 0x11 as f32];
const TRACK: [f32; 3] = [0x1E as f32, 0x28 as f32, 0x38 as f32];
const BLUE: [f32; 3] = [0x4C as f32, 0x8D as f32, 0xFF as f32];
const PURPLE: [f32; 3] = [0xA7 as f32, 0x8B as f32, 0xFA as f32];
const HAIRLINE: [f32; 3] = [0xFF as f32, 0xFF as f32, 0xFF as f32];

const BACKGROUND_HALF: f32 = 29.5;
const BACKGROUND_RADIUS: f32 = 14.0;

const GAUGE_CENTER_Y: f32 = 32.5;
const GAUGE_RADIUS: f32 = 17.0;
const GAUGE_START: f32 = 135.0_f32.to_radians();
const GAUGE_SWEEP: f32 = 270.0_f32.to_radians();
const TRACK_HALF_THICKNESS: f32 = 2.6;
const ARC_HALF_THICKNESS: f32 = 1.8;
const CENTER_DOT_RADIUS: f32 = 4.2;

/// Build the procedural `ferroDisc` window/taskbar icon.
pub fn app_icon() -> IconData {
    let size = ICON_SIZE;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let sample_scale = 1.0 / SAMPLES as f32;
    let sample_total = (SAMPLES * SAMPLES) as f32;

    for y in 0..size {
        for x in 0..size {
            let mut accum = [0.0_f32; 4];
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x as f32 + (sx as f32 + 0.5) * sample_scale;
                    let py = y as f32 + (sy as f32 + 0.5) * sample_scale;
                    let premultiplied = sample(px, py);
                    for (accum_channel, value) in accum.iter_mut().zip(premultiplied) {
                        *accum_channel += value;
                    }
                }
            }

            let alpha_sum = accum[3];
            let index = ((y * size + x) * 4) as usize;
            if alpha_sum > 0.0 {
                let inverse_alpha = 1.0 / alpha_sum;
                rgba[index] = (accum[0] * inverse_alpha).round().clamp(0.0, 255.0) as u8;
                rgba[index + 1] = (accum[1] * inverse_alpha).round().clamp(0.0, 255.0) as u8;
                rgba[index + 2] = (accum[2] * inverse_alpha).round().clamp(0.0, 255.0) as u8;
                rgba[index + 3] = ((alpha_sum / sample_total) * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }

    IconData {
        rgba,
        width: size,
        height: size,
    }
}

fn sample(px: f32, py: f32) -> [f32; 4] {
    let mut out = [0.0_f32; 4];

    let background_distance = rounded_box_sdf(px, py);
    if background_distance > 0.0 {
        return out;
    }
    over(&mut out, BACKGROUND, 1.0);
    if background_distance > -1.0 {
        over(&mut out, HAIRLINE, 0.10);
    }

    let dx = px - CENTER;
    let dy = py - GAUGE_CENTER_Y;
    let distance = (dx * dx + dy * dy).sqrt();

    let track_distance = arc_distance(px, py, GAUGE_RADIUS, GAUGE_START, GAUGE_SWEEP);
    if track_distance <= TRACK_HALF_THICKNESS {
        over(&mut out, TRACK, 1.0);
    }

    if arc_distance(px, py, GAUGE_RADIUS, GAUGE_START, GAUGE_SWEEP) <= ARC_HALF_THICKNESS {
        let theta = angle_from_start(dx, dy);
        let progress = arc_progress(px, py, theta);
        over(&mut out, mix(BLUE, PURPLE, progress), 1.0);
    }

    if distance <= CENTER_DOT_RADIUS {
        let progress =
            ((px - (CENTER - CENTER_DOT_RADIUS)) / (2.0 * CENTER_DOT_RADIUS)).clamp(0.0, 1.0);
        over(&mut out, mix(BLUE, PURPLE, progress), 1.0);
    }

    out
}

fn rounded_box_sdf(px: f32, py: f32) -> f32 {
    let qx = (px - CENTER).abs() - (BACKGROUND_HALF - BACKGROUND_RADIUS);
    let qy = (py - CENTER).abs() - (BACKGROUND_HALF - BACKGROUND_RADIUS);
    let outside = (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt();
    outside + qx.max(qy).min(0.0) - BACKGROUND_RADIUS
}

fn arc_distance(px: f32, py: f32, radius: f32, start: f32, sweep: f32) -> f32 {
    let dx = px - CENTER;
    let dy = py - GAUGE_CENTER_Y;
    let distance = (dx * dx + dy * dy).sqrt();
    let theta = angle_from_start(dx, dy);
    if theta <= sweep {
        return (distance - radius).abs();
    }
    let start_x = CENTER + radius * start.cos();
    let start_y = GAUGE_CENTER_Y + radius * start.sin();
    let end = start + sweep;
    let end_x = CENTER + radius * end.cos();
    let end_y = GAUGE_CENTER_Y + radius * end.sin();
    let to_start = ((px - start_x).powi(2) + (py - start_y).powi(2)).sqrt();
    let to_end = ((px - end_x).powi(2) + (py - end_y).powi(2)).sqrt();
    to_start.min(to_end)
}

fn angle_from_start(dx: f32, dy: f32) -> f32 {
    let mut theta = dy.atan2(dx) - GAUGE_START;
    while theta < 0.0 {
        theta += TAU;
    }
    while theta >= TAU {
        theta -= TAU;
    }
    theta
}

fn arc_progress(px: f32, py: f32, theta: f32) -> f32 {
    if theta <= GAUGE_SWEEP {
        return (theta / GAUGE_SWEEP).clamp(0.0, 1.0);
    }
    let end = GAUGE_START + GAUGE_SWEEP;
    let start_x = CENTER + GAUGE_RADIUS * GAUGE_START.cos();
    let start_y = GAUGE_CENTER_Y + GAUGE_RADIUS * GAUGE_START.sin();
    let end_x = CENTER + GAUGE_RADIUS * end.cos();
    let end_y = GAUGE_CENTER_Y + GAUGE_RADIUS * end.sin();
    let to_start = (px - start_x).powi(2) + (py - start_y).powi(2);
    let to_end = (px - end_x).powi(2) + (py - end_y).powi(2);
    if to_start <= to_end { 0.0 } else { 1.0 }
}

fn mix(from: [f32; 3], to: [f32; 3], t: f32) -> [f32; 3] {
    [
        from[0] + (to[0] - from[0]) * t,
        from[1] + (to[1] - from[1]) * t,
        from[2] + (to[2] - from[2]) * t,
    ]
}

fn over(out: &mut [f32; 4], color: [f32; 3], alpha: f32) {
    let inverse = 1.0 - alpha;
    out[0] = color[0] * alpha + out[0] * inverse;
    out[1] = color[1] * alpha + out[1] * inverse;
    out[2] = color[2] * alpha + out[2] * inverse;
    out[3] = alpha + out[3] * inverse;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_valid_dimensions_and_non_empty_alpha() {
        let icon = app_icon();
        assert_eq!(icon.width, ICON_SIZE);
        assert_eq!(icon.height, ICON_SIZE);
        assert_eq!(
            icon.rgba.len(),
            (icon.width * icon.height * 4) as usize,
            "rgba buffer length must match dimensions"
        );
        assert!(
            icon.rgba.iter().skip(3).step_by(4).any(|&alpha| alpha > 0),
            "icon must have non-empty alpha"
        );
        assert!(
            icon.rgba
                .iter()
                .skip(3)
                .step_by(4)
                .any(|&alpha| alpha == 255)
        );
        assert_eq!(icon.rgba.first().copied(), Some(0));
        assert_eq!(icon.rgba.get(3), Some(&0));
        let center = ((CENTER as u32 * ICON_SIZE + CENTER as u32) * 4 + 3) as usize;
        assert_eq!(icon.rgba.get(center), Some(&255));
    }
}
