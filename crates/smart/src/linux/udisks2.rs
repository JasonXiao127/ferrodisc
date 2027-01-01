//! Tier 1 UDisks2 cached S.M.A.R.T. property reader.
//!
//! Uses a single cached system-bus connection and reads cached `GetManagedObjects` properties
//! only. It never calls any mutating D-Bus method such as a SMART refresh.

use super::discovery;
use crate::health::evaluate_health;
use crate::nvme_parse::NvmeLog;
use ferrodisc_core::{
    HealthStatus, PhysicalDrive, RawSmartAttribute, SmartSnapshot, TelemetrySource,
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use zbus::fdo::ManagedObjects;
use zbus::{OwnedVariant, Variant};

const UDISKS2_DESTINATION: &str = "org.freedesktop.UDisks2";
const UDISKS2_OBJECT_MANAGER_PATH: &str = "/org/freedesktop/UDisks2";
const BLOCK_INTERFACE: &str = "org.freedesktop.UDisks2.Block";
const ATA_INTERFACE: &str = "org.freedesktop.UDisks2.Drive.Ata";
const NVME_INTERFACE: &str = "org.freedesktop.UDisks2.NVMe.Controller";

#[derive(Debug, Default)]
struct CacheState {
    connection: Option<zbus::Connection>,
    checked: bool,
    available: bool,
    disconnect_pending: bool,
}

/// Cached UDisks2 connection and availability latch shared by the Linux backend.
#[derive(Debug, Default)]
pub(crate) struct Udisks2Cache {
    state: Mutex<CacheState>,
}

impl Udisks2Cache {
    /// Reset the availability latch so an explicit drive-list refresh retries D-Bus.
    pub(crate) fn reset(&self) {
        let mut state = self.lock_state();
        if !state.available {
            state.connection = None;
        }
        state.checked = false;
        state.available = false;
        state.disconnect_pending = false;
    }

    /// Read cached UDisks2 SMART properties for `drive`, returning `None` to fall through.
    pub(crate) fn read_snapshot(&self, drive: &PhysicalDrive) -> Option<SmartSnapshot> {
        let device_name = discovery::drive_device_name(&drive.id)?;
        let connection = self.connection()?;
        let objects = match fetch_managed_objects(&connection) {
            Ok(objects) => objects,
            Err(error) => {
                self.mark_unavailable(is_unknown_object_error(&error));
                return None;
            }
        };
        map_objects(&objects, device_name, &drive.id)
    }

    /// Take and clear a pending UnknownObject/disconnect signal.
    pub(crate) fn take_disconnect(&self) -> bool {
        let mut state = self.lock_state();
        std::mem::take(&mut state.disconnect_pending)
    }

    fn connection(&self) -> Option<zbus::Connection> {
        let mut state = self.lock_state();
        if state.checked && !state.available {
            return None;
        }
        if let Some(connection) = state.connection.clone() {
            state.checked = true;
            state.available = true;
            return Some(connection);
        }
        if !system_bus_socket_present() {
            state.checked = true;
            state.available = false;
            return None;
        }
        match zbus::block_on(zbus::Connection::system()) {
            Ok(connection) => {
                state.connection = Some(connection.clone());
                state.checked = true;
                state.available = true;
                Some(connection)
            }
            Err(_) => {
                state.checked = true;
                state.available = false;
                None
            }
        }
    }

    fn mark_unavailable(&self, disconnected: bool) {
        let mut state = self.lock_state();
        state.checked = true;
        state.available = false;
        if disconnected {
            state.disconnect_pending = true;
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, CacheState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn system_bus_socket_present() -> bool {
    if std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").is_some_and(|value| !value.is_empty()) {
        return true;
    }
    Path::new("/run/dbus/system_bus_socket").exists()
        || Path::new("/var/run/dbus/system_bus_socket").exists()
}

fn fetch_managed_objects(
    connection: &zbus::Connection,
) -> Result<ManagedObjects, zbus::fdo::Error> {
    zbus::block_on(async {
        let proxy = zbus::fdo::ObjectManagerProxy::builder(connection)
            .destination(UDISKS2_DESTINATION)
            .path(UDISKS2_OBJECT_MANAGER_PATH)
            .build()
            .await?;
        proxy.get_managed_objects().await
    })
}

fn is_unknown_object_error(error: &zbus::fdo::Error) -> bool {
    let text = error.to_string().to_ascii_lowercase();
    text.contains("unknownobject")
        || text.contains("nosuchobject")
        || text.contains("unknown object")
        || text.contains("no such object")
}

fn map_objects(
    objects: &ManagedObjects,
    device_name: &str,
    drive_id: &str,
) -> Option<SmartSnapshot> {
    let mut drive_path: Option<String> = None;
    for interfaces in objects.values() {
        let Some(block) = interfaces.get(BLOCK_INTERFACE) else {
            continue;
        };
        if !block_matches_device(block, device_name) {
            continue;
        }
        let Some(drive_property) = block.get("Drive") else {
            continue;
        };
        if let Some(path) = variant_object_path(drive_property)
            && !path.is_empty()
            && path != "/"
        {
            drive_path = Some(path);
            break;
        }
    }
    let drive_path = drive_path?;
    let drive_object = objects
        .iter()
        .find_map(|entry| (entry.0.as_str() == drive_path.as_str()).then_some(entry.1))?;
    if let Some(nvme_properties) = drive_object.get(NVME_INTERFACE)
        && let Some(snapshot) = map_nvme_properties(nvme_properties, drive_id)
    {
        return Some(snapshot);
    }
    if let Some(ata_properties) = drive_object.get(ATA_INTERFACE)
        && let Some(snapshot) = map_ata_properties(ata_properties, drive_id)
    {
        return Some(snapshot);
    }
    None
}

fn block_matches_device(block: &HashMap<String, OwnedVariant>, device_name: &str) -> bool {
    for key in ["Device", "PreferredDevice"] {
        if let Some(value) = block.get(key)
            && let Some(bytes) = variant_bytes(value)
            && udisks_device_matches(&bytes, device_name)
        {
            return true;
        }
    }
    false
}

fn udisks_device_matches(bytes: &[u8], device_name: &str) -> bool {
    if device_name.is_empty() {
        return false;
    }
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    let text = String::from_utf8_lossy(&bytes[..end]);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.strip_prefix("/dev/") == Some(device_name)
        || trimmed.rsplit('/').next() == Some(device_name)
}

fn udisks_kelvin_to_celsius(raw: f64) -> Option<f32> {
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    // UDisks2 exports temperatures in Kelvin; tolerate older/broken values already in Celsius.
    let celsius = if raw >= 150.0 { raw - 273.15 } else { raw };
    let converted = celsius as f32;
    converted.is_finite().then_some(converted)
}

fn map_nvme_properties(
    properties: &HashMap<String, OwnedVariant>,
    drive_id: &str,
) -> Option<SmartSnapshot> {
    if !prop_u64(properties, "SmartUpdated").is_some_and(|updated| updated > 0) {
        return None;
    }
    let mut log = NvmeLog::default();
    let mut has_any = false;

    if let Some(value) = properties.get("SmartCriticalWarning")
        && let Some(names) = variant_string_vec(value)
    {
        log.critical_warning_bits = Some(critical_warning_bits_from_names(&names));
        has_any = true;
    }
    if let Some(raw) = prop_f64(properties, "SmartTemperature")
        && let Some(celsius) = udisks_kelvin_to_celsius(raw)
    {
        log.temp_celsius = Some(celsius);
        has_any = true;
    }
    if let Some(value) = prop_u64(properties, "SmartPowerOnHours") {
        log.power_on_hours = Some(value);
        has_any = true;
    }

    if !has_any {
        return None;
    }
    log.raw_attributes = log.build_raw_attributes();
    let mut snapshot = log.to_snapshot(drive_id, TelemetrySource::UnprivilegedOs);
    snapshot.health_status = evaluate_health(&snapshot, None);
    Some(snapshot)
}

fn critical_warning_bits_from_names(names: &[String]) -> u8 {
    let mut bits = 0u8;
    for name in names {
        bits |= match name.trim().to_ascii_lowercase().as_str() {
            "spare" => 0x01,
            "temperature" => 0x02,
            "degraded" => 0x04,
            "readonly" => 0x08,
            "volatile_mem" => 0x10,
            "pmr_readonly" => 0x20,
            // Unknown nonempty warnings still must not be reported as healthy.
            _ => 0x80,
        };
    }
    bits
}

fn map_ata_properties(
    properties: &HashMap<String, OwnedVariant>,
    drive_id: &str,
) -> Option<SmartSnapshot> {
    if !prop_u64(properties, "SmartUpdated").is_some_and(|updated| updated > 0) {
        return None;
    }
    if prop_bool(properties, "SmartSupported") == Some(false)
        || prop_bool(properties, "SmartEnabled") == Some(false)
    {
        return None;
    }

    let mut snapshot = crate::blank_snapshot(drive_id, TelemetrySource::UnprivilegedOs);
    let mut has_any = false;

    let smart_failing = prop_bool(properties, "SmartFailing");
    if smart_failing.is_some() {
        has_any = true;
    }
    if let Some(raw) = prop_f64(properties, "SmartTemperature")
        && let Some(celsius) = udisks_kelvin_to_celsius(raw)
    {
        snapshot.temp_celsius = Some(celsius);
        has_any = true;
    }
    if let Some(seconds) = prop_u64(properties, "SmartPowerOnSeconds") {
        snapshot.power_on_hours = Some(seconds / 3600);
        has_any = true;
    }
    if let Some(bad_sectors) = prop_u64(properties, "SmartNumBadSectors") {
        snapshot.media_errors = Some(bad_sectors);
        has_any = true;
    }

    let failing_attributes = prop_u64(properties, "SmartNumAttributesFailing").unwrap_or(0);
    let failed_in_the_past = prop_u64(properties, "SmartNumAttributesFailedInThePast").unwrap_or(0);
    let attribute_counts = [
        (0x201u16, "SmartNumAttributesFailing", failing_attributes),
        (
            0x202u16,
            "SmartNumAttributesFailedInThePast",
            failed_in_the_past,
        ),
    ];
    for (id, name, count) in attribute_counts {
        if count == 0 {
            continue;
        }
        snapshot.raw_attributes.push(RawSmartAttribute {
            id,
            name: name.to_string(),
            current: None,
            worst: None,
            threshold: None,
            is_prefail: false,
            raw_value: count,
            raw_display: count.to_string(),
            status: HealthStatus::Good,
        });
        has_any = true;
    }

    if !has_any {
        return None;
    }
    let passed = if smart_failing == Some(true) || failing_attributes > 0 {
        Some(false)
    } else {
        smart_failing.map(|failing| !failing)
    };
    snapshot.health_status = evaluate_health(&snapshot, passed);
    if failed_in_the_past > 0 && snapshot.health_status == HealthStatus::Good {
        snapshot.health_status = HealthStatus::Caution;
    }
    Some(snapshot)
}

fn prop_u64(properties: &HashMap<String, OwnedVariant>, key: &str) -> Option<u64> {
    let value = properties.get(key)?;
    variant_u64(value)
}

fn prop_f64(properties: &HashMap<String, OwnedVariant>, key: &str) -> Option<f64> {
    let value = properties.get(key)?;
    variant_f64(value)
}

fn prop_bool(properties: &HashMap<String, OwnedVariant>, key: &str) -> Option<bool> {
    let value = properties.get(key)?;
    variant_bool(value)
}

fn variant_u64(value: &Variant<'_>) -> Option<u64> {
    match value {
        Variant::U8(number) => Some(u64::from(*number)),
        Variant::U16(number) => Some(u64::from(*number)),
        Variant::U32(number) => Some(u64::from(*number)),
        Variant::U64(number) => Some(*number),
        Variant::I16(number) => u64::try_from(*number).ok(),
        Variant::I32(number) => u64::try_from(*number).ok(),
        Variant::I64(number) => u64::try_from(*number).ok(),
        Variant::Variant(inner) => variant_u64(inner),
        _ => None,
    }
}

fn variant_f64(value: &Variant<'_>) -> Option<f64> {
    match value {
        Variant::F64(number) => number.is_finite().then_some(*number),
        Variant::U8(number) => Some(f64::from(*number)),
        Variant::U16(number) => Some(f64::from(*number)),
        Variant::U32(number) => Some(f64::from(*number)),
        Variant::U64(number) => Some(*number as f64),
        Variant::I16(number) => Some(f64::from(*number)),
        Variant::I32(number) => Some(f64::from(*number)),
        Variant::I64(number) => Some(*number as f64),
        Variant::Variant(inner) => variant_f64(inner),
        _ => None,
    }
}

fn variant_bool(value: &Variant<'_>) -> Option<bool> {
    match value {
        Variant::Bool(flag) => Some(*flag),
        Variant::Variant(inner) => variant_bool(inner),
        _ => None,
    }
}

fn variant_string(value: &Variant<'_>) -> Option<String> {
    match value {
        Variant::Str(text) => Some(text.to_string()),
        Variant::ObjectPath(path) => Some(path.as_str().to_string()),
        Variant::Variant(inner) => variant_string(inner),
        _ => None,
    }
}

fn variant_object_path(value: &Variant<'_>) -> Option<String> {
    variant_string(value)
}

fn variant_bytes(value: &Variant<'_>) -> Option<Vec<u8>> {
    match value {
        Variant::Array(array) => {
            let mut bytes = Vec::with_capacity(array.len());
            for element in array.inner() {
                match element {
                    Variant::U8(byte) => bytes.push(*byte),
                    other => {
                        let number = variant_u64(other)?;
                        bytes.push(u8::try_from(number).ok()?);
                    }
                }
            }
            Some(bytes)
        }
        Variant::Variant(inner) => variant_bytes(inner),
        _ => None,
    }
}

fn variant_string_vec(value: &Variant<'_>) -> Option<Vec<String>> {
    match value {
        Variant::Array(array) => {
            let mut values = Vec::with_capacity(array.len());
            for element in array.inner() {
                values.push(variant_string(element)?);
            }
            Some(values)
        }
        Variant::Variant(inner) => variant_string_vec(inner),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_conversion_handles_kelvin_and_invalid_values() {
        let Some(celsius) = udisks_kelvin_to_celsius(310.15) else {
            panic!("expected Kelvin conversion");
        };
        assert!((celsius - 37.0).abs() < 0.01);
        assert_eq!(udisks_kelvin_to_celsius(0.0), None);
        assert_eq!(udisks_kelvin_to_celsius(-1.0), None);
        assert_eq!(udisks_kelvin_to_celsius(f64::NAN), None);
        assert_eq!(udisks_kelvin_to_celsius(37.0), Some(37.0));
    }

    #[test]
    fn block_device_matching_handles_nul_terminated_paths() {
        assert!(udisks_device_matches(b"/dev/sda\0", "sda"));
        assert!(udisks_device_matches(b"/dev/nvme0n1\0extra", "nvme0n1"));
        assert!(udisks_device_matches(b"sda", "sda"));
        assert!(!udisks_device_matches(b"/dev/sdb\0", "sda"));
        assert!(!udisks_device_matches(b"/dev/sda1\0", "sda"));
        assert!(!udisks_device_matches(b"", "sda"));
    }

    fn string_array(values: &[&str]) -> OwnedVariant {
        let array: zbus::Array<'static> = zbus::Array::from(
            values
                .iter()
                .map(|value| (*value).to_string())
                .collect::<Vec<_>>(),
        );
        match OwnedVariant::try_from(array) {
            Ok(value) => value,
            Err(error) => panic!("expected string array variant: {error}"),
        }
    }

    #[test]
    fn maps_documented_udisks2_nvme_properties_and_warning_names() {
        let mut properties = HashMap::new();
        properties.insert(
            "SmartUpdated".to_string(),
            OwnedVariant::from(1_700_000_000u64),
        );
        properties.insert("SmartTemperature".to_string(), OwnedVariant::from(310u16));
        properties.insert(
            "SmartPowerOnHours".to_string(),
            OwnedVariant::from(5_432u64),
        );
        properties.insert(
            "SmartCriticalWarning".to_string(),
            string_array(&["spare", "readonly", "vendor_unknown"]),
        );
        let Some(snapshot) = map_nvme_properties(&properties, "linux:/dev/nvme0n1") else {
            panic!("expected documented NVMe properties to map");
        };
        assert_eq!(snapshot.critical_warning_bits, Some(0x89));
        assert_eq!(snapshot.health_status, HealthStatus::Critical);
        assert_eq!(snapshot.power_on_hours, Some(5_432));
        let Some(temp) = snapshot.temp_celsius else {
            panic!("expected NVMe temperature");
        };
        assert!((temp - 36.85).abs() < 0.01);
        assert_eq!(snapshot.available_spare, None);

        properties.insert("SmartCriticalWarning".to_string(), string_array(&[]));
        let Some(healthy) = map_nvme_properties(&properties, "linux:/dev/nvme0n1") else {
            panic!("expected empty warning array to map as healthy");
        };
        assert_eq!(healthy.critical_warning_bits, Some(0));
        assert_eq!(healthy.health_status, HealthStatus::Good);
    }

    #[test]
    fn maps_documented_udisks2_ata_properties_and_unknown_sentinels() {
        let mut properties = HashMap::new();
        properties.insert("SmartUpdated".to_string(), OwnedVariant::from(42u64));
        properties.insert("SmartSupported".to_string(), OwnedVariant::from(true));
        properties.insert("SmartEnabled".to_string(), OwnedVariant::from(true));
        properties.insert("SmartFailing".to_string(), OwnedVariant::from(false));
        properties.insert(
            "SmartTemperature".to_string(),
            OwnedVariant::from(310.15f64),
        );
        properties.insert(
            "SmartPowerOnSeconds".to_string(),
            OwnedVariant::from(36_000u64),
        );
        properties.insert("SmartNumBadSectors".to_string(), OwnedVariant::from(12i64));
        properties.insert(
            "SmartNumAttributesFailing".to_string(),
            OwnedVariant::from(1i32),
        );
        properties.insert(
            "SmartNumAttributesFailedInThePast".to_string(),
            OwnedVariant::from(2i32),
        );
        let Some(snapshot) = map_ata_properties(&properties, "linux:/dev/sda") else {
            panic!("expected documented ATA properties to map");
        };
        assert_eq!(snapshot.media_errors, Some(12));
        assert_eq!(snapshot.power_on_hours, Some(10));
        assert_eq!(snapshot.temp_celsius, Some(37.0));
        assert_eq!(snapshot.health_status, HealthStatus::Critical);
        assert_eq!(snapshot.raw_attributes.len(), 2);
        assert!(
            snapshot
                .raw_attributes
                .iter()
                .any(|attr| attr.id == 0x201 && attr.raw_value == 1)
        );
        assert!(
            snapshot
                .raw_attributes
                .iter()
                .any(|attr| attr.id == 0x202 && attr.raw_value == 2)
        );

        let mut unknown = HashMap::new();
        unknown.insert("SmartUpdated".to_string(), OwnedVariant::from(42u64));
        unknown.insert("SmartSupported".to_string(), OwnedVariant::from(true));
        unknown.insert("SmartEnabled".to_string(), OwnedVariant::from(true));
        unknown.insert("SmartFailing".to_string(), OwnedVariant::from(false));
        unknown.insert("SmartNumBadSectors".to_string(), OwnedVariant::from(-1i64));
        unknown.insert(
            "SmartNumAttributesFailing".to_string(),
            OwnedVariant::from(-1i32),
        );
        unknown.insert(
            "SmartNumAttributesFailedInThePast".to_string(),
            OwnedVariant::from(-1i32),
        );
        let Some(unknown_snapshot) = map_ata_properties(&unknown, "linux:/dev/sda") else {
            panic!("expected ATA snapshot with unknown sentinels");
        };
        assert_eq!(unknown_snapshot.media_errors, None);
        assert!(unknown_snapshot.raw_attributes.is_empty());
        assert_eq!(unknown_snapshot.health_status, HealthStatus::Good);
    }

    #[test]
    fn historical_ata_failures_are_caution_not_critical() {
        let mut properties = HashMap::new();
        properties.insert("SmartUpdated".to_string(), OwnedVariant::from(42u64));
        properties.insert("SmartSupported".to_string(), OwnedVariant::from(true));
        properties.insert("SmartEnabled".to_string(), OwnedVariant::from(true));
        properties.insert("SmartFailing".to_string(), OwnedVariant::from(false));
        properties.insert(
            "SmartNumAttributesFailedInThePast".to_string(),
            OwnedVariant::from(2i32),
        );
        let Some(snapshot) = map_ata_properties(&properties, "linux:/dev/sda") else {
            panic!("expected ATA snapshot with historical failure");
        };
        assert_eq!(snapshot.health_status, HealthStatus::Caution);
    }

    #[test]
    fn udisks2_mappers_require_nonzero_smart_updated() {
        let mut properties = HashMap::new();
        properties.insert("SmartTemperature".to_string(), OwnedVariant::from(310u16));
        properties.insert("SmartSupported".to_string(), OwnedVariant::from(true));
        properties.insert("SmartEnabled".to_string(), OwnedVariant::from(true));
        properties.insert("SmartFailing".to_string(), OwnedVariant::from(false));
        assert!(map_nvme_properties(&properties, "linux:/dev/nvme0n1").is_none());
        assert!(map_ata_properties(&properties, "linux:/dev/sda").is_none());

        properties.insert("SmartUpdated".to_string(), OwnedVariant::from(0u64));
        assert!(map_nvme_properties(&properties, "linux:/dev/nvme0n1").is_none());
        assert!(map_ata_properties(&properties, "linux:/dev/sda").is_none());
    }

    #[test]
    fn variant_helpers_extract_numeric_bool_and_string_values() {
        let number = OwnedVariant::from(123u64);
        assert_eq!(variant_u64(&number), Some(123));
        let small = OwnedVariant::from(42u8);
        assert_eq!(variant_u64(&small), Some(42));
        let temperature = OwnedVariant::from(310.15f64);
        assert_eq!(variant_f64(&temperature), Some(310.15));
        let flag = OwnedVariant::from(true);
        assert_eq!(variant_bool(&flag), Some(true));
        assert_eq!(variant_u64(&flag), None);
        let text: Variant<'static> = "hello".into();
        assert_eq!(variant_string(&text).as_deref(), Some("hello"));
        let owned_text = OwnedVariant::from(zbus::Str::from("world"));
        assert_eq!(variant_string(&owned_text).as_deref(), Some("world"));
    }
}
