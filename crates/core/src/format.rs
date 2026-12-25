//! Numeric sanitization and human-readable formatting helpers.

use crate::types::{BenchReport, PhysicalDrive};

/// Replace non-finite floating-point values (`NaN`, `+/-Inf`) with `0.0`.
pub fn sanitize_f64(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// Replace a non-finite `f64` option with `None`.
pub fn sanitize_opt_f64(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite())
}

/// Replace non-finite `f32` values with `0.0`.
pub fn sanitize_f32(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// Replace a non-finite `f32` option with `None`.
pub fn sanitize_opt_f32(value: Option<f32>) -> Option<f32> {
    value.filter(|v| v.is_finite())
}

/// Format a raw byte-per-second rate as decimal MB/s (10^6 B/s).
pub fn fmt_mb_s(bytes_per_sec: f64) -> String {
    format!("{:.2} MB/s", sanitize_f64(bytes_per_sec) / 1_000_000.0)
}

/// Format a raw byte-per-second rate as binary MiB/s (2^20 B/s).
pub fn fmt_mib_s(bytes_per_sec: f64) -> String {
    format!("{:.2} MiB/s", sanitize_f64(bytes_per_sec) / 1_048_576.0)
}

/// Format a byte count using decimal SI units (1000-based).
pub fn fmt_bytes_decimal(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    fmt_scaled_bytes(bytes, 1_000.0, &UNITS)
}

/// Format a byte count using binary IEC units (1024-based).
pub fn fmt_bytes_binary(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    fmt_scaled_bytes(bytes, 1_024.0, &UNITS)
}

fn fmt_scaled_bytes(bytes: u64, base: f64, units: &[&str]) -> String {
    let mut value = bytes as f64;
    let mut unit_idx = 0usize;
    while value >= base && unit_idx + 1 < units.len() {
        value /= base;
        unit_idx += 1;
    }
    if unit_idx == 0 {
        format!("{bytes} {}", units[0])
    } else {
        format!("{:.2} {}", value, units[unit_idx])
    }
}

/// Format IOPS compactly (`k`/`M` suffixes for large values).
pub fn fmt_iops(iops: f64) -> String {
    let value = sanitize_f64(iops);
    if value >= 1_000_000.0 {
        format!("{:.2}M IOPS", value / 1_000_000.0)
    } else if value >= 1_000.0 {
        format!("{:.1}k IOPS", value / 1_000.0)
    } else {
        format!("{value:.0} IOPS")
    }
}

/// Format a latency expressed in microseconds, switching to ms/s for large values.
pub fn fmt_latency_us(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.2} s", us as f64 / 1_000_000.0)
    } else if us >= 1_000 {
        format!("{:.2} ms", us as f64 / 1_000.0)
    } else {
        format!("{us} us")
    }
}

/// Format a temperature in Celsius; missing or non-finite values render as an em dash.
pub fn fmt_temp(temp_c: impl Into<Option<f32>>) -> String {
    match temp_c.into() {
        Some(t) if t.is_finite() => format!("{t:.1} °C"),
        _ => "—".to_string(),
    }
}

/// Format a duration in milliseconds as compact hours/minutes/seconds.
pub fn fmt_duration_hms(ms: u64) -> String {
    let total_secs = ms / 1_000;
    let hours = total_secs / 3_600;
    let minutes = (total_secs % 3_600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}h {minutes:02}m {seconds:02}s")
    } else if minutes > 0 {
        format!("{minutes}m {seconds:02}s")
    } else {
        format!("{seconds}s")
    }
}

/// Mask a drive serial, preserving only the last four characters.
///
/// Serials of four or fewer characters are masked completely. Empty serials remain empty.
/// Masking is idempotent.
pub fn mask_serial(serial: &str) -> String {
    let chars: Vec<char> = serial.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 4 {
        return "*".repeat(chars.len());
    }
    let keep = 4;
    let stars = chars.len() - keep;
    let mut masked = String::with_capacity(chars.len());
    for _ in 0..stars {
        masked.push('*');
    }
    for ch in chars.iter().skip(stars) {
        masked.push(*ch);
    }
    masked
}

/// Clone a drive and mask its serial number.
pub fn masked_drive(drive: &PhysicalDrive) -> PhysicalDrive {
    let mut out = drive.clone();
    out.serial = out.serial.as_deref().map(mask_serial);
    out
}

/// Clone a benchmark report, mark it privacy-masked, and mask the drive serial.
pub fn masked_report(report: &BenchReport) -> BenchReport {
    let mut out = report.clone();
    out.privacy_masked = true;
    out.drive = out.drive.as_ref().map(masked_drive);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        BenchConfig, BenchPhaseSpec, BusType, DurabilityMode, FillMode, MountTarget,
    };
    use std::path::PathBuf;

    fn sample_drive(serial: Option<&str>) -> PhysicalDrive {
        PhysicalDrive {
            id: "linux:/dev/nvme0n1".to_string(),
            model: "Test NVMe".to_string(),
            serial: serial.map(str::to_string),
            firmware: Some("1.0".to_string()),
            capacity_bytes: 1_000_000_000_000,
            bus: BusType::Nvme,
            interface_desc: "NVMe".to_string(),
            is_rotational: Some(false),
            is_removable: false,
            logical_block_size: 512,
            physical_block_size: Some(4096),
            controller_path: None,
            mount_points: vec![MountTarget {
                path: PathBuf::from("/"),
                label: None,
                fs_type: "ext4".to_string(),
                total_bytes: 1_000_000_000,
                available_bytes: 500_000_000,
                is_multi_device: false,
            }],
        }
    }

    fn sample_report() -> BenchReport {
        BenchReport {
            schema_version: 1,
            privacy_masked: false,
            app_version: "0.1.0".to_string(),
            os_info: "Linux".to_string(),
            engine_name: "mock".to_string(),
            drive: Some(sample_drive(Some("SN12345678"))),
            config: BenchConfig {
                target_dir: PathBuf::from("/tmp"),
                test_file_size_bytes: 1_073_741_824,
                fill_mode: FillMode::Random,
                durability: DurabilityMode::Unbuffered,
                alignment_bytes: 4096,
                tick_interval_ms: 100,
                thermal_abort_c: None,
                phases: vec![BenchPhaseSpec {
                    pattern: crate::types::AccessPattern::Sequential,
                    block_size_bytes: 1_048_576,
                    queue_depth: 8,
                    threads: 1,
                    read_percent: 100,
                    warmup_ms: 1_000,
                    duration_ms: 5_000,
                    passes: 3,
                }],
            },
            started_at_epoch_ms: 1_700_000_000_000,
            duration_ms: 15_000,
            smart_before: None,
            smart_after: None,
            phases: Vec::new(),
            ticks: Vec::new(),
            thermal_samples: Vec::new(),
        }
    }

    #[test]
    fn sanitize_handles_non_finite_values() {
        assert_eq!(sanitize_f64(f64::NAN), 0.0);
        assert_eq!(sanitize_f64(f64::INFINITY), 0.0);
        assert_eq!(sanitize_f64(f64::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_f64(12.5), 12.5);
        assert_eq!(sanitize_f64(-3.25), -3.25);

        assert_eq!(sanitize_opt_f64(Some(f64::NAN)), None);
        assert_eq!(sanitize_opt_f64(Some(2.5)), Some(2.5));
        assert_eq!(sanitize_opt_f64(None), None);

        assert_eq!(sanitize_f32(f32::NAN), 0.0);
        assert_eq!(sanitize_f32(4.5), 4.5);
        assert_eq!(sanitize_opt_f32(Some(f32::INFINITY)), None);
        assert_eq!(sanitize_opt_f32(Some(4.5)), Some(4.5));
    }

    #[test]
    fn throughput_formatting_uses_decimal_and_binary_bases() {
        assert_eq!(fmt_mb_s(1_500_000.0), "1.50 MB/s");
        assert_eq!(fmt_mib_s(1_572_864.0), "1.50 MiB/s");
        assert_eq!(fmt_mb_s(f64::NAN), "0.00 MB/s");
        assert_eq!(fmt_mib_s(f64::INFINITY), "0.00 MiB/s");

        // Same byte rate expresses differently under 10^6 vs 2^20 bases.
        let rate = 1_048_576.0;
        assert_eq!(fmt_mb_s(rate), "1.05 MB/s");
        assert_eq!(fmt_mib_s(rate), "1.00 MiB/s");
    }

    #[test]
    fn byte_formatting_switches_units() {
        assert_eq!(fmt_bytes_decimal(0), "0 B");
        assert_eq!(fmt_bytes_decimal(999), "999 B");
        assert_eq!(fmt_bytes_decimal(1_000), "1.00 KB");
        assert_eq!(fmt_bytes_decimal(1_500_000_000), "1.50 GB");
        assert_eq!(fmt_bytes_binary(0), "0 B");
        assert_eq!(fmt_bytes_binary(1023), "1023 B");
        assert_eq!(fmt_bytes_binary(1024), "1.00 KiB");
        assert_eq!(fmt_bytes_binary(1024u64 * 1024), "1.00 MiB");
        assert_eq!(fmt_bytes_binary(1024u64 * 1024 * 1024), "1.00 GiB");
        assert_eq!(fmt_bytes_binary(1024u64.pow(4)), "1.00 TiB");
    }

    #[test]
    fn iops_and_latency_formatting() {
        assert_eq!(fmt_iops(512.4), "512 IOPS");
        assert_eq!(fmt_iops(1_250.0), "1.2k IOPS");
        assert_eq!(fmt_iops(2_500_000.0), "2.50M IOPS");
        assert_eq!(fmt_iops(f64::NAN), "0 IOPS");

        assert_eq!(fmt_latency_us(0), "0 us");
        assert_eq!(fmt_latency_us(999), "999 us");
        assert_eq!(fmt_latency_us(1_500), "1.50 ms");
        assert_eq!(fmt_latency_us(1_500_000), "1.50 s");
    }

    #[test]
    fn temperature_and_duration_formatting() {
        assert_eq!(fmt_temp(Some(42.2)), "42.2 °C");
        assert_eq!(fmt_temp(None), "—");
        assert_eq!(fmt_temp(Some(f32::NAN)), "—");
        assert_eq!(fmt_temp(Some(f32::INFINITY)), "—");

        assert_eq!(fmt_duration_hms(0), "0s");
        assert_eq!(fmt_duration_hms(5_900), "5s");
        assert_eq!(fmt_duration_hms(65_000), "1m 05s");
        assert_eq!(fmt_duration_hms(3_725_000), "1h 02m 05s");
    }

    #[test]
    fn serial_masking_preserves_only_last_four_chars() {
        assert_eq!(mask_serial(""), "");
        assert_eq!(mask_serial("A"), "*");
        assert_eq!(mask_serial("ABCD"), "****");
        assert_eq!(mask_serial("ABCDE"), "*BCDE");
        assert_eq!(mask_serial("SN12345678"), "******5678");
        assert_eq!(mask_serial(&mask_serial("SN12345678")), "******5678");
        assert_eq!(mask_serial("ééééé"), "*éééé");
    }

    #[test]
    fn masked_drive_and_report_clone_without_mutating_source() {
        let drive = sample_drive(Some("SN12345678"));
        let masked = masked_drive(&drive);
        assert_eq!(masked.serial.as_deref(), Some("******5678"));
        assert_eq!(drive.serial.as_deref(), Some("SN12345678"));
        assert_eq!(masked.model, drive.model);
        assert_eq!(masked.capacity_bytes, drive.capacity_bytes);

        let no_serial = sample_drive(None);
        assert_eq!(masked_drive(&no_serial).serial, None);

        let report = sample_report();
        let masked_report = masked_report(&report);
        assert!(masked_report.privacy_masked);
        assert!(!report.privacy_masked);
        let Some(report_drive) = report.drive else {
            panic!("sample report should have a drive");
        };
        let Some(masked_drive) = masked_report.drive else {
            panic!("masked report should keep its drive");
        };
        assert_eq!(report_drive.serial.as_deref(), Some("SN12345678"));
        assert_eq!(masked_drive.serial.as_deref(), Some("******5678"));
    }
}
