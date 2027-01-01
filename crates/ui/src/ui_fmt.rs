//! UI-facing number, byte, temperature, and duration formatting helpers.
//!
//! These helpers live in the UI crate so `ferrodisc-core` stays untouched.
//! Bundled `Inter` and `JetBrains Mono` include the `°C` and `µs` glyphs; egui's
//! `default_fonts` fallbacks also cover them when `bundled-fonts` is disabled.

use ferrodisc_core::{sanitize_f32, sanitize_f64};

/// Group the integer digits of `digits` with `,` every three characters.
fn group_integer_digits(digits: &str) -> String {
    if digits.len() <= 3 {
        return digits.to_string();
    }
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let first = digits.len() % 3;
    if first > 0 {
        out.push_str(&digits[..first]);
    }
    let mut index = first;
    while index < digits.len() {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(&digits[index..index + 3]);
        index += 3;
    }
    out
}

/// Format an unsigned integer with thousands commas (`21456` -> `21,456`).
pub fn commas_u64(value: u64) -> String {
    group_integer_digits(&value.to_string())
}

/// Format a signed integer with thousands commas.
pub fn commas_i64(value: i64) -> String {
    let magnitude = value.unsigned_abs();
    let grouped = group_integer_digits(&magnitude.to_string());
    if value < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// Format a floating-point value with fixed decimals and thousands commas.
///
/// Non-finite values render as zero instead of `NaN`/`inf`.
pub fn format_fixed_commas(value: f64, decimals: usize) -> String {
    let value = sanitize_f64(value);
    let negative = value.is_sign_negative() && value != 0.0;
    let raw = format!("{:.*}", decimals, value.abs());
    let (integer, fraction) = match raw.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (raw.as_str(), None),
    };
    let grouped = group_integer_digits(integer);
    let mut out = String::with_capacity(grouped.len() + 8);
    if negative {
        out.push('-');
    }
    out.push_str(&grouped);
    if let Some(fraction) = fraction {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

/// Fixed one-decimal speed label (`5478.81` -> `5,478.8`).
pub fn format_speed_value(value: f64) -> String {
    format_fixed_commas(value, 1)
}

/// Short temperature (`41.0` -> `41 °C`, no noisy `.0`).
pub fn format_temp_short(temp_c: f32) -> String {
    let temp = sanitize_f32(temp_c);
    let rounded = temp.round();
    let normalized = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{normalized:.0} °C")
}

/// Hover HUD temperature keeps one decimal (`47.0` -> `47.0 °C`).
pub fn format_temp_hud(temp_c: f32) -> String {
    format!("{:.1} °C", sanitize_f32(temp_c))
}

/// Format a latency expressed in microseconds, switching to ms/s for large values.
pub fn format_latency_us(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.2} s", us as f64 / 1_000_000.0)
    } else if us >= 1_000 {
        format!("{:.2} ms", us as f64 / 1_000.0)
    } else {
        format!("{us} µs")
    }
}

/// Format a millisecond duration as seconds (`42300` -> `42.3 s`).
pub fn format_seconds_from_ms(elapsed_ms: u64) -> String {
    format!("{:.1} s", elapsed_ms as f64 / 1_000.0)
}

/// Human thermal abort sentence with seconds and whole-degree temperatures.
pub fn format_thermal_abort(temp_c: f32, threshold_c: f32, elapsed_ms: u64) -> String {
    format!(
        "Thermal abort: {} reached threshold {} at {}",
        format_temp_short(temp_c),
        format_temp_short(threshold_c),
        format_seconds_from_ms(elapsed_ms)
    )
}

/// Format a duration in milliseconds as `42.3 s` style seconds.
pub fn format_seconds(seconds: f64) -> String {
    format!("{:.1} s", sanitize_f64(seconds))
}

/// Compact decimal byte count with one decimal (`48_000_000_000_000` -> `48.0 TB`).
pub fn format_bytes_decimal_compact(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    let mut value = bytes as f64;
    let mut unit_index = 0usize;
    while value >= 1_000.0 && unit_index + 1 < UNITS.len() {
        value /= 1_000.0;
        unit_index += 1;
    }
    if unit_index == 0 {
        format!("{} {}", commas_u64(bytes), UNITS[0])
    } else {
        format!("{} {}", format_fixed_commas(value, 1), UNITS[unit_index])
    }
}

/// Compact binary byte count with one decimal (`1_073_741_824` -> `1.0 GiB`).
pub fn format_bytes_binary_compact(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut value = bytes as f64;
    let mut unit_index = 0usize;
    while value >= 1_024.0 && unit_index + 1 < UNITS.len() {
        value /= 1_024.0;
        unit_index += 1;
    }
    if unit_index == 0 {
        format!("{} {}", commas_u64(bytes), UNITS[0])
    } else {
        format!("{} {}", format_fixed_commas(value, 1), UNITS[unit_index])
    }
}

/// Hours with thousands commas (`21456` -> `21,456 h`).
pub fn format_hours(hours: u64) -> String {
    format!("{} h", commas_u64(hours))
}

/// Years from power-on hours, one decimal (`21456 h` -> `2.4 yrs`).
pub fn format_hours_as_years(hours: u64) -> String {
    format!("{:.1} yrs", hours as f64 / 8_760.0)
}

/// Required free space backing a benchmark: `size + max(size / 10, 128 MiB)`.
pub fn required_free_bytes(size_bytes: u64) -> u64 {
    ferrodisc_bench::required_space_bytes(size_bytes)
}

/// Format a benchmark size compactly (`1_073_741_824` -> `1 GiB`).
pub fn format_size_short(bytes: u64) -> String {
    const KIB: u64 = 1_024;
    const MIB: u64 = 1_024 * KIB;
    const GIB: u64 = 1_024 * MIB;
    if bytes >= GIB && bytes.is_multiple_of(GIB) {
        format!("{} GiB", bytes / GIB)
    } else if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else if bytes >= KIB && bytes.is_multiple_of(KIB) {
        format!("{} KiB", bytes / KIB)
    } else {
        format_bytes_binary_compact(bytes)
    }
}

/// Human-readable validation error text for byte-limit failures.
///
/// Turns `phase 0: in-flight buffer (block_size * queue_depth * threads =
/// 1073741824 B) exceeds 536870912 B (512 MiB)` into `1.0 GiB exceeds 512 MiB limit`.
pub fn humanize_validation_error(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    if !lower.contains("exceeds") || !message.contains(" B") {
        return message.to_string();
    }
    let Some(exceeds_index) = message.find("exceeds") else {
        return message.to_string();
    };
    let before = &message[..exceeds_index];
    let after = &message[exceeds_index + "exceeds".len()..];
    let Some(needed) = first_u64_after(before, "= ") else {
        return message.to_string();
    };
    let Some(limit) = first_u64_before(after, " B") else {
        return message.to_string();
    };
    let limit_label =
        parenthetical_after(after, " B").unwrap_or_else(|| format_bytes_binary_compact(limit));
    format!(
        "{} exceeds {limit_label} limit",
        format_bytes_binary_compact(needed)
    )
}

fn parenthetical_after(text: &str, marker: &str) -> Option<String> {
    let index = text.find(marker)?;
    let rest = text.get(index + marker.len()..)?;
    let open = rest.find('(')?;
    let after_open = rest.get(open + 1..)?;
    let close = after_open.find(')')?;
    let label = after_open.get(..close)?.trim();
    (!label.is_empty()).then(|| label.to_string())
}

fn first_u64_after(text: &str, marker: &str) -> Option<u64> {
    let index = text.find(marker)?;
    let rest = text.get(index + marker.len()..)?;
    let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    digits.parse::<u64>().ok()
}

fn first_u64_before(text: &str, marker: &str) -> Option<u64> {
    let end = text.find(marker)?;
    let prefix = text.get(..end)?;
    let start = prefix
        .rfind(|ch: char| !ch.is_ascii_digit())
        .map(|index| index + 1)
        .unwrap_or(0);
    prefix.get(start..)?.parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_grouping_adds_commas() {
        assert_eq!(commas_u64(0), "0");
        assert_eq!(commas_u64(999), "999");
        assert_eq!(commas_u64(1_000), "1,000");
        assert_eq!(commas_u64(21_456), "21,456");
        assert_eq!(commas_u64(123_456_789), "123,456,789");
        assert_eq!(commas_i64(-12_345), "-12,345");
        assert_eq!(commas_i64(12_345), "12,345");
    }

    #[test]
    fn fixed_decimals_keep_commas_and_handle_non_finite() {
        assert_eq!(format_fixed_commas(5_478.81, 1), "5,478.8");
        assert_eq!(format_fixed_commas(5478.0, 1), "5,478.0");
        assert_eq!(format_fixed_commas(-1234.5, 1), "-1,234.5");
        assert_eq!(format_fixed_commas(f64::NAN, 1), "0.0");
        assert_eq!(format_fixed_commas(f64::INFINITY, 2), "0.00");
        assert_eq!(format_fixed_commas(-0.0, 1), "0.0");
        assert_eq!(format_speed_value(5_478.81), "5,478.8");
    }

    #[test]
    fn temperatures_drop_tenths_where_requested() {
        assert_eq!(format_temp_short(41.0), "41 °C");
        assert_eq!(format_temp_short(47.4), "47 °C");
        assert_eq!(format_temp_short(-0.2), "0 °C");
        assert_eq!(format_temp_short(f32::NAN), "0 °C");
        assert_eq!(format_temp_hud(47.0), "47.0 °C");
        assert_eq!(format_temp_hud(41.25), "41.2 °C");
    }

    #[test]
    fn latency_uses_microseconds_milliseconds_and_seconds() {
        assert_eq!(format_latency_us(0), "0 µs");
        assert_eq!(format_latency_us(999), "999 µs");
        assert_eq!(format_latency_us(1_500), "1.50 ms");
        assert_eq!(format_latency_us(1_500_000), "1.50 s");
    }

    #[test]
    fn abort_time_formats_in_seconds() {
        assert_eq!(format_seconds_from_ms(42_300), "42.3 s");
        assert_eq!(format_seconds_from_ms(0), "0.0 s");
        assert_eq!(
            format_thermal_abort(82.0, 80.0, 42_300),
            "Thermal abort: 82 °C reached threshold 80 °C at 42.3 s"
        );
    }

    #[test]
    fn bytes_hours_and_years_are_humanized() {
        assert_eq!(format_bytes_decimal_compact(48_000_000_000_000), "48.0 TB");
        assert_eq!(format_bytes_binary_compact(1_073_741_824), "1.0 GiB");
        assert_eq!(format_bytes_binary_compact(536_870_912), "512.0 MiB");
        assert_eq!(format_bytes_binary_compact(0), "0 B");
        assert_eq!(format_hours(21_456), "21,456 h");
        assert_eq!(format_hours_as_years(21_456), "2.4 yrs");
    }

    #[test]
    fn validation_errors_humanize_byte_limits() {
        let raw = "invalid configuration: phase 0: in-flight buffer (block_size * queue_depth * threads = 1073741824 B) exceeds 536870912 B (512 MiB)";
        assert_eq!(
            humanize_validation_error(raw),
            "1.0 GiB exceeds 512 MiB limit"
        );
        let short =
            "invalid configuration: phase 0: test_file_size must be a multiple of block_size";
        assert_eq!(humanize_validation_error(short), short);
    }
}
