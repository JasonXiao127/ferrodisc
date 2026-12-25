//! ATA SMART data/threshold parsers and SAT-16 descriptor-sense decoding.

use crate::health::evaluate_attribute_status;
use ferrodisc_core::{HealthStatus, RawSmartAttribute, SmartSnapshot, TelemetrySource};

const ATA_SMART_DATA_LEN: usize = 512;
const ATA_ENTRY_COUNT: usize = 30;
const ATA_ENTRY_SIZE: usize = 12;
const ATA_ENTRY_START: usize = 2;
const TEMP_MAX_C: u8 = 120;

/// Parsed ATA SMART READ DATA (`0xD0`) payload.
#[derive(Debug, Clone, Default)]
pub struct AtaSmartData {
    pub attributes: Vec<RawSmartAttribute>,
    pub checksum_warning: bool,
    pub wear_percent_used: Option<u8>,
    pub temp_celsius: Option<f32>,
    pub temp_warn_c: Option<f32>,
    pub temp_crit_c: Option<f32>,
    pub extra_temps_celsius: Vec<(String, f32)>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
}

impl AtaSmartData {
    /// Convert parsed ATA data into a snapshot with unknown health (caller evaluates health).
    pub fn to_snapshot(&self, drive_id: &str, source: TelemetrySource) -> SmartSnapshot {
        let mut snapshot = crate::blank_snapshot(drive_id, source);
        snapshot.wear_percent_used = self.wear_percent_used;
        snapshot.temp_celsius = self.temp_celsius;
        snapshot.temp_warn_c = self.temp_warn_c;
        snapshot.temp_crit_c = self.temp_crit_c;
        snapshot.extra_temps_celsius = self.extra_temps_celsius.clone();
        snapshot.power_on_hours = self.power_on_hours;
        snapshot.power_cycles = self.power_cycles;
        snapshot.raw_attributes = self.attributes.clone();
        snapshot
    }
}

/// ATA status returned inside a SAT-16 sense descriptor (`d[0] == 0x09`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtaReturnDescriptor {
    pub lba_mid: u8,
    pub lba_high: u8,
}

impl AtaReturnDescriptor {
    /// `0x4F/0xC2` means the ATA pass-through command succeeded.
    pub fn is_passed(&self) -> bool {
        (self.lba_mid, self.lba_high) == (0x4F, 0xC2)
    }

    /// `0xF4/0x2C` means the ATA pass-through command failed.
    pub fn is_failed(&self) -> bool {
        (self.lba_mid, self.lba_high) == (0xF4, 0x2C)
    }
}

/// Decoded SAT-16 `0xDA` ATA pass-through outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtaPassThroughResult {
    Passed,
    Failed,
    Unknown,
}

/// Parse ATA SMART READ DATA (`0xD0`): 30 x 12-byte entries starting at offset 2.
///
/// A checksum mismatch is a soft warning only; valid attributes are still returned.
pub fn parse_ata_smart_0xd0(buf: &[u8]) -> Option<AtaSmartData> {
    if buf.len() < ATA_SMART_DATA_LEN {
        return None;
    }
    let data = &buf[..ATA_SMART_DATA_LEN];
    let checksum: u8 = data.iter().fold(0u8, |acc, &byte| acc.wrapping_add(byte));
    let checksum_warning = checksum != 0;

    let mut attributes = Vec::with_capacity(ATA_ENTRY_COUNT);
    for slot in 0..ATA_ENTRY_COUNT {
        let base = ATA_ENTRY_START + slot * ATA_ENTRY_SIZE;
        let Some(entry) = data
            .get(base..base + ATA_ENTRY_SIZE)
            .and_then(|slice| <[u8; ATA_ENTRY_SIZE]>::try_from(slice).ok())
        else {
            break;
        };
        let id = u16::from(entry[0]);
        if id == 0 {
            continue;
        }
        let flags = u16::from_le_bytes([entry[1], entry[2]]);
        let is_prefail = (flags & 1) != 0;
        let current = Some(entry[3]);
        let worst = Some(entry[4]);
        let raw_value = read_u48_le(&[entry[5], entry[6], entry[7], entry[8], entry[9], entry[10]]);
        attributes.push(RawSmartAttribute {
            id,
            name: ata_attribute_name(id).to_string(),
            current,
            worst,
            threshold: None,
            is_prefail,
            raw_value,
            raw_display: raw_value.to_string(),
            status: HealthStatus::Good,
        });
    }
    for attribute in &mut attributes {
        attribute.status = evaluate_attribute_status(attribute);
    }

    let wear_percent_used = wear_percent_from_attributes(&attributes);
    let (temp_celsius, extra_temps_celsius) = derive_temps_from_attributes(&attributes);
    let power_on_hours = attributes
        .iter()
        .find(|attribute| attribute.id == 9)
        .map(|attribute| attribute.raw_value);
    let power_cycles = attributes
        .iter()
        .find(|attribute| attribute.id == 12)
        .map(|attribute| attribute.raw_value);

    Some(AtaSmartData {
        attributes,
        checksum_warning,
        wear_percent_used,
        temp_celsius,
        temp_warn_c: None,
        temp_crit_c: None,
        extra_temps_celsius,
        power_on_hours,
        power_cycles,
    })
}

/// Parse ATA SMART READ THRESHOLDS (`0xD1`) into `(attribute_id, threshold)` pairs.
pub fn parse_ata_thresholds(buf: &[u8]) -> Option<Vec<(u16, u8)>> {
    if buf.len() < ATA_SMART_DATA_LEN {
        return None;
    }
    let data = &buf[..ATA_SMART_DATA_LEN];
    let mut thresholds = Vec::new();
    for slot in 0..ATA_ENTRY_COUNT {
        let base = ATA_ENTRY_START + slot * ATA_ENTRY_SIZE;
        let Some(entry) = data
            .get(base..base + ATA_ENTRY_SIZE)
            .and_then(|slice| <[u8; ATA_ENTRY_SIZE]>::try_from(slice).ok())
        else {
            break;
        };
        let id = u16::from(entry[0]);
        if id == 0 {
            continue;
        }
        // READ THRESHOLDS entry: byte 0 = attribute ID, byte 1 = threshold value.
        thresholds.push((id, entry[1]));
    }
    Some(thresholds)
}

/// Merge `0xD1` READ THRESHOLDS into parsed `0xD0` attributes.
pub fn apply_ata_thresholds(data: &mut AtaSmartData, threshold_buf: &[u8]) -> bool {
    let Some(thresholds) = parse_ata_thresholds(threshold_buf) else {
        return false;
    };
    for (id, threshold) in thresholds {
        for attribute in &mut data.attributes {
            if attribute.id == id {
                attribute.threshold = Some(threshold);
                attribute.status = evaluate_attribute_status(attribute);
            }
        }
    }
    true
}

/// Compute wear percentage used (0 = new, 100 = worn) from ATA attributes.
pub fn wear_percent_from_attributes(attributes: &[RawSmartAttribute]) -> Option<u8> {
    for attribute in attributes {
        match attribute.id {
            177 | 231 | 232 | 233 => {
                if let Some(current) = attribute.current {
                    return Some(100u8.saturating_sub(current.min(100)));
                }
            }
            202 => {
                let current = attribute.current.unwrap_or(0);
                let worst = attribute.worst.unwrap_or(0);
                if current > 0 || worst > 0 {
                    return Some(100u8.saturating_sub(current));
                }
                return Some(u8::try_from(attribute.raw_value.min(100)).unwrap_or(100));
            }
            _ => {}
        }
    }
    None
}

/// Derive primary/extra temperatures from attributes `194` and `190`, clamped to 0..=120 C.
pub fn derive_temps_from_attributes(
    attributes: &[RawSmartAttribute],
) -> (Option<f32>, Vec<(String, f32)>) {
    let mut temp_194 = None;
    let mut temp_190 = None;
    for attribute in attributes {
        let raw_low = u8::try_from(attribute.raw_value & 0xFF)
            .unwrap_or(0)
            .min(TEMP_MAX_C);
        match attribute.id {
            194 => temp_194 = Some(f32::from(raw_low)),
            190 => temp_190 = Some(f32::from(raw_low)),
            _ => {}
        }
    }
    match (temp_194, temp_190) {
        (Some(primary), Some(secondary)) => {
            if (primary - secondary).abs() > f32::EPSILON {
                (
                    Some(primary),
                    vec![("Airflow_Temperature_Cel".to_string(), secondary)],
                )
            } else {
                (Some(primary), Vec::new())
            }
        }
        (Some(primary), None) => (Some(primary), Vec::new()),
        (None, Some(secondary)) => (Some(secondary), Vec::new()),
        (None, None) => (None, Vec::new()),
    }
}

/// Parse a SAT-16 `0xDA` descriptor sense buffer, bounded by `sb_len_wr`.
///
/// Walks descriptor sense (`0x72`/`0x73`) for the ATA Return Descriptor (`0x09`).
pub fn parse_sat16_sense(sense: &[u8], sb_len_wr: usize) -> Option<AtaReturnDescriptor> {
    let bound = sb_len_wr.min(sense.len());
    let data = sense.get(..bound)?;
    if data.len() < 8 {
        return None;
    }
    if data[0] != 0x72 && data[0] != 0x73 {
        return None;
    }
    let descriptor_end = 8usize.saturating_add(usize::from(data[7])).min(data.len());
    let mut pos = 8usize;
    while pos + 2 <= descriptor_end {
        let descriptor_type = data[pos];
        let descriptor_len = usize::from(data[pos + 1]).saturating_add(2);
        if pos + descriptor_len > descriptor_end {
            break;
        }
        let descriptor = &data[pos..pos + descriptor_len];
        if descriptor_type == 0x09 && descriptor.len() >= 14 {
            return Some(AtaReturnDescriptor {
                lba_mid: descriptor[9],
                lba_high: descriptor[11],
            });
        }
        pos += descriptor_len;
    }
    None
}

/// Decode the SAT-16 `0xDA` outcome from descriptor sense data.
pub fn parse_sat16_ata_result(sense: &[u8], sb_len_wr: usize) -> Option<AtaPassThroughResult> {
    let descriptor = parse_sat16_sense(sense, sb_len_wr)?;
    if descriptor.is_failed() {
        Some(AtaPassThroughResult::Failed)
    } else if descriptor.is_passed() {
        Some(AtaPassThroughResult::Passed)
    } else {
        Some(AtaPassThroughResult::Unknown)
    }
}

/// Validate SAT-16 `0xDA` SG_IO status fields before decoding sense data.
pub fn sat16_response_acceptable(
    host_status: u32,
    driver_status: u32,
    scsi_status: u8,
    sb_len_wr: u32,
) -> bool {
    host_status == 0 && (driver_status & !0x08) == 0 && scsi_status == 0x02 && sb_len_wr >= 8
}

/// Bounds-checked NUL-terminated byte-string reader (returns `None` on OOB or missing NUL).
pub fn read_cstr_at(buf: &[u8], offset: usize) -> Option<String> {
    if offset >= buf.len() {
        return None;
    }
    let tail = &buf[offset..];
    let end = tail.iter().position(|&byte| byte == 0)?;
    Some(String::from_utf8_lossy(&tail[..end]).into_owned())
}

/// Common ATA S.M.A.R.T. attribute names.
pub fn ata_attribute_name(id: u16) -> &'static str {
    match id {
        1 => "Raw_Read_Error_Rate",
        3 => "Spin_Up_Time",
        4 => "Start_Stop_Count",
        5 => "Reallocated_Sector_Ct",
        7 => "Seek_Error_Rate",
        9 => "Power_On_Hours",
        10 => "Spin_Retry_Count",
        12 => "Power_Cycle_Count",
        177 => "Wear_Leveling_Count",
        187 => "Reported_Uncorrect",
        190 => "Airflow_Temperature_Cel",
        194 => "Temperature_Celsius",
        197 => "Current_Pending_Sector",
        198 => "Offline_Uncorrectable",
        199 => "UDMA_CRC_Error_Count",
        202 => "Percent_Lifetime_Remain",
        231 => "SSD_Life_Left",
        232 => "Available_Reserved_Space",
        233 => "Media_Wearout_Indicator",
        241 => "Total_LBAs_Written",
        _ => "Unknown_Attribute",
    }
}

fn read_u48_le(bytes: &[u8; 6]) -> u64 {
    bytes
        .iter()
        .rev()
        .fold(0u64, |acc, &byte| (acc << 8) | u64::from(byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_d0_entry(
        buf: &mut [u8],
        slot: usize,
        id: u8,
        flags: u16,
        current: u8,
        worst: u8,
        raw_value: u64,
    ) {
        let base = ATA_ENTRY_START + slot * ATA_ENTRY_SIZE;
        let Some(entry) = buf.get_mut(base..base + ATA_ENTRY_SIZE) else {
            return;
        };
        entry[0] = id;
        entry[1..3].copy_from_slice(&flags.to_le_bytes());
        entry[3] = current;
        entry[4] = worst;
        let raw_bytes = raw_value.to_le_bytes();
        entry[5..11].copy_from_slice(&raw_bytes[..6]);
    }

    fn set_d1_threshold(buf: &mut [u8], slot: usize, id: u8, threshold: u8) {
        let base = ATA_ENTRY_START + slot * ATA_ENTRY_SIZE;
        let Some(entry) = buf.get_mut(base..base + ATA_ENTRY_SIZE) else {
            return;
        };
        entry[0] = id;
        entry[1] = threshold;
    }

    fn finalize_checksum(buf: &mut [u8]) {
        if buf.len() < ATA_SMART_DATA_LEN {
            return;
        }
        let sum = buf[..511]
            .iter()
            .fold(0u8, |acc, &byte| acc.wrapping_add(byte));
        buf[511] = 0u8.wrapping_sub(sum);
    }

    fn sample_d0() -> Vec<u8> {
        let mut buf = vec![0u8; ATA_SMART_DATA_LEN];
        set_d0_entry(&mut buf, 0, 5, 0x0001, 100, 100, 0);
        set_d0_entry(&mut buf, 1, 9, 0x0000, 100, 100, 1_234);
        set_d0_entry(&mut buf, 2, 12, 0x0000, 100, 100, 55);
        set_d0_entry(&mut buf, 3, 177, 0x0000, 95, 90, 0);
        set_d0_entry(&mut buf, 4, 190, 0x0000, 100, 100, 35);
        set_d0_entry(&mut buf, 5, 194, 0x0000, 100, 100, 36);
        set_d0_entry(&mut buf, 6, 187, 0x0000, 100, 100, 3);
        finalize_checksum(&mut buf);
        buf
    }

    fn make_attr(
        id: u16,
        current: Option<u8>,
        worst: Option<u8>,
        raw_value: u64,
    ) -> RawSmartAttribute {
        RawSmartAttribute {
            id,
            name: format!("Attr{id}"),
            current,
            worst,
            threshold: None,
            is_prefail: false,
            raw_value,
            raw_display: raw_value.to_string(),
            status: HealthStatus::Good,
        }
    }

    fn descriptor_sense(response_code: u8, lba_mid: u8, lba_high: u8) -> Vec<u8> {
        let mut sense = vec![0u8; 32];
        sense[0] = response_code;
        sense[7] = 14;
        sense[8] = 0x09;
        sense[9] = 0x0C;
        sense[17] = lba_mid;
        sense[19] = lba_high;
        sense
    }

    #[test]
    fn parses_ata_d0_and_merges_d1_thresholds() {
        let buf = sample_d0();
        let Some(mut data) = parse_ata_smart_0xd0(&buf) else {
            panic!("expected ATA 0xD0 to parse");
        };
        assert!(!data.checksum_warning);
        assert_eq!(data.attributes.len(), 7);
        let Some(attr5) = data.attributes.iter().find(|attr| attr.id == 5) else {
            panic!("missing attribute 5");
        };
        assert!(attr5.is_prefail);
        let Some(attr187) = data.attributes.iter().find(|attr| attr.id == 187) else {
            panic!("missing attribute 187");
        };
        assert_eq!(attr187.status, HealthStatus::Caution);
        let Some(attr177) = data.attributes.iter().find(|attr| attr.id == 177) else {
            panic!("missing attribute 177");
        };
        assert!(!attr177.is_prefail);
        assert_eq!(data.wear_percent_used, Some(5));
        assert_eq!(data.temp_celsius, Some(36.0));
        assert_eq!(data.extra_temps_celsius.len(), 1);
        assert_eq!(data.extra_temps_celsius[0].0, "Airflow_Temperature_Cel");
        assert_eq!(data.extra_temps_celsius[0].1, 35.0);
        assert_eq!(data.power_on_hours, Some(1_234));
        assert_eq!(data.power_cycles, Some(55));

        let mut thresholds = vec![0u8; ATA_SMART_DATA_LEN];
        set_d1_threshold(&mut thresholds, 0, 5, 10);
        set_d1_threshold(&mut thresholds, 1, 177, 20);
        let parsed_thresholds = parse_ata_thresholds(&thresholds);
        assert_eq!(parsed_thresholds, Some(vec![(5, 10), (177, 20)]));
        assert!(apply_ata_thresholds(&mut data, &thresholds));
        let Some(attr5) = data.attributes.iter().find(|attr| attr.id == 5) else {
            panic!("missing attribute 5 after merge");
        };
        assert_eq!(attr5.threshold, Some(10));
        assert_eq!(attr5.status, HealthStatus::Good);
        let Some(attr177) = data.attributes.iter().find(|attr| attr.id == 177) else {
            panic!("missing attribute 177 after merge");
        };
        assert_eq!(attr177.threshold, Some(20));

        // Failing prefail attribute after threshold merge becomes Critical.
        let mut failing = vec![0u8; ATA_SMART_DATA_LEN];
        set_d0_entry(&mut failing, 0, 5, 0x0001, 5, 10, 0);
        finalize_checksum(&mut failing);
        let Some(mut failing_data) = parse_ata_smart_0xd0(&failing) else {
            panic!("expected failing ATA data to parse");
        };
        assert!(apply_ata_thresholds(&mut failing_data, &thresholds));
        let Some(attr5) = failing_data.attributes.first() else {
            panic!("missing failing attribute");
        };
        assert_eq!(attr5.threshold, Some(10));
        assert_eq!(attr5.status, HealthStatus::Critical);
        assert!(!apply_ata_thresholds(&mut failing_data, &thresholds[..10]));
    }

    #[test]
    fn checksum_mismatch_is_warning_only() {
        let mut buf = sample_d0();
        buf[511] ^= 0x01;
        let Some(data) = parse_ata_smart_0xd0(&buf) else {
            panic!("expected attributes to survive checksum mismatch");
        };
        assert!(data.checksum_warning);
        assert_eq!(data.attributes.len(), 7);
        assert!(parse_ata_smart_0xd0(&buf[..511]).is_none());
    }

    #[test]
    fn wear_rules_match_ata_invariants() {
        let wear_for = |id: u16, current: u8, worst: u8, raw: u64| {
            wear_percent_from_attributes(&[make_attr(id, Some(current), Some(worst), raw)])
        };
        assert_eq!(wear_for(177, 80, 90, 0), Some(20));
        assert_eq!(wear_for(231, 250, 250, 0), Some(0));
        assert_eq!(wear_for(232, 100, 100, 0), Some(0));
        assert_eq!(wear_for(233, 0, 0, 0), Some(100));
        assert_eq!(wear_for(202, 70, 60, 0), Some(30));
        assert_eq!(wear_for(202, 0, 5, 0), Some(100));
        assert_eq!(wear_for(202, 0, 0, 42), Some(42));
        assert_eq!(wear_for(202, 0, 0, 250), Some(100));
        assert_eq!(
            wear_percent_from_attributes(&[make_attr(5, Some(1), Some(1), 0)]),
            None
        );
    }

    #[test]
    fn temperatures_are_clamped_and_derived() {
        let (temp_194, extra) =
            derive_temps_from_attributes(&[make_attr(194, Some(100), Some(100), 200)]);
        assert_eq!(temp_194, Some(120.0));
        assert!(extra.is_empty());

        let (temp_190, _) =
            derive_temps_from_attributes(&[make_attr(190, Some(100), Some(100), 150)]);
        assert_eq!(temp_190, Some(120.0));

        let (temp_zero, _) =
            derive_temps_from_attributes(&[make_attr(194, Some(100), Some(100), 0)]);
        assert_eq!(temp_zero, Some(0.0));

        let (temp_primary, extra) = derive_temps_from_attributes(&[
            make_attr(190, Some(100), Some(100), 40),
            make_attr(194, Some(100), Some(100), 35),
        ]);
        assert_eq!(temp_primary, Some(35.0));
        assert_eq!(extra, vec![("Airflow_Temperature_Cel".to_string(), 40.0)]);
    }

    #[test]
    fn sat16_descriptor_sense_parsing_and_bounds() {
        let failed = descriptor_sense(0x72, 0xF4, 0x2C);
        assert_eq!(
            parse_sat16_ata_result(&failed, failed.len()),
            Some(AtaPassThroughResult::Failed)
        );
        let Some(descriptor) = parse_sat16_sense(&failed, 22) else {
            panic!("expected ATA return descriptor");
        };
        assert_eq!(descriptor.lba_mid, 0xF4);
        assert_eq!(descriptor.lba_high, 0x2C);
        assert!(descriptor.is_failed());

        // sb_len_wr truncates the descriptor -> not a complete 14-byte descriptor.
        assert!(parse_sat16_sense(&failed, 21).is_none());
        assert!(parse_sat16_sense(&failed, 18).is_none());
        assert!(parse_sat16_sense(&failed, 10).is_none());
        assert!(parse_sat16_sense(&failed, 7).is_none());

        let passed = descriptor_sense(0x73, 0x4F, 0xC2);
        assert_eq!(
            parse_sat16_ata_result(&passed, passed.len()),
            Some(AtaPassThroughResult::Passed)
        );
        let unknown = descriptor_sense(0x72, 0x00, 0x00);
        assert_eq!(
            parse_sat16_ata_result(&unknown, unknown.len()),
            Some(AtaPassThroughResult::Unknown)
        );

        // Skip a leading non-ATA descriptor and find the 0x09 descriptor afterwards.
        let mut sense = vec![0u8; 32];
        sense[0] = 0x72;
        sense[7] = 16;
        sense[8] = 0x01;
        sense[9] = 0x00;
        sense[10] = 0x09;
        sense[11] = 0x0C;
        sense[19] = 0xF4;
        sense[21] = 0x2C;
        assert_eq!(
            parse_sat16_ata_result(&sense, 24),
            Some(AtaPassThroughResult::Failed)
        );
        assert!(parse_sat16_sense(&sense, 23).is_none());
    }

    #[test]
    fn sat16_status_gate() {
        assert!(sat16_response_acceptable(0, 0, 0x02, 8));
        assert!(sat16_response_acceptable(0, 0x08, 0x02, 32));
        assert!(!sat16_response_acceptable(1, 0, 0x02, 32));
        assert!(!sat16_response_acceptable(0, 0x10, 0x02, 32));
        assert!(!sat16_response_acceptable(0, 0, 0x00, 32));
        assert!(!sat16_response_acceptable(0, 0, 0x02, 7));
    }

    #[test]
    fn read_cstr_at_is_bounds_safe() {
        assert_eq!(read_cstr_at(b"foo\0bar\0", 0).as_deref(), Some("foo"));
        assert_eq!(read_cstr_at(b"foo\0bar\0", 4).as_deref(), Some("bar"));
        assert_eq!(read_cstr_at(b"\0rest", 0).as_deref(), Some(""));
        assert_eq!(read_cstr_at(b"abc", 1), None);
        assert_eq!(read_cstr_at(b"abc\0", 4), None);
        assert_eq!(read_cstr_at(b"abc\0", 9), None);
        assert_eq!(read_cstr_at(b"", 0), None);
        assert_eq!(read_cstr_at("hé\0".as_bytes(), 0).as_deref(), Some("hé"));
    }
}
