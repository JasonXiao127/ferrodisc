//! NVMe SMART / Health log (0x02) and Identify controller parsers.

use ferrodisc_core::{HealthStatus, RawSmartAttribute, SmartSnapshot, TelemetrySource};

/// Minimum bytes needed to decode every field used from log page 0x02.
pub const NVME_LOG_MIN_LEN: usize = 232;
/// Minimum bytes needed for serial/model/firmware and temperature thresholds.
pub const NVME_IDENTIFY_MIN_LEN: usize = 270;

/// Parsed NVMe Identify controller fields used by the health UI.
#[derive(Debug, Clone, Default)]
pub struct NvmeIdentify {
    pub serial_number: Option<String>,
    pub model_number: Option<String>,
    pub firmware_revision: Option<String>,
    pub warn_temp_c: Option<f32>,
    pub crit_temp_c: Option<f32>,
}

impl NvmeIdentify {
    /// Apply Identify temperature thresholds to an existing snapshot without clearing
    /// thresholds already supplied by another source.
    pub fn apply_to_snapshot(&self, snapshot: &mut SmartSnapshot) {
        if let Some(warn) = self.warn_temp_c {
            snapshot.temp_warn_c = Some(warn);
        }
        if let Some(crit) = self.crit_temp_c {
            snapshot.temp_crit_c = Some(crit);
        }
        crate::health::sanitize_snapshot_thresholds(snapshot);
    }
}

/// Parsed NVMe SMART / Health Information log (Log Identifier 0x02).
#[derive(Debug, Clone, Default)]
pub struct NvmeLog {
    pub critical_warning_bits: Option<u8>,
    pub temp_celsius: Option<f32>,
    pub available_spare: Option<u8>,
    pub available_spare_threshold: Option<u8>,
    pub wear_percent_used: Option<u8>,
    pub total_bytes_read: Option<u64>,
    pub total_bytes_written: Option<u64>,
    pub power_cycles: Option<u64>,
    pub power_on_hours: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub media_errors: Option<u64>,
    pub error_log_entries: Option<u64>,
    pub warning_temp_time_min: Option<u64>,
    pub critical_temp_time_min: Option<u64>,
    pub extra_temps_celsius: Vec<(String, f32)>,
    pub throttle_transitions: Option<u64>,
    pub throttle_time_secs: Option<u64>,
    pub raw_attributes: Vec<RawSmartAttribute>,
}

impl NvmeLog {
    /// Build the `is_prefail = false` raw attribute list from parsed log fields.
    pub fn build_raw_attributes(&self) -> Vec<RawSmartAttribute> {
        let mut attributes = Vec::new();
        if let Some(bits) = self.critical_warning_bits {
            push_nvme_attr(
                &mut attributes,
                0x101,
                "Critical_Warning",
                u64::from(bits),
                format!("0x{bits:02x}"),
            );
        }
        if let Some(temp) = self.temp_celsius {
            push_nvme_attr(
                &mut attributes,
                0x102,
                "Temperature",
                temp.round().clamp(0.0, 255.0) as u64,
                format!("{temp:.1} C"),
            );
        }
        if let Some(spare) = self.available_spare {
            push_nvme_attr(
                &mut attributes,
                0x103,
                "Available_Spare",
                u64::from(spare),
                spare.to_string(),
            );
        }
        if let Some(threshold) = self.available_spare_threshold {
            push_nvme_attr(
                &mut attributes,
                0x104,
                "Available_Spare_Threshold",
                u64::from(threshold),
                threshold.to_string(),
            );
        }
        if let Some(wear) = self.wear_percent_used {
            push_nvme_attr(
                &mut attributes,
                0x105,
                "Percentage_Used",
                u64::from(wear),
                wear.to_string(),
            );
        }
        if let Some(bytes) = self.total_bytes_read {
            push_nvme_attr(
                &mut attributes,
                0x106,
                "Data_Units_Read",
                bytes,
                bytes.to_string(),
            );
        }
        if let Some(bytes) = self.total_bytes_written {
            push_nvme_attr(
                &mut attributes,
                0x107,
                "Data_Units_Written",
                bytes,
                bytes.to_string(),
            );
        }
        if let Some(cycles) = self.power_cycles {
            push_nvme_attr(
                &mut attributes,
                0x108,
                "Power_Cycles",
                cycles,
                cycles.to_string(),
            );
        }
        if let Some(hours) = self.power_on_hours {
            push_nvme_attr(
                &mut attributes,
                0x109,
                "Power_On_Hours",
                hours,
                hours.to_string(),
            );
        }
        if let Some(shutdowns) = self.unsafe_shutdowns {
            push_nvme_attr(
                &mut attributes,
                0x10A,
                "Unsafe_Shutdowns",
                shutdowns,
                shutdowns.to_string(),
            );
        }
        if let Some(errors) = self.media_errors {
            push_nvme_attr(
                &mut attributes,
                0x10B,
                "Media_Errors",
                errors,
                errors.to_string(),
            );
        }
        if let Some(entries) = self.error_log_entries {
            push_nvme_attr(
                &mut attributes,
                0x10C,
                "Error_Log_Entries",
                entries,
                entries.to_string(),
            );
        }
        if let Some(minutes) = self.warning_temp_time_min {
            push_nvme_attr(
                &mut attributes,
                0x10D,
                "Warning_Temp_Time",
                minutes,
                format!("{minutes} min"),
            );
        }
        if let Some(minutes) = self.critical_temp_time_min {
            push_nvme_attr(
                &mut attributes,
                0x10E,
                "Critical_Temp_Time",
                minutes,
                format!("{minutes} min"),
            );
        }
        for (index, (name, temp)) in self.extra_temps_celsius.iter().enumerate() {
            let id = 0x10F + u16::try_from(index).unwrap_or(u16::MAX);
            push_nvme_attr(
                &mut attributes,
                id,
                name,
                temp.round().clamp(0.0, 255.0) as u64,
                format!("{temp:.1} C"),
            );
        }
        if let Some(transitions) = self.throttle_transitions {
            push_nvme_attr(
                &mut attributes,
                0x117,
                "Thermal_Throttle_Transitions",
                transitions,
                transitions.to_string(),
            );
        }
        if let Some(seconds) = self.throttle_time_secs {
            push_nvme_attr(
                &mut attributes,
                0x118,
                "Thermal_Throttle_Time",
                seconds,
                format!("{seconds} s"),
            );
        }
        attributes
    }

    /// Convert this parsed log into a snapshot with unknown health (caller evaluates health).
    pub fn to_snapshot(&self, drive_id: &str, source: TelemetrySource) -> SmartSnapshot {
        let mut snapshot = crate::blank_snapshot(drive_id, source);
        snapshot.wear_percent_used = self.wear_percent_used;
        snapshot.available_spare = self.available_spare;
        snapshot.available_spare_threshold = self.available_spare_threshold;
        snapshot.critical_warning_bits = self.critical_warning_bits;
        snapshot.temp_celsius = self.temp_celsius;
        snapshot.extra_temps_celsius = self.extra_temps_celsius.clone();
        snapshot.power_on_hours = self.power_on_hours;
        snapshot.power_cycles = self.power_cycles;
        snapshot.total_bytes_written = self.total_bytes_written;
        snapshot.total_bytes_read = self.total_bytes_read;
        snapshot.unsafe_shutdowns = self.unsafe_shutdowns;
        snapshot.media_errors = self.media_errors;
        snapshot.throttle_transitions = self.throttle_transitions;
        snapshot.throttle_time_secs = self.throttle_time_secs;
        snapshot.raw_attributes = self.raw_attributes.clone();
        snapshot
    }
}

/// Parse NVMe SMART / Health log page 0x02.
///
/// Byte map: `[0]` crit_warn, `[1..=2]` temperature K (`0 => None`), `[3]` spare,
/// `[4]` spare threshold, `[5]` percent used, `[32..=47]`/`[48..=63]` data units,
/// `[112..=191]` cycles/POH/unsafe/media/err_log, `[192..=199]` warning/critical temp
/// minutes, `[200..=215]` sensors 1..=8, `[216..=231]` TMT1/TMT2 transitions and seconds.
pub fn parse_nvme_log(buf: &[u8]) -> Option<NvmeLog> {
    if buf.len() < NVME_LOG_MIN_LEN {
        return None;
    }
    let critical_warning_bits = Some(buf[0]);
    let temp_celsius = kelvin_to_celsius(read_u16_le(buf, 1)?);
    let available_spare = Some(buf[3]);
    let available_spare_threshold = Some(buf[4]);
    let wear_percent_used = Some(buf[5]);

    let total_bytes_read = read_u128_le(buf, 32).and_then(data_units_to_bytes);
    let total_bytes_written = read_u128_le(buf, 48).and_then(data_units_to_bytes);

    let power_cycles = counter_at(buf, 112);
    let power_on_hours = counter_at(buf, 128);
    let unsafe_shutdowns = counter_at(buf, 144);
    let media_errors = counter_at(buf, 160);
    let error_log_entries = counter_at(buf, 176);

    let warning_temp_time_min = read_u32_le(buf, 192).map(u64::from);
    let critical_temp_time_min = read_u32_le(buf, 196).map(u64::from);

    let mut extra_temps_celsius = Vec::new();
    for sensor_index in 0..8 {
        let Some(kelvin) = read_u16_le(buf, 200 + sensor_index * 2) else {
            break;
        };
        if let Some(celsius) = kelvin_to_celsius(kelvin) {
            extra_temps_celsius.push((format!("Sensor {}", sensor_index + 1), celsius));
        }
    }

    let tmt1_transitions = read_u32_le(buf, 216).map(u64::from);
    let tmt2_transitions = read_u32_le(buf, 220).map(u64::from);
    let throttle_transitions = match (tmt1_transitions, tmt2_transitions) {
        (None, None) => None,
        (first, second) => Some(first.unwrap_or(0).saturating_add(second.unwrap_or(0))),
    };
    let tmt1_time = read_u32_le(buf, 224).map(u64::from);
    let tmt2_time = read_u32_le(buf, 228).map(u64::from);
    let throttle_time_secs = match (tmt1_time, tmt2_time) {
        (None, None) => None,
        (first, second) => Some(first.unwrap_or(0).saturating_add(second.unwrap_or(0))),
    };

    let mut log = NvmeLog {
        critical_warning_bits,
        temp_celsius,
        available_spare,
        available_spare_threshold,
        wear_percent_used,
        total_bytes_read,
        total_bytes_written,
        power_cycles,
        power_on_hours,
        unsafe_shutdowns,
        media_errors,
        error_log_entries,
        warning_temp_time_min,
        critical_temp_time_min,
        extra_temps_celsius,
        throttle_transitions,
        throttle_time_secs,
        raw_attributes: Vec::new(),
    };
    log.raw_attributes = log.build_raw_attributes();
    Some(log)
}

/// Parse NVMe Identify controller fields (`[4..=23]` SN, `[24..=63]` MN, `[64..=71]` FR,
/// `[266..=267]` WCTEMP, `[268..=269]` CCTEMP).
pub fn parse_nvme_identify(buf: &[u8]) -> Option<NvmeIdentify> {
    if buf.len() < NVME_IDENTIFY_MIN_LEN {
        return None;
    }
    Some(NvmeIdentify {
        serial_number: ascii_field(&buf[4..24]),
        model_number: ascii_field(&buf[24..64]),
        firmware_revision: ascii_field(&buf[64..72]),
        warn_temp_c: kelvin_to_celsius(read_u16_le(buf, 266)?),
        crit_temp_c: kelvin_to_celsius(read_u16_le(buf, 268)?),
    })
}

fn push_nvme_attr(
    attributes: &mut Vec<RawSmartAttribute>,
    id: u16,
    name: &str,
    raw_value: u64,
    raw_display: String,
) {
    attributes.push(RawSmartAttribute {
        id,
        name: name.to_string(),
        current: None,
        worst: None,
        threshold: None,
        is_prefail: false,
        raw_value,
        raw_display,
        status: HealthStatus::Good,
    });
}

pub(crate) fn data_units_to_bytes(units: u128) -> Option<u64> {
    u64::try_from(units)
        .ok()
        .and_then(|value| value.checked_mul(512_000))
}

fn counter_at(buf: &[u8], offset: usize) -> Option<u64> {
    read_u128_le(buf, offset).and_then(|value| u64::try_from(value).ok())
}

fn kelvin_to_celsius(kelvin: u16) -> Option<f32> {
    // Reject unset (0) and implausible sensor readings outside -100..=200 °C.
    if !(173..=473).contains(&kelvin) {
        None
    } else {
        Some(f32::from(kelvin) - 273.15)
    }
}

fn ascii_field(bytes: &[u8]) -> Option<String> {
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    let text = String::from_utf8_lossy(&bytes[..end]);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn read_u16_le(buf: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = buf.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u128_le(buf: &[u8], offset: usize) -> Option<u128> {
    let bytes: [u8; 16] = buf.get(offset..offset + 16)?.try_into().ok()?;
    Some(u128::from_le_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_u16_le(buf: &mut [u8], offset: usize, value: u16) {
        if let Some(slot) = buf.get_mut(offset..offset + 2) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
    }

    fn write_u32_le(buf: &mut [u8], offset: usize, value: u32) {
        if let Some(slot) = buf.get_mut(offset..offset + 4) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
    }

    fn write_u128_le(buf: &mut [u8], offset: usize, value: u128) {
        if let Some(slot) = buf.get_mut(offset..offset + 16) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
    }

    #[test]
    fn parses_nvme_log_byte_map() {
        let mut buf = vec![0u8; 512];
        buf[0] = 0x05;
        write_u16_le(&mut buf, 1, 310);
        buf[3] = 98;
        buf[4] = 10;
        buf[5] = 7;
        write_u128_le(&mut buf, 32, 1_000);
        write_u128_le(&mut buf, 48, 2_000);
        write_u128_le(&mut buf, 112, 11);
        write_u128_le(&mut buf, 128, 1_234);
        write_u128_le(&mut buf, 144, 2);
        write_u128_le(&mut buf, 160, 3);
        write_u128_le(&mut buf, 176, 4);
        write_u32_le(&mut buf, 192, 5);
        write_u32_le(&mut buf, 196, 6);
        write_u16_le(&mut buf, 200, 300);
        write_u16_le(&mut buf, 202, 0);
        write_u16_le(&mut buf, 204, 310);
        write_u32_le(&mut buf, 216, 7);
        write_u32_le(&mut buf, 220, 8);
        write_u32_le(&mut buf, 224, 9);
        write_u32_le(&mut buf, 228, 10);

        let Some(log) = parse_nvme_log(&buf) else {
            panic!("expected NVMe log to parse");
        };
        assert_eq!(log.critical_warning_bits, Some(0x05));
        let Some(temp) = log.temp_celsius else {
            panic!("expected temperature");
        };
        assert!((temp - 36.85).abs() < 0.01);
        assert_eq!(log.available_spare, Some(98));
        assert_eq!(log.available_spare_threshold, Some(10));
        assert_eq!(log.wear_percent_used, Some(7));
        assert_eq!(log.total_bytes_read, Some(512_000_000));
        assert_eq!(log.total_bytes_written, Some(1_024_000_000));
        assert_eq!(log.power_cycles, Some(11));
        assert_eq!(log.power_on_hours, Some(1_234));
        assert_eq!(log.unsafe_shutdowns, Some(2));
        assert_eq!(log.media_errors, Some(3));
        assert_eq!(log.error_log_entries, Some(4));
        assert_eq!(log.warning_temp_time_min, Some(5));
        assert_eq!(log.critical_temp_time_min, Some(6));
        assert_eq!(log.extra_temps_celsius.len(), 2);
        assert_eq!(log.extra_temps_celsius[0].0, "Sensor 1");
        assert!((log.extra_temps_celsius[0].1 - 26.85).abs() < 0.01);
        assert_eq!(log.extra_temps_celsius[1].0, "Sensor 3");
        assert_eq!(log.throttle_transitions, Some(15));
        assert_eq!(log.throttle_time_secs, Some(19));
        assert!(!log.raw_attributes.is_empty());
        assert!(log.raw_attributes.iter().all(|attr| !attr.is_prefail));
    }

    #[test]
    fn zero_temperature_and_sensors_map_to_none() {
        let buf = vec![0u8; 512];
        let Some(log) = parse_nvme_log(&buf) else {
            panic!("expected zero-filled NVMe log to parse");
        };
        assert_eq!(log.temp_celsius, None);
        assert!(log.extra_temps_celsius.is_empty());
        assert_eq!(log.critical_warning_bits, Some(0));
        assert_eq!(log.total_bytes_read, Some(0));
        assert!(parse_nvme_log(&buf[..NVME_LOG_MIN_LEN - 1]).is_none());
    }

    #[test]
    fn data_units_are_overflow_safe() {
        let mut buf = vec![0u8; 512];
        write_u128_le(&mut buf, 32, u128::MAX);
        write_u128_le(&mut buf, 48, u128::from(u64::MAX / 512_000 + 1));
        let Some(log) = parse_nvme_log(&buf) else {
            panic!("expected NVMe log to parse");
        };
        assert_eq!(log.total_bytes_read, None);
        assert_eq!(log.total_bytes_written, None);
    }

    #[test]
    fn identify_apply_preserves_existing_thresholds_and_rejects_invalid_pairs() {
        let mut snapshot =
            crate::blank_snapshot("linux:/dev/nvme0n1", TelemetrySource::DirectIoctl);
        snapshot.temp_warn_c = Some(60.0);
        snapshot.temp_crit_c = Some(70.0);
        let identify = NvmeIdentify {
            warn_temp_c: None,
            crit_temp_c: Some(80.0),
            ..NvmeIdentify::default()
        };
        identify.apply_to_snapshot(&mut snapshot);
        assert_eq!(snapshot.temp_warn_c, Some(60.0));
        assert_eq!(snapshot.temp_crit_c, Some(80.0));

        let invalid = NvmeIdentify {
            warn_temp_c: Some(90.0),
            crit_temp_c: Some(80.0),
            ..NvmeIdentify::default()
        };
        invalid.apply_to_snapshot(&mut snapshot);
        assert_eq!(snapshot.temp_warn_c, None);
        assert_eq!(snapshot.temp_crit_c, None);
    }

    #[test]
    fn parses_nvme_identify_fields() {
        let mut buf = vec![0u8; 4096];
        buf[4..12].copy_from_slice(b"SN123456");
        buf[24..36].copy_from_slice(b"TEST_MODEL_1");
        buf[64..70].copy_from_slice(b"FW1.23");
        write_u16_le(&mut buf, 266, 373);
        write_u16_le(&mut buf, 268, 353);
        let Some(identify) = parse_nvme_identify(&buf) else {
            panic!("expected NVMe identify to parse");
        };
        assert_eq!(identify.serial_number.as_deref(), Some("SN123456"));
        assert_eq!(identify.model_number.as_deref(), Some("TEST_MODEL_1"));
        assert_eq!(identify.firmware_revision.as_deref(), Some("FW1.23"));
        let Some(warn) = identify.warn_temp_c else {
            panic!("expected warn threshold");
        };
        let Some(crit) = identify.crit_temp_c else {
            panic!("expected critical threshold");
        };
        assert!((warn - 99.85).abs() < 0.01);
        assert!((crit - 79.85).abs() < 0.01);

        let zero_buf = vec![0u8; 4096];
        let Some(zero_identify) = parse_nvme_identify(&zero_buf) else {
            panic!("expected zero identify to parse");
        };
        assert_eq!(zero_identify.serial_number, None);
        assert_eq!(zero_identify.warn_temp_c, None);
        assert!(parse_nvme_identify(&buf[..NVME_IDENTIFY_MIN_LEN - 1]).is_none());
    }
}
