//! Tier 1 Linux `hwmon` temperature reader.

use super::discovery;
use crate::backend::BackendError;
use crate::health::{evaluate_health, sanitize_snapshot_thresholds};
use ferrodisc_core::{BusType, PhysicalDrive, SmartReadOptions, SmartSnapshot, TelemetrySource};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_HWMON_TEMP_INDEX: u32 = 32;

#[derive(Debug, Clone, PartialEq)]
struct SensorSample {
    index: u32,
    label: Option<String>,
    temp_c: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct HwmonSelection {
    primary: SensorSample,
    extras: Vec<(String, f32)>,
}

#[derive(Debug, Clone)]
struct HwmonDirData {
    path: PathBuf,
    name: Option<String>,
    selection: HwmonSelection,
}

#[derive(Debug, Clone, Copy)]
struct CandidatePreference<'a> {
    name: Option<&'a str>,
    is_rotational: Option<bool>,
    is_nvme: bool,
}

/// Read Tier 1 `hwmon` temperature sensors for `drive`.
///
/// Only temperature sensors and their cheap thresholds are read, so `fast_temp_only` is
/// inherently satisfied by this tier. Returns [`BackendError::NoSensorExposed`] when no hwmon
/// sensor is available so the caller can try the next tier.
pub(crate) fn read_hwmon(
    drive: &PhysicalDrive,
    _opts: SmartReadOptions,
) -> Result<SmartSnapshot, BackendError> {
    let Some(dev_name) = discovery::drive_device_name(&drive.id) else {
        return Err(BackendError::NoSensorExposed(
            "cannot resolve block device name for hwmon lookup".to_string(),
        ));
    };
    let block_path = Path::new("/sys/block").join(dev_name);
    let candidate_dirs = collect_hwmon_dirs(drive, dev_name, &block_path);
    let mut readings = Vec::new();
    for directory in &candidate_dirs {
        if let Some(reading) = load_hwmon_dir(directory) {
            readings.push(reading);
        }
    }
    if readings.is_empty() {
        return Err(BackendError::NoSensorExposed(format!(
            "no readable hwmon temperature sensor for {dev_name}"
        )));
    }

    let preferences: Vec<CandidatePreference<'_>> = readings
        .iter()
        .map(|reading| CandidatePreference {
            name: reading.name.as_deref(),
            is_rotational: drive.is_rotational,
            is_nvme: drive.bus == BusType::Nvme,
        })
        .collect();
    let Some(chosen_index) = choose_hwmon_candidate(&preferences) else {
        return Err(BackendError::NoSensorExposed(format!(
            "no usable hwmon temperature sensor for {dev_name}"
        )));
    };
    let chosen = &readings[chosen_index];

    let mut snapshot = crate::blank_snapshot(&drive.id, TelemetrySource::UnprivilegedOs);
    snapshot.temp_celsius = Some(chosen.selection.primary.temp_c);
    snapshot
        .extra_temps_celsius
        .clone_from(&chosen.selection.extras);
    snapshot.temp_warn_c = read_threshold(&chosen.path, chosen.selection.primary.index, "max");
    snapshot.temp_crit_c = read_threshold(&chosen.path, chosen.selection.primary.index, "crit");
    sanitize_snapshot_thresholds(&mut snapshot);
    snapshot.health_status = evaluate_health(&snapshot, None);
    Ok(snapshot)
}

fn collect_hwmon_dirs(drive: &PhysicalDrive, dev_name: &str, block_path: &Path) -> Vec<PathBuf> {
    let mut directories = BTreeSet::new();
    let block_device_path = block_path.join("device");

    add_hwmon_children(&block_device_path, &mut directories);

    let mut controller_target = None;
    if (drive.bus == BusType::Nvme || dev_name.starts_with("nvme"))
        && let Some(controller) = discovery::resolve_nvme_controller_name(dev_name, block_path)
    {
        let controller_path = Path::new("/sys/class/nvme").join(controller.as_str());
        add_hwmon_children(&controller_path, &mut directories);
        controller_target = fs::canonicalize(&controller_path).ok();
    }

    let block_device_target = fs::canonicalize(&block_device_path).ok();
    let block_target = fs::canonicalize(block_path).ok();
    let mut targets = Vec::new();
    if let Some(target) = block_device_target {
        targets.push(target);
    }
    if let Some(target) = block_target {
        targets.push(target);
    }
    if let Some(target) = controller_target {
        targets.push(target);
    }

    if !targets.is_empty()
        && let Ok(entries) = fs::read_dir("/sys/class/hwmon")
    {
        let mut hwmon_paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        hwmon_paths.sort_unstable();
        for hwmon_path in hwmon_paths {
            let Some(name) = discovery::read_trimmed(&hwmon_path.join("name")) else {
                continue;
            };
            if name != "drivetemp" && name != "nvme" {
                continue;
            }
            let Ok(hwmon_device) = fs::canonicalize(hwmon_path.join("device")) else {
                continue;
            };
            let hwmon_device_path = hwmon_device.as_path();
            let matches = targets.iter().any(|target| {
                let target_path = target.as_path();
                target_path == hwmon_device_path
                    || target_path.starts_with(hwmon_device_path)
                    || hwmon_device_path.starts_with(target_path)
            });
            if matches {
                let resolved = fs::canonicalize(&hwmon_path).unwrap_or(hwmon_path);
                directories.insert(resolved);
            }
        }
    }

    directories.into_iter().collect()
}

fn add_hwmon_children(base: &Path, directories: &mut BTreeSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if !file_name.starts_with("hwmon") {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if file_name == "hwmon" {
            let Ok(inner_entries) = fs::read_dir(&path) else {
                continue;
            };
            let mut inner_paths: Vec<PathBuf> = inner_entries
                .flatten()
                .map(|inner| inner.path())
                .filter(|inner_path| inner_path.is_dir())
                .filter(|inner_path| {
                    inner_path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("hwmon"))
                })
                .collect();
            inner_paths.sort_unstable();
            for inner_path in inner_paths {
                let resolved = fs::canonicalize(&inner_path).unwrap_or(inner_path);
                directories.insert(resolved);
            }
        } else {
            let resolved = fs::canonicalize(&path).unwrap_or(path);
            directories.insert(resolved);
        }
    }
}

fn load_hwmon_dir(path: &Path) -> Option<HwmonDirData> {
    let name = discovery::read_trimmed(&path.join("name"));
    let mut sensors = Vec::new();
    for index in 1..=MAX_HWMON_TEMP_INDEX {
        let input_path = path.join(format!("temp{index}_input"));
        let Some(temp_c) = read_millidegrees_file(&input_path) else {
            continue;
        };
        let label = discovery::read_trimmed(&path.join(format!("temp{index}_label")));
        sensors.push(SensorSample {
            index,
            label,
            temp_c,
        });
    }
    let selection = select_hwmon_sensors(&sensors)?;
    Some(HwmonDirData {
        path: path.to_path_buf(),
        name,
        selection,
    })
}

fn choose_hwmon_candidate(candidates: &[CandidatePreference<'_>]) -> Option<usize> {
    let first = candidates.first()?;
    if first.is_rotational == Some(true)
        && let Some(index) = candidates
            .iter()
            .position(|candidate| candidate.name == Some("drivetemp"))
    {
        return Some(index);
    }
    if first.is_nvme
        && let Some(index) = candidates
            .iter()
            .position(|candidate| candidate.name == Some("nvme"))
    {
        return Some(index);
    }
    if let Some(index) = candidates
        .iter()
        .position(|candidate| candidate.name == Some("drivetemp"))
    {
        return Some(index);
    }
    Some(0)
}

fn select_hwmon_sensors(sensors: &[SensorSample]) -> Option<HwmonSelection> {
    if sensors.is_empty() {
        return None;
    }
    let mut ordered: Vec<&SensorSample> = sensors.iter().collect();
    ordered.sort_unstable_by_key(|sensor| sensor.index);
    let primary = ordered
        .iter()
        .find(|sensor| sensor.index == 1)
        .or_else(|| {
            ordered.iter().find(|sensor| {
                sensor
                    .label
                    .as_deref()
                    .is_some_and(|label| label.eq_ignore_ascii_case("Composite"))
            })
        })
        .or_else(|| ordered.first())
        .copied()?;

    let mut extras = Vec::new();
    for sensor in &ordered {
        if sensor.index == primary.index {
            continue;
        }
        let label = sensor
            .label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .map_or_else(|| format!("temp{}", sensor.index), ToString::to_string);
        extras.push((label, sensor.temp_c));
    }
    Some(HwmonSelection {
        primary: (*primary).clone(),
        extras,
    })
}

fn parse_millidegrees(text: &str) -> Option<f32> {
    let milli = text.trim().parse::<i32>().ok()?;
    let celsius = milli as f32 / 1000.0;
    (celsius.is_finite() && (-100.0..=200.0).contains(&celsius)).then_some(celsius)
}

fn threshold_from_millidegrees(text: &str) -> Option<f32> {
    parse_millidegrees(text).filter(|value| (20.0..=120.0).contains(value))
}

fn read_millidegrees_file(path: &Path) -> Option<f32> {
    let text = fs::read_to_string(path).ok()?;
    parse_millidegrees(&text)
}

fn read_threshold_file(path: &Path) -> Option<f32> {
    let text = fs::read_to_string(path).ok()?;
    threshold_from_millidegrees(&text)
}

fn read_threshold(directory: &Path, primary_index: u32, suffix: &str) -> Option<f32> {
    let primary_path = directory.join(format!("temp{primary_index}_{suffix}"));
    if let Some(value) = read_threshold_file(&primary_path) {
        return Some(value);
    }
    if primary_index != 1 {
        let fallback_path = directory.join(format!("temp1_{suffix}"));
        return read_threshold_file(&fallback_path);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sensor(index: u32, label: Option<&str>, temp_c: f32) -> SensorSample {
        SensorSample {
            index,
            label: label.map(ToString::to_string),
            temp_c,
        }
    }

    fn preference(
        name: Option<&str>,
        is_rotational: Option<bool>,
        is_nvme: bool,
    ) -> CandidatePreference<'_> {
        CandidatePreference {
            name,
            is_rotational,
            is_nvme,
        }
    }

    #[test]
    fn selects_temp1_composite_and_extra_temperatures_explicitly() {
        let sensors = [
            sensor(2, Some("Sensor 1"), 40.0),
            sensor(1, Some("Composite"), 35.0),
        ];
        let Some(selection) = select_hwmon_sensors(&sensors) else {
            panic!("expected temp1 selection");
        };
        assert_eq!(selection.primary.index, 1);
        assert_eq!(selection.primary.temp_c, 35.0);
        assert_eq!(selection.extras, vec![("Sensor 1".to_string(), 40.0)]);

        // Without temp1_input, a sensor explicitly labeled Composite becomes primary.
        let sensors = [sensor(3, None, 45.0), sensor(2, Some("Composite"), 37.0)];
        let Some(selection) = select_hwmon_sensors(&sensors) else {
            panic!("expected Composite selection");
        };
        assert_eq!(selection.primary.index, 2);
        assert_eq!(selection.primary.temp_c, 37.0);
        assert_eq!(selection.extras, vec![("temp3".to_string(), 45.0)]);

        // Otherwise pick the lowest sensor index deterministically.
        let sensors = [
            sensor(4, Some("Sensor 3"), 42.0),
            sensor(2, Some("Sensor 1"), 38.0),
        ];
        let Some(selection) = select_hwmon_sensors(&sensors) else {
            panic!("expected lowest-index selection");
        };
        assert_eq!(selection.primary.index, 2);
        assert_eq!(selection.primary.temp_c, 38.0);
        assert_eq!(selection.extras, vec![("Sensor 3".to_string(), 42.0)]);
        assert!(select_hwmon_sensors(&[]).is_none());
    }

    #[test]
    fn parses_millidegrees_and_positive_thresholds() {
        assert_eq!(parse_millidegrees("35000\n"), Some(35.0));
        assert_eq!(parse_millidegrees(" -5000 "), Some(-5.0));
        assert_eq!(parse_millidegrees("not-a-number"), None);
        assert_eq!(parse_millidegrees(""), None);

        assert_eq!(threshold_from_millidegrees("65000\n"), Some(65.0));
        assert_eq!(threshold_from_millidegrees("75000"), Some(75.0));
        assert_eq!(threshold_from_millidegrees("0"), None);
        assert_eq!(threshold_from_millidegrees("-1000"), None);
        assert_eq!(threshold_from_millidegrees("150000"), None);
        assert_eq!(threshold_from_millidegrees("bad"), None);
        assert_eq!(parse_millidegrees("500000"), None);
    }

    #[test]
    fn chooses_drivetemp_on_hdds_and_nvme_on_nvme() {
        let hdd = [
            preference(Some("nvme"), Some(true), false),
            preference(Some("drivetemp"), Some(true), false),
            preference(Some("other"), Some(true), false),
        ];
        assert_eq!(choose_hwmon_candidate(&hdd), Some(1));

        let nvme = [
            preference(Some("drivetemp"), Some(false), true),
            preference(Some("nvme"), Some(false), true),
        ];
        assert_eq!(choose_hwmon_candidate(&nvme), Some(1));

        let fallback = [
            preference(Some("coretemp"), None, false),
            preference(Some("other"), None, false),
        ];
        assert_eq!(choose_hwmon_candidate(&fallback), Some(0));

        let drivetemp_fallback = [
            preference(Some("other"), Some(false), false),
            preference(Some("drivetemp"), Some(false), false),
        ];
        assert_eq!(choose_hwmon_candidate(&drivetemp_fallback), Some(1));

        assert_eq!(choose_hwmon_candidate(&[]), None);
    }
}
