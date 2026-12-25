//! macOS S.M.A.R.T. backend (Tier 2 compile-clean no-op stub).
//!
//! Native `F_NOCACHE` / IOKit telemetry is post-MVP; this stub keeps the
//! workspace buildable on macOS and reports the driver as unsupported.

use crate::backend::{BackendError, SmartBackend};
use ferrodisc_core::{PhysicalDrive, SmartReadOptions, SmartSnapshot};

/// macOS platform backend stub.
#[derive(Debug, Default)]
pub struct MacosBackend;

impl MacosBackend {
    /// Create a macOS backend instance.
    pub fn new() -> Self {
        Self
    }
}

impl SmartBackend for MacosBackend {
    /// macOS drive discovery is not implemented yet.
    fn discover_drives(&self) -> Vec<PhysicalDrive> {
        Vec::new()
    }

    /// macOS S.M.A.R.T. pass-through is not implemented yet.
    fn read_smart(
        &self,
        _drive: &PhysicalDrive,
        _opts: SmartReadOptions,
    ) -> Result<SmartSnapshot, BackendError> {
        Err(BackendError::DriverUnsupported(
            "macOS S.M.A.R.T. backend is not implemented yet".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrodisc_core::BusType;

    fn sample_drive() -> PhysicalDrive {
        PhysicalDrive {
            id: "macos:/dev/disk0".to_string(),
            model: "Stub Drive".to_string(),
            serial: None,
            firmware: None,
            capacity_bytes: 0,
            bus: BusType::Unknown,
            interface_desc: String::new(),
            is_rotational: None,
            is_removable: false,
            logical_block_size: 512,
            physical_block_size: None,
            controller_path: None,
            mount_points: Vec::new(),
        }
    }

    #[test]
    fn discover_drives_is_empty() {
        assert!(MacosBackend::new().discover_drives().is_empty());
    }

    #[test]
    fn read_smart_reports_driver_unsupported() {
        let backend = MacosBackend::new();
        let result = backend.read_smart(&sample_drive(), SmartReadOptions::default());
        match result {
            Err(BackendError::DriverUnsupported(message)) => {
                assert!(!message.is_empty());
            }
            other => panic!("expected DriverUnsupported, got {other:?}"),
        }
    }
}
