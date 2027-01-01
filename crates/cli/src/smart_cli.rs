//! Rendering and path-matching helpers for the `list` and `smart` subcommands.

use ferrodisc_core::{
    BusType, DegradationReason, PhysicalDrive, SmartSnapshot, fmt_bytes_decimal, fmt_temp,
    mask_serial, masked_drive, resolve_mount_for_path,
};
use ferrodisc_smart::SmartOrchestrator;
use std::path::Path;

/// Discover drives and match `target_path` to the physical drive backing it.
pub(crate) fn find_drive_for_path(
    orchestrator: &SmartOrchestrator,
    target_path: &Path,
) -> Option<PhysicalDrive> {
    let drives = orchestrator.discover_drives();
    let canonical =
        std::fs::canonicalize(target_path).unwrap_or_else(|_| target_path.to_path_buf());
    match_drive_for_path(drives, &canonical)
}

/// Pick the drive whose matched mount target is the most specific prefix of `target_path`.
pub(crate) fn match_drive_for_path(
    drives: Vec<PhysicalDrive>,
    target_path: &Path,
) -> Option<PhysicalDrive> {
    let mut best: Option<(PhysicalDrive, usize)> = None;
    for drive in drives {
        let Some(mount) = resolve_mount_for_path(target_path, &drive.mount_points) else {
            continue;
        };
        let specificity = mount.path.components().count();
        let replace = match &best {
            Some((_, best_specificity)) => specificity > *best_specificity,
            None => true,
        };
        if replace {
            best = Some((drive, specificity));
        }
    }
    best.map(|(drive, _)| drive)
}

/// Serialize the discovered drives as a JSON array, optionally masking serials.
pub(crate) fn list_drives_json(
    drives: &[PhysicalDrive],
    mask_serials: bool,
) -> Result<String, serde_json::Error> {
    if mask_serials {
        let masked: Vec<PhysicalDrive> = drives.iter().map(masked_drive).collect();
        serde_json::to_string_pretty(&masked)
    } else {
        serde_json::to_string_pretty(drives)
    }
}

/// Serialize a drive and its S.M.A.R.T. snapshot as one JSON object.
pub(crate) fn smart_json(
    drive: &PhysicalDrive,
    snapshot: &SmartSnapshot,
) -> Result<String, serde_json::Error> {
    let payload = serde_json::json!({
        "drive": drive,
        "smart": snapshot,
    });
    serde_json::to_string_pretty(&payload)
}

/// Render discovered drives as an aligned plain-text table.
pub(crate) fn format_drive_table(drives: &[PhysicalDrive], mask_serials: bool) -> String {
    let headers = [
        "ID".to_string(),
        "MODEL".to_string(),
        "SERIAL".to_string(),
        "CAPACITY".to_string(),
        "BUS".to_string(),
        "MOUNTS".to_string(),
    ];
    let mut rows: Vec<[String; 6]> = Vec::with_capacity(drives.len());
    for drive in drives {
        let serial = match drive.serial.as_deref() {
            Some(serial) if mask_serials => mask_serial(serial),
            Some(serial) => serial.to_string(),
            None => "-".to_string(),
        };
        let mounts = if drive.mount_points.is_empty() {
            "-".to_string()
        } else {
            drive
                .mount_points
                .iter()
                .map(|mount| mount.path.display().to_string())
                .collect::<Vec<_>>()
                .join(",")
        };
        rows.push([
            sanitize_cell(&drive.id),
            sanitize_cell(&drive.model),
            sanitize_cell(&serial),
            fmt_bytes_decimal(drive.capacity_bytes),
            bus_label(drive.bus).to_string(),
            sanitize_cell(&mounts),
        ]);
    }

    let mut widths = [0usize; 6];
    for (index, header) in headers.iter().enumerate() {
        widths[index] = header.chars().count();
    }
    for row in &rows {
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(cell.chars().count());
        }
    }

    let mut lines = Vec::with_capacity(rows.len() + 2);
    lines.push(format_row(&headers, &widths));
    let separators = widths.map(|width| "-".repeat(width));
    lines.push(format_row(&separators, &widths));
    for row in &rows {
        lines.push(format_row(row, &widths));
    }
    lines.join("\n")
}

/// Render a drive's S.M.A.R.T. snapshot as readable plain text.
pub(crate) fn format_smart_text(drive: &PhysicalDrive, snapshot: &SmartSnapshot) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Drive: {}", sanitize_cell(&drive.id)));
    lines.push(format!("Model: {}", sanitize_cell(&drive.model)));
    lines.push(format!(
        "Serial: {}",
        sanitize_cell(drive.serial.as_deref().unwrap_or("N/A"))
    ));
    lines.push(format!(
        "Firmware: {}",
        sanitize_cell(drive.firmware.as_deref().unwrap_or("N/A"))
    ));
    lines.push(format!(
        "Capacity: {} | Bus: {} | Interface: {} | Block size: {} B",
        fmt_bytes_decimal(drive.capacity_bytes),
        bus_label(drive.bus),
        sanitize_cell(&drive.interface_desc),
        drive.logical_block_size
    ));
    if !drive.mount_points.is_empty() {
        let mounts: Vec<String> = drive
            .mount_points
            .iter()
            .map(|mount| sanitize_cell(&mount.path.display().to_string()))
            .collect();
        lines.push(format!("Mounts: {}", mounts.join(", ")));
    }
    lines.push(format!(
        "Health: {:?} | Source: {:?} | Degradation: {} | Sampled at epoch ms: {}",
        snapshot.health_status,
        snapshot.source,
        degradation_label(snapshot.degradation),
        snapshot.sampled_at_epoch_ms
    ));
    lines.push(format!(
        "Temperature: {} | Warn: {} | Crit: {}",
        fmt_temp(snapshot.temp_celsius),
        fmt_temp(snapshot.temp_warn_c),
        fmt_temp(snapshot.temp_crit_c)
    ));
    if !snapshot.extra_temps_celsius.is_empty() {
        let extras: Vec<String> = snapshot
            .extra_temps_celsius
            .iter()
            .map(|(name, temp)| format!("{} {}", sanitize_cell(name), fmt_temp(*temp)))
            .collect();
        lines.push(format!("Extra temperatures: {}", extras.join(", ")));
    }
    lines.push(format!(
        "Wear used: {} | Available spare: {} | Spare threshold: {} | Critical warning bits: {}",
        opt_percent(snapshot.wear_percent_used),
        opt_percent(snapshot.available_spare),
        opt_percent(snapshot.available_spare_threshold),
        opt_hex_u8(snapshot.critical_warning_bits),
    ));
    lines.push(format!(
        "Power on hours: {} | Power cycles: {} | Unsafe shutdowns: {} | Media errors: {}",
        opt_u64(snapshot.power_on_hours),
        opt_u64(snapshot.power_cycles),
        opt_u64(snapshot.unsafe_shutdowns),
        opt_u64(snapshot.media_errors),
    ));
    lines.push(format!(
        "Bytes written: {} | Bytes read: {} | Throttle transitions: {} | Throttle time: {}",
        opt_bytes(snapshot.total_bytes_written),
        opt_bytes(snapshot.total_bytes_read),
        opt_u64(snapshot.throttle_transitions),
        opt_seconds(snapshot.throttle_time_secs),
    ));
    if !snapshot.raw_attributes.is_empty() {
        lines.push(format!("Attributes ({}):", snapshot.raw_attributes.len()));
        lines.push(format!(
            "{:<5} {:<24} {:>4} {:>4} {:>4} {:<7} {:<20} STATUS",
            "ID", "NAME", "CUR", "WOR", "THR", "PREFAIL", "RAW"
        ));
        for attr in &snapshot.raw_attributes {
            lines.push(format!(
                "{:<5} {:<24} {:>4} {:>4} {:>4} {:<7} {:<20} {:?}",
                attr.id,
                sanitize_cell(&attr.name),
                opt_u8(attr.current),
                opt_u8(attr.worst),
                opt_u8(attr.threshold),
                attr.is_prefail,
                sanitize_cell(&attr.raw_display),
                attr.status
            ));
        }
    }
    lines.join("\n")
}

fn format_row(cells: &[String; 6], widths: &[usize; 6]) -> String {
    let mut line = String::new();
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            line.push_str("  ");
        }
        if index + 1 == cells.len() {
            line.push_str(cell);
        } else {
            line.push_str(cell);
            let padding = widths[index].saturating_sub(cell.chars().count());
            for _ in 0..padding {
                line.push(' ');
            }
        }
    }
    line
}

pub(crate) fn sanitize_terminal(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

fn sanitize_cell(value: &str) -> String {
    sanitize_terminal(value)
}

fn bus_label(bus: BusType) -> &'static str {
    match bus {
        BusType::Nvme => "NVMe",
        BusType::Sata => "SATA",
        BusType::UsbBridge => "USB",
        BusType::Scsi => "SCSI",
        BusType::Virtual => "Virtual",
        BusType::Unknown => "Unknown",
    }
}

fn degradation_label(degradation: Option<DegradationReason>) -> String {
    match degradation {
        Some(reason) => format!("{reason:?}"),
        None => "none".to_string(),
    }
}

fn opt_u8(value: Option<u8>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "N/A".to_string(),
    }
}

fn opt_u64(value: Option<u64>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "N/A".to_string(),
    }
}

fn opt_percent(value: Option<u8>) -> String {
    match value {
        Some(value) => format!("{value}%"),
        None => "N/A".to_string(),
    }
}

fn opt_hex_u8(value: Option<u8>) -> String {
    match value {
        Some(value) => format!("0x{value:02X}"),
        None => "N/A".to_string(),
    }
}

fn opt_bytes(value: Option<u64>) -> String {
    match value {
        Some(value) => fmt_bytes_decimal(value),
        None => "N/A".to_string(),
    }
}

fn opt_seconds(value: Option<u64>) -> String {
    match value {
        Some(value) => format!("{value} s"),
        None => "N/A".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisc_core::{
        HealthStatus, MountTarget, RawSmartAttribute, SmartSnapshot, TelemetrySource,
    };
    use std::path::PathBuf;

    fn mount(path: &str) -> MountTarget {
        MountTarget {
            path: PathBuf::from(path),
            label: None,
            fs_type: "ext4".to_string(),
            total_bytes: 1_000,
            available_bytes: 500,
            is_multi_device: false,
        }
    }

    fn drive(id: &str, mounts: Vec<MountTarget>) -> PhysicalDrive {
        PhysicalDrive {
            id: id.to_string(),
            model: "Test Drive".to_string(),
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
            mount_points: mounts,
        }
    }

    fn snapshot() -> SmartSnapshot {
        SmartSnapshot {
            drive_id: "linux:/dev/nvme0n1".to_string(),
            sampled_at_epoch_ms: 1_700_000_000_000,
            source: TelemetrySource::UnprivilegedOs,
            degradation: None,
            health_status: HealthStatus::Good,
            wear_percent_used: Some(1),
            available_spare: Some(100),
            available_spare_threshold: Some(10),
            critical_warning_bits: Some(0),
            temp_celsius: Some(35.0),
            temp_warn_c: Some(65.0),
            temp_crit_c: Some(75.0),
            extra_temps_celsius: vec![("Sensor 2".to_string(), 36.0)],
            power_on_hours: Some(100),
            power_cycles: Some(10),
            total_bytes_written: Some(1_000_000),
            total_bytes_read: Some(2_000_000),
            unsafe_shutdowns: Some(1),
            media_errors: Some(0),
            throttle_transitions: Some(2),
            throttle_time_secs: Some(3),
            raw_attributes: vec![RawSmartAttribute {
                id: 5,
                name: "Reallocated_Sector_Ct".to_string(),
                current: Some(100),
                worst: Some(100),
                threshold: Some(10),
                is_prefail: true,
                raw_value: 0,
                raw_display: "0".to_string(),
                status: HealthStatus::Good,
            }],
        }
    }

    #[test]
    fn match_drive_for_path_prefers_most_specific_mount() {
        let drives = vec![
            drive("linux:/dev/sda", vec![mount("/")]),
            drive("linux:/dev/nvme0n1", vec![mount("/home")]),
        ];
        let matched = match_drive_for_path(drives.clone(), Path::new("/home/user/file.bin"));
        assert_eq!(
            matched.map(|drive| drive.id),
            Some("linux:/dev/nvme0n1".to_string())
        );
        let matched = match_drive_for_path(drives, Path::new("/var/tmp/file.bin"));
        assert_eq!(
            matched.map(|drive| drive.id),
            Some("linux:/dev/sda".to_string())
        );
    }

    #[test]
    fn list_table_and_json_honor_mask_serial() -> Result<(), Box<dyn std::error::Error>> {
        let drives = vec![drive("linux:/dev/nvme0n1", vec![mount("/")])];
        let table = format_drive_table(&drives, false);
        assert!(table.contains("SN12345678"));
        assert!(table.contains("ID"));
        assert!(table.contains("MOUNTS"));
        let masked_table = format_drive_table(&drives, true);
        assert!(masked_table.contains("******5678"));
        assert!(!masked_table.contains("SN12345678"));

        let json = list_drives_json(&drives, true)?;
        let parsed: serde_json::Value = serde_json::from_str(&json)?;
        assert_eq!(parsed[0]["serial"], "******5678");
        assert_eq!(parsed[0]["id"], "linux:/dev/nvme0n1");
        Ok(())
    }

    #[test]
    fn smart_json_and_text_include_drive_and_snapshot() -> Result<(), Box<dyn std::error::Error>> {
        let drive = drive("linux:/dev/nvme0n1", vec![mount("/")]);
        let snapshot = snapshot();
        let json = smart_json(&drive, &snapshot)?;
        let parsed: serde_json::Value = serde_json::from_str(&json)?;
        assert_eq!(parsed["drive"]["id"], "linux:/dev/nvme0n1");
        assert_eq!(parsed["smart"]["temp_celsius"], 35.0);
        assert_eq!(parsed["smart"]["health_status"], "Good");

        let text = format_smart_text(&drive, &snapshot);
        assert!(text.contains("Drive: linux:/dev/nvme0n1"));
        assert!(text.contains("Temperature: 35.0 °C"));
        assert!(text.contains("Reallocated_Sector_Ct"));
        Ok(())
    }

    #[test]
    fn smart_text_sanitizes_ascii_control_characters() {
        let mut drive = drive("linux:/dev/nvme0n1\x07", vec![mount("/mnt/bad\npath\x1b")]);
        drive.model = "Bad\x00Model\x7f".to_string();
        drive.serial = Some("SN\x1b[31m1234".to_string());
        drive.firmware = Some("FW\t1.0\r".to_string());
        drive.interface_desc = "NVMe\x7fPCIe\x01".to_string();
        let mut snapshot = snapshot();
        snapshot.extra_temps_celsius = vec![("Sensor\x1b[2J\x7f".to_string(), 36.0)];

        let text = format_smart_text(&drive, &snapshot);
        assert_eq!(text.matches('\n').count(), text.lines().count() - 1);
        assert!(!text.contains('\x00'));
        assert!(!text.contains('\x07'));
        assert!(!text.contains('\x1b'));
        assert!(!text.contains('\x7f'));
        assert!(text.lines().any(|line| line == "Model: Bad Model "));
        assert!(text.lines().any(|line| line == "Mounts: /mnt/bad path "));
        assert!(
            text.lines()
                .any(|line| line == "Extra temperatures: Sensor [2J  36.0 °C")
        );
    }
}
