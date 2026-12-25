//! Linux S.M.A.R.T. backend (Tier 1 hwmon/UDisks2, Tier 2 NVMe/SATA ioctl).

mod discovery;
mod hwmon;
mod ioctl;
#[cfg(feature = "udisks2")]
mod udisks2;

use crate::backend::{BackendError, SmartBackend};
use crate::health::merge_temperature_fallback;
use ferrodisc_core::{BusType, PhysicalDrive, SmartReadOptions, SmartSnapshot};

/// Linux platform backend.
#[derive(Debug, Default)]
pub struct LinuxBackend {
    #[cfg(feature = "udisks2")]
    udisks2: udisks2::Udisks2Cache,
    #[cfg(not(feature = "udisks2"))]
    _private: (),
}

impl LinuxBackend {
    /// Create a Linux backend instance.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SmartBackend for LinuxBackend {
    fn discover_drives(&self) -> Vec<PhysicalDrive> {
        #[cfg(feature = "udisks2")]
        self.udisks2.reset();
        discovery::discover_drives()
    }

    fn read_smart(
        &self,
        drive: &PhysicalDrive,
        opts: SmartReadOptions,
    ) -> Result<SmartSnapshot, BackendError> {
        if drive.bus == BusType::Virtual {
            return Err(BackendError::DriverUnsupported(
                "virtual block device does not expose SMART data".to_string(),
            ));
        }

        let hwmon_result = hwmon::read_hwmon(drive, opts);
        if opts.fast_temp_only {
            return match hwmon_result {
                Ok(snapshot) => Ok(snapshot),
                Err(hwmon_error) => {
                    #[cfg(feature = "udisks2")]
                    if let Some(snapshot) = self.udisks2.read_snapshot(drive) {
                        return Ok(snapshot);
                    }
                    if drive.bus == BusType::Nvme {
                        return ioctl::read_nvme_smart(drive, opts);
                    }
                    Err(hwmon_error)
                }
            };
        }

        #[cfg(feature = "udisks2")]
        let udisks_snapshot = self.udisks2.read_snapshot(drive);

        let tier2_result = match drive.bus {
            BusType::Nvme => ioctl::read_nvme_smart(drive, opts),
            BusType::Sata | BusType::Scsi | BusType::Unknown | BusType::UsbBridge => {
                ioctl::read_sata_smart(drive, opts)
            }
            BusType::Virtual => Err(BackendError::DriverUnsupported(
                "virtual block device does not expose SMART data".to_string(),
            )),
        };

        match tier2_result {
            Ok(mut snapshot) => {
                if let Ok(hwmon_snapshot) = &hwmon_result {
                    merge_temperature_fallback(&mut snapshot, hwmon_snapshot);
                }
                #[cfg(feature = "udisks2")]
                if let Some(udisks_snapshot) = &udisks_snapshot {
                    merge_temperature_fallback(&mut snapshot, udisks_snapshot);
                }
                Ok(snapshot)
            }
            Err(tier2_error) => {
                #[cfg(feature = "udisks2")]
                if let Some(mut snapshot) = udisks_snapshot {
                    if let Ok(hwmon_snapshot) = &hwmon_result {
                        merge_temperature_fallback(&mut snapshot, hwmon_snapshot);
                    }
                    return Ok(snapshot);
                }
                match hwmon_result {
                    Ok(snapshot) => Ok(snapshot),
                    Err(_) => Err(tier2_error),
                }
            }
        }
    }
}
