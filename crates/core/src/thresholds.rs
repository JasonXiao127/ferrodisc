//! Temperature threshold resolution shared by the CLI and GUI.

use crate::types::{PhysicalDrive, SmartSnapshot};

/// Default warning/critical thresholds for rotational HDDs (°C).
pub const HDD_TEMP_THRESHOLDS: (f32, f32) = (45.0, 55.0);
/// Default warning/critical thresholds for SSDs and NVMe drives (°C).
pub const SSD_TEMP_THRESHOLDS: (f32, f32) = (65.0, 75.0);

/// Resolve warning and critical temperature thresholds (°C).
///
/// A SMART snapshot's `temp_warn_c`/`temp_crit_c` pair is used only when both values are
/// finite, within `20..=120`, and `warn < crit`. Otherwise the drive type selects the
/// fallback: rotational HDDs use `(45.0, 55.0)`, everything else uses `(65.0, 75.0)`.
pub fn resolve_temp_thresholds<'d, 's>(
    drive: impl Into<Option<&'d PhysicalDrive>>,
    smart: impl Into<Option<&'s SmartSnapshot>>,
) -> (f32, f32) {
    if let Some(snapshot) = smart.into()
        && let (Some(warn), Some(crit)) = (snapshot.temp_warn_c, snapshot.temp_crit_c)
        && valid_threshold(warn)
        && valid_threshold(crit)
        && warn < crit
    {
        return (warn, crit);
    }

    let is_hdd = drive.into().and_then(|d| d.is_rotational).unwrap_or(false);
    if is_hdd {
        HDD_TEMP_THRESHOLDS
    } else {
        SSD_TEMP_THRESHOLDS
    }
}

fn valid_threshold(value: f32) -> bool {
    value.is_finite() && (20.0..=120.0).contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BusType, HealthStatus, SmartSnapshot, TelemetrySource};

    fn drive(is_rotational: Option<bool>) -> PhysicalDrive {
        PhysicalDrive {
            id: "test".to_string(),
            model: "Test".to_string(),
            serial: None,
            firmware: None,
            capacity_bytes: 1_000_000_000,
            bus: BusType::Sata,
            interface_desc: "SATA".to_string(),
            is_rotational,
            is_removable: false,
            logical_block_size: 512,
            physical_block_size: None,
            controller_path: None,
            mount_points: Vec::new(),
        }
    }

    fn snapshot() -> SmartSnapshot {
        SmartSnapshot {
            drive_id: "test".to_string(),
            sampled_at_epoch_ms: 0,
            source: TelemetrySource::UnprivilegedOs,
            degradation: None,
            health_status: HealthStatus::Good,
            wear_percent_used: None,
            available_spare: None,
            available_spare_threshold: None,
            critical_warning_bits: None,
            temp_celsius: None,
            temp_warn_c: None,
            temp_crit_c: None,
            extra_temps_celsius: Vec::new(),
            power_on_hours: None,
            power_cycles: None,
            total_bytes_written: None,
            total_bytes_read: None,
            unsafe_shutdowns: None,
            media_errors: None,
            throttle_transitions: None,
            throttle_time_secs: None,
            raw_attributes: Vec::new(),
        }
    }

    #[test]
    fn valid_snapshot_thresholds_take_precedence() {
        let hdd = drive(Some(true));
        let mut smart = snapshot();
        smart.temp_warn_c = Some(50.0);
        smart.temp_crit_c = Some(60.0);
        assert_eq!(resolve_temp_thresholds(&hdd, Some(&smart)), (50.0, 60.0));
        assert_eq!(resolve_temp_thresholds(&hdd, &smart), (50.0, 60.0));

        smart.temp_warn_c = Some(20.0);
        smart.temp_crit_c = Some(120.0);
        assert_eq!(resolve_temp_thresholds(&hdd, Some(&smart)), (20.0, 120.0));
    }

    #[test]
    fn invalid_snapshot_thresholds_fall_back_by_drive_type() {
        let hdd = drive(Some(true));
        let ssd = drive(Some(false));
        let unknown = drive(None);

        let fallback_hdd = (45.0, 55.0);
        let fallback_ssd = (65.0, 75.0);
        assert_eq!(resolve_temp_thresholds(&hdd, None), fallback_hdd);
        assert_eq!(resolve_temp_thresholds(&ssd, None), fallback_ssd);
        assert_eq!(resolve_temp_thresholds(&unknown, None), fallback_ssd);
        assert_eq!(
            resolve_temp_thresholds(None::<&PhysicalDrive>, None),
            fallback_ssd
        );

        let cases = [
            (None, None),
            (Some(50.0), None),
            (None, Some(60.0)),
            (Some(19.9), Some(60.0)),
            (Some(50.0), Some(120.1)),
            (Some(60.0), Some(60.0)),
            (Some(61.0), Some(60.0)),
            (Some(f32::NAN), Some(60.0)),
            (Some(50.0), Some(f32::INFINITY)),
        ];
        for (warn, crit) in cases {
            let mut smart = snapshot();
            smart.temp_warn_c = warn;
            smart.temp_crit_c = crit;
            assert_eq!(
                resolve_temp_thresholds(&hdd, Some(&smart)),
                fallback_hdd,
                "warn={warn:?} crit={crit:?}"
            );
            assert_eq!(
                resolve_temp_thresholds(&ssd, Some(&smart)),
                fallback_ssd,
                "warn={warn:?} crit={crit:?}"
            );
        }
    }
}
