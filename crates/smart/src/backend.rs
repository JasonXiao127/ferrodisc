//! Backend trait and error contract for T2.2 platform implementations.

use ferrodisc_core::{DegradationReason, PhysicalDrive, SmartReadOptions, SmartSnapshot};

/// Linux `ENODEV`.
#[cfg(target_os = "linux")]
const ENODEV: i32 = 19;
/// Windows `ERROR_DEVICE_NOT_CONNECTED`.
#[cfg(windows)]
const ERROR_DEVICE_NOT_CONNECTED: i32 = 1167;

/// Failure reported by a platform S.M.A.R.T. backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    PermissionDenied(String),
    UsbBridgeUnsupported(String),
    DriverUnsupported(String),
    NoSensorExposed(String),
    Disconnected {
        os_code: Option<i32>,
        message: String,
    },
    Timeout(String),
    Io {
        os_code: Option<i32>,
        message: String,
    },
}

impl BackendError {
    /// Human-readable message carried by this failure.
    pub fn message(&self) -> &str {
        match self {
            Self::PermissionDenied(message)
            | Self::UsbBridgeUnsupported(message)
            | Self::DriverUnsupported(message)
            | Self::NoSensorExposed(message)
            | Self::Timeout(message) => message,
            Self::Disconnected { message, .. } | Self::Io { message, .. } => message,
        }
    }

    /// OS error code when the backend captured one.
    pub fn os_code(&self) -> Option<i32> {
        match self {
            Self::Disconnected { os_code, .. } | Self::Io { os_code, .. } => *os_code,
            _ => None,
        }
    }

    /// Whether this failure means the device disappeared or the D-Bus object vanished.
    pub fn is_disconnect(&self) -> bool {
        if matches!(self, Self::Disconnected { .. }) {
            return true;
        }
        #[cfg(target_os = "linux")]
        if self.os_code() == Some(ENODEV) {
            return true;
        }
        #[cfg(windows)]
        if self.os_code() == Some(ERROR_DEVICE_NOT_CONNECTED) {
            return true;
        }
        let message = self.message().to_ascii_lowercase();
        message.contains("enodev")
            || message.contains("error_device_not_connected")
            || message.contains("unknownobject")
    }

    /// Map this failure to the snapshot degradation reason, when one applies.
    pub fn degradation_reason(&self) -> Option<DegradationReason> {
        match self {
            Self::PermissionDenied(_) => Some(DegradationReason::PermissionDenied),
            Self::UsbBridgeUnsupported(_) => Some(DegradationReason::UsbBridgeUnsupported),
            Self::DriverUnsupported(_) => Some(DegradationReason::DriverUnsupported),
            Self::NoSensorExposed(_) => Some(DegradationReason::NoSensorExposed),
            Self::Timeout(_) => Some(DegradationReason::TimedOut),
            Self::Disconnected { .. } | Self::Io { .. } => None,
        }
    }
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PermissionDenied(message) => write!(f, "permission denied: {message}"),
            Self::UsbBridgeUnsupported(message) => write!(f, "USB bridge unsupported: {message}"),
            Self::DriverUnsupported(message) => write!(f, "driver unsupported: {message}"),
            Self::NoSensorExposed(message) => write!(f, "no sensor exposed: {message}"),
            Self::Disconnected { message, .. } => write!(f, "device disconnected: {message}"),
            Self::Timeout(message) => write!(f, "timed out: {message}"),
            Self::Io { message, .. } => write!(f, "I/O error: {message}"),
        }
    }
}

impl std::error::Error for BackendError {}

/// Platform S.M.A.R.T. backend (Tier 1 unprivileged OS + Tier 2 direct pass-through).
///
/// Tier 3 (`smartctl`) fallback is orchestrated by [`crate::orchestrator::SmartOrchestrator`]
/// after this backend returns an error.
pub trait SmartBackend: Send + Sync {
    /// Discover physical drives for the host platform.
    fn discover_drives(&self) -> Vec<PhysicalDrive>;

    /// Read S.M.A.R.T. data using Tier 1 / Tier 2. Returning `Err` lets the orchestrator
    /// consider the gated Tier 3 fallback.
    fn read_smart(
        &self,
        drive: &PhysicalDrive,
        opts: SmartReadOptions,
    ) -> Result<SmartSnapshot, BackendError>;
}

/// Placeholder backend used until T2.2 installs the platform implementations.
#[derive(Debug, Clone, Copy, Default)]
pub struct StubBackend;

impl SmartBackend for StubBackend {
    fn discover_drives(&self) -> Vec<PhysicalDrive> {
        Vec::new()
    }

    fn read_smart(
        &self,
        _drive: &PhysicalDrive,
        _opts: SmartReadOptions,
    ) -> Result<SmartSnapshot, BackendError> {
        Err(BackendError::DriverUnsupported(
            "platform backend not installed yet".to_string(),
        ))
    }
}
