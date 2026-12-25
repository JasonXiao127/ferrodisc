//! Windows S.M.A.R.T. backend.
//!
//! Tier 1 uses rootless `IOCTL_STORAGE_QUERY_PROPERTY` temperature and NVMe log queries.
//! Tier 2 uses `IOCTL_ATA_PASS_THROUGH` for ATA SMART READ DATA / READ THRESHOLDS.

mod discovery;
mod ioctl;

use crate::backend::{BackendError, SmartBackend};
use ferrodisc_core::{PhysicalDrive, SmartReadOptions, SmartSnapshot};

/// Windows platform backend.
#[derive(Debug, Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    /// Create a Windows backend instance.
    pub fn new() -> Self {
        Self
    }
}

impl SmartBackend for WindowsBackend {
    fn discover_drives(&self) -> Vec<PhysicalDrive> {
        discovery::discover_drives()
    }

    fn read_smart(
        &self,
        drive: &PhysicalDrive,
        opts: SmartReadOptions,
    ) -> Result<SmartSnapshot, BackendError> {
        ioctl::read_smart(drive, opts)
    }
}
