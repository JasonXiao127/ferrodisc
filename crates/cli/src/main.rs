//! Headless CLI entry point for ferroDisc.

mod smart_cli;
mod thermal;

use clap::{Args, Parser, Subcommand};
use ferrodisc_bench::run_benchmark;
use ferrodisc_core::{
    BenchEvent, BenchPreset, BenchReport, DegradationReason, DiskError, DurabilityMode, FillMode,
    SmartReadOptions, TelemetrySource, export_phases_csv, export_report_json, export_ticks_csv,
    format_summary_text, masked_drive, masked_report, sanitize_f64, validate_config,
};
use ferrodisc_smart::SmartOrchestrator;
use smart_cli::{
    find_drive_for_path, format_drive_table, format_smart_text, list_drives_json,
    sanitize_terminal, smart_json,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Instant;
use thermal::ThermalPoller;

const EXIT_OK: u8 = 0;
const EXIT_ERROR: u8 = 1;
const EXIT_BAD_ARGS: u8 = 2;
const EXIT_CANCELLED: u8 = 3;
const EXIT_PERMISSION_DENIED: u8 = 4;

#[derive(Debug, Parser)]
#[command(
    name = "ferrodisc",
    version,
    about = "ferroDisc — storage benchmarking and drive health CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List discovered physical drives.
    List {
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Mask drive serial numbers.
        #[arg(long)]
        mask_serial: bool,
    },
    /// Show S.M.A.R.T. details for a drive.
    Smart {
        /// Drive identifier, e.g. linux:/dev/nvme0n1.
        drive_id: String,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
        /// Mask drive serial numbers.
        #[arg(long)]
        mask_serial: bool,
        /// Disable the optional smartctl fallback.
        #[arg(long)]
        no_smartctl: bool,
    },
    /// Run a storage benchmark.
    Bench(BenchArgs),
}

#[derive(Debug, Args)]
struct BenchArgs {
    /// Target directory for the temporary benchmark file.
    path: PathBuf,
    /// Benchmark preset: default, nvme, peak, realworld, thermal.
    #[arg(long, value_parser = parse_preset_arg, default_value = "default")]
    preset: BenchPreset,
    /// Test file size (e.g. 1G, 512M); defaults to the preset size (1G, or 16G for thermal).
    #[arg(long, value_parser = parse_size_arg)]
    size: Option<u64>,
    /// Number of timed passes per phase; defaults to the preset value (3, or 1 for thermal).
    #[arg(long, value_parser = parse_passes_arg)]
    passes: Option<u32>,
    /// Timed duration per pass in seconds; defaults to the preset value (5, or 120 for thermal).
    #[arg(
        long = "duration-s",
        value_name = "SECONDS",
        value_parser = parse_seconds_to_ms_arg
    )]
    duration_ms: Option<u64>,
    /// Warmup duration per pass in seconds; defaults to the preset value (1, or 0 for thermal).
    #[arg(
        long = "warmup-s",
        value_name = "SECONDS",
        value_parser = parse_seconds_to_ms_arg
    )]
    warmup_ms: Option<u64>,
    /// Fill the test file with zeros instead of random data.
    #[arg(long)]
    zero_fill: bool,
    /// Use write-through durability instead of unbuffered I/O.
    #[arg(long)]
    write_through: bool,
    /// Append a mixed read/write phase per row using this read percentage (0-100).
    #[arg(long, value_parser = parse_mix_arg)]
    mix: Option<u8>,
    /// Cancel the benchmark when drive temperature reaches this Celsius threshold.
    #[arg(long, value_name = "CELSIUS", value_parser = parse_thermal_abort_arg)]
    thermal_abort_c: Option<f32>,
    /// Write the JSON report to a file, or `-` for stdout (pure JSON, no other stdout output).
    #[arg(long, value_name = "FILE|-")]
    json: Option<String>,
    /// Write phases.csv and ticks.csv into this directory.
    #[arg(long, value_name = "DIR")]
    csv_dir: Option<PathBuf>,
    /// Mask drive serial numbers in all outputs.
    #[arg(long)]
    mask_serial: bool,
    /// Disable the optional smartctl fallback for S.M.A.R.T. reads.
    #[arg(long)]
    no_smartctl: bool,
}

fn main() -> std::process::ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => err.exit(),
    };
    std::process::ExitCode::from(run_cli(cli))
}

fn run_cli(cli: Cli) -> u8 {
    match cli.command {
        Command::List { json, mask_serial } => run_list_command(json, mask_serial),
        Command::Smart {
            drive_id,
            json,
            mask_serial,
            no_smartctl,
        } => run_smart_command(&drive_id, json, mask_serial, no_smartctl),
        Command::Bench(args) => run_bench_command(args),
    }
}

fn default_read_options(no_smartctl: bool) -> SmartReadOptions {
    SmartReadOptions {
        fast_temp_only: false,
        avoid_waking_standby: false,
        allow_smartctl_fallback: !no_smartctl,
    }
}

fn run_list_command(json: bool, mask_serial: bool) -> u8 {
    let orchestrator = SmartOrchestrator::system_default();
    let drives = orchestrator.discover_drives();
    if drives.is_empty() {
        eprintln!("warning: no physical drives discovered");
    }
    if json {
        match list_drives_json(&drives, mask_serial) {
            Ok(text) => {
                println!("{text}");
                EXIT_OK
            }
            Err(err) => {
                eprintln!("error: failed to serialize drive list: {err}");
                EXIT_ERROR
            }
        }
    } else {
        println!("{}", format_drive_table(&drives, mask_serial));
        EXIT_OK
    }
}

fn run_smart_command(drive_id: &str, json: bool, mask_serial: bool, no_smartctl: bool) -> u8 {
    let orchestrator = SmartOrchestrator::system_default();
    let drives = orchestrator.discover_drives();
    let Some(drive) = drives.iter().find(|drive| drive.id == drive_id).cloned() else {
        eprintln!("error: drive `{}` not found", sanitize_terminal(drive_id));
        if drives.is_empty() {
            eprintln!("note: no physical drives were discovered");
        } else {
            let available: Vec<String> = drives
                .iter()
                .map(|drive| sanitize_terminal(&drive.id))
                .collect();
            eprintln!("available drive IDs: {}", available.join(", "));
        }
        return EXIT_ERROR;
    };

    let snapshot = orchestrator.read_smart(&drive, default_read_options(no_smartctl));
    let permission_denied = snapshot.source == TelemetrySource::Unavailable
        && snapshot.degradation == Some(DegradationReason::PermissionDenied);
    if permission_denied {
        eprintln!(
            "error: permission denied reading S.M.A.R.T. data for {}; try running with elevated privileges",
            sanitize_terminal(&drive.id)
        );
    } else if snapshot.source == TelemetrySource::Unavailable {
        match snapshot.degradation {
            Some(reason) => eprintln!(
                "warning: S.M.A.R.T. data unavailable for {} ({reason:?})",
                sanitize_terminal(&drive.id)
            ),
            None => eprintln!(
                "warning: S.M.A.R.T. data unavailable for {}",
                sanitize_terminal(&drive.id)
            ),
        }
    }

    let output_drive = if mask_serial {
        masked_drive(&drive)
    } else {
        drive
    };
    if json {
        match smart_json(&output_drive, &snapshot) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                eprintln!("error: failed to serialize S.M.A.R.T. data: {err}");
                return EXIT_ERROR;
            }
        }
    } else {
        println!("{}", format_smart_text(&output_drive, &snapshot));
    }

    if permission_denied {
        EXIT_PERMISSION_DENIED
    } else {
        EXIT_OK
    }
}

fn run_bench_command(args: BenchArgs) -> u8 {
    let BenchArgs {
        path,
        preset,
        size,
        passes,
        duration_ms,
        warmup_ms,
        zero_fill,
        write_through,
        mix,
        thermal_abort_c,
        json,
        csv_dir,
        mask_serial,
        no_smartctl,
    } = args;

    let mut config = preset.build_config_with_mix(path.clone(), mix);
    if let Some(size) = size {
        config.test_file_size_bytes = size;
    }
    for phase in &mut config.phases {
        if let Some(passes) = passes {
            phase.passes = passes;
        }
        if let Some(duration_ms) = duration_ms {
            phase.duration_ms = duration_ms;
        }
        if let Some(warmup_ms) = warmup_ms {
            phase.warmup_ms = warmup_ms;
        }
    }
    if zero_fill {
        config.fill_mode = FillMode::Zero;
    }
    if write_through {
        config.durability = DurabilityMode::WriteThrough;
    }
    config.thermal_abort_c = thermal_abort_c;

    if let Err(err) = validate_config(&config) {
        eprintln!("error: {err}");
        return EXIT_BAD_ARGS;
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let handler_cancel = Arc::clone(&cancel);
    let presses = Arc::new(AtomicU8::new(0));
    let handler_presses = Arc::clone(&presses);
    if let Err(err) = ctrlc::set_handler(move || {
        let press = handler_presses.fetch_add(1, Ordering::SeqCst);
        match press {
            0 => {
                handler_cancel.store(true, Ordering::SeqCst);
                eprintln!("Cancelling and cleaning up temp file…");
            }
            1 => eprintln!("Waiting up to 5 s for kernel I/O drain…"),
            _ => {}
        }
    }) {
        eprintln!("warning: failed to install Ctrl-C handler: {err}");
    }

    let orchestrator = Arc::new(SmartOrchestrator::system_default());
    let read_options = default_read_options(no_smartctl);
    let matched_drive = find_drive_for_path(&orchestrator, &path);
    if matched_drive.is_none() {
        eprintln!(
            "warning: target path does not match any physical drive; S.M.A.R.T. sampling disabled"
        );
    }
    let smart_before = matched_drive
        .as_ref()
        .map(|drive| orchestrator.read_smart(drive, read_options));

    // `run_start` is captured immediately after `smart_before` finishes and shared with both
    // the benchmark engine and the background thermal poller.
    let run_start = Instant::now();
    let poller = matched_drive.as_ref().and_then(|drive| {
        ThermalPoller::start(
            Arc::clone(&orchestrator),
            drive.clone(),
            run_start,
            Arc::clone(&cancel),
            config.thermal_abort_c,
        )
    });

    let mut on_event = |event: BenchEvent| report_progress(&event);
    let run_result = run_benchmark(&config, run_start, cancel.as_ref(), &mut on_event);
    let (thermal_samples, thermal_abort) = match poller {
        Some(poller) => poller.stop(),
        None => (Vec::new(), None),
    };

    let mut report = match run_result {
        Ok(report) => report,
        Err(err) => {
            if let Some(abort) = &thermal_abort {
                eprintln!("error: benchmark cancelled: {}", abort.message());
                return EXIT_CANCELLED;
            }
            eprintln!("error: {err}");
            return exit_code_for_error(&err);
        }
    };

    let smart_after = matched_drive
        .as_ref()
        .map(|drive| orchestrator.read_smart(drive, read_options));
    report.drive = matched_drive;
    report.smart_before = smart_before;
    report.smart_after = smart_after;
    report.thermal_samples = thermal_samples;

    let mut exit_code = EXIT_OK;
    if let Some(abort) = &thermal_abort {
        eprintln!(
            "error: benchmark finished after thermal abort: {}",
            abort.message()
        );
        exit_code = EXIT_CANCELLED;
    }
    let report = if mask_serial {
        masked_report(&report)
    } else {
        report
    };

    let json_to_stdout = matches!(json.as_deref(), Some("-"));
    if let Some(target) = json.as_deref() {
        let json_text = export_report_json(&report);
        if target == "-" {
            println!("{json_text}");
        } else if let Err(err) = std::fs::write(target, json_text) {
            eprintln!("error: failed to write JSON report to {target}: {err}");
            if exit_code == EXIT_OK {
                exit_code = EXIT_ERROR;
            }
        }
    }
    if let Some(dir) = csv_dir.as_ref()
        && let Err(err) = write_csv_outputs(dir, &report)
    {
        eprintln!("error: {err}");
        if exit_code == EXIT_OK {
            exit_code = EXIT_ERROR;
        }
    }
    if !json_to_stdout {
        println!("{}", format_summary_text(&report));
    }
    exit_code
}

fn write_csv_outputs(dir: &Path, report: &BenchReport) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("failed to create CSV directory {}: {err}", dir.display()))?;
    let phases_path = dir.join("phases.csv");
    std::fs::write(&phases_path, export_phases_csv(report))
        .map_err(|err| format!("failed to write {}: {err}", phases_path.display()))?;
    let ticks_path = dir.join("ticks.csv");
    std::fs::write(&ticks_path, export_ticks_csv(report))
        .map_err(|err| format!("failed to write {}: {err}", ticks_path.display()))?;
    Ok(())
}

fn report_progress(event: &BenchEvent) {
    match event {
        BenchEvent::Allocating {
            bytes_written,
            total_bytes,
        } => {
            let percent = if *total_bytes > 0 {
                (*bytes_written as f64 / *total_bytes as f64) * 100.0
            } else {
                0.0
            };
            eprintln!(
                "Allocating {:.1}% ({}/{total_bytes} bytes)",
                sanitize_f64(percent),
                bytes_written
            );
        }
        BenchEvent::Flushing {
            phase_idx: None,
            elapsed_ms,
        } => eprintln!("Flushing test file (elapsed {elapsed_ms} ms)…"),
        BenchEvent::Flushing {
            phase_idx: Some(phase_idx),
            elapsed_ms,
        } => eprintln!("Flushing phase {phase_idx} (elapsed {elapsed_ms} ms)…"),
        BenchEvent::PhaseStarted { phase_idx, spec } => eprintln!(
            "Phase {phase_idx}: {} {}",
            spec.short_label(),
            spec.direction_label()
        ),
        BenchEvent::WarmupStarted {
            phase_idx,
            pass_idx,
        } => eprintln!("  Phase {phase_idx} pass {pass_idx}: warmup…"),
        BenchEvent::Tick(_) => {}
        BenchEvent::PhaseCompleted { phase_idx, summary } => eprintln!(
            "  Phase {phase_idx} complete: avg {:.2} MB/s | best {:.2} MB/s | median {:.2} MB/s",
            sanitize_f64(summary.avg_mb_s),
            sanitize_f64(summary.best_mb_s),
            sanitize_f64(summary.median_mb_s)
        ),
    }
}

fn exit_code_for_error(err: &DiskError) -> u8 {
    match err {
        DiskError::PermissionDenied(_) => EXIT_PERMISSION_DENIED,
        DiskError::Cancelled => EXIT_CANCELLED,
        _ => EXIT_ERROR,
    }
}

fn parse_preset_arg(raw: &str) -> Result<BenchPreset, String> {
    match BenchPreset::from_cli_name(raw) {
        Some(preset) if !matches!(preset, BenchPreset::Custom) => Ok(preset),
        _ => Err(format!(
            "invalid preset `{raw}` (expected default, nvme, peak, realworld, or thermal)"
        )),
    }
}

fn parse_size_arg(raw: &str) -> Result<u64, String> {
    parse_size(raw)
}

fn parse_size(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("size must not be empty".to_string());
    }
    let bytes = trimmed.as_bytes();
    let mut split = 0usize;
    while split < bytes.len() && (bytes[split].is_ascii_digit() || bytes[split] == b'.') {
        split += 1;
    }
    if split == 0 {
        return Err(format!(
            "invalid size `{raw}` (expected e.g. 1G, 512M, or a byte count)"
        ));
    }
    let number: f64 = trimmed[..split]
        .parse()
        .map_err(|_| format!("invalid size number in `{raw}`"))?;
    let suffix = trimmed[split..].trim().to_ascii_lowercase();
    let multiplier: u64 = match suffix.as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1_024,
        "m" | "mb" | "mib" => 1_024 * 1_024,
        "g" | "gb" | "gib" => 1_024 * 1_024 * 1_024,
        "t" | "tb" | "tib" => 1_024 * 1_024 * 1_024 * 1_024,
        _ => {
            return Err(format!(
                "invalid size suffix in `{raw}` (use B, K/M/G/T or KiB/MiB/GiB/TiB)"
            ));
        }
    };
    if !number.is_finite() || number <= 0.0 {
        return Err(format!("size must be a positive finite number: `{raw}`"));
    }
    let scaled = number * multiplier as f64;
    if !scaled.is_finite() || scaled < 1.0 || scaled >= u64::MAX as f64 {
        return Err(format!("size is out of range: `{raw}`"));
    }
    let value = scaled.round() as u64;
    if value == 0 {
        return Err(format!("size must be at least 1 byte: `{raw}`"));
    }
    Ok(value)
}

fn parse_passes_arg(raw: &str) -> Result<u32, String> {
    let value: u32 = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid passes value `{raw}` (expected an integer >= 1)"))?;
    if value == 0 {
        return Err("passes must be >= 1".to_string());
    }
    Ok(value)
}

fn parse_seconds_to_ms_arg(raw: &str) -> Result<u64, String> {
    let value: f64 = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid seconds value `{raw}`"))?;
    if !value.is_finite() || value < 0.0 {
        return Err(format!(
            "seconds must be a finite non-negative number: `{raw}`"
        ));
    }
    let ms = value * 1_000.0;
    if !ms.is_finite() || ms >= u64::MAX as f64 {
        return Err(format!("seconds value is out of range: `{raw}`"));
    }
    Ok(ms.round() as u64)
}

fn parse_mix_arg(raw: &str) -> Result<u8, String> {
    let value: u8 = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid mix value `{raw}` (expected an integer 0-100)"))?;
    if value > 100 {
        return Err(format!("mix read percentage must be 0-100, got {value}"));
    }
    Ok(value)
}

const MIN_THERMAL_ABORT_C: f32 = 1.0;
const MAX_THERMAL_ABORT_C: f32 = 150.0;

fn parse_thermal_abort_arg(raw: &str) -> Result<f32, String> {
    let value: f32 = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid temperature threshold `{raw}`"))?;
    if !value.is_finite() {
        return Err(format!("temperature threshold must be finite: `{raw}`"));
    }
    if !(MIN_THERMAL_ABORT_C..=MAX_THERMAL_ABORT_C).contains(&value) {
        return Err(format!(
            "temperature threshold must be between {MIN_THERMAL_ABORT_C:.0} and {MAX_THERMAL_ABORT_C:.0} C: `{raw}`"
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes_with_binary_suffixes() {
        assert_eq!(parse_size("512"), Ok(512));
        assert_eq!(parse_size("4K"), Ok(4_096));
        assert_eq!(parse_size("16M"), Ok(16 * 1_024 * 1_024));
        assert_eq!(parse_size("1G"), Ok(1_024 * 1_024 * 1_024));
        assert_eq!(parse_size("1gib"), Ok(1_024 * 1_024 * 1_024));
        assert_eq!(parse_size("1.5M"), Ok(1_572_864));
        assert_eq!(parse_size("2TB"), Ok(2 * 1_024u64.pow(4)));
    }

    #[test]
    fn rejects_invalid_sizes() {
        assert!(parse_size("").is_err());
        assert!(parse_size("G").is_err());
        assert!(parse_size("0").is_err());
        assert!(parse_size("-1G").is_err());
        assert!(parse_size("1X").is_err());
        assert!(parse_size("NaN").is_err());
    }

    #[test]
    fn parses_and_rejects_seconds_passes_mix_and_temperature() {
        assert_eq!(parse_seconds_to_ms_arg("5"), Ok(5_000));
        assert_eq!(parse_seconds_to_ms_arg("0"), Ok(0));
        assert_eq!(parse_seconds_to_ms_arg("0.25"), Ok(250));
        assert!(parse_seconds_to_ms_arg("-1").is_err());
        assert!(parse_seconds_to_ms_arg("inf").is_err());
        assert!(parse_seconds_to_ms_arg("abc").is_err());

        assert_eq!(parse_passes_arg("3"), Ok(3));
        assert!(parse_passes_arg("0").is_err());
        assert!(parse_passes_arg("x").is_err());

        assert_eq!(parse_mix_arg("70"), Ok(70));
        assert_eq!(parse_mix_arg("0"), Ok(0));
        assert_eq!(parse_mix_arg("100"), Ok(100));
        assert!(parse_mix_arg("101").is_err());

        assert_eq!(parse_thermal_abort_arg("80"), Ok(80.0));
        assert_eq!(parse_thermal_abort_arg("1"), Ok(1.0));
        assert_eq!(parse_thermal_abort_arg("150"), Ok(150.0));
        assert!(parse_thermal_abort_arg("0").is_err());
        assert!(parse_thermal_abort_arg("-5").is_err());
        assert!(parse_thermal_abort_arg("0.5").is_err());
        assert!(parse_thermal_abort_arg("150.1").is_err());
        assert!(parse_thermal_abort_arg("500").is_err());
        assert!(parse_thermal_abort_arg("NaN").is_err());
        assert!(parse_thermal_abort_arg("inf").is_err());
    }

    #[test]
    fn parses_only_supported_presets() {
        assert_eq!(parse_preset_arg("default"), Ok(BenchPreset::Default));
        assert_eq!(parse_preset_arg("nvme"), Ok(BenchPreset::NvmeSsd));
        assert_eq!(parse_preset_arg("peak"), Ok(BenchPreset::Peak));
        assert_eq!(parse_preset_arg("realworld"), Ok(BenchPreset::RealWorld));
        assert_eq!(parse_preset_arg("thermal"), Ok(BenchPreset::ThermalStress));
        assert!(parse_preset_arg("custom").is_err());
        assert!(parse_preset_arg("nope").is_err());
    }

    #[test]
    fn maps_error_exit_codes() {
        assert_eq!(exit_code_for_error(&DiskError::Cancelled), EXIT_CANCELLED);
        assert_eq!(
            exit_code_for_error(&DiskError::PermissionDenied("denied".to_string())),
            EXIT_PERMISSION_DENIED
        );
        assert_eq!(
            exit_code_for_error(&DiskError::InvalidConfig("bad".to_string())),
            EXIT_ERROR
        );
        assert_eq!(
            exit_code_for_error(&DiskError::DirectIoUnsupported("tmpfs".to_string())),
            EXIT_ERROR
        );
    }
}
