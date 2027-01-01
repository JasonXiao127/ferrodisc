//! Snapshot and attribute health classification.
//!
//! Precedence is fixed: `Unknown` -> `Critical` -> `Caution` -> `Good`.

use ferrodisc_core::{HealthStatus, RawSmartAttribute, SmartSnapshot, TelemetrySource};

/// Evaluate overall drive health from a snapshot and an optional smartctl `passed` flag.
pub fn evaluate_health(snapshot: &SmartSnapshot, smartctl_passed: Option<bool>) -> HealthStatus {
    if is_unknown(snapshot, smartctl_passed) {
        return HealthStatus::Unknown;
    }
    if is_critical(snapshot, smartctl_passed) {
        return HealthStatus::Critical;
    }
    if is_caution(snapshot) {
        return HealthStatus::Caution;
    }
    HealthStatus::Good
}

/// Sanitize a warning/critical threshold pair against the shared `20..=120 °C` bounds.
///
/// A single valid value is kept; when both are present they must satisfy `warn < crit`.
pub(crate) fn sanitized_thresholds(
    warn: Option<f32>,
    crit: Option<f32>,
) -> (Option<f32>, Option<f32>) {
    fn valid(value: f32) -> bool {
        value.is_finite() && (20.0..=120.0).contains(&value)
    }
    let warn = warn.filter(|value| valid(*value));
    let crit = crit.filter(|value| valid(*value));
    if let (Some(warn_value), Some(crit_value)) = (warn, crit)
        && warn_value >= crit_value
    {
        return (None, None);
    }
    (warn, crit)
}

/// Apply [`sanitized_thresholds`] in place on a snapshot.
pub(crate) fn sanitize_snapshot_thresholds(snapshot: &mut SmartSnapshot) {
    let (warn, crit) = sanitized_thresholds(snapshot.temp_warn_c, snapshot.temp_crit_c);
    snapshot.temp_warn_c = warn;
    snapshot.temp_crit_c = crit;
}

/// Whether a snapshot carries any full S.M.A.R.T. telemetry beyond temperature sensors.
pub(crate) fn has_full_smart_telemetry(snapshot: &SmartSnapshot) -> bool {
    snapshot.critical_warning_bits.is_some()
        || snapshot.wear_percent_used.is_some()
        || snapshot.available_spare.is_some()
        || snapshot.available_spare_threshold.is_some()
        || snapshot.power_on_hours.is_some()
        || snapshot.power_cycles.is_some()
        || snapshot.total_bytes_read.is_some()
        || snapshot.total_bytes_written.is_some()
        || snapshot.unsafe_shutdowns.is_some()
        || snapshot.media_errors.is_some()
        || snapshot.throttle_transitions.is_some()
        || snapshot.throttle_time_secs.is_some()
        || !snapshot.raw_attributes.is_empty()
}

/// Merge Tier 1 temperature thresholds and extra sensors into a richer snapshot.
///
/// Existing fields in `primary` win; missing temperature data is filled from `supplement`.
/// Health is re-evaluated afterward while preserving any more severe status already found
/// (for example a failing ATA pass-through status).
pub(crate) fn merge_temperature_fallback(primary: &mut SmartSnapshot, supplement: &SmartSnapshot) {
    if primary.temp_celsius.is_none() {
        primary.temp_celsius = supplement.temp_celsius;
    }
    if primary.temp_warn_c.is_none() {
        primary.temp_warn_c = supplement.temp_warn_c;
    }
    if primary.temp_crit_c.is_none() {
        primary.temp_crit_c = supplement.temp_crit_c;
    }
    for (name, temp) in &supplement.extra_temps_celsius {
        if !primary
            .extra_temps_celsius
            .iter()
            .any(|(existing, _)| existing == name)
        {
            primary.extra_temps_celsius.push((name.clone(), *temp));
        }
    }
    sanitize_snapshot_thresholds(primary);
    let previous = primary.health_status;
    let evaluated = evaluate_health(primary, None);
    primary.health_status = more_severe_health(previous, evaluated);
}

fn more_severe_health(current: HealthStatus, candidate: HealthStatus) -> HealthStatus {
    fn rank(status: HealthStatus) -> u8 {
        match status {
            HealthStatus::Unknown => 0,
            HealthStatus::Good => 1,
            HealthStatus::Caution => 2,
            HealthStatus::Critical => 3,
        }
    }
    if rank(candidate) > rank(current) {
        candidate
    } else {
        current
    }
}

/// Evaluate a single S.M.A.R.T. attribute against the shared rules.
pub fn evaluate_attribute_status(attribute: &RawSmartAttribute) -> HealthStatus {
    if attribute_prefail_failed(attribute) {
        HealthStatus::Critical
    } else if attribute.raw_value > 0 && is_caution_raw_attribute(attribute.id) {
        HealthStatus::Caution
    } else {
        HealthStatus::Good
    }
}

fn is_unknown(snapshot: &SmartSnapshot, smartctl_passed: Option<bool>) -> bool {
    if snapshot.source == TelemetrySource::Unavailable {
        return true;
    }
    let has_smart_fields = snapshot.critical_warning_bits.is_some()
        || snapshot.wear_percent_used.is_some()
        || snapshot.available_spare.is_some()
        || snapshot.available_spare_threshold.is_some()
        || snapshot.temp_celsius.is_some()
        || snapshot.media_errors.is_some()
        || snapshot.power_on_hours.is_some()
        || snapshot.power_cycles.is_some()
        || snapshot.total_bytes_read.is_some()
        || snapshot.total_bytes_written.is_some()
        || snapshot.unsafe_shutdowns.is_some()
        || snapshot.throttle_transitions.is_some()
        || snapshot.throttle_time_secs.is_some()
        || !snapshot.raw_attributes.is_empty();
    !has_smart_fields && smartctl_passed.is_none()
}

fn is_critical(snapshot: &SmartSnapshot, smartctl_passed: Option<bool>) -> bool {
    if snapshot.critical_warning_bits.is_some_and(|bits| bits != 0) {
        return true;
    }
    if let (Some(spare), Some(threshold)) =
        (snapshot.available_spare, snapshot.available_spare_threshold)
        && spare <= threshold
    {
        return true;
    }
    if snapshot.wear_percent_used.is_some_and(|wear| wear >= 100) {
        return true;
    }
    if snapshot.raw_attributes.iter().any(attribute_prefail_failed) {
        return true;
    }
    let (_, crit_c) = sanitized_thresholds(snapshot.temp_warn_c, snapshot.temp_crit_c);
    if let (Some(temp), Some(crit_c)) = (snapshot.temp_celsius, crit_c)
        && temp >= crit_c
    {
        return true;
    }
    smartctl_passed == Some(false)
}

fn is_caution(snapshot: &SmartSnapshot) -> bool {
    let wear_caution = snapshot.wear_percent_used.is_some_and(|wear| wear >= 90);
    let media_caution = snapshot.media_errors.is_some_and(|errors| errors > 0);
    let raw_caution = snapshot
        .raw_attributes
        .iter()
        .any(|attr| attr.raw_value > 0 && is_caution_raw_attribute(attr.id));
    let (warn_c, _) = sanitized_thresholds(snapshot.temp_warn_c, snapshot.temp_crit_c);
    let temp_caution = match (snapshot.temp_celsius, warn_c) {
        (Some(temp), Some(warn_c)) => temp >= warn_c,
        _ => false,
    };
    let spare_caution = match (snapshot.available_spare, snapshot.available_spare_threshold) {
        (Some(spare), Some(threshold)) => spare <= threshold.saturating_add(5),
        _ => false,
    };
    wear_caution || media_caution || raw_caution || temp_caution || spare_caution
}

fn attribute_prefail_failed(attribute: &RawSmartAttribute) -> bool {
    let (Some(threshold), Some(current)) = (attribute.threshold, attribute.current) else {
        return false;
    };
    attribute.is_prefail && threshold > 0 && current <= threshold
}

fn is_caution_raw_attribute(id: u16) -> bool {
    matches!(id, 5 | 187 | 197 | 198)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisc_core::TelemetrySource;

    fn base_snapshot() -> SmartSnapshot {
        crate::blank_snapshot("linux:/dev/test", TelemetrySource::DirectIoctl)
    }

    fn snapshot_with_temp(temp: f32) -> SmartSnapshot {
        let mut snapshot = base_snapshot();
        snapshot.temp_celsius = Some(temp);
        snapshot
    }

    fn attr(
        id: u16,
        current: Option<u8>,
        threshold: Option<u8>,
        is_prefail: bool,
        raw_value: u64,
    ) -> RawSmartAttribute {
        RawSmartAttribute {
            id,
            name: format!("Attr{id}"),
            current,
            worst: current,
            threshold,
            is_prefail,
            raw_value,
            raw_display: raw_value.to_string(),
            status: HealthStatus::Good,
        }
    }

    #[test]
    fn unknown_when_unavailable_or_no_data() {
        let snapshot = base_snapshot();
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Unknown);

        let unavailable = crate::blank_snapshot("linux:/dev/test", TelemetrySource::Unavailable);
        assert_eq!(
            evaluate_health(&unavailable, Some(true)),
            HealthStatus::Unknown
        );

        let mut unavailable_with_data = unavailable;
        unavailable_with_data.critical_warning_bits = Some(0xFF);
        assert_eq!(
            evaluate_health(&unavailable_with_data, Some(false)),
            HealthStatus::Unknown
        );

        assert_eq!(
            evaluate_health(&base_snapshot(), Some(true)),
            HealthStatus::Good
        );
    }

    #[test]
    fn critical_conditions_win_over_caution() {
        let mut snapshot = snapshot_with_temp(30.0);
        snapshot.critical_warning_bits = Some(0x04);
        snapshot.wear_percent_used = Some(95);
        assert_eq!(
            evaluate_health(&snapshot, Some(true)),
            HealthStatus::Critical
        );

        let mut snapshot = base_snapshot();
        snapshot.available_spare = Some(10);
        snapshot.available_spare_threshold = Some(10);
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Critical);

        let mut snapshot = base_snapshot();
        snapshot.wear_percent_used = Some(100);
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Critical);

        let mut snapshot = base_snapshot();
        snapshot
            .raw_attributes
            .push(attr(5, Some(5), Some(10), true, 0));
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Critical);

        // A prefail attribute with threshold 0 or not prefail is not critical.
        let mut not_critical = base_snapshot();
        not_critical
            .raw_attributes
            .push(attr(5, Some(5), Some(0), true, 0));
        not_critical
            .raw_attributes
            .push(attr(187, Some(5), Some(10), false, 0));
        assert_eq!(evaluate_health(&not_critical, None), HealthStatus::Good);

        let mut snapshot = base_snapshot();
        snapshot.temp_celsius = Some(75.0);
        snapshot.temp_crit_c = Some(70.0);
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Critical);

        let snapshot = base_snapshot();
        assert_eq!(
            evaluate_health(&snapshot, Some(false)),
            HealthStatus::Critical
        );
    }

    #[test]
    fn caution_conditions_and_good_fallback() {
        let mut snapshot = snapshot_with_temp(30.0);
        snapshot.wear_percent_used = Some(90);
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Caution);

        let mut snapshot = snapshot_with_temp(30.0);
        snapshot.media_errors = Some(1);
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Caution);

        for id in [5, 187, 197, 198] {
            let mut snapshot = snapshot_with_temp(30.0);
            snapshot
                .raw_attributes
                .push(attr(id, Some(100), Some(10), false, 1));
            assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Caution);
        }

        let mut snapshot = base_snapshot();
        snapshot.temp_celsius = Some(65.0);
        snapshot.temp_warn_c = Some(65.0);
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Caution);

        let mut snapshot = base_snapshot();
        snapshot.available_spare = Some(15);
        snapshot.available_spare_threshold = Some(10);
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Caution);

        let mut snapshot = base_snapshot();
        snapshot.available_spare = Some(16);
        snapshot.available_spare_threshold = Some(10);
        snapshot.temp_celsius = Some(40.0);
        assert_eq!(evaluate_health(&snapshot, None), HealthStatus::Good);

        let mut snapshot = snapshot_with_temp(64.0);
        snapshot.temp_warn_c = Some(65.0);
        snapshot.temp_crit_c = Some(75.0);
        snapshot.wear_percent_used = Some(89);
        snapshot.media_errors = Some(0);
        snapshot
            .raw_attributes
            .push(attr(5, Some(100), Some(10), true, 0));
        assert_eq!(evaluate_health(&snapshot, Some(true)), HealthStatus::Good);
    }

    #[test]
    fn out_of_range_thresholds_do_not_trigger_health_status() {
        let mut snapshot = base_snapshot();
        snapshot.temp_celsius = Some(40.0);
        snapshot.temp_warn_c = Some(0.0);
        snapshot.temp_crit_c = Some(0.0);
        assert_eq!(evaluate_health(&snapshot, Some(true)), HealthStatus::Good);

        let mut inverted = base_snapshot();
        inverted.temp_celsius = Some(70.0);
        inverted.temp_warn_c = Some(80.0);
        inverted.temp_crit_c = Some(60.0);
        assert_eq!(evaluate_health(&inverted, Some(true)), HealthStatus::Good);
    }

    #[test]
    fn temperature_fallback_merges_missing_fields_and_recomputes_health() {
        let mut primary = base_snapshot();
        primary.temp_celsius = Some(88.0);
        let mut supplement = base_snapshot();
        supplement.temp_celsius = Some(35.0);
        supplement.temp_warn_c = Some(60.0);
        supplement.temp_crit_c = Some(80.0);
        supplement.extra_temps_celsius = vec![
            ("Sensor 1".to_string(), 36.0),
            ("Sensor 2".to_string(), 37.0),
        ];
        merge_temperature_fallback(&mut primary, &supplement);
        assert_eq!(primary.temp_celsius, Some(88.0));
        assert_eq!(primary.temp_warn_c, Some(60.0));
        assert_eq!(primary.temp_crit_c, Some(80.0));
        assert_eq!(primary.extra_temps_celsius.len(), 2);
        assert_eq!(primary.health_status, HealthStatus::Critical);

        // A healthy Tier 2 snapshot gains the Tier 1 warning threshold and escalates to Caution.
        let mut warm = base_snapshot();
        warm.temp_celsius = Some(65.0);
        let mut tier1 = base_snapshot();
        tier1.temp_warn_c = Some(60.0);
        tier1.extra_temps_celsius = vec![("Sensor 2".to_string(), 41.0)];
        merge_temperature_fallback(&mut warm, &tier1);
        assert_eq!(warm.temp_warn_c, Some(60.0));
        assert_eq!(warm.health_status, HealthStatus::Caution);

        // Existing duplicate sensor names are preserved instead of appended twice.
        let mut duplicate = base_snapshot();
        duplicate
            .extra_temps_celsius
            .push(("Sensor 2".to_string(), 40.0));
        merge_temperature_fallback(&mut duplicate, &tier1);
        assert_eq!(duplicate.extra_temps_celsius.len(), 1);
        assert_eq!(duplicate.extra_temps_celsius[0].1, 40.0);

        // A previously discovered Critical status is not downgraded by re-evaluation.
        let mut critical = base_snapshot();
        critical.health_status = HealthStatus::Critical;
        let mut mild = base_snapshot();
        mild.temp_celsius = Some(30.0);
        merge_temperature_fallback(&mut critical, &mild);
        assert_eq!(critical.health_status, HealthStatus::Critical);
    }

    #[test]
    fn attribute_status_rules() {
        let failing_prefail = attr(5, Some(5), Some(10), true, 0);
        assert_eq!(
            evaluate_attribute_status(&failing_prefail),
            HealthStatus::Critical
        );
        let raw_caution = attr(197, Some(100), Some(10), false, 3);
        assert_eq!(
            evaluate_attribute_status(&raw_caution),
            HealthStatus::Caution
        );
        let healthy = attr(5, Some(100), Some(10), true, 0);
        assert_eq!(evaluate_attribute_status(&healthy), HealthStatus::Good);
    }
}
