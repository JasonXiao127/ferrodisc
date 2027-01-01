//! Tier 3 `smartctl` JSON fallback (gated by `SmartReadOptions::allow_smartctl_fallback`).

use crate::ata_parse::{
    ata_attribute_name, derive_temps_from_attributes, wear_percent_from_attributes,
};
use crate::health::{evaluate_attribute_status, evaluate_health, sanitize_snapshot_thresholds};
use crate::nvme_parse::{NvmeLog, data_units_to_bytes};
use ferrodisc_core::{
    HealthStatus, PhysicalDrive, RawSmartAttribute, SmartReadOptions, SmartSnapshot,
    TelemetrySource,
};
use serde_json::Value;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Maximum time smartctl may run before it is killed.
pub const SMARTCTL_TIMEOUT_MS: u64 = 2000;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// smartctl accepts JSON when the lower two exit-status bits are both clear.
pub fn exit_code_acceptable(code: i32) -> bool {
    (code & 0b11) == 0
}

/// Map a ferroDisc drive ID to the device argument smartctl expects.
///
/// Windows `PhysicalDriveN` maps to `/dev/pdN`.
pub fn smartctl_device_arg(drive_id: &str) -> String {
    let path = drive_id
        .strip_prefix("win:")
        .or_else(|| drive_id.strip_prefix("linux:"))
        .unwrap_or(drive_id);
    if let Some(number) = physical_drive_number(path) {
        return format!("/dev/pd{number}");
    }
    path.to_string()
}

fn physical_drive_number(path: &str) -> Option<u32> {
    let lower = path.to_ascii_lowercase();
    let marker = "physicaldrive";
    let marker_index = lower.find(marker)?;
    let digits = &path[marker_index + marker.len()..];
    let end = digits
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    digits[..end].parse::<u32>().ok()
}

/// Locate `smartctl` on `PATH` (and the default smartmontools Windows path).
pub fn find_smartctl() -> Option<PathBuf> {
    let executable_name = if cfg!(windows) {
        "smartctl.exe"
    } else {
        "smartctl"
    };
    if let Some(path_var) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path_var) {
            let candidate = directory.join(executable_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    #[cfg(windows)]
    {
        let fallback = PathBuf::from(r"C:\Program Files\smartmontools\bin\smartctl.exe");
        if fallback.is_file() {
            return Some(fallback);
        }
    }
    None
}

fn fallback_allowed(drive: &PhysicalDrive, opts: SmartReadOptions) -> bool {
    opts.allow_smartctl_fallback
        && !opts.fast_temp_only
        && !(opts.avoid_waking_standby && drive.is_rotational == Some(true))
}

/// Read SMART data through smartctl when fallback is allowed.
pub fn read_via_smartctl(drive: &PhysicalDrive, opts: SmartReadOptions) -> Option<SmartSnapshot> {
    if !fallback_allowed(drive, opts) {
        return None;
    }
    let executable = find_smartctl()?;
    let device_arg = smartctl_device_arg(&drive.id);
    let mut command = Command::new(executable);
    command
        .arg("-a")
        .arg("--json=c")
        .arg(&device_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn().ok()?;
    let stdout_handle = spawn_pipe_reader("smartctl-stdout", child.stdout.take());
    let stderr_handle = spawn_pipe_reader("smartctl-stderr", child.stderr.take());
    let (Some(stdout_handle), Some(stderr_handle)) = (stdout_handle, stderr_handle) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };

    let started = Instant::now();
    let timeout = Duration::from_millis(SMARTCTL_TIMEOUT_MS);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let _ = stderr_handle.join();

    let status = status?;
    let code = status.code()?;
    if !exit_code_acceptable(code) {
        return None;
    }
    let text = String::from_utf8_lossy(&stdout);
    parse_smartctl_json(&text, &drive.id)
}

fn spawn_pipe_reader<R>(name: &str, pipe: Option<R>) -> Option<JoinHandle<Vec<u8>>>
where
    R: Read + Send + 'static,
{
    let pipe = pipe?;
    thread::Builder::new()
        .name(name.to_string())
        .spawn(move || read_pipe(pipe))
        .ok()
}

fn read_pipe<R: Read>(mut pipe: R) -> Vec<u8> {
    let mut buffer = Vec::new();
    let _ = pipe.read_to_end(&mut buffer);
    buffer
}

/// Parse smartctl JSON (NVMe or ATA) into a snapshot with evaluated health.
pub fn parse_smartctl_json(json: &str, drive_id: &str) -> Option<SmartSnapshot> {
    let root: Value = serde_json::from_str(json).ok()?;
    if !root.is_object() {
        return None;
    }
    let passed = root
        .pointer("/smart_status/passed")
        .and_then(Value::as_bool);
    let has_nvme_log = root
        .get("nvme_smart_health_information_log")
        .is_some_and(Value::is_object);
    let protocol = root
        .pointer("/device/protocol")
        .and_then(Value::as_str)
        .unwrap_or("");
    let device_type = root
        .pointer("/device/type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_ata = root
        .pointer("/ata_smart_attributes/table")
        .is_some_and(Value::is_array)
        || protocol.eq_ignore_ascii_case("ATA")
        || device_type.eq_ignore_ascii_case("ata")
        || device_type.eq_ignore_ascii_case("sat");

    let mut snapshot = if has_nvme_log {
        parse_nvme_json(&root, drive_id)?
    } else if is_ata {
        parse_ata_json(&root, drive_id)?
    } else if passed.is_some() || root.get("temperature").is_some() {
        let mut snapshot = crate::blank_snapshot(drive_id, TelemetrySource::SmartctlFallback);
        snapshot.temp_celsius = root
            .pointer("/temperature/current")
            .and_then(value_f64)
            .and_then(finite_f32);
        snapshot
    } else {
        return None;
    };
    snapshot.health_status = evaluate_health(&snapshot, passed);
    Some(snapshot)
}

fn parse_nvme_json(root: &Value, drive_id: &str) -> Option<SmartSnapshot> {
    let log = root.get("nvme_smart_health_information_log")?;
    if !log.is_object() {
        return None;
    }

    let log_temp = get_f64(log, "temperature");
    let root_temp = root.pointer("/temperature/current").and_then(value_f64);
    let mut extra_temps_celsius = Vec::new();
    if let Some(sensors) = log.get("temperature_sensors").and_then(Value::as_array) {
        for (index, sensor) in sensors.iter().enumerate() {
            if let Some(temp) = value_f64(sensor)
                && temp > 0.0
                && let Some(temp) = finite_f32(temp)
            {
                extra_temps_celsius.push((format!("Sensor {}", index + 1), temp));
            }
        }
    }

    let tmt1_transitions = get_u64(log, "thm_temp1_trans_count");
    let tmt2_transitions = get_u64(log, "thm_temp2_trans_count");
    let throttle_transitions = match (tmt1_transitions, tmt2_transitions) {
        (None, None) => None,
        (first, second) => Some(first.unwrap_or(0).saturating_add(second.unwrap_or(0))),
    };
    let tmt1_time = get_u64(log, "thm_temp1_total_time");
    let tmt2_time = get_u64(log, "thm_temp2_total_time");
    let throttle_time_secs = match (tmt1_time, tmt2_time) {
        (None, None) => None,
        (first, second) => Some(first.unwrap_or(0).saturating_add(second.unwrap_or(0))),
    };

    let mut log_data = NvmeLog {
        critical_warning_bits: get_u64(log, "critical_warning").map(|value| value.min(255) as u8),
        temp_celsius: log_temp.or(root_temp).and_then(finite_f32),
        available_spare: get_u64(log, "available_spare").and_then(|value| u8::try_from(value).ok()),
        available_spare_threshold: get_u64(log, "available_spare_threshold")
            .and_then(|value| u8::try_from(value).ok()),
        wear_percent_used: get_u64(log, "percentage_used")
            .and_then(|value| u8::try_from(value).ok()),
        total_bytes_read: get_u128(log, "data_units_read").and_then(data_units_to_bytes),
        total_bytes_written: get_u128(log, "data_units_written").and_then(data_units_to_bytes),
        power_cycles: get_u64(log, "power_cycles"),
        power_on_hours: get_u64(log, "power_on_hours"),
        unsafe_shutdowns: get_u64(log, "unsafe_shutdowns"),
        media_errors: get_u64(log, "media_errors"),
        error_log_entries: get_u64(log, "num_err_log_entries"),
        warning_temp_time_min: get_u64(log, "warning_temp_time"),
        critical_temp_time_min: get_u64(log, "critical_comp_time")
            .or_else(|| get_u64(log, "critical_temp_time")),
        extra_temps_celsius,
        throttle_transitions,
        throttle_time_secs,
        raw_attributes: Vec::new(),
    };
    log_data.raw_attributes = log_data.build_raw_attributes();

    let mut snapshot = log_data.to_snapshot(drive_id, TelemetrySource::SmartctlFallback);
    snapshot.temp_warn_c = get_f64(log, "warning_temp_threshold")
        .or_else(|| root.pointer("/temperature/warning").and_then(value_f64))
        .and_then(finite_f32);
    snapshot.temp_crit_c = get_f64(log, "critical_temp_threshold")
        .or_else(|| root.pointer("/temperature/critical").and_then(value_f64))
        .and_then(finite_f32);
    sanitize_snapshot_thresholds(&mut snapshot);
    Some(snapshot)
}

fn parse_ata_json(root: &Value, drive_id: &str) -> Option<SmartSnapshot> {
    let mut attributes = Vec::new();
    if let Some(table) = root
        .pointer("/ata_smart_attributes/table")
        .and_then(Value::as_array)
    {
        for entry in table {
            let Some(id_value) = get_u64(entry, "id") else {
                continue;
            };
            let Ok(id) = u16::try_from(id_value) else {
                continue;
            };
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .map_or_else(|| ata_attribute_name(id).to_string(), ToString::to_string);
            let current = get_u64(entry, "value").and_then(|value| u8::try_from(value).ok());
            let worst = get_u64(entry, "worst").and_then(|value| u8::try_from(value).ok());
            let threshold = get_u64(entry, "thresh").and_then(|value| u8::try_from(value).ok());
            let flags_value = entry.pointer("/flags/value").and_then(value_u64);
            let is_prefail = entry
                .pointer("/flags/prefailure")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| flags_value.is_some_and(|flags| (flags & 1) != 0));
            let raw_value = entry.pointer("/raw/value").and_then(value_u64).unwrap_or(0);
            let raw_display = entry
                .pointer("/raw/string")
                .and_then(Value::as_str)
                .map_or_else(|| raw_value.to_string(), ToString::to_string);
            let mut attribute = RawSmartAttribute {
                id,
                name,
                current,
                worst,
                threshold,
                is_prefail,
                raw_value,
                raw_display,
                status: HealthStatus::Good,
            };
            attribute.status = evaluate_attribute_status(&attribute);
            attributes.push(attribute);
        }
    }

    let mut snapshot = crate::blank_snapshot(drive_id, TelemetrySource::SmartctlFallback);
    snapshot.wear_percent_used = wear_percent_from_attributes(&attributes);
    let (derived_temp, derived_extra) = derive_temps_from_attributes(&attributes);
    snapshot.temp_celsius = root
        .pointer("/temperature/current")
        .and_then(value_f64)
        .and_then(finite_f32)
        .or(derived_temp);
    snapshot.extra_temps_celsius = derived_extra;
    snapshot.temp_warn_c = root
        .pointer("/temperature/warning")
        .and_then(value_f64)
        .and_then(finite_f32);
    snapshot.temp_crit_c = root
        .pointer("/temperature/critical")
        .and_then(value_f64)
        .and_then(finite_f32);
    sanitize_snapshot_thresholds(&mut snapshot);
    snapshot.power_on_hours = root
        .pointer("/power_on_time/hours")
        .and_then(value_u64)
        .or_else(|| {
            attributes
                .iter()
                .find(|attribute| attribute.id == 9)
                .map(|attribute| attribute.raw_value)
        });
    snapshot.power_cycles = root
        .get("power_cycle_count")
        .and_then(value_u64)
        .or_else(|| {
            attributes
                .iter()
                .find(|attribute| attribute.id == 12)
                .map(|attribute| attribute.raw_value)
        });
    snapshot.raw_attributes = attributes;
    Some(snapshot)
}

fn finite_f32(value: f64) -> Option<f32> {
    let converted = value as f32;
    converted.is_finite().then_some(converted)
}

fn value_f64(value: &Value) -> Option<f64> {
    if let Some(number) = value.as_f64()
        && number.is_finite()
    {
        return Some(number);
    }
    if let Some(text) = value.as_str()
        && let Ok(number) = text.trim().parse::<f64>()
        && number.is_finite()
    {
        return Some(number);
    }
    None
}

fn value_u64(value: &Value) -> Option<u64> {
    if let Some(number) = value.as_u64() {
        return Some(number);
    }
    if let Some(number) = value.as_i64() {
        return u64::try_from(number).ok();
    }
    if let Some(text) = value.as_str() {
        return text.trim().parse::<u64>().ok();
    }
    None
}

fn value_u128(value: &Value) -> Option<u128> {
    if let Some(number) = value.as_u64() {
        return Some(u128::from(number));
    }
    if let Some(text) = value.as_str() {
        return text.trim().parse::<u128>().ok();
    }
    if let Some(number) = value.as_f64()
        && number.is_finite()
        && number >= 0.0
    {
        return Some(number as u128);
    }
    None
}

fn get_u64(object: &Value, key: &str) -> Option<u64> {
    object.get(key).and_then(value_u64)
}

fn get_u128(object: &Value, key: &str) -> Option<u128> {
    object.get(key).and_then(value_u128)
}

fn get_f64(object: &Value, key: &str) -> Option<f64> {
    object.get(key).and_then(value_f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_bitmask_accepts_only_clear_low_bits() {
        assert!(exit_code_acceptable(0));
        assert!(!exit_code_acceptable(1));
        assert!(!exit_code_acceptable(2));
        assert!(!exit_code_acceptable(3));
        assert!(exit_code_acceptable(4));
        assert!(exit_code_acceptable(8));
        assert!(exit_code_acceptable(64));
        assert!(!exit_code_acceptable(130));
        assert!(!exit_code_acceptable(-1));
    }

    #[test]
    fn maps_windows_and_linux_device_ids() {
        assert_eq!(smartctl_device_arg(r"win:\\.\PhysicalDrive0"), "/dev/pd0");
        assert_eq!(smartctl_device_arg(r"win:\\.\PhysicalDrive12"), "/dev/pd12");
        assert_eq!(smartctl_device_arg("win:PhysicalDrive3"), "/dev/pd3");
        assert_eq!(smartctl_device_arg("linux:/dev/nvme0n1"), "/dev/nvme0n1");
        assert_eq!(smartctl_device_arg("/dev/sda"), "/dev/sda");
        assert_eq!(
            smartctl_device_arg("win:\\\\.\\PhysicalDriveX"),
            "\\\\.\\PhysicalDriveX"
        );
    }

    #[test]
    fn fallback_is_gated_by_option() {
        let drive = PhysicalDrive {
            id: "linux:/dev/does-not-exist".to_string(),
            model: "Test".to_string(),
            serial: None,
            firmware: None,
            capacity_bytes: 0,
            bus: ferrodisc_core::BusType::UsbBridge,
            interface_desc: String::new(),
            is_rotational: None,
            is_removable: false,
            logical_block_size: 512,
            physical_block_size: None,
            controller_path: None,
            mount_points: Vec::new(),
        };
        assert!(
            read_via_smartctl(
                &drive,
                SmartReadOptions {
                    allow_smartctl_fallback: false,
                    ..SmartReadOptions::default()
                }
            )
            .is_none()
        );
        assert!(
            read_via_smartctl(
                &drive,
                SmartReadOptions {
                    fast_temp_only: true,
                    allow_smartctl_fallback: true,
                    ..SmartReadOptions::default()
                }
            )
            .is_none()
        );
        let mut rotational = drive.clone();
        rotational.is_rotational = Some(true);
        let avoid_opts = SmartReadOptions {
            avoid_waking_standby: true,
            allow_smartctl_fallback: true,
            ..SmartReadOptions::default()
        };
        assert!(!fallback_allowed(&rotational, avoid_opts));
        assert!(fallback_allowed(&drive, avoid_opts));
        let mut ssd = drive.clone();
        ssd.is_rotational = Some(false);
        assert!(fallback_allowed(&ssd, avoid_opts));
    }

    #[test]
    fn parses_nvme_smartctl_json() {
        let json = r#"{
            "device": {"name": "/dev/nvme0n1", "type": "nvme", "protocol": "NVMe"},
            "smart_status": {"passed": true},
            "temperature": {"current": 37},
            "nvme_smart_health_information_log": {
                "critical_warning": 0,
                "temperature": 37,
                "available_spare": 100,
                "available_spare_threshold": 10,
                "percentage_used": 3,
                "data_units_read": 1000,
                "data_units_written": 2000,
                "power_cycles": 5,
                "power_on_hours": 123,
                "unsafe_shutdowns": 1,
                "media_errors": 0,
                "num_err_log_entries": 0,
                "warning_temp_time": 0,
                "critical_comp_time": 0,
                "temperature_sensors": [38, 0, 39],
                "thm_temp1_trans_count": 2,
                "thm_temp2_trans_count": 3,
                "thm_temp1_total_time": 10,
                "thm_temp2_total_time": 20
            }
        }"#;
        let Some(snapshot) = parse_smartctl_json(json, "linux:/dev/nvme0n1") else {
            panic!("expected NVMe smartctl JSON to parse");
        };
        assert_eq!(snapshot.source, TelemetrySource::SmartctlFallback);
        assert_eq!(snapshot.health_status, HealthStatus::Good);
        assert_eq!(snapshot.temp_celsius, Some(37.0));
        assert_eq!(snapshot.wear_percent_used, Some(3));
        assert_eq!(snapshot.total_bytes_read, Some(512_000_000));
        assert_eq!(snapshot.total_bytes_written, Some(1_024_000_000));
        assert_eq!(snapshot.power_cycles, Some(5));
        assert_eq!(snapshot.power_on_hours, Some(123));
        assert_eq!(snapshot.unsafe_shutdowns, Some(1));
        assert_eq!(snapshot.extra_temps_celsius.len(), 2);
        assert_eq!(snapshot.extra_temps_celsius[0].0, "Sensor 1");
        assert_eq!(snapshot.throttle_transitions, Some(5));
        assert_eq!(snapshot.throttle_time_secs, Some(30));
        assert!(!snapshot.raw_attributes.is_empty());
        assert!(snapshot.raw_attributes.iter().all(|attr| !attr.is_prefail));

        let failing = json.replace("\"passed\": true", "\"passed\": false");
        let Some(failing_snapshot) = parse_smartctl_json(&failing, "linux:/dev/nvme0n1") else {
            panic!("expected failing NVMe JSON to parse");
        };
        assert_eq!(failing_snapshot.health_status, HealthStatus::Critical);

        let overflow = json.replace(
            "\"data_units_read\": 1000",
            "\"data_units_read\": \"18446744073709551616\"",
        );
        let Some(overflow_snapshot) = parse_smartctl_json(&overflow, "linux:/dev/nvme0n1") else {
            panic!("expected overflow NVMe JSON to parse");
        };
        assert_eq!(overflow_snapshot.total_bytes_read, None);

        assert!(parse_smartctl_json("not json", "linux:/dev/nvme0n1").is_none());
    }

    #[test]
    fn parses_ata_smartctl_json() {
        let json = r#"{
            "device": {"name": "/dev/sda", "type": "sat", "protocol": "ATA"},
            "smart_status": {"passed": true},
            "temperature": {"current": 33},
            "power_on_time": {"hours": 4321, "minutes": 12},
            "power_cycle_count": 17,
            "ata_smart_attributes": {
                "table": [
                    {
                        "id": 5,
                        "name": "Reallocated_Sector_Ct",
                        "value": 100,
                        "worst": 100,
                        "thresh": 10,
                        "flags": {"value": 51, "prefailure": true},
                        "raw": {"value": 0, "string": "0"}
                    },
                    {
                        "id": 177,
                        "name": "Wear_Leveling_Count",
                        "value": 95,
                        "worst": 90,
                        "thresh": 0,
                        "flags": {"value": 0, "prefailure": false},
                        "raw": {"value": 0, "string": "0"}
                    },
                    {
                        "id": 194,
                        "name": "Temperature_Celsius",
                        "value": 100,
                        "worst": 100,
                        "thresh": 0,
                        "flags": {"value": 0, "prefailure": false},
                        "raw": {"value": 33, "string": "33"}
                    }
                ]
            }
        }"#;
        let Some(snapshot) = parse_smartctl_json(json, "linux:/dev/sda") else {
            panic!("expected ATA smartctl JSON to parse");
        };
        assert_eq!(snapshot.source, TelemetrySource::SmartctlFallback);
        assert_eq!(snapshot.health_status, HealthStatus::Good);
        assert_eq!(snapshot.wear_percent_used, Some(5));
        assert_eq!(snapshot.temp_celsius, Some(33.0));
        assert_eq!(snapshot.power_on_hours, Some(4321));
        assert_eq!(snapshot.power_cycles, Some(17));
        assert_eq!(snapshot.raw_attributes.len(), 3);
        let Some(attr5) = snapshot.raw_attributes.iter().find(|attr| attr.id == 5) else {
            panic!("missing attribute 5");
        };
        assert!(attr5.is_prefail);
        assert_eq!(attr5.threshold, Some(10));
        let Some(attr177) = snapshot.raw_attributes.iter().find(|attr| attr.id == 177) else {
            panic!("missing attribute 177");
        };
        assert!(!attr177.is_prefail);

        let caution = json.replace(
            "\"raw\": {\"value\": 0, \"string\": \"0\"}",
            "\"raw\": {\"value\": 2, \"string\": \"2\"}",
        );
        let Some(caution_snapshot) = parse_smartctl_json(&caution, "linux:/dev/sda") else {
            panic!("expected caution ATA JSON to parse");
        };
        assert_eq!(caution_snapshot.health_status, HealthStatus::Caution);

        let failing = json.replace("\"passed\": true", "\"passed\": false");
        let Some(failing_snapshot) = parse_smartctl_json(&failing, "linux:/dev/sda") else {
            panic!("expected failing ATA JSON to parse");
        };
        assert_eq!(failing_snapshot.health_status, HealthStatus::Critical);
    }

    #[test]
    fn parses_minimal_smartctl_json() {
        let json = r#"{"smart_status": {"passed": true}, "temperature": {"current": 30}}"#;
        let Some(snapshot) = parse_smartctl_json(json, "linux:/dev/sdz") else {
            panic!("expected minimal JSON to parse");
        };
        assert_eq!(snapshot.temp_celsius, Some(30.0));
        assert_eq!(snapshot.health_status, HealthStatus::Good);
        assert!(parse_smartctl_json("{}", "linux:/dev/sdz").is_none());
    }
}
