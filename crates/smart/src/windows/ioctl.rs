//! Windows Tier 1 `IOCTL_STORAGE_QUERY_PROPERTY` and Tier 2 ATA pass-through readers.

use crate::ata_parse::{apply_ata_thresholds, parse_ata_smart_0xd0};
use crate::backend::BackendError;
use crate::health::{
    evaluate_health, merge_temperature_fallback, sanitize_snapshot_thresholds, sanitized_thresholds,
};
use crate::nvme_parse::{NvmeLog, parse_nvme_log};
use ferrodisc_core::{BusType, PhysicalDrive, SmartReadOptions, SmartSnapshot, TelemetrySource};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_BAD_COMMAND, ERROR_DEVICE_NOT_CONNECTED,
    ERROR_FILE_NOT_FOUND, ERROR_GEN_FAILURE, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
    ERROR_MEDIA_CHANGED, ERROR_NO_SUCH_DEVICE, ERROR_NOT_READY, ERROR_NOT_SUPPORTED,
    ERROR_PATH_NOT_FOUND, ERROR_SEM_TIMEOUT, ERROR_TIMEOUT, ERROR_UNRECOGNIZED_VOLUME,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::Storage::IscsiDisc::{
    ATA_FLAGS_DATA_IN, ATA_PASS_THROUGH_EX, IOCTL_ATA_PASS_THROUGH,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    IOCTL_STORAGE_QUERY_PROPERTY, NVMeDataTypeLogPage, PropertyStandardQuery, ProtocolTypeNvme,
    STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY, STORAGE_PROTOCOL_SPECIFIC_DATA,
    STORAGE_TEMPERATURE_DATA_DESCRIPTOR, STORAGE_TEMPERATURE_INFO,
    STORAGE_TEMPERATURE_VALUE_NOT_REPORTED, StorageAdapterProtocolSpecificProperty,
    StorageDeviceProtocolSpecificProperty, StorageDeviceTemperatureProperty,
};
use windows::core::{Error as WinError, PCWSTR};

const NVME_LOG_ID_SMART: u32 = 0x02;
const NVME_LOG_DATA_LEN: usize = 512;
const NVME_LOG_DATA_LEN_U32: u32 = NVME_LOG_DATA_LEN as u32;
const NVME_PROTOCOL_DATA_OFFSET: u32 =
    core::mem::size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() as u32;

const MAX_TEMPERATURE_SENSORS: usize = 8;

const ATA_SMART_READ_DATA: u8 = 0xD0;
const ATA_SMART_READ_THRESHOLDS: u8 = 0xD1;
const ATA_SMART_COMMAND: u8 = 0xB0;
const ATA_CHECK_POWER_MODE: u8 = 0xE5;
const ATA_SMART_TIMEOUT_SECS: u32 = 2;

/// Convert a UTF-8 string to a NUL-terminated UTF-16 buffer for Win32 W APIs.
pub(super) fn to_wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(core::iter::once(0)).collect()
}

/// RAII wrapper around a Win32 device or volume handle.
#[derive(Debug)]
pub(super) struct DeviceHandle {
    handle: HANDLE,
    read_write: bool,
}

impl DeviceHandle {
    /// Open with `dwDesiredAccess = 0`, falling back to `GENERIC_READ | GENERIC_WRITE`.
    pub(super) fn open(path: &str) -> Result<Self, u32> {
        match Self::open_with_access(path, 0) {
            Ok(handle) => Ok(Self {
                handle,
                read_write: false,
            }),
            Err(_) => match Self::open_with_access(path, GENERIC_READ.0 | GENERIC_WRITE.0) {
                Ok(handle) => Ok(Self {
                    handle,
                    read_write: true,
                }),
                Err(code) => Err(code),
            },
        }
    }

    /// Open with `GENERIC_READ | GENERIC_WRITE` access.
    pub(super) fn open_read_write(path: &str) -> Result<Self, u32> {
        Self::open_with_access(path, GENERIC_READ.0 | GENERIC_WRITE.0).map(|handle| Self {
            handle,
            read_write: true,
        })
    }

    fn open_with_access(path: &str, desired_access: u32) -> Result<HANDLE, u32> {
        let wide = to_wide_null(path);
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; the optional
        // security-attributes and template-handle arguments are null; the wrapper validates the
        // returned handle and captures GetLastError on failure.
        unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                desired_access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|error| win32_error_code(&error))
    }

    pub(super) fn is_read_write(&self) -> bool {
        self.read_write
    }

    fn ioctl_raw(
        &self,
        code: u32,
        in_buffer: *const core::ffi::c_void,
        in_len: usize,
        out_buffer: *mut core::ffi::c_void,
        out_len: usize,
    ) -> Result<u32, u32> {
        let Ok(in_len) = u32::try_from(in_len) else {
            return Err(ERROR_INVALID_PARAMETER.0);
        };
        let Ok(out_len) = u32::try_from(out_len) else {
            return Err(ERROR_INVALID_PARAMETER.0);
        };
        let mut returned = 0u32;
        // SAFETY: `self.handle` is a valid open device handle; the caller-provided buffers are
        // valid for the supplied lengths for the duration of this synchronous call, and the
        // overlapped pointer is null. The wrapper validates the BOOL result and captures
        // GetLastError on failure.
        let result = unsafe {
            DeviceIoControl(
                self.handle,
                code,
                (!in_buffer.is_null()).then_some(in_buffer),
                in_len,
                (!out_buffer.is_null()).then_some(out_buffer),
                out_len,
                Some(core::ptr::from_mut(&mut returned)),
                None,
            )
        };
        match result {
            Ok(()) => Ok(returned),
            Err(error) => Err(win32_error_code(&error)),
        }
    }

    pub(super) fn ioctl_no_input(&self, code: u32, output: &mut [u8]) -> Result<u32, u32> {
        self.ioctl_raw(
            code,
            core::ptr::null(),
            0,
            output.as_mut_ptr().cast::<core::ffi::c_void>(),
            output.len(),
        )
    }

    pub(super) fn ioctl_fixed_output<O>(&self, code: u32, output: &mut O) -> Result<u32, u32> {
        let out_ptr = core::ptr::from_mut(output).cast::<core::ffi::c_void>();
        self.ioctl_raw(
            code,
            core::ptr::null(),
            0,
            out_ptr,
            core::mem::size_of::<O>(),
        )
    }

    pub(super) fn ioctl_input_output<I>(
        &self,
        code: u32,
        input: &I,
        output: &mut [u8],
    ) -> Result<u32, u32> {
        let in_ptr = core::ptr::from_ref(input).cast::<core::ffi::c_void>();
        let out_ptr = output.as_mut_ptr().cast::<core::ffi::c_void>();
        self.ioctl_raw(
            code,
            in_ptr,
            core::mem::size_of::<I>(),
            out_ptr,
            output.len(),
        )
    }

    pub(super) fn ioctl_in_out_fixed<I, O>(
        &self,
        code: u32,
        input: &I,
        output: &mut O,
    ) -> Result<u32, u32> {
        let in_ptr = core::ptr::from_ref(input).cast::<core::ffi::c_void>();
        let out_ptr = core::ptr::from_mut(output).cast::<core::ffi::c_void>();
        self.ioctl_raw(
            code,
            in_ptr,
            core::mem::size_of::<I>(),
            out_ptr,
            core::mem::size_of::<O>(),
        )
    }

    fn ioctl_same_buffer<T>(&self, code: u32, buffer: &mut T) -> Result<u32, u32> {
        let size = core::mem::size_of::<T>();
        let ptr = core::ptr::from_mut(buffer).cast::<core::ffi::c_void>();
        self.ioctl_raw(code, ptr, size, ptr, size)
    }
}

impl Drop for DeviceHandle {
    fn drop(&mut self) {
        if self.handle != INVALID_HANDLE_VALUE && !self.handle.0.is_null() {
            // SAFETY: `self.handle` is an owned open handle and is closed exactly once here.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }
}

fn win32_error_code(error: &WinError) -> u32 {
    if let Some(code) = WIN32_ERROR::from_error(error) {
        code.0
    } else {
        u32::try_from(error.code().0).unwrap_or(0)
    }
}

fn device_path_from_id(drive_id: &str) -> Option<String> {
    let path = drive_id.strip_prefix("win:").unwrap_or(drive_id);
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    if path.starts_with("\\\\.\\") || path.starts_with("\\\\?\\") {
        Some(path.to_string())
    } else {
        Some(format!("\\\\.\\{path}"))
    }
}

/// Tier 1 or Tier 2 failure kept as objective OS information until final mapping.
#[derive(Debug, Clone, Copy)]
enum TierFailure {
    Os { code: u32, context: &'static str },
    SkippedStandby,
    InvalidData { context: &'static str },
}

impl TierFailure {
    fn os_code(self) -> Option<u32> {
        match self {
            Self::Os { code, .. } => Some(code),
            Self::SkippedStandby | Self::InvalidData { .. } => None,
        }
    }
}

fn is_disconnect_code(code: u32) -> bool {
    code == ERROR_DEVICE_NOT_CONNECTED.0 || code == ERROR_NO_SUCH_DEVICE.0
}

fn is_unsupported_code(code: u32) -> bool {
    code == ERROR_NOT_SUPPORTED.0
        || code == ERROR_INVALID_FUNCTION.0
        || code == ERROR_INVALID_PARAMETER.0
}

fn os_error_name(code: u32) -> &'static str {
    if code == ERROR_ACCESS_DENIED.0 {
        "ERROR_ACCESS_DENIED"
    } else if code == ERROR_DEVICE_NOT_CONNECTED.0 {
        "ERROR_DEVICE_NOT_CONNECTED"
    } else if code == ERROR_FILE_NOT_FOUND.0 {
        "ERROR_FILE_NOT_FOUND"
    } else if code == ERROR_PATH_NOT_FOUND.0 {
        "ERROR_PATH_NOT_FOUND"
    } else if code == ERROR_GEN_FAILURE.0 {
        "ERROR_GEN_FAILURE"
    } else if code == ERROR_NOT_READY.0 {
        "ERROR_NOT_READY"
    } else if code == ERROR_NO_SUCH_DEVICE.0 {
        "ERROR_NO_SUCH_DEVICE"
    } else if code == ERROR_BAD_COMMAND.0 {
        "ERROR_BAD_COMMAND"
    } else if code == ERROR_MEDIA_CHANGED.0 {
        "ERROR_MEDIA_CHANGED"
    } else if code == ERROR_UNRECOGNIZED_VOLUME.0 {
        "ERROR_UNRECOGNIZED_VOLUME"
    } else if code == ERROR_NOT_SUPPORTED.0 {
        "ERROR_NOT_SUPPORTED"
    } else if code == ERROR_INVALID_FUNCTION.0 {
        "ERROR_INVALID_FUNCTION"
    } else if code == ERROR_INVALID_PARAMETER.0 {
        "ERROR_INVALID_PARAMETER"
    } else if code == ERROR_TIMEOUT.0 {
        "ERROR_TIMEOUT"
    } else if code == ERROR_SEM_TIMEOUT.0 {
        "ERROR_SEM_TIMEOUT"
    } else {
        "Win32 error"
    }
}

fn map_os_error(code: u32, drive: &PhysicalDrive, context: &str) -> BackendError {
    let os_code = i32::try_from(code).unwrap_or(i32::MAX);
    let message = format!("{context}: {} (Win32 error {code})", os_error_name(code));
    if code == ERROR_ACCESS_DENIED.0 {
        return BackendError::PermissionDenied(message);
    }
    if is_disconnect_code(code) {
        return BackendError::Disconnected {
            os_code: Some(os_code),
            message,
        };
    }
    if is_unsupported_code(code) {
        return if drive.bus == BusType::UsbBridge {
            BackendError::UsbBridgeUnsupported(message)
        } else {
            BackendError::DriverUnsupported(message)
        };
    }
    if code == ERROR_TIMEOUT.0 || code == ERROR_SEM_TIMEOUT.0 {
        return BackendError::Timeout(message);
    }
    BackendError::Io {
        os_code: Some(os_code),
        message,
    }
}

fn map_failure(failure: TierFailure, drive: &PhysicalDrive) -> BackendError {
    match failure {
        TierFailure::Os { code, context } => map_os_error(code, drive, context),
        TierFailure::SkippedStandby => BackendError::NoSensorExposed(
            "skipped ATA pass-through while rotational drive is in standby to avoid waking it"
                .to_string(),
        ),
        TierFailure::InvalidData { context } => BackendError::Io {
            os_code: None,
            message: format!("{context}: malformed or empty SMART response"),
        },
    }
}

fn choose_failure(tier1: Option<TierFailure>, tier2: TierFailure) -> TierFailure {
    if let Some(failure) = tier1
        && (failure.os_code().is_some_and(is_disconnect_code)
            || failure.os_code() == Some(ERROR_ACCESS_DENIED.0))
    {
        return failure;
    }
    if let Some(code) = tier2.os_code()
        && (is_disconnect_code(code) || code == ERROR_ACCESS_DENIED.0)
    {
        return tier2;
    }
    match (tier1, tier2) {
        (Some(failure @ TierFailure::Os { .. }), TierFailure::InvalidData { .. }) => failure,
        _ => tier2,
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct TemperatureDescriptor {
    version: u32,
    size: u32,
    critical_temperature: i16,
    warning_temperature: i16,
    info_count: u16,
    reserved0: [u8; 2],
    reserved1: [u32; 2],
    temperature_info: [STORAGE_TEMPERATURE_INFO; MAX_TEMPERATURE_SENSORS],
}

const _: () = assert!(
    core::mem::offset_of!(TemperatureDescriptor, temperature_info)
        == core::mem::offset_of!(STORAGE_TEMPERATURE_DATA_DESCRIPTOR, TemperatureInfo)
);

#[derive(Debug, Clone)]
struct TemperatureTelemetry {
    temp_celsius: f32,
    warn_c: Option<f32>,
    crit_c: Option<f32>,
    extra_temps_celsius: Vec<(String, f32)>,
}

fn property_query(property_id: STORAGE_PROPERTY_ID) -> STORAGE_PROPERTY_QUERY {
    STORAGE_PROPERTY_QUERY {
        PropertyId: property_id,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    }
}

fn temperature_celsius(raw: i16) -> Option<f32> {
    if u32::from(raw.unsigned_abs()) == STORAGE_TEMPERATURE_VALUE_NOT_REPORTED {
        return None;
    }
    if !(-100..=200).contains(&raw) {
        return None;
    }
    Some(f32::from(raw))
}

fn threshold_celsius(raw: i16) -> Option<f32> {
    if !(20..=120).contains(&raw) {
        return None;
    }
    Some(f32::from(raw))
}

fn read_temperature_property(handle: &DeviceHandle) -> Result<TemperatureTelemetry, u32> {
    let query = property_query(StorageDeviceTemperatureProperty);
    let mut descriptor = TemperatureDescriptor::default();
    let returned =
        handle.ioctl_in_out_fixed(IOCTL_STORAGE_QUERY_PROPERTY, &query, &mut descriptor)?;
    if returned == 0 {
        return Err(ERROR_INVALID_PARAMETER.0);
    }
    let returned_len = usize::try_from(returned).unwrap_or(0);
    let header_len = core::mem::offset_of!(TemperatureDescriptor, temperature_info);
    if returned_len < header_len {
        return Err(ERROR_INVALID_PARAMETER.0);
    }
    let sensor_size = core::mem::size_of::<STORAGE_TEMPERATURE_INFO>();
    let max_by_len = (returned_len - header_len)
        .checked_div(sensor_size)
        .unwrap_or(0);
    let reported = usize::from(descriptor.info_count);
    let count = if reported == 0 {
        usize::from(max_by_len > 0)
    } else {
        reported.min(MAX_TEMPERATURE_SENSORS)
    }
    .min(max_by_len);

    let mut sensors = Vec::new();
    for (index, info) in descriptor.temperature_info.iter().take(count).enumerate() {
        if let Some(temp) = temperature_celsius(info.Temperature) {
            sensors.push((index, temp));
        }
    }
    let Some((_, primary_temp)) = sensors.first().copied() else {
        return Err(ERROR_NOT_SUPPORTED.0);
    };
    let extra_temps_celsius = sensors
        .iter()
        .skip(1)
        .map(|(index, temp)| (format!("Sensor {}", index + 1), *temp))
        .collect();
    let (warn_c, crit_c) = sanitized_thresholds(
        threshold_celsius(descriptor.warning_temperature),
        threshold_celsius(descriptor.critical_temperature),
    );
    Ok(TemperatureTelemetry {
        temp_celsius: primary_temp,
        warn_c,
        crit_c,
        extra_temps_celsius,
    })
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct NvmeLogQuery {
    property_id: u32,
    query_type: u32,
    proto: STORAGE_PROTOCOL_SPECIFIC_DATA,
    data: [u8; NVME_LOG_DATA_LEN],
}

const _: () = assert!(core::mem::offset_of!(NvmeLogQuery, proto) == 8);
const _: () = assert!(
    core::mem::offset_of!(NvmeLogQuery, data)
        == core::mem::offset_of!(NvmeLogQuery, proto)
            + core::mem::size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>()
);

impl NvmeLogQuery {
    fn new_request(property: STORAGE_PROPERTY_ID, sub_value: u32) -> Self {
        let proto = STORAGE_PROTOCOL_SPECIFIC_DATA {
            ProtocolType: ProtocolTypeNvme,
            DataType: u32::try_from(NVMeDataTypeLogPage.0).unwrap_or(0),
            ProtocolDataRequestValue: NVME_LOG_ID_SMART,
            ProtocolDataRequestSubValue: sub_value,
            ProtocolDataOffset: NVME_PROTOCOL_DATA_OFFSET,
            ProtocolDataLength: NVME_LOG_DATA_LEN_U32,
            FixedProtocolReturnData: 0,
            ProtocolDataRequestSubValue2: 0,
            ProtocolDataRequestSubValue3: 0,
            ProtocolDataRequestSubValue4: 0,
        };
        Self {
            property_id: u32::try_from(property.0).unwrap_or(0),
            query_type: u32::try_from(PropertyStandardQuery.0).unwrap_or(0),
            proto,
            data: [0u8; NVME_LOG_DATA_LEN],
        }
    }

    fn empty_response() -> Self {
        Self {
            property_id: 0,
            query_type: 0,
            proto: STORAGE_PROTOCOL_SPECIFIC_DATA::default(),
            data: [0u8; NVME_LOG_DATA_LEN],
        }
    }
}

fn nvme_log_response_valid(returned: u32, proto: &STORAGE_PROTOCOL_SPECIFIC_DATA) -> bool {
    let Ok(returned_len) = usize::try_from(returned) else {
        return false;
    };
    if returned_len == 0
        || proto.ProtocolDataOffset != NVME_PROTOCOL_DATA_OFFSET
        || proto.ProtocolDataLength < NVME_LOG_DATA_LEN_U32
    {
        return false;
    }
    let Ok(data_offset) = usize::try_from(proto.ProtocolDataOffset) else {
        return false;
    };
    let Some(required) = 8usize
        .checked_add(data_offset)
        .and_then(|value| value.checked_add(NVME_LOG_DATA_LEN))
    else {
        return false;
    };
    returned_len >= required
}

fn read_nvme_log(handle: &DeviceHandle) -> Result<NvmeLog, TierFailure> {
    const CONTEXT: &str = "NVMe SMART log query";
    let attempts = [
        (StorageAdapterProtocolSpecificProperty, 0u32),
        (StorageDeviceProtocolSpecificProperty, 0u32),
        // Legacy adapter sub-value retained as a last-resort fallback for old drivers.
        (StorageAdapterProtocolSpecificProperty, 0xFFFF_FFFFu32),
    ];
    let mut last_code = ERROR_NOT_SUPPORTED.0;
    let mut saw_access_denied = false;
    for (property, sub_value) in attempts {
        let input = NvmeLogQuery::new_request(property, sub_value);
        let mut output = NvmeLogQuery::empty_response();
        match handle.ioctl_in_out_fixed(IOCTL_STORAGE_QUERY_PROPERTY, &input, &mut output) {
            Ok(returned) => {
                if !nvme_log_response_valid(returned, &output.proto) {
                    last_code = ERROR_INVALID_PARAMETER.0;
                    continue;
                }
                if let Some(log) = parse_nvme_log(&output.data) {
                    return Ok(log);
                }
                last_code = ERROR_INVALID_PARAMETER.0;
            }
            Err(code) => {
                if code == ERROR_ACCESS_DENIED.0 {
                    saw_access_denied = true;
                }
                last_code = code;
            }
        }
    }
    let code = if saw_access_denied {
        ERROR_ACCESS_DENIED.0
    } else {
        last_code
    };
    Err(TierFailure::Os {
        code,
        context: CONTEXT,
    })
}

fn nvme_failure_for_temperature_only(
    nvme_failure: Option<TierFailure>,
    opts: SmartReadOptions,
) -> Result<(), TierFailure> {
    if opts.fast_temp_only {
        return Ok(());
    }
    match nvme_failure {
        Some(failure) if failure.os_code() == Some(ERROR_ACCESS_DENIED.0) => Err(failure),
        _ => Ok(()),
    }
}

fn read_tier1(
    handle: &DeviceHandle,
    drive: &PhysicalDrive,
    opts: SmartReadOptions,
) -> Result<SmartSnapshot, TierFailure> {
    let temperature_result = read_temperature_property(handle);
    let nvme_result = if drive.bus == BusType::Nvme {
        Some(read_nvme_log(handle))
    } else {
        None
    };
    let nvme_failure = match nvme_result {
        Some(Ok(log)) => {
            let mut snapshot = log.to_snapshot(&drive.id, TelemetrySource::UnprivilegedOs);
            if let Ok(temp) = &temperature_result {
                snapshot.temp_warn_c = temp.warn_c;
                snapshot.temp_crit_c = temp.crit_c;
                if snapshot.temp_celsius.is_none() {
                    snapshot.temp_celsius = Some(temp.temp_celsius);
                }
                if snapshot.extra_temps_celsius.is_empty() && !temp.extra_temps_celsius.is_empty() {
                    snapshot.extra_temps_celsius = temp.extra_temps_celsius.clone();
                }
            }
            sanitize_snapshot_thresholds(&mut snapshot);
            snapshot.health_status = evaluate_health(&snapshot, None);
            return Ok(snapshot);
        }
        Some(Err(failure)) => Some(failure),
        None => None,
    };
    match temperature_result {
        Ok(temp) => {
            nvme_failure_for_temperature_only(nvme_failure, opts)?;
            let mut snapshot = crate::blank_snapshot(&drive.id, TelemetrySource::UnprivilegedOs);
            snapshot.temp_celsius = Some(temp.temp_celsius);
            snapshot.temp_warn_c = temp.warn_c;
            snapshot.temp_crit_c = temp.crit_c;
            snapshot.extra_temps_celsius = temp.extra_temps_celsius;
            sanitize_snapshot_thresholds(&mut snapshot);
            snapshot.health_status = evaluate_health(&snapshot, None);
            Ok(snapshot)
        }
        Err(code) => {
            let temperature_failure = TierFailure::Os {
                code,
                context: "storage temperature query",
            };
            let failure = match nvme_failure {
                Some(failure)
                    if failure.os_code() == Some(ERROR_ACCESS_DENIED.0)
                        && code != ERROR_ACCESS_DENIED.0 =>
                {
                    failure
                }
                _ => temperature_failure,
            };
            Err(failure)
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct AtaSmartBuf {
    header: ATA_PASS_THROUGH_EX,
    data: [u8; 512],
}

const _: () = assert!(
    core::mem::offset_of!(AtaSmartBuf, data) == core::mem::size_of::<ATA_PASS_THROUGH_EX>()
);

fn ata_smart_task_file(smart_feature: u8) -> [u8; 8] {
    [
        smart_feature,
        0x01,
        0x00,
        0x4F,
        0xC2,
        0x00,
        ATA_SMART_COMMAND,
        0x00,
    ]
}

impl AtaSmartBuf {
    fn new(smart_feature: u8) -> Self {
        let length = u16::try_from(core::mem::size_of::<ATA_PASS_THROUGH_EX>()).unwrap_or(0);
        let flags = u16::try_from(ATA_FLAGS_DATA_IN).unwrap_or(0);
        Self {
            header: ATA_PASS_THROUGH_EX {
                Length: length,
                AtaFlags: flags,
                PathId: 0,
                TargetId: 0,
                Lun: 0,
                ReservedAsUchar: 0,
                DataTransferLength: 512,
                TimeOutValue: ATA_SMART_TIMEOUT_SECS,
                ReservedAsUlong: 0,
                DataBufferOffset: core::mem::offset_of!(AtaSmartBuf, data),
                PreviousTaskFile: [0; 8],
                CurrentTaskFile: ata_smart_task_file(smart_feature),
            },
            data: [0u8; 512],
        }
    }
}

fn check_ata_power_mode(handle: &DeviceHandle) -> Result<bool, TierFailure> {
    let length = u16::try_from(core::mem::size_of::<ATA_PASS_THROUGH_EX>()).unwrap_or(0);
    let mut header = ATA_PASS_THROUGH_EX {
        Length: length,
        AtaFlags: 0,
        PathId: 0,
        TargetId: 0,
        Lun: 0,
        ReservedAsUchar: 0,
        DataTransferLength: 0,
        TimeOutValue: ATA_SMART_TIMEOUT_SECS,
        ReservedAsUlong: 0,
        DataBufferOffset: 0,
        PreviousTaskFile: [0; 8],
        CurrentTaskFile: [
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
            ATA_CHECK_POWER_MODE,
            0x00,
        ],
    };
    handle
        .ioctl_same_buffer(IOCTL_ATA_PASS_THROUGH, &mut header)
        .map_err(|code| TierFailure::Os {
            code,
            context: "ATA CHECK POWER MODE",
        })?;
    // CHECK POWER MODE reports 0x00 for standby, 0x80 for idle, and 0xFF for active.
    Ok(header.CurrentTaskFile[1] == 0x00)
}

fn read_ata_smart(
    handle: &DeviceHandle,
    drive: &PhysicalDrive,
    opts: SmartReadOptions,
) -> Result<SmartSnapshot, TierFailure> {
    if opts.avoid_waking_standby && drive.is_rotational == Some(true) {
        match check_ata_power_mode(handle) {
            Ok(false) => {}
            Ok(true) => return Err(TierFailure::SkippedStandby),
            // Propagate OS errors (notably ERROR_ACCESS_DENIED) so the read/write retry can run.
            Err(failure) => return Err(failure),
        }
    }

    let mut smart_buf = AtaSmartBuf::new(ATA_SMART_READ_DATA);
    let returned = handle
        .ioctl_same_buffer(IOCTL_ATA_PASS_THROUGH, &mut smart_buf)
        .map_err(|code| TierFailure::Os {
            code,
            context: "ATA SMART READ DATA",
        })?;
    if usize::try_from(returned).unwrap_or(0) < core::mem::size_of::<AtaSmartBuf>() {
        return Err(TierFailure::InvalidData {
            context: "ATA SMART READ DATA",
        });
    }
    let Some(mut smart) = parse_ata_smart_0xd0(&smart_buf.data) else {
        return Err(TierFailure::InvalidData {
            context: "ATA SMART READ DATA",
        });
    };
    if smart.attributes.is_empty() && smart.temp_celsius.is_none() {
        return Err(TierFailure::InvalidData {
            context: "ATA SMART READ DATA",
        });
    }

    let mut thresholds_buf = AtaSmartBuf::new(ATA_SMART_READ_THRESHOLDS);
    if let Ok(returned) = handle.ioctl_same_buffer(IOCTL_ATA_PASS_THROUGH, &mut thresholds_buf)
        && usize::try_from(returned).unwrap_or(0) >= core::mem::size_of::<AtaSmartBuf>()
    {
        let _ = apply_ata_thresholds(&mut smart, &thresholds_buf.data);
    }

    let mut snapshot = smart.to_snapshot(&drive.id, TelemetrySource::DirectIoctl);
    snapshot.health_status = evaluate_health(&snapshot, None);
    Ok(snapshot)
}

fn read_ata_smart_with_retry(
    handle: &mut DeviceHandle,
    path: &str,
    drive: &PhysicalDrive,
    opts: SmartReadOptions,
) -> Result<SmartSnapshot, TierFailure> {
    match read_ata_smart(handle, drive, opts) {
        Err(failure)
            if failure.os_code() == Some(ERROR_ACCESS_DENIED.0) && !handle.is_read_write() =>
        {
            match DeviceHandle::open_read_write(path) {
                Ok(elevated) => {
                    *handle = elevated;
                    read_ata_smart(handle, drive, opts)
                }
                Err(code) => Err(TierFailure::Os {
                    code,
                    context: "open device with read/write access",
                }),
            }
        }
        result => result,
    }
}

/// Read S.M.A.R.T. telemetry for a physical drive using Tier 1 or Tier 2.
pub(super) fn read_smart(
    drive: &PhysicalDrive,
    opts: SmartReadOptions,
) -> Result<SmartSnapshot, BackendError> {
    let path = device_path_from_id(&drive.id).ok_or_else(|| {
        BackendError::DriverUnsupported(format!("unsupported Windows drive id: {}", drive.id))
    })?;
    let mut handle =
        DeviceHandle::open(&path).map_err(|code| map_os_error(code, drive, "open device"))?;

    let tier1_result = match read_tier1(&handle, drive, opts) {
        Ok(snapshot) => Ok(snapshot),
        Err(failure)
            if failure.os_code() == Some(ERROR_ACCESS_DENIED.0) && !handle.is_read_write() =>
        {
            match DeviceHandle::open_read_write(&path) {
                Ok(elevated) => {
                    handle = elevated;
                    read_tier1(&handle, drive, opts)
                }
                Err(code) => Err(TierFailure::Os {
                    code,
                    context: "open device with read/write access",
                }),
            }
        }
        Err(failure) => Err(failure),
    };

    let tier1_snapshot = match tier1_result {
        Ok(snapshot) => snapshot,
        Err(tier1_failure) => {
            if opts.fast_temp_only || drive.bus == BusType::Nvme {
                return Err(map_failure(tier1_failure, drive));
            }
            return match read_ata_smart_with_retry(&mut handle, &path, drive, opts) {
                Ok(snapshot) => Ok(snapshot),
                Err(tier2_failure) => Err(map_failure(
                    choose_failure(Some(tier1_failure), tier2_failure),
                    drive,
                )),
            };
        }
    };

    if opts.fast_temp_only || drive.bus == BusType::Nvme {
        return Ok(tier1_snapshot);
    }

    match read_ata_smart_with_retry(&mut handle, &path, drive, opts) {
        Ok(mut snapshot) => {
            merge_temperature_fallback(&mut snapshot, &tier1_snapshot);
            Ok(snapshot)
        }
        Err(tier2_failure) => {
            let mapped = map_failure(tier2_failure, drive);
            if mapped.is_disconnect() {
                return Err(mapped);
            }
            let mut snapshot = tier1_snapshot;
            if snapshot.degradation.is_none() {
                snapshot.degradation = mapped.degradation_reason();
            }
            Ok(snapshot)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvme_log_query_proto_offset_is_eight() {
        assert_eq!(core::mem::offset_of!(NvmeLogQuery, proto), 8);
        assert_eq!(
            core::mem::offset_of!(NvmeLogQuery, data),
            8 + core::mem::size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>()
        );
    }

    #[test]
    fn ata_smart_task_files_match_spec() {
        assert_eq!(
            ata_smart_task_file(ATA_SMART_READ_DATA),
            [0xD0, 0x01, 0x00, 0x4F, 0xC2, 0x00, 0xB0, 0x00]
        );
        assert_eq!(
            ata_smart_task_file(ATA_SMART_READ_THRESHOLDS),
            [0xD1, 0x01, 0x00, 0x4F, 0xC2, 0x00, 0xB0, 0x00]
        );
    }

    #[test]
    fn validates_nvme_log_response_length_and_descriptor() {
        let mut proto = NvmeLogQuery::empty_response().proto;
        proto.ProtocolDataOffset = NVME_PROTOCOL_DATA_OFFSET;
        proto.ProtocolDataLength = NVME_LOG_DATA_LEN_U32;
        let complete = u32::try_from(
            8 + core::mem::size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>() + NVME_LOG_DATA_LEN,
        )
        .unwrap_or(0);
        assert!(nvme_log_response_valid(complete, &proto));
        assert!(!nvme_log_response_valid(complete.saturating_sub(1), &proto));
        assert!(!nvme_log_response_valid(0, &proto));

        let mut short_length = proto;
        short_length.ProtocolDataLength = NVME_LOG_DATA_LEN_U32 - 1;
        assert!(!nvme_log_response_valid(complete, &short_length));

        let mut wrong_offset = proto;
        wrong_offset.ProtocolDataOffset = 0;
        assert!(!nvme_log_response_valid(complete, &wrong_offset));
    }

    #[test]
    fn tier2_ata_merge_preserves_tier1_thresholds_and_sensors() {
        let mut tier2 = crate::blank_snapshot("win:test", TelemetrySource::DirectIoctl);
        tier2.temp_celsius = Some(65.0);
        let mut tier1 = crate::blank_snapshot("win:test", TelemetrySource::UnprivilegedOs);
        tier1.temp_celsius = Some(35.0);
        tier1.temp_warn_c = Some(60.0);
        tier1.temp_crit_c = Some(70.0);
        tier1.extra_temps_celsius = vec![
            ("Sensor 2".to_string(), 38.0),
            ("Sensor 3".to_string(), 39.0),
        ];
        merge_temperature_fallback(&mut tier2, &tier1);
        assert_eq!(tier2.temp_celsius, Some(65.0));
        assert_eq!(tier2.temp_warn_c, Some(60.0));
        assert_eq!(tier2.temp_crit_c, Some(70.0));
        assert_eq!(tier2.extra_temps_celsius.len(), 2);
        assert_eq!(tier2.health_status, ferrodisc_core::HealthStatus::Caution);

        let mut missing_temp = crate::blank_snapshot("win:test", TelemetrySource::DirectIoctl);
        merge_temperature_fallback(&mut missing_temp, &tier1);
        assert_eq!(missing_temp.temp_celsius, Some(35.0));
    }

    #[test]
    fn nvme_access_denied_is_preserved_when_not_fast_temp_only() {
        let failure = TierFailure::Os {
            code: ERROR_ACCESS_DENIED.0,
            context: "NVMe SMART log query",
        };
        assert!(
            nvme_failure_for_temperature_only(Some(failure), SmartReadOptions::default()).is_err()
        );
        let fast = SmartReadOptions {
            fast_temp_only: true,
            ..SmartReadOptions::default()
        };
        assert!(nvme_failure_for_temperature_only(Some(failure), fast).is_ok());

        let unsupported = TierFailure::Os {
            code: ERROR_NOT_SUPPORTED.0,
            context: "NVMe SMART log query",
        };
        assert!(
            nvme_failure_for_temperature_only(Some(unsupported), SmartReadOptions::default())
                .is_ok()
        );
    }

    #[test]
    fn ata_smart_buf_layout_matches_passthrough() {
        let buffer = AtaSmartBuf::new(ATA_SMART_READ_DATA);
        assert_eq!(
            buffer.header.Length,
            core::mem::size_of::<ATA_PASS_THROUGH_EX>() as u16
        );
        assert_eq!(buffer.header.AtaFlags, ATA_FLAGS_DATA_IN as u16);
        assert_eq!(buffer.header.DataTransferLength, 512);
        assert_eq!(buffer.header.TimeOutValue, 2);
        assert_eq!(
            buffer.header.DataBufferOffset,
            core::mem::offset_of!(AtaSmartBuf, data)
        );
    }
}
