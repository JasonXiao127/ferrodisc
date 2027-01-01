//! JSON/CSV exports, SMART deltas, and copyable summary formatting.
//!
//! All functions in this module are pure and return owned strings; filesystem writes belong
//! to the CLI/UI layers.

use crate::format::{
    fmt_bytes_decimal, fmt_duration_hms, fmt_iops, fmt_latency_us, fmt_mb_s, fmt_temp, mask_serial,
    masked_drive, sanitize_f64, sanitize_opt_f32,
};
use crate::types::{AccessPattern, BenchReport, LatencyStats, PhaseSummary, SmartSnapshot};
use serde::{Deserialize, Serialize};

/// Differences between `smart_before` and `smart_after` snapshots.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SmartDelta {
    pub temp_celsius: Option<f32>,
    pub wear_percent_used: Option<i16>,
    pub available_spare: Option<i16>,
    pub critical_warning_bits: Option<i16>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub total_bytes_written: Option<u64>,
    pub total_bytes_read: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub media_errors: Option<u64>,
    pub throttle_transitions: Option<u64>,
    pub throttle_time_secs: Option<u64>,
}

impl SmartDelta {
    /// Compute deltas (`after - before`) for two snapshots. Missing or reset monotonic
    /// counters yield `None`; bounded gauges such as wear/spare/warning bits are signed.
    pub fn from_snapshots(before: &SmartSnapshot, after: &SmartSnapshot) -> Self {
        Self {
            temp_celsius: diff_f32(before.temp_celsius, after.temp_celsius),
            wear_percent_used: diff_u8_wide(before.wear_percent_used, after.wear_percent_used),
            available_spare: diff_u8_wide(before.available_spare, after.available_spare),
            critical_warning_bits: diff_u8_wide(
                before.critical_warning_bits,
                after.critical_warning_bits,
            ),
            power_on_hours: diff_u64(before.power_on_hours, after.power_on_hours),
            power_cycles: diff_u64(before.power_cycles, after.power_cycles),
            total_bytes_written: diff_u64(before.total_bytes_written, after.total_bytes_written),
            total_bytes_read: diff_u64(before.total_bytes_read, after.total_bytes_read),
            unsafe_shutdowns: diff_u64(before.unsafe_shutdowns, after.unsafe_shutdowns),
            media_errors: diff_u64(before.media_errors, after.media_errors),
            throttle_transitions: diff_u64(before.throttle_transitions, after.throttle_transitions),
            throttle_time_secs: diff_u64(before.throttle_time_secs, after.throttle_time_secs),
        }
    }

    /// Compute deltas when both snapshots are present.
    pub fn compute(before: Option<&SmartSnapshot>, after: Option<&SmartSnapshot>) -> Option<Self> {
        let before = before?;
        let after = after?;
        Some(Self::from_snapshots(before, after))
    }
}

fn diff_u64(before: Option<u64>, after: Option<u64>) -> Option<u64> {
    match (before, after) {
        (Some(before), Some(after)) => after.checked_sub(before),
        _ => None,
    }
}

fn diff_u8_wide(before: Option<u8>, after: Option<u8>) -> Option<i16> {
    match (before, after) {
        (Some(before), Some(after)) => Some(i16::from(after) - i16::from(before)),
        _ => None,
    }
}

fn diff_f32(before: Option<f32>, after: Option<f32>) -> Option<f32> {
    match (before, after) {
        (Some(before), Some(after)) if before.is_finite() && after.is_finite() => {
            Some(after - before)
        }
        _ => None,
    }
}

fn sanitize_snapshot(snapshot: &mut SmartSnapshot) {
    snapshot.temp_celsius = sanitize_opt_f32(snapshot.temp_celsius);
    snapshot.temp_warn_c = sanitize_opt_f32(snapshot.temp_warn_c);
    snapshot.temp_crit_c = sanitize_opt_f32(snapshot.temp_crit_c);
    snapshot
        .extra_temps_celsius
        .retain(|(_, temp)| temp.is_finite());
}

fn sanitize_report_for_export(report: &BenchReport) -> BenchReport {
    let mut out = report.clone();
    if out.privacy_masked {
        out.drive = out.drive.as_ref().map(masked_drive);
    }
    out.config.thermal_abort_c = sanitize_opt_f32(out.config.thermal_abort_c);

    for phase in &mut out.phases {
        phase.avg_mb_s = sanitize_f64(phase.avg_mb_s);
        phase.best_mb_s = sanitize_f64(phase.best_mb_s);
        phase.median_mb_s = sanitize_f64(phase.median_mb_s);
        phase.avg_iops = sanitize_f64(phase.avg_iops);
        phase.latency.mean_us = sanitize_f64(phase.latency.mean_us);
        for pass in &mut phase.per_pass_mb_s {
            *pass = sanitize_f64(*pass);
        }
    }
    for tick in &mut out.ticks {
        tick.interval_mb_s = sanitize_f64(tick.interval_mb_s);
        tick.interval_iops = sanitize_f64(tick.interval_iops);
        tick.interval_latency.mean_us = sanitize_f64(tick.interval_latency.mean_us);
    }
    for sample in &mut out.thermal_samples {
        sample.temp_celsius = sanitize_opt_f32(sample.temp_celsius);
        sample
            .extra_temps_celsius
            .retain(|(_, temp)| temp.is_finite());
    }
    if let Some(smart) = out.smart_before.as_mut() {
        sanitize_snapshot(smart);
    }
    if let Some(smart) = out.smart_after.as_mut() {
        sanitize_snapshot(smart);
    }
    out
}

/// Serialize a benchmark report as pretty JSON with all non-finite numbers sanitized.
pub fn export_report_json(report: &BenchReport) -> String {
    let clean = sanitize_report_for_export(report);
    match serde_json::to_string_pretty(&clean) {
        Ok(json) => json,
        Err(_) => "{}".to_string(),
    }
}

const PHASES_HEADER: &[&str] = &[
    "phase_idx",
    "label",
    "direction",
    "drive_model",
    "target_dir",
    "pattern",
    "block_size_bytes",
    "queue_depth",
    "threads",
    "read_percent",
    "warmup_ms",
    "duration_ms",
    "passes",
    "read_bytes",
    "write_bytes",
    "ops_completed",
    "avg_mb_s",
    "best_mb_s",
    "median_mb_s",
    "avg_iops",
    "latency_mean_us",
    "latency_p50_us",
    "latency_p95_us",
    "latency_p99_us",
    "latency_p999_us",
    "latency_max_us",
    "per_pass_mb_s",
];

const TICKS_HEADER: &[&str] = &[
    "phase_idx",
    "pass_idx",
    "is_warmup",
    "elapsed_ms",
    "phase_elapsed_ms",
    "interval_mb_s",
    "interval_iops",
    "latency_mean_us",
    "latency_p50_us",
    "latency_p95_us",
    "latency_p99_us",
    "latency_p999_us",
    "latency_max_us",
];

fn finish_csv(mut writer: csv::Writer<Vec<u8>>) -> String {
    if writer.flush().is_err() {
        return String::new();
    }
    match writer.into_inner() {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => String::new(),
    }
}

fn pattern_name(pattern: AccessPattern) -> &'static str {
    match pattern {
        AccessPattern::Sequential => "SEQ",
        AccessPattern::Random => "RND",
    }
}

fn fmt_float(value: f64) -> String {
    format!("{:.6}", sanitize_f64(value))
}

fn latency_cells(latency: &LatencyStats) -> [String; 6] {
    [
        fmt_float(latency.mean_us),
        latency.p50_us.to_string(),
        latency.p95_us.to_string(),
        latency.p99_us.to_string(),
        latency.p999_us.to_string(),
        latency.max_us.to_string(),
    ]
}

/// Export phase summaries as CSV with separate `label` and `direction` columns.
pub fn export_phases_csv(report: &BenchReport) -> String {
    let mut writer = csv::Writer::from_writer(Vec::new());
    if writer.write_record(PHASES_HEADER.iter().copied()).is_err() {
        return String::new();
    }
    let drive_model = report
        .drive
        .as_ref()
        .map(|drive| drive.model.clone())
        .unwrap_or_default();
    let target_dir = report.config.target_dir.to_string_lossy().into_owned();

    for phase in &report.phases {
        let latency = latency_cells(&phase.latency);
        let per_pass = phase
            .per_pass_mb_s
            .iter()
            .map(|value| fmt_float(*value))
            .collect::<Vec<_>>()
            .join(",");
        let record: Vec<String> = vec![
            phase.phase_idx.to_string(),
            phase.spec.short_label(),
            phase.spec.direction_label(),
            drive_model.clone(),
            target_dir.clone(),
            pattern_name(phase.spec.pattern).to_string(),
            phase.spec.block_size_bytes.to_string(),
            phase.spec.queue_depth.to_string(),
            phase.spec.threads.to_string(),
            phase.spec.read_percent.to_string(),
            phase.spec.warmup_ms.to_string(),
            phase.spec.duration_ms.to_string(),
            phase.spec.passes.to_string(),
            phase.read_bytes.to_string(),
            phase.write_bytes.to_string(),
            phase.ops_completed.to_string(),
            fmt_float(phase.avg_mb_s),
            fmt_float(phase.best_mb_s),
            fmt_float(phase.median_mb_s),
            fmt_float(phase.avg_iops),
            latency[0].clone(),
            latency[1].clone(),
            latency[2].clone(),
            latency[3].clone(),
            latency[4].clone(),
            latency[5].clone(),
            per_pass,
        ];
        if writer.write_record(record.iter()).is_err() {
            return String::new();
        }
    }
    finish_csv(writer)
}

/// Export per-tick throughput and latency samples as CSV.
pub fn export_ticks_csv(report: &BenchReport) -> String {
    let mut writer = csv::Writer::from_writer(Vec::new());
    if writer.write_record(TICKS_HEADER.iter().copied()).is_err() {
        return String::new();
    }
    for tick in &report.ticks {
        let latency = latency_cells(&tick.interval_latency);
        let record: Vec<String> = vec![
            tick.phase_idx.to_string(),
            tick.pass_idx.to_string(),
            tick.is_warmup.to_string(),
            tick.elapsed_ms.to_string(),
            tick.phase_elapsed_ms.to_string(),
            fmt_float(tick.interval_mb_s),
            fmt_float(tick.interval_iops),
            latency[0].clone(),
            latency[1].clone(),
            latency[2].clone(),
            latency[3].clone(),
            latency[4].clone(),
            latency[5].clone(),
        ];
        if writer.write_record(record.iter()).is_err() {
            return String::new();
        }
    }
    finish_csv(writer)
}

fn opt_u64(value: Option<u64>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "N/A".to_string(),
    }
}

fn smart_line(label: &str, snapshot: &SmartSnapshot) -> String {
    format!(
        "SMART {label}: temp {} | wear {} | POH {} | media errors {} | unsafe shutdowns {}",
        fmt_temp(snapshot.temp_celsius),
        opt_u64(snapshot.wear_percent_used.map(u64::from)),
        opt_u64(snapshot.power_on_hours),
        opt_u64(snapshot.media_errors),
        opt_u64(snapshot.unsafe_shutdowns),
    )
}

/// Format a copyable plain-text benchmark summary.
pub fn format_summary_text(report: &BenchReport) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push("ferroDisc Benchmark Summary".to_string());
    lines.push(format!(
        "App: {} | Engine: {} | OS: {}",
        report.app_version, report.engine_name, report.os_info
    ));

    if let Some(drive) = &report.drive {
        let serial = match &drive.serial {
            Some(serial) if report.privacy_masked => mask_serial(serial),
            Some(serial) => serial.clone(),
            None => "N/A".to_string(),
        };
        lines.push(format!(
            "Drive: {} | {} | {} | Serial: {}",
            drive.model,
            drive.interface_desc,
            fmt_bytes_decimal(drive.capacity_bytes),
            serial
        ));
    }

    lines.push(format!(
        "Target: {} | Size: {} | Fill: {:?} | Durability: {:?} | Alignment: {} B",
        report.config.target_dir.display(),
        fmt_bytes_decimal(report.config.test_file_size_bytes),
        report.config.fill_mode,
        report.config.durability,
        report.config.alignment_bytes
    ));
    lines.push(format!(
        "Duration: {} | Started at epoch ms: {}",
        fmt_duration_hms(report.duration_ms),
        report.started_at_epoch_ms
    ));

    lines.push(format!("Phases ({}):", report.phases.len()));
    for phase in &report.phases {
        lines.push(format_phase_line(phase));
    }

    if let Some(before) = report.smart_before.as_ref() {
        lines.push(smart_line("before", before));
    }
    if let Some(after) = report.smart_after.as_ref() {
        lines.push(smart_line("after", after));
    }
    if let Some(delta) =
        SmartDelta::compute(report.smart_before.as_ref(), report.smart_after.as_ref())
    {
        let temp = match delta.temp_celsius {
            Some(delta) => format!("{delta:+.1} °C"),
            None => "N/A".to_string(),
        };
        let wear = match delta.wear_percent_used {
            Some(delta) => format!("{delta:+}%"),
            None => "N/A".to_string(),
        };
        lines.push(format!(
            "SMART delta: temp {} | wear {} | POH {} | bytes written {} | bytes read {} | media errors {} | unsafe shutdowns {}",
            temp,
            wear,
            opt_u64(delta.power_on_hours),
            opt_u64(delta.total_bytes_written),
            opt_u64(delta.total_bytes_read),
            opt_u64(delta.media_errors),
            opt_u64(delta.unsafe_shutdowns),
        ));
    }

    lines.join("\n")
}

fn format_phase_line(phase: &PhaseSummary) -> String {
    let avg = fmt_mb_s(sanitize_f64(phase.avg_mb_s) * 1_000_000.0);
    let best = fmt_mb_s(sanitize_f64(phase.best_mb_s) * 1_000_000.0);
    let median = fmt_mb_s(sanitize_f64(phase.median_mb_s) * 1_000_000.0);
    format!(
        "  [{}] {} {}: avg {} | best {} | median {} | {} | p50 {} | p99 {} | max {} | R {} | W {}",
        phase.phase_idx,
        phase.spec.short_label(),
        phase.spec.direction_label(),
        avg,
        best,
        median,
        fmt_iops(sanitize_f64(phase.avg_iops)),
        fmt_latency_us(phase.latency.p50_us),
        fmt_latency_us(phase.latency.p99_us),
        fmt_latency_us(phase.latency.max_us),
        fmt_bytes_decimal(phase.read_bytes),
        fmt_bytes_decimal(phase.write_bytes),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        BenchConfig, BenchPhaseSpec, BenchTick, BusType, DurabilityMode, FillMode, HealthStatus,
        PhysicalDrive, SmartSnapshot, TelemetrySource, ThermalSample,
    };
    use std::path::PathBuf;

    fn sample_phase_spec() -> BenchPhaseSpec {
        BenchPhaseSpec {
            pattern: AccessPattern::Sequential,
            block_size_bytes: 1_048_576,
            queue_depth: 8,
            threads: 1,
            read_percent: 100,
            warmup_ms: 1_000,
            duration_ms: 5_000,
            passes: 3,
        }
    }

    fn latency() -> LatencyStats {
        LatencyStats {
            mean_us: 12.5,
            p50_us: 10,
            p95_us: 20,
            p99_us: 30,
            p999_us: 45,
            max_us: 60,
        }
    }

    fn sample_snapshot(temp: f32, wear: u8, poh: u64) -> SmartSnapshot {
        SmartSnapshot {
            drive_id: "linux:/dev/nvme0n1".to_string(),
            sampled_at_epoch_ms: 1_700_000_000_000,
            source: TelemetrySource::UnprivilegedOs,
            degradation: None,
            health_status: HealthStatus::Good,
            wear_percent_used: Some(wear),
            available_spare: Some(100),
            available_spare_threshold: Some(10),
            critical_warning_bits: Some(0),
            temp_celsius: Some(temp),
            temp_warn_c: Some(65.0),
            temp_crit_c: Some(75.0),
            extra_temps_celsius: vec![("Sensor 2".to_string(), temp - 1.0)],
            power_on_hours: Some(poh),
            power_cycles: Some(10),
            total_bytes_written: Some(1_000_000),
            total_bytes_read: Some(2_000_000),
            unsafe_shutdowns: Some(1),
            media_errors: Some(0),
            throttle_transitions: Some(2),
            throttle_time_secs: Some(3),
            raw_attributes: Vec::new(),
        }
    }

    fn sample_report() -> BenchReport {
        BenchReport {
            schema_version: 1,
            privacy_masked: false,
            app_version: "0.1.0".to_string(),
            os_info: "Linux test".to_string(),
            engine_name: "mock".to_string(),
            drive: Some(PhysicalDrive {
                id: "linux:/dev/nvme0n1".to_string(),
                model: "Fancy Drive, \"Pro\"\nEdition".to_string(),
                serial: Some("SN12345678".to_string()),
                firmware: Some("1.0".to_string()),
                capacity_bytes: 1_000_000_000_000,
                bus: BusType::Nvme,
                interface_desc: "NVMe".to_string(),
                is_rotational: Some(false),
                is_removable: false,
                logical_block_size: 512,
                physical_block_size: Some(4096),
                controller_path: None,
                mount_points: Vec::new(),
            }),
            config: BenchConfig {
                target_dir: PathBuf::from("/tmp/ferrodisc, \"bench\" dir"),
                test_file_size_bytes: 1_073_741_824,
                fill_mode: FillMode::Random,
                durability: DurabilityMode::Unbuffered,
                alignment_bytes: 4096,
                tick_interval_ms: 100,
                thermal_abort_c: Some(f32::INFINITY),
                phases: vec![sample_phase_spec()],
            },
            started_at_epoch_ms: 1_700_000_000_000,
            duration_ms: 15_000,
            smart_before: Some(sample_snapshot(35.0, 1, 100)),
            smart_after: Some(sample_snapshot(45.0, 2, 101)),
            phases: vec![PhaseSummary {
                phase_idx: 0,
                spec: sample_phase_spec(),
                read_bytes: 2_000_000_000,
                write_bytes: 0,
                ops_completed: 1_907,
                avg_mb_s: 1_234.5,
                best_mb_s: f64::INFINITY,
                median_mb_s: 1_200.0,
                avg_iops: 1_176.0,
                latency: latency(),
                per_pass_mb_s: vec![1_100.0, 1_200.0, 1_300.0],
            }],
            ticks: vec![
                BenchTick {
                    phase_idx: 0,
                    pass_idx: 0,
                    is_warmup: true,
                    elapsed_ms: 100,
                    phase_elapsed_ms: 100,
                    interval_mb_s: f64::NAN,
                    interval_iops: f64::INFINITY,
                    interval_latency: latency(),
                },
                BenchTick {
                    phase_idx: 0,
                    pass_idx: 0,
                    is_warmup: false,
                    elapsed_ms: 200,
                    phase_elapsed_ms: 200,
                    interval_mb_s: 1_250.0,
                    interval_iops: 1_200.0,
                    interval_latency: latency(),
                },
            ],
            thermal_samples: vec![
                ThermalSample {
                    elapsed_ms: 100,
                    temp_celsius: Some(f32::NAN),
                    extra_temps_celsius: vec![
                        ("Sensor 2".to_string(), f32::NAN),
                        ("Sensor 3".to_string(), 40.0),
                    ],
                },
                ThermalSample {
                    elapsed_ms: 200,
                    temp_celsius: Some(42.0),
                    extra_temps_celsius: Vec::new(),
                },
            ],
        }
    }

    #[test]
    fn json_export_sanitizes_non_finite_values() -> Result<(), Box<dyn std::error::Error>> {
        let report = sample_report();
        let json = export_report_json(&report);
        assert!(!json.contains("NaN"));
        assert!(!json.contains("Infinity"));
        let value: serde_json::Value = serde_json::from_str(&json)?;
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["config"]["thermal_abort_c"], serde_json::Value::Null);
        assert_eq!(value["phases"][0]["best_mb_s"], 0.0);
        assert_eq!(value["phases"][0]["avg_mb_s"], 1234.5);
        assert_eq!(value["ticks"][0]["interval_mb_s"], 0.0);
        assert_eq!(value["ticks"][0]["interval_iops"], 0.0);
        assert_eq!(
            value["thermal_samples"][0]["temp_celsius"],
            serde_json::Value::Null
        );
        assert_eq!(
            value["thermal_samples"][0]["extra_temps_celsius"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert!(json.contains('\n'));
        Ok(())
    }

    #[test]
    fn phases_csv_has_label_direction_and_quotes_arbitrary_fields()
    -> Result<(), Box<dyn std::error::Error>> {
        let report = sample_report();
        let csv_text = export_phases_csv(&report);
        let mut reader = csv::Reader::from_reader(csv_text.as_bytes());
        let headers = reader.headers()?.clone();
        let header_vec: Vec<&str> = headers.iter().collect();
        assert!(header_vec.contains(&"label"));
        assert!(header_vec.contains(&"direction"));
        assert!(header_vec.contains(&"drive_model"));
        assert!(header_vec.contains(&"target_dir"));

        let label_col = headers
            .iter()
            .position(|h| h == "label")
            .unwrap_or(usize::MAX);
        let direction_col = headers
            .iter()
            .position(|h| h == "direction")
            .unwrap_or(usize::MAX);
        let model_col = headers
            .iter()
            .position(|h| h == "drive_model")
            .unwrap_or(usize::MAX);
        let target_col = headers
            .iter()
            .position(|h| h == "target_dir")
            .unwrap_or(usize::MAX);
        let avg_col = headers
            .iter()
            .position(|h| h == "avg_mb_s")
            .unwrap_or(usize::MAX);
        let per_pass_col = headers
            .iter()
            .position(|h| h == "per_pass_mb_s")
            .unwrap_or(usize::MAX);
        assert!(label_col < header_vec.len());
        assert!(direction_col < header_vec.len());
        assert!(model_col < header_vec.len());
        assert!(target_col < header_vec.len());
        assert!(avg_col < header_vec.len());
        assert!(per_pass_col < header_vec.len());

        let records: Vec<csv::StringRecord> = reader.records().collect::<Result<Vec<_>, _>>()?;
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.len(), headers.len());
        assert_eq!(record.get(label_col), Some("SEQ1M Q8T1"));
        assert_eq!(record.get(direction_col), Some("Read"));
        assert_eq!(record.get(model_col), Some("Fancy Drive, \"Pro\"\nEdition"));
        assert_eq!(
            record.get(target_col),
            Some("/tmp/ferrodisc, \"bench\" dir")
        );
        assert_eq!(record.get(avg_col), Some("1234.500000"));
        assert_eq!(
            record.get(per_pass_col),
            Some("1100.000000,1200.000000,1300.000000")
        );

        // Raw CSV text must quote embedded commas/quotes/newlines.
        assert!(csv_text.contains("\"Fancy Drive, \"\"Pro\"\"\nEdition\""));
        Ok(())
    }

    #[test]
    fn ticks_csv_exports_warmup_flag_and_sanitized_numbers()
    -> Result<(), Box<dyn std::error::Error>> {
        let report = sample_report();
        let csv_text = export_ticks_csv(&report);
        let mut reader = csv::Reader::from_reader(csv_text.as_bytes());
        let headers = reader.headers()?.clone();
        let warmup_col = headers
            .iter()
            .position(|h| h == "is_warmup")
            .unwrap_or(usize::MAX);
        let mb_col = headers
            .iter()
            .position(|h| h == "interval_mb_s")
            .unwrap_or(usize::MAX);
        let records: Vec<csv::StringRecord> = reader.records().collect::<Result<Vec<_>, _>>()?;
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].get(warmup_col), Some("true"));
        assert_eq!(records[0].get(mb_col), Some("0.000000"));
        assert_eq!(records[1].get(warmup_col), Some("false"));
        assert_eq!(records[1].get(mb_col), Some("1250.000000"));
        Ok(())
    }

    #[test]
    fn smart_delta_computes_and_handles_missing_or_reset_values() {
        let before = sample_snapshot(35.0, 1, 100);
        let after = sample_snapshot(45.0, 2, 101);
        let delta = SmartDelta::from_snapshots(&before, &after);
        assert_eq!(delta.temp_celsius, Some(10.0));
        assert_eq!(delta.wear_percent_used, Some(1));
        assert_eq!(delta.power_on_hours, Some(1));
        assert_eq!(delta.total_bytes_written, Some(0));
        assert_eq!(delta.throttle_transitions, Some(0));

        assert_eq!(SmartDelta::compute(None, Some(&after)), None);
        assert_eq!(SmartDelta::compute(Some(&before), None), None);
        assert!(SmartDelta::compute(Some(&before), Some(&after)).is_some());

        let reset = sample_snapshot(40.0, 0, 50);
        let delta = SmartDelta::from_snapshots(&after, &reset);
        assert_eq!(delta.power_on_hours, None);
        assert_eq!(delta.wear_percent_used, Some(-2));

        let mut missing = sample_snapshot(f32::NAN, 0, 0);
        missing.temp_celsius = None;
        let delta = SmartDelta::from_snapshots(&missing, &after);
        assert_eq!(delta.temp_celsius, None);
    }

    #[test]
    fn json_export_enforces_serial_masking_when_privacy_masked_flag_is_set()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut report = sample_report();
        report.privacy_masked = true;
        assert_eq!(
            report
                .drive
                .as_ref()
                .and_then(|drive| drive.serial.as_deref()),
            Some("SN12345678")
        );

        let json = export_report_json(&report);
        assert!(!json.contains("SN12345678"));
        assert!(json.contains("******5678"));
        let value: serde_json::Value = serde_json::from_str(&json)?;
        assert_eq!(value["privacy_masked"], true);
        assert_eq!(value["drive"]["serial"], "******5678");
        Ok(())
    }

    #[test]
    fn summary_text_contains_phases_smart_and_masks_serial_when_requested() {
        let mut report = sample_report();
        report.privacy_masked = true;
        let text = format_summary_text(&report);
        assert!(text.contains("ferroDisc Benchmark Summary"));
        assert!(text.contains("SEQ1M Q8T1 Read"));
        assert!(text.contains("1234.50 MB/s"));
        assert!(text.contains("SMART before:"));
        assert!(text.contains("SMART after:"));
        assert!(text.contains("SMART delta:"));
        assert!(text.contains("+10.0 °C"));
        assert!(text.contains("******5678"));
        assert!(!text.contains("SN12345678"));
        assert!(!text.contains("NaN"));
        assert!(!text.contains("Infinity"));
    }

    #[test]
    fn summary_text_keeps_serial_when_not_masked() {
        let report = sample_report();
        let text = format_summary_text(&report);
        assert!(text.contains("SN12345678"));
        assert!(text.contains("Phases (1):"));
    }
}
