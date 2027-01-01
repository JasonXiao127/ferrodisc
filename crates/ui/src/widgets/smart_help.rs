//! Plain-English explanations for S.M.A.R.T. attributes shown in table tooltips.
//!
//! Every string returned by [`help_for`] and [`attribute_help`] is a single
//! ASCII sentence ending in exactly one period.

const CRITICAL_WARNING: &str = "Bit flags warning of a critical NVMe fault.";
const TEMPERATURE: &str = "Current drive temperature in degrees Celsius.";
const AVAILABLE_SPARE: &str =
    "Percentage of spare flash blocks still available for replacing worn blocks.";
const AVAILABLE_SPARE_THRESHOLD: &str =
    "Minimum spare percentage before the controller warns of low spare space.";
const PERCENTAGE_USED: &str = "Estimated percentage of endurance consumed since manufacture.";
const DATA_UNITS_READ: &str = "Total amount of data read from the drive over its lifetime.";
const DATA_UNITS_WRITTEN: &str = "Total amount of data written to the drive over its lifetime.";
const POWER_CYCLES: &str = "Number of times the drive has been powered on.";
const POWER_ON_HOURS: &str = "Total hours the drive has been powered on over its lifetime.";
const UNSAFE_SHUTDOWNS: &str = "Number of improper shutdowns and power losses.";
const MEDIA_ERRORS: &str = "Uncorrectable media or data errors reported by the drive.";
const ERROR_LOG_ENTRIES: &str = "Number of error log entries stored by the NVMe controller.";
const WARNING_TEMP_TIME: &str = "Total minutes above the warning temperature threshold.";
const CRITICAL_TEMP_TIME: &str = "Total minutes above the critical temperature threshold.";
const THERMAL_THROTTLE_TRANSITIONS: &str =
    "Number of times the drive entered or exited thermal throttling.";
const THERMAL_THROTTLE_TIME: &str =
    "Total seconds the drive spent in thermal throttling to reduce heat and power.";
const TEMPERATURE_SENSOR: &str = "Temperature from an auxiliary sensor on the drive.";
const RAW_READ_ERROR_RATE: &str = "Error rate of raw reads from the disk media.";
const SPIN_UP_TIME: &str = "Average time in milliseconds for the drive to reach full speed.";
const START_STOP_COUNT: &str = "Number of times the drive spindle started and stopped.";
const REALLOCATED_SECTOR_CT: &str = "Bad sectors remapped to spare sectors on the drive.";
const SEEK_ERROR_RATE: &str = "Rate of seek errors while moving the drive heads.";
const SPIN_RETRY_COUNT: &str = "Number of times the drive had to retry spinning up.";
const POWER_CYCLE_COUNT: &str = "Number of complete power on and power off cycles.";
const WEAR_LEVELING_COUNT: &str = "Remaining flash life percentage of the drive.";
const REPORTED_UNCORRECT: &str = "Number of uncorrectable errors reported to the system.";
const CURRENT_PENDING_SECTOR: &str =
    "Number of unstable sectors waiting to be reallocated after a read error.";
const OFFLINE_UNCORRECTABLE: &str =
    "Sectors that could not be read or corrected during offline self-tests.";
const UDMA_CRC_ERROR_COUNT: &str = "Data transfer errors caught by the SATA CRC check.";
const PERCENT_LIFETIME_REMAIN: &str =
    "Remaining usable lifetime percentage of the SSD, where higher is better.";
const AVAILABLE_RESERVED_SPACE: &str =
    "Reserved flash space available for wear leveling and bad blocks.";
const MEDIA_WEAROUT_INDICATOR: &str =
    "Remaining flash media wear indicator for the SSD, where higher is better.";
const TOTAL_LBAS_WRITTEN: &str =
    "Total logical blocks written to the drive, used to estimate write wear.";
const GENERIC_ATTRIBUTE_HELP: &str =
    "No plain-English description is available for this drive attribute.";
const SSD_LIFE_LEFT: &str = WEAR_LEVELING_COUNT;

fn normalize_name(name: &str) -> String {
    let trimmed = name.trim();
    let mut normalized = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            normalized.push(ch.to_ascii_lowercase());
        }
    }
    normalized
}

fn help_for_normalized_name(key: &str) -> Option<&'static str> {
    if key.is_empty() {
        return None;
    }
    let help = match key {
        "criticalwarning" => CRITICAL_WARNING,
        "temperature" => TEMPERATURE,
        "temperaturecelsius" => TEMPERATURE,
        "temperatureinternal" => TEMPERATURE,
        "temperaturecel" => TEMPERATURE,
        "currenttemperature" => TEMPERATURE,
        "compositetemperature" => TEMPERATURE,
        "drivetemperature" => TEMPERATURE,
        "airflowtemperaturecel" => TEMPERATURE,
        "airflowtemperature" => TEMPERATURE,
        "availablespare" => AVAILABLE_SPARE,
        "availablesparethreshold" => AVAILABLE_SPARE_THRESHOLD,
        "percentageused" => PERCENTAGE_USED,
        "percentused" => PERCENTAGE_USED,
        "enduranceused" => PERCENTAGE_USED,
        "dataunitsread" => DATA_UNITS_READ,
        "totalbytesread" => DATA_UNITS_READ,
        "dataunitswritten" => DATA_UNITS_WRITTEN,
        "totalbyteswritten" => DATA_UNITS_WRITTEN,
        "powercycles" => POWER_CYCLES,
        "poweronhours" => POWER_ON_HOURS,
        "poweronhrs" => POWER_ON_HOURS,
        "poweronhoursandmsecs" => POWER_ON_HOURS,
        "poweronhoursandmilliseconds" => POWER_ON_HOURS,
        "accumulatedpoweronhours" => POWER_ON_HOURS,
        "poh" => POWER_ON_HOURS,
        "unsafeshutdowns" => UNSAFE_SHUTDOWNS,
        "unsafeshutdown" => UNSAFE_SHUTDOWNS,
        "unsafeshutdowncount" => UNSAFE_SHUTDOWNS,
        "mediaerrors" => MEDIA_ERRORS,
        "mediaerrorcount" => MEDIA_ERRORS,
        "errorlogentries" => ERROR_LOG_ENTRIES,
        "errorlogentrycount" => ERROR_LOG_ENTRIES,
        "errorlog" => ERROR_LOG_ENTRIES,
        "warningtemptime" => WARNING_TEMP_TIME,
        "warningtemperaturetime" => WARNING_TEMP_TIME,
        "criticaltemptime" => CRITICAL_TEMP_TIME,
        "criticaltemperaturetime" => CRITICAL_TEMP_TIME,
        "thermalthrottletransitions" => THERMAL_THROTTLE_TRANSITIONS,
        "thermalthrottlingtransitions" => THERMAL_THROTTLE_TRANSITIONS,
        "throttletransitions" => THERMAL_THROTTLE_TRANSITIONS,
        "thermalthrottletime" => THERMAL_THROTTLE_TIME,
        "thermalthrottlingtime" => THERMAL_THROTTLE_TIME,
        "throttletime" => THERMAL_THROTTLE_TIME,
        "rawreaderrorrate" => RAW_READ_ERROR_RATE,
        "rawreaderror" => RAW_READ_ERROR_RATE,
        "readerrorrate" => RAW_READ_ERROR_RATE,
        "spinuptime" => SPIN_UP_TIME,
        "spinup" => SPIN_UP_TIME,
        "startstopcount" => START_STOP_COUNT,
        "startstop" => START_STOP_COUNT,
        "reallocatedsectorct" => REALLOCATED_SECTOR_CT,
        "reallocatedsectorcount" => REALLOCATED_SECTOR_CT,
        "reallocatedsectors" => REALLOCATED_SECTOR_CT,
        "seekerrorrate" => SEEK_ERROR_RATE,
        "seekerrors" => SEEK_ERROR_RATE,
        "spinretrycount" => SPIN_RETRY_COUNT,
        "spinretries" => SPIN_RETRY_COUNT,
        "powercyclecount" => POWER_CYCLE_COUNT,
        "wearlevelingcount" => WEAR_LEVELING_COUNT,
        "wearlevellingcount" => WEAR_LEVELING_COUNT,
        "ssdlifeleft" => SSD_LIFE_LEFT,
        "remaininglifetimeperc" => WEAR_LEVELING_COUNT,
        "remaininglifetimepercent" => WEAR_LEVELING_COUNT,
        "reporteduncorrect" => REPORTED_UNCORRECT,
        "reportableuncorrect" => REPORTED_UNCORRECT,
        "reporteduncorrecterrors" => REPORTED_UNCORRECT,
        "currentpendingsector" => CURRENT_PENDING_SECTOR,
        "currentpendingsectors" => CURRENT_PENDING_SECTOR,
        "currentpending" => CURRENT_PENDING_SECTOR,
        "offlineuncorrectable" => OFFLINE_UNCORRECTABLE,
        "offlineuncorrectables" => OFFLINE_UNCORRECTABLE,
        "offlineuncorrectablesector" => OFFLINE_UNCORRECTABLE,
        "udmacrcerrorcount" => UDMA_CRC_ERROR_COUNT,
        "udmacrcerrors" => UDMA_CRC_ERROR_COUNT,
        "udmacrc" => UDMA_CRC_ERROR_COUNT,
        "percentlifetimeremain" => PERCENT_LIFETIME_REMAIN,
        "percentlifetimeused" => PERCENT_LIFETIME_REMAIN,
        "percentlifetimeremaining" => PERCENT_LIFETIME_REMAIN,
        "availablereservedspace" => AVAILABLE_RESERVED_SPACE,
        "reservedspaceavailable" => AVAILABLE_RESERVED_SPACE,
        "mediawearoutindicator" => MEDIA_WEAROUT_INDICATOR,
        "mediawearout" => MEDIA_WEAROUT_INDICATOR,
        "wearoutindicator" => MEDIA_WEAROUT_INDICATOR,
        "totallbaswritten" => TOTAL_LBAS_WRITTEN,
        "totallbawritten" => TOTAL_LBAS_WRITTEN,
        "lbawritten" => TOTAL_LBAS_WRITTEN,
        _ => return None,
    };
    Some(help)
}

fn help_for_id(id: u16) -> Option<&'static str> {
    let help = match id {
        1 => RAW_READ_ERROR_RATE,
        3 => SPIN_UP_TIME,
        4 => START_STOP_COUNT,
        5 => REALLOCATED_SECTOR_CT,
        7 => SEEK_ERROR_RATE,
        9 => POWER_ON_HOURS,
        10 => SPIN_RETRY_COUNT,
        12 => POWER_CYCLE_COUNT,
        177 => WEAR_LEVELING_COUNT,
        187 => REPORTED_UNCORRECT,
        190 | 194 => TEMPERATURE,
        197 => CURRENT_PENDING_SECTOR,
        198 => OFFLINE_UNCORRECTABLE,
        199 => UDMA_CRC_ERROR_COUNT,
        202 => PERCENT_LIFETIME_REMAIN,
        231 => SSD_LIFE_LEFT,
        232 => AVAILABLE_RESERVED_SPACE,
        233 => MEDIA_WEAROUT_INDICATOR,
        241 => TOTAL_LBAS_WRITTEN,
        0x101 => CRITICAL_WARNING,
        0x102 => TEMPERATURE,
        0x103 => AVAILABLE_SPARE,
        0x104 => AVAILABLE_SPARE_THRESHOLD,
        0x105 => PERCENTAGE_USED,
        0x106 => DATA_UNITS_READ,
        0x107 => DATA_UNITS_WRITTEN,
        0x108 => POWER_CYCLES,
        0x109 => POWER_ON_HOURS,
        0x10A => UNSAFE_SHUTDOWNS,
        0x10B => MEDIA_ERRORS,
        0x10C => ERROR_LOG_ENTRIES,
        0x10D => WARNING_TEMP_TIME,
        0x10E => CRITICAL_TEMP_TIME,
        0x10F..=0x116 => TEMPERATURE_SENSOR,
        0x117 => THERMAL_THROTTLE_TRANSITIONS,
        0x118 => THERMAL_THROTTLE_TIME,
        _ => return None,
    };
    Some(help)
}

/// One-sentence plain-English description for a S.M.A.R.T. attribute.
///
/// Matching is case-insensitive, trims surrounding whitespace, ignores
/// separators such as underscores and spaces, and falls back to `id` when the
/// name is unknown.
pub fn help_for(name: &str, id: u16) -> Option<&'static str> {
    let key = normalize_name(name);
    if let Some(help) = help_for_normalized_name(&key) {
        return Some(help);
    }
    if let Some(sensor) = key.strip_prefix("sensor")
        && !sensor.is_empty()
        && sensor.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Some(TEMPERATURE_SENSOR);
    }
    help_for_id(id)
}

/// Tooltip sentence for a raw S.M.A.R.T. attribute (never empty).
pub fn attribute_help(attribute: &ferrodisc_core::RawSmartAttribute) -> &'static str {
    help_for(&attribute.name, attribute.id).unwrap_or(GENERIC_ATTRIBUTE_HELP)
}

/// Human-friendly table label for a S.M.A.R.T. attribute name.
///
/// Known canonical names map to concise labels (`Reallocated_Sector_Ct` ->
/// `Reallocated Sectors`, `Power_On_Hours` -> `Power-On Hours`,
/// `Temperature_Celsius` -> `Temperature`). Unknown names fall back to
/// replacing underscores with spaces, title-casing words, and preserving
/// acronyms such as `LBAs`, `UDMA`, `CRC`, and `NVMe`.
pub fn humanize_attribute_name(name: &str) -> String {
    let key = normalize_name(name);
    if let Some(label) = friendly_label_for_key(&key) {
        return label.to_string();
    }
    let replaced = name.trim().replace('_', " ");
    let mut out = String::with_capacity(replaced.len());
    for token in replaced.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&humanize_token(token));
    }
    out
}

fn friendly_label_for_key(key: &str) -> Option<&'static str> {
    let label = match key {
        "criticalwarning" | "criticalwarningbits" => "Critical Warning",
        "temperature"
        | "temperaturecelsius"
        | "temperatureinternal"
        | "temperaturecel"
        | "currenttemperature"
        | "compositetemperature"
        | "drivetemperature"
        | "airflowtemperaturecel"
        | "airflowtemperature" => "Temperature",
        "availablespare" => "Available Spare",
        "availablesparethreshold" => "Available Spare Threshold",
        "percentageused" | "percentused" | "enduranceused" => "Percentage Used",
        "dataunitsread" | "totalbytesread" => "Data Units Read",
        "dataunitswritten" | "totalbyteswritten" => "Data Units Written",
        "powercycles" => "Power Cycles",
        "powercyclecount" => "Power Cycle Count",
        "poweronhours"
        | "poweronhrs"
        | "poweronhoursandmsecs"
        | "poweronhoursandmilliseconds"
        | "accumulatedpoweronhours"
        | "poh" => "Power-On Hours",
        "unsafeshutdowns" | "unsafeshutdown" | "unsafeshutdowncount" => "Unsafe Shutdowns",
        "mediaerrors" | "mediaerrorcount" => "Media Errors",
        "errorlogentries" | "errorlogentrycount" | "errorlog" => "Error Log Entries",
        "warningtemptime" | "warningtemperaturetime" => "Warning Temp Time",
        "criticaltemptime" | "criticaltemperaturetime" => "Critical Temp Time",
        "thermalthrottletransitions" | "thermalthrottlingtransitions" | "throttletransitions" => {
            "Thermal Throttle Transitions"
        }
        "thermalthrottletime" | "thermalthrottlingtime" | "throttletime" => "Thermal Throttle Time",
        "rawreaderrorrate" | "rawreaderror" | "readerrorrate" => "Raw Read Error Rate",
        "spinuptime" | "spinup" => "Spin-Up Time",
        "startstopcount" | "startstop" => "Start-Stop Count",
        "reallocatedsectorct" | "reallocatedsectorcount" | "reallocatedsectors" => {
            "Reallocated Sectors"
        }
        "seekerrorrate" | "seekerrors" => "Seek Error Rate",
        "spinretrycount" | "spinretries" => "Spin Retry Count",
        "wearlevelingcount" | "wearlevellingcount" => "Wear Leveling Count",
        "ssdlifeleft" => "SSD Life Left",
        "remaininglifetimeperc"
        | "remaininglifetimepercent"
        | "percentlifetimeremain"
        | "percentlifetimeused"
        | "percentlifetimeremaining" => "Lifetime Remaining",
        "reporteduncorrect" | "reportableuncorrect" | "reporteduncorrecterrors" => {
            "Reported Uncorrectable"
        }
        "currentpendingsector" | "currentpendingsectors" | "currentpending" => {
            "Current Pending Sector"
        }
        "offlineuncorrectable" | "offlineuncorrectables" | "offlineuncorrectablesector" => {
            "Offline Uncorrectable"
        }
        "udmacrcerrorcount" | "udmacrcerrors" | "udmacrc" => "UDMA CRC Error Count",
        "availablereservedspace" | "reservedspaceavailable" => "Available Reserved Space",
        "mediawearoutindicator" | "mediawearout" | "wearoutindicator" => "Media Wearout Indicator",
        "totallbaswritten" | "totallbawritten" | "lbawritten" => "Total LBAs Written",
        "totallbasread" | "totallbaread" | "lbaread" => "Total LBAs Read",
        _ => return None,
    };
    Some(label)
}

const ACRONYMS: &[(&str, &str)] = &[
    ("ata", "ATA"),
    ("crc", "CRC"),
    ("dram", "DRAM"),
    ("ecc", "ECC"),
    ("hdd", "HDD"),
    ("id", "ID"),
    ("ids", "IDs"),
    ("iops", "IOPS"),
    ("lba", "LBA"),
    ("lbas", "LBAs"),
    ("nand", "NAND"),
    ("nvme", "NVMe"),
    ("pcie", "PCIe"),
    ("plp", "PLP"),
    ("sas", "SAS"),
    ("sata", "SATA"),
    ("smart", "SMART"),
    ("ssd", "SSD"),
    ("tbw", "TBW"),
    ("udma", "UDMA"),
    ("usb", "USB"),
];

fn known_acronym(lower: &str) -> Option<&'static str> {
    ACRONYMS
        .iter()
        .find_map(|(key, label)| (*key == lower).then_some(*label))
}

fn humanize_token(token: &str) -> String {
    let lower = token.to_ascii_lowercase();
    if let Some(acronym) = known_acronym(&lower) {
        return acronym.to_string();
    }
    if token.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return token.to_string();
    }
    let mut out = String::with_capacity(token.len());
    let mut capitalized = false;
    for ch in token.chars() {
        if !capitalized && ch.is_ascii_alphabetic() {
            out.push(ch.to_ascii_uppercase());
            capitalized = true;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Formatted raw value with thousands grouping, units, and an optional caveat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawValueDisplay {
    pub value: String,
    pub caveat: Option<String>,
}

/// Format an attribute's raw value with commas, human units, and an optional
/// secondary caveat (for example `21,456 h` with `2.4 yrs`).
pub fn raw_value_display(attribute: &ferrodisc_core::RawSmartAttribute) -> RawValueDisplay {
    let raw_display = attribute.raw_display.trim();
    let key = normalize_name(&attribute.name);

    let is_time_attribute = key.contains("temptime") || key.contains("temperaturetime");
    let is_sensor_name = key.strip_prefix("sensor").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    });
    let is_temperature = !is_time_attribute
        && (key.contains("temperature")
            || matches!(attribute.id, 190 | 194 | 0x102)
            || (0x10F..=0x116).contains(&attribute.id)
            || is_sensor_name);
    if is_temperature {
        return RawValueDisplay {
            value: crate::ui_fmt::format_temp_short(parse_temperature_c(attribute)),
            caveat: None,
        };
    }

    let is_power_on_hours =
        attribute.id == 9 || attribute.id == 0x109 || key == "poh" || key.contains("poweronhours");
    if is_power_on_hours {
        let hours = attribute.raw_value;
        return RawValueDisplay {
            value: crate::ui_fmt::format_hours(hours),
            caveat: Some(crate::ui_fmt::format_hours_as_years(hours)),
        };
    }

    if key.contains("dataunitsread") || key.contains("dataunitswritten") {
        // `nvme_parse` and `smartctl` already convert data units to bytes in `raw_value`.
        let bytes = attribute.raw_value;
        return RawValueDisplay {
            value: crate::ui_fmt::format_bytes_decimal_compact(bytes),
            caveat: Some(format!("{} bytes", crate::ui_fmt::commas_u64(bytes))),
        };
    }

    let is_lba_count = attribute.id == 241
        || attribute.id == 242
        || key.contains("totallba")
        || key == "lbawritten"
        || key == "lbaread";
    if is_lba_count {
        let count = attribute.raw_value;
        let caveat = attribute
            .raw_value
            .checked_mul(512)
            .map(crate::ui_fmt::format_bytes_decimal_compact);
        return RawValueDisplay {
            value: format!("{} LBAs", crate::ui_fmt::commas_u64(count)),
            caveat,
        };
    }

    if is_sector_count_attribute(&key, attribute.id) {
        let count = attribute.raw_value;
        let unit = if count == 1 { "sector" } else { "sectors" };
        return RawValueDisplay {
            value: format!("{} {unit}", crate::ui_fmt::commas_u64(count)),
            caveat: None,
        };
    }

    let is_power_cycles = attribute.id == 12 || attribute.id == 0x108 || key.contains("powercycle");
    if is_power_cycles {
        let count = attribute.raw_value;
        let unit = if count == 1 { "cycle" } else { "cycles" };
        return RawValueDisplay {
            value: format!("{} {unit}", crate::ui_fmt::commas_u64(count)),
            caveat: None,
        };
    }

    if raw_display.ends_with('%') || raw_display.starts_with("0x") || raw_display.starts_with("0X")
    {
        return RawValueDisplay {
            value: raw_display.to_string(),
            caveat: None,
        };
    }

    let value = if raw_display.is_empty() {
        crate::ui_fmt::commas_u64(attribute.raw_value)
    } else if raw_display.bytes().all(|byte| byte.is_ascii_digit()) {
        let number = raw_display.parse::<u64>().unwrap_or(attribute.raw_value);
        crate::ui_fmt::commas_u64(number)
    } else {
        raw_display.to_string()
    };
    RawValueDisplay {
        value,
        caveat: None,
    }
}

fn is_sector_count_attribute(key: &str, id: u16) -> bool {
    key.contains("reallocatedsector")
        || key.contains("currentpending")
        || key.contains("offlineuncorrectable")
        || matches!(id, 5 | 197 | 198)
}

fn parse_temperature_c(attribute: &ferrodisc_core::RawSmartAttribute) -> f32 {
    let trimmed = attribute.raw_display.trim();
    let without_c = trimmed
        .strip_suffix('C')
        .or_else(|| trimmed.strip_suffix('c'))
        .unwrap_or(trimmed);
    let numeric = without_c
        .strip_suffix('°')
        .or_else(|| without_c.strip_suffix('º'))
        .unwrap_or(without_c)
        .trim();
    if let Some(hex) = numeric
        .strip_prefix("0x")
        .or_else(|| numeric.strip_prefix("0X"))
        && let Ok(value) = u64::from_str_radix(hex, 16)
    {
        return value as f32;
    }
    if let Ok(value) = numeric.parse::<f32>()
        && value.is_finite()
    {
        return value;
    }
    attribute.raw_value as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisc_core::{HealthStatus, RawSmartAttribute};

    fn assert_single_sentence(sentence: &str) {
        assert!(!sentence.is_empty());
        assert!(sentence.is_ascii(), "non-ASCII: {sentence}");
        assert!(sentence.ends_with('.'), "missing period: {sentence}");
        assert_eq!(
            sentence.matches('.').count(),
            1,
            "extra periods: {sentence}"
        );
    }

    fn raw_attribute(id: u16, name: &str, raw_value: u64, raw_display: &str) -> RawSmartAttribute {
        RawSmartAttribute {
            id,
            name: name.to_string(),
            current: None,
            worst: None,
            threshold: None,
            is_prefail: false,
            raw_value,
            raw_display: raw_display.to_string(),
            status: HealthStatus::Good,
        }
    }

    fn sample_attribute(id: u16, name: &str) -> RawSmartAttribute {
        raw_attribute(id, name, 0, "0")
    }

    #[test]
    fn canonical_names_return_single_sentence_help() {
        let names = [
            "Critical_Warning",
            "Temperature",
            "Available_Spare",
            "Available_Spare_Threshold",
            "Percentage_Used",
            "Data_Units_Read",
            "Data_Units_Written",
            "Power_Cycles",
            "Power_On_Hours",
            "Unsafe_Shutdowns",
            "Media_Errors",
            "Error_Log_Entries",
            "Warning_Temp_Time",
            "Critical_Temp_Time",
            "Thermal_Throttle_Transitions",
            "Thermal_Throttle_Time",
            "Raw_Read_Error_Rate",
            "Spin_Up_Time",
            "Start_Stop_Count",
            "Reallocated_Sector_Ct",
            "Seek_Error_Rate",
            "Spin_Retry_Count",
            "Power_Cycle_Count",
            "Wear_Leveling_Count",
            "Reported_Uncorrect",
            "Airflow_Temperature_Cel",
            "Temperature_Celsius",
            "Current_Pending_Sector",
            "Offline_Uncorrectable",
            "UDMA_CRC_Error_Count",
            "Percent_Lifetime_Remain",
            "SSD_Life_Left",
            "Available_Reserved_Space",
            "Media_Wearout_Indicator",
            "Total_LBAs_Written",
            "Sensor 1",
        ];
        for name in names {
            let Some(help) = help_for(name, 0) else {
                panic!("expected help for {name}");
            };
            assert_single_sentence(help);
        }
    }

    #[test]
    fn names_match_case_insensitively_and_with_aliases() {
        assert_eq!(help_for("  power_on_hours  ", 0), Some(POWER_ON_HOURS));
        assert_eq!(help_for("POWER_ON_HOURS", 0), Some(POWER_ON_HOURS));
        assert_eq!(
            help_for("Reportable_Uncorrect", 0),
            Some(REPORTED_UNCORRECT)
        );
        assert_eq!(help_for("Reported_Uncorrect", 0), Some(REPORTED_UNCORRECT));
        assert_eq!(
            help_for("Airflow_Temperature_Cel", 0),
            help_for("Temperature_Celsius", 0)
        );
        assert_eq!(
            help_for("SSD_Life_Left", 0),
            help_for("Wear_Leveling_Count", 0)
        );
        assert_eq!(help_for("Percentage_Used", 0), Some(PERCENTAGE_USED));
    }

    #[test]
    fn ata_ids_fall_back_when_name_is_unknown() {
        let cases = [
            (1, RAW_READ_ERROR_RATE),
            (3, SPIN_UP_TIME),
            (4, START_STOP_COUNT),
            (5, REALLOCATED_SECTOR_CT),
            (7, SEEK_ERROR_RATE),
            (9, POWER_ON_HOURS),
            (10, SPIN_RETRY_COUNT),
            (12, POWER_CYCLE_COUNT),
            (177, WEAR_LEVELING_COUNT),
            (187, REPORTED_UNCORRECT),
            (190, TEMPERATURE),
            (194, TEMPERATURE),
            (197, CURRENT_PENDING_SECTOR),
            (198, OFFLINE_UNCORRECTABLE),
            (199, UDMA_CRC_ERROR_COUNT),
            (202, PERCENT_LIFETIME_REMAIN),
            (231, SSD_LIFE_LEFT),
            (232, AVAILABLE_RESERVED_SPACE),
            (233, MEDIA_WEAROUT_INDICATOR),
            (241, TOTAL_LBAS_WRITTEN),
        ];
        for (id, expected) in cases {
            let help = help_for("Unknown_Attribute", id);
            assert_eq!(help, Some(expected));
            assert_single_sentence(expected);
        }
    }

    #[test]
    fn unknown_attribute_uses_generic_fallback() {
        assert_eq!(help_for("Mystery_Counter", 999), None);
        assert_eq!(help_for("", 0), None);
        let attribute = sample_attribute(999, "Mystery_Counter");
        let help = attribute_help(&attribute);
        assert_eq!(help, GENERIC_ATTRIBUTE_HELP);
        assert_single_sentence(help);
    }

    #[test]
    fn attribute_help_uses_name_then_id() {
        let named = sample_attribute(999, "Power_On_Hours");
        assert_eq!(attribute_help(&named), POWER_ON_HOURS);
        let by_id = sample_attribute(190, "Unknown_Attribute");
        assert_eq!(attribute_help(&by_id), TEMPERATURE);
    }

    #[test]
    fn humanizes_canonical_attribute_names() {
        let cases = [
            ("Reallocated_Sector_Ct", "Reallocated Sectors"),
            ("Power_On_Hours", "Power-On Hours"),
            ("Temperature_Celsius", "Temperature"),
            ("Composite Temperature", "Temperature"),
            ("Airflow_Temperature_Cel", "Temperature"),
            ("Total_LBAs_Written", "Total LBAs Written"),
            ("Total_LBAs_Read", "Total LBAs Read"),
            ("Critical_Warning", "Critical Warning"),
            ("Raw_Read_Error_Rate", "Raw Read Error Rate"),
            ("Current_Pending_Sector", "Current Pending Sector"),
            ("Offline_Uncorrectable", "Offline Uncorrectable"),
            ("UDMA_CRC_Error_Count", "UDMA CRC Error Count"),
            ("Reported_Uncorrect", "Reported Uncorrectable"),
            ("Power_Cycle_Count", "Power Cycle Count"),
            ("Spin_Retry_Count", "Spin Retry Count"),
            ("Available_Spare", "Available Spare"),
            ("Available_Spare_Threshold", "Available Spare Threshold"),
            ("Percentage_Used", "Percentage Used"),
            ("Data_Units_Read", "Data Units Read"),
            ("Data_Units_Written", "Data Units Written"),
            ("Unsafe_Shutdowns", "Unsafe Shutdowns"),
            ("Media_Errors", "Media Errors"),
            ("Power_Cycles", "Power Cycles"),
            ("Wear_Leveling_Count", "Wear Leveling Count"),
        ];
        for (input, expected) in cases {
            let actual = humanize_attribute_name(input);
            assert_eq!(actual, expected, "input: {input}");
            assert!(actual.is_ascii(), "non-ASCII: {actual}");
        }
    }

    #[test]
    fn humanize_fallback_title_cases_and_preserves_acronyms() {
        assert_eq!(
            humanize_attribute_name("vendor_specific_metric"),
            "Vendor Specific Metric"
        );
        assert_eq!(
            humanize_attribute_name("NVMe_CRC_Errors"),
            "NVMe CRC Errors"
        );
        assert_eq!(
            humanize_attribute_name("udma_crc_vendor"),
            "UDMA CRC Vendor"
        );
        assert_eq!(
            humanize_attribute_name("Some_Friendly_Name"),
            "Some Friendly Name"
        );
        assert_eq!(humanize_attribute_name("  spaced__name  "), "Spaced Name");
        assert_eq!(humanize_attribute_name("LBAs"), "LBAs");
        assert_eq!(humanize_attribute_name(""), "");
    }

    #[test]
    fn raw_value_display_formats_temperatures() {
        let celsius = raw_attribute(194, "Temperature_Celsius", 47, "47");
        let display = raw_value_display(&celsius);
        assert_eq!(display.value, "47 °C");
        assert_eq!(display.caveat, None);

        let composite = raw_attribute(2, "Composite Temperature", 41, "41 °C");
        assert_eq!(raw_value_display(&composite).value, "41 °C");

        let by_id = raw_attribute(190, "Unknown_Attribute", 53, "53");
        assert_eq!(raw_value_display(&by_id).value, "53 °C");
    }

    #[test]
    fn raw_value_display_formats_power_on_hours() {
        let hours = raw_attribute(9, "Power_On_Hours", 21_456, "21456");
        let display = raw_value_display(&hours);
        assert_eq!(display.value, "21,456 h");
        assert_eq!(display.caveat.as_deref(), Some("2.4 yrs"));
    }

    #[test]
    fn raw_value_display_formats_nvme_data_units() {
        let read = raw_attribute(5, "Data_Units_Read", 61_999_999_999_999, "61999999999999");
        let display = raw_value_display(&read);
        assert_eq!(display.value, "62.0 TB");
        assert_eq!(display.caveat.as_deref(), Some("61,999,999,999,999 bytes"));

        let written = raw_attribute(
            6,
            "Data_Units_Written",
            48_000_000_000_000,
            "48000000000000",
        );
        let display = raw_value_display(&written);
        assert_eq!(display.value, "48.0 TB");
        assert_eq!(display.caveat.as_deref(), Some("48,000,000,000,000 bytes"));
    }

    #[test]
    fn raw_value_display_formats_auxiliary_sensors_and_temp_times() {
        let sensor = raw_attribute(0x10F, "Sensor 1", 39, "38.5 C");
        assert_eq!(raw_value_display(&sensor).value, "39 °C");
        let named_sensor = raw_attribute(999, "Sensor 2", 42, "42.0 C");
        assert_eq!(raw_value_display(&named_sensor).value, "42 °C");
        let warn_time = raw_attribute(0x10D, "Warning_Temperature_Time", 120, "120 min");
        assert_eq!(raw_value_display(&warn_time).value, "120 min");
    }

    #[test]
    fn raw_value_display_formats_lbas_sectors_and_cycles() {
        let written = raw_attribute(241, "Total_LBAs_Written", 48_000_000_000, "48000000000");
        let display = raw_value_display(&written);
        assert_eq!(display.value, "48,000,000,000 LBAs");
        assert_eq!(display.caveat.as_deref(), Some("24.6 TB"));

        let reallocated = raw_attribute(5, "Reallocated_Sector_Ct", 2, "2");
        assert_eq!(raw_value_display(&reallocated).value, "2 sectors");
        let pending = raw_attribute(197, "Current_Pending_Sector", 1, "1");
        assert_eq!(raw_value_display(&pending).value, "1 sector");
        let offline = raw_attribute(198, "Offline_Uncorrectable", 0, "0");
        assert_eq!(raw_value_display(&offline).value, "0 sectors");

        let cycles = raw_attribute(12, "Power_Cycle_Count", 418, "418");
        assert_eq!(raw_value_display(&cycles).value, "418 cycles");
    }

    #[test]
    fn raw_value_display_preserves_percent_hex_and_groups_plain_digits() {
        let spare = raw_attribute(3, "Available_Spare", 100, "100%");
        assert_eq!(raw_value_display(&spare).value, "100%");

        let warning = raw_attribute(1, "Critical_Warning", 0, "0x00");
        assert_eq!(raw_value_display(&warning).value, "0x00");

        let shutdowns = raw_attribute(8, "Unsafe_Shutdowns", 1_234, "1234");
        let display = raw_value_display(&shutdowns);
        assert_eq!(display.value, "1,234");
        assert_eq!(display.caveat, None);

        let text = raw_attribute(999, "Custom_Attribute", 0, "N/A");
        assert_eq!(raw_value_display(&text).value, "N/A");

        let fallback = raw_attribute(999, "Custom_Counter", 1_234, "1234");
        assert_eq!(raw_value_display(&fallback).value, "1,234");
    }
}
