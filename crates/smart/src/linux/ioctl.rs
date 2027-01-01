//! Tier 2 Linux direct S.M.A.R.T. pass-through: NVMe admin ioctl and SATA `SG_IO`.

use super::discovery;
use crate::ata_parse::{
    AtaPassThroughResult, AtaSmartData, apply_ata_thresholds, parse_ata_smart_0xd0,
    parse_sat16_ata_result, sat16_response_acceptable,
};
use crate::backend::BackendError;
use crate::health::evaluate_health;
use crate::nvme_parse::{parse_nvme_identify, parse_nvme_log};
use ferrodisc_core::{BusType, PhysicalDrive, SmartReadOptions, SmartSnapshot, TelemetrySource};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// `_IOWR('N', 0x41, struct nvme_admin_cmd)` with a 72-byte command payload.
pub(crate) const NVME_IOCTL_ADMIN_CMD: libc::c_ulong = 0xC048_4E41;

const NVME_CMD_GET_LOG_PAGE: u8 = 0x02;
const NVME_CMD_IDENTIFY: u8 = 0x06;
const NVME_NSID_ALL: u32 = 0xFFFF_FFFF;
const NVME_LOG_PAGE_LEN: usize = 512;
const NVME_IDENTIFY_LEN: usize = 4096;
const NVME_ADMIN_TIMEOUT_MS: u32 = 2000;
const NVME_LOG_NUMD_SMART: u32 = 0x7F;
const NVME_LOG_LID_SMART: u32 = 0x02;
const NVME_LOG_RAE_BIT: u32 = 0x0000_8000;

const SG_IO: libc::c_ulong = 0x2285;
const SG_DXFER_FROM_DEV: libc::c_int = -3;
const SG_DXFER_NONE: libc::c_int = -1;
const SG_IO_TIMEOUT_MS: u32 = 3000;
const SG_SENSE_LEN: usize = 32;

const SAT_ATA_PASSTHROUGH_16: u8 = 0x85;
const ATA_SMART_CMD: u8 = 0xB0;
const ATA_SMART_READ_DATA: u8 = 0xD0;
const ATA_SMART_READ_THRESHOLDS: u8 = 0xD1;
const ATA_SMART_RETURN_STATUS: u8 = 0xDA;
const ATA_SMART_LBA_MID: u8 = 0x4F;
const ATA_SMART_LBA_HIGH: u8 = 0xC2;

/// Linux `struct nvme_admin_cmd` / `struct nvme_passthru_cmd` ABI (72 bytes).
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct NvmeAdminCmd {
    pub opcode: u8,
    pub flags: u8,
    pub rsvd1: u16,
    pub nsid: u32,
    pub cdw2: u32,
    pub cdw3: u32,
    pub metadata: u64,
    pub addr: u64,
    pub metadata_len: u32,
    pub data_len: u32,
    pub cdw10: u32,
    pub cdw11: u32,
    pub cdw12: u32,
    pub cdw13: u32,
    pub cdw14: u32,
    pub cdw15: u32,
    pub timeout_ms: u32,
    pub result: u32,
}

const _: () = assert!(std::mem::size_of::<NvmeAdminCmd>() == 72);

#[repr(C, align(4096))]
#[derive(Debug)]
struct AlignedPage {
    bytes: [u8; NVME_IDENTIFY_LEN],
}

impl AlignedPage {
    fn zeroed() -> Self {
        Self {
            bytes: [0; NVME_IDENTIFY_LEN],
        }
    }
}

/// Linux `sg_io_hdr_t` ABI used by the block-device `SG_IO` ioctl.
#[repr(C)]
#[derive(Debug)]
struct SgIoHdr {
    interface_id: libc::c_int,
    dxfer_direction: libc::c_int,
    cmd_len: u8,
    mx_sb_len: u8,
    iovec_count: u16,
    dxfer_len: u32,
    dxferp: *mut libc::c_void,
    cmdp: *mut u8,
    sbp: *mut u8,
    timeout: u32,
    flags: u32,
    pack_id: libc::c_int,
    usr_ptr: *mut libc::c_void,
    status: u8,
    masked_status: u8,
    msg_status: u8,
    sb_len_wr: u8,
    host_status: u16,
    driver_status: u16,
    resid: libc::c_int,
    duration: u32,
    info: u32,
}

#[derive(Debug)]
enum SataFailure {
    Os(io::Error),
    Scsi {
        status: u8,
        host_status: u16,
        driver_status: u16,
    },
    ShortTransfer {
        residual: i32,
        expected: usize,
    },
}

/// Read NVMe SMART log page `0x02` and, when not in fast-temp mode, controller Identify.
pub(crate) fn read_nvme_smart(
    drive: &PhysicalDrive,
    opts: SmartReadOptions,
) -> Result<SmartSnapshot, BackendError> {
    let Some(controller_path) = nvme_controller_path(drive) else {
        return Err(BackendError::DriverUnsupported(format!(
            "cannot resolve NVMe controller device for {}",
            drive.id
        )));
    };
    let file = open_device(&controller_path, false)
        .map_err(|error| map_open_error(&controller_path, &error, drive.bus))?;
    let fd = file.as_raw_fd();

    let mut page = AlignedPage::zeroed();
    let first_cdw10 = nvme_log_cdw10(true);
    if let Err(error) = issue_get_log_page(fd, &mut page, first_cdw10) {
        if error.raw_os_error() != Some(libc::EINVAL) {
            return Err(map_ioctl_error(&controller_path, &error, drive.bus));
        }
        // Controllers that reject RAE=1 with Invalid Field get one retry with RAE=0.
        page = AlignedPage::zeroed();
        let retry_cdw10 = clear_rae(first_cdw10);
        issue_get_log_page(fd, &mut page, retry_cdw10)
            .map_err(|error| map_ioctl_error(&controller_path, &error, drive.bus))?;
    }
    let Some(nvme_log) = parse_nvme_log(&page.bytes[..NVME_LOG_PAGE_LEN]) else {
        return Err(BackendError::Io {
            os_code: None,
            message: format!("NVMe SMART log page from {controller_path} was too short"),
        });
    };
    let mut snapshot = nvme_log.to_snapshot(&drive.id, TelemetrySource::DirectIoctl);

    if !opts.fast_temp_only {
        let mut identify_page = AlignedPage::zeroed();
        if issue_identify_controller(fd, &mut identify_page).is_ok()
            && let Some(identify) = parse_nvme_identify(&identify_page.bytes)
        {
            identify.apply_to_snapshot(&mut snapshot);
        }
    }
    snapshot.health_status = evaluate_health(&snapshot, None);
    Ok(snapshot)
}

fn nvme_controller_path(drive: &PhysicalDrive) -> Option<String> {
    if let Some(controller_path) = drive.controller_path.as_deref() {
        if controller_path.chars().any(char::is_control) {
            return None;
        }
        let path = Path::new(controller_path);
        if let Some(name) = path.file_name().and_then(|name| name.to_str())
            && discovery::is_nvme_controller_name(name)
            && (path.is_relative() || path.parent() == Some(Path::new("/dev")))
        {
            return Some(format!("/dev/{name}"));
        }
    }
    let dev_name = discovery::drive_device_name(&drive.id)?;
    if drive.bus == BusType::Nvme || dev_name.starts_with("nvme") {
        let block_path = Path::new("/sys/block").join(dev_name);
        let controller = discovery::resolve_nvme_controller_name(dev_name, &block_path)
            .or_else(|| discovery::nvme_controller_from_name(dev_name))?;
        return Some(format!("/dev/{controller}"));
    }
    None
}

fn nvme_log_cdw10(rae: bool) -> u32 {
    let rae_bits = if rae { NVME_LOG_RAE_BIT } else { 0 };
    (NVME_LOG_NUMD_SMART << 16) | rae_bits | NVME_LOG_LID_SMART
}

fn clear_rae(cdw10: u32) -> u32 {
    cdw10 & !NVME_LOG_RAE_BIT
}

fn issue_get_log_page(fd: RawFd, page: &mut AlignedPage, cdw10: u32) -> io::Result<()> {
    let mut command = NvmeAdminCmd {
        opcode: NVME_CMD_GET_LOG_PAGE,
        nsid: NVME_NSID_ALL,
        addr: page.bytes.as_mut_ptr() as u64,
        data_len: NVME_LOG_PAGE_LEN as u32,
        cdw10,
        timeout_ms: NVME_ADMIN_TIMEOUT_MS,
        ..NvmeAdminCmd::default()
    };
    nvme_submit(fd, &mut command)
}

fn issue_identify_controller(fd: RawFd, page: &mut AlignedPage) -> io::Result<()> {
    let mut command = NvmeAdminCmd {
        opcode: NVME_CMD_IDENTIFY,
        nsid: 0,
        addr: page.bytes.as_mut_ptr() as u64,
        data_len: NVME_IDENTIFY_LEN as u32,
        cdw10: 1,
        timeout_ms: NVME_ADMIN_TIMEOUT_MS,
        ..NvmeAdminCmd::default()
    };
    nvme_submit(fd, &mut command)
}

fn nvme_submit(fd: RawFd, command: &mut NvmeAdminCmd) -> io::Result<()> {
    // SAFETY: `fd` is a valid open descriptor and `command` is a live, properly aligned
    // 72-byte `nvme_admin_cmd` matching the kernel ABI.
    let result = unsafe { libc::ioctl(fd, NVME_IOCTL_ADMIN_CMD, std::ptr::from_mut(command)) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Read ATA SMART data and thresholds through SAT-16 `SG_IO` commands.
pub(crate) fn read_sata_smart(
    drive: &PhysicalDrive,
    opts: SmartReadOptions,
) -> Result<SmartSnapshot, BackendError> {
    if opts.avoid_waking_standby && drive.is_rotational == Some(true) {
        return Err(BackendError::NoSensorExposed(
            "skipping SATA pass-through on rotational drive to avoid waking standby".to_string(),
        ));
    }
    if opts.fast_temp_only {
        return Err(BackendError::NoSensorExposed(
            "fast temperature poll does not issue SATA pass-through".to_string(),
        ));
    }
    let Some(dev_name) = discovery::drive_device_name(&drive.id) else {
        return Err(BackendError::DriverUnsupported(format!(
            "cannot resolve block device from drive id {}",
            drive.id
        )));
    };
    let path = format!("/dev/{dev_name}");
    let file =
        open_device(&path, true).map_err(|error| map_open_error(&path, &error, drive.bus))?;
    let fd = file.as_raw_fd();

    let mut smart_data = [0u8; NVME_LOG_PAGE_LEN];
    if let Err(failure) = sg_io_data_in(fd, ATA_SMART_READ_DATA, &mut smart_data) {
        return Err(map_sata_failure(drive, &path, failure));
    }
    let Some(mut ata) = parse_ata_smart_0xd0(&smart_data) else {
        return Err(BackendError::Io {
            os_code: None,
            message: format!("ATA SMART READ DATA from {path} was malformed"),
        });
    };
    if !ata_smart_response_has_data(&ata) {
        return Err(BackendError::Io {
            os_code: None,
            message: format!("ATA SMART READ DATA from {path} was empty"),
        });
    }

    let mut threshold_data = [0u8; NVME_LOG_PAGE_LEN];
    if sg_io_data_in(fd, ATA_SMART_READ_THRESHOLDS, &mut threshold_data).is_ok() {
        let _ = apply_ata_thresholds(&mut ata, &threshold_data);
    }

    let passed = match sg_io_smart_return_status(fd).ok() {
        Some(AtaPassThroughResult::Passed) => Some(true),
        Some(AtaPassThroughResult::Failed) => Some(false),
        Some(AtaPassThroughResult::Unknown) | None => None,
    };

    let mut snapshot = ata.to_snapshot(&drive.id, TelemetrySource::DirectIoctl);
    snapshot.health_status = evaluate_health(&snapshot, passed);
    Ok(snapshot)
}

fn sg_io_data_in(fd: RawFd, feature: u8, data: &mut [u8]) -> Result<(), SataFailure> {
    let mut cdb = build_sat16_smart_cdb(feature, true, false);
    let mut sense = [0u8; SG_SENSE_LEN];
    let header =
        sg_io(fd, &mut cdb, SG_DXFER_FROM_DEV, data, &mut sense).map_err(SataFailure::Os)?;
    if header.status != 0 || header.host_status != 0 || header.driver_status != 0 {
        return Err(SataFailure::Scsi {
            status: header.status,
            host_status: header.host_status,
            driver_status: header.driver_status,
        });
    }
    if !sg_io_data_transfer_complete(header.resid) {
        return Err(SataFailure::ShortTransfer {
            residual: header.resid,
            expected: data.len(),
        });
    }
    Ok(())
}

fn sg_io_data_transfer_complete(residual: i32) -> bool {
    residual == 0
}

fn ata_smart_response_has_data(data: &AtaSmartData) -> bool {
    !data.attributes.is_empty() || data.temp_celsius.is_some()
}

fn sg_io_smart_return_status(fd: RawFd) -> Result<AtaPassThroughResult, SataFailure> {
    let mut cdb = build_sat16_smart_cdb(ATA_SMART_RETURN_STATUS, false, true);
    let mut sense = [0u8; SG_SENSE_LEN];
    let header =
        sg_io(fd, &mut cdb, SG_DXFER_NONE, &mut [], &mut sense).map_err(SataFailure::Os)?;
    let sense_length = u32::from(header.sb_len_wr);
    if !sat16_response_acceptable(
        u32::from(header.host_status),
        u32::from(header.driver_status),
        header.status,
        sense_length,
    ) {
        return Err(SataFailure::Scsi {
            status: header.status,
            host_status: header.host_status,
            driver_status: header.driver_status,
        });
    }
    Ok(
        parse_sat16_ata_result(&sense, usize::from(header.sb_len_wr))
            .unwrap_or(AtaPassThroughResult::Unknown),
    )
}

fn build_sat16_smart_cdb(feature: u8, data_in: bool, ck_cond: bool) -> [u8; 16] {
    let mut cdb = [0u8; 16];
    cdb[0] = SAT_ATA_PASSTHROUGH_16;
    if data_in {
        cdb[1] = 4 << 1; // PIO Data-In protocol
        cdb[2] = 0x0E; // T_DIR=1, BYT_BLOK=1, T_LENGTH=2 (sector count field)
        cdb[6] = 1; // one 512-byte sector
    } else {
        cdb[1] = 3 << 1; // Non-data protocol
        if ck_cond {
            cdb[2] = 0x20; // CK_COND
        }
    }
    cdb[4] = feature;
    cdb[10] = ATA_SMART_LBA_MID;
    cdb[12] = ATA_SMART_LBA_HIGH;
    cdb[14] = ATA_SMART_CMD;
    cdb
}

fn sg_io(
    fd: RawFd,
    cdb: &mut [u8; 16],
    direction: libc::c_int,
    data: &mut [u8],
    sense: &mut [u8; SG_SENSE_LEN],
) -> io::Result<SgIoHdr> {
    let dxfer_ptr = if data.is_empty() {
        std::ptr::null_mut()
    } else {
        data.as_mut_ptr().cast::<libc::c_void>()
    };
    let dxfer_len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let mut header = SgIoHdr {
        interface_id: 0x53, // 'S'
        dxfer_direction: direction,
        cmd_len: 16,
        mx_sb_len: SG_SENSE_LEN as u8,
        iovec_count: 0,
        dxfer_len,
        dxferp: dxfer_ptr,
        cmdp: cdb.as_mut_ptr(),
        sbp: sense.as_mut_ptr(),
        timeout: SG_IO_TIMEOUT_MS,
        flags: 0,
        pack_id: 0,
        usr_ptr: std::ptr::null_mut(),
        status: 0,
        masked_status: 0,
        msg_status: 0,
        sb_len_wr: 0,
        host_status: 0,
        driver_status: 0,
        resid: 0,
        duration: 0,
        info: 0,
    };
    // SAFETY: `fd` is an open device descriptor; the header references live `cdb`, `data`
    // and `sense` buffers that stay valid for the duration of the SG_IO ioctl call.
    let result = unsafe { libc::ioctl(fd, SG_IO, std::ptr::from_mut(&mut header)) };
    if result == 0 {
        Ok(header)
    } else {
        Err(io::Error::last_os_error())
    }
}

fn open_device(path: &str, nonblock: bool) -> io::Result<File> {
    let mut flags = libc::O_CLOEXEC;
    if nonblock {
        flags |= libc::O_NONBLOCK;
    }
    OpenOptions::new().read(true).custom_flags(flags).open(path)
}

fn map_open_error(path: &str, error: &io::Error, bus: BusType) -> BackendError {
    map_os_error(&format!("open {path}"), error, bus)
}

fn map_ioctl_error(path: &str, error: &io::Error, bus: BusType) -> BackendError {
    map_os_error(&format!("ioctl {path}"), error, bus)
}

fn map_sata_failure(drive: &PhysicalDrive, path: &str, failure: SataFailure) -> BackendError {
    match failure {
        SataFailure::Os(error) => map_ioctl_error(path, &error, drive.bus),
        SataFailure::Scsi {
            status,
            host_status,
            driver_status,
        } => {
            let detail = format!(
                "SAT pass-through on {path} failed (status=0x{status:02x}, host_status=0x{host_status:04x}, driver_status=0x{driver_status:04x})"
            );
            if drive.bus == BusType::UsbBridge {
                BackendError::UsbBridgeUnsupported(detail)
            } else {
                BackendError::DriverUnsupported(detail)
            }
        }
        SataFailure::ShortTransfer { residual, expected } => BackendError::Io {
            os_code: None,
            message: format!(
                "SAT pass-through on {path} returned a short response (residual={residual}, expected={expected})"
            ),
        },
    }
}

fn map_os_error(operation: &str, error: &io::Error, bus: BusType) -> BackendError {
    let os_code = error.raw_os_error();
    match os_code {
        Some(libc::EACCES) | Some(libc::EPERM) => {
            BackendError::PermissionDenied(format!("{operation}: {error}"))
        }
        Some(libc::ENODEV) => BackendError::Disconnected {
            os_code,
            message: format!("{operation}: {error}"),
        },
        Some(libc::ENOTTY) | Some(libc::EOPNOTSUPP) | Some(libc::EINVAL)
            if bus == BusType::UsbBridge =>
        {
            BackendError::UsbBridgeUnsupported(format!("{operation}: {error}"))
        }
        Some(libc::ENOTTY) | Some(libc::EOPNOTSUPP) | Some(libc::EINVAL) => {
            BackendError::DriverUnsupported(format!("{operation}: {error}"))
        }
        _ => BackendError::Io {
            os_code,
            message: format!("{operation}: {error}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvme_admin_cmd_matches_kernel_abi() {
        assert_eq!(std::mem::size_of::<NvmeAdminCmd>(), 72);
        assert_eq!(std::mem::offset_of!(NvmeAdminCmd, opcode), 0);
        assert_eq!(std::mem::offset_of!(NvmeAdminCmd, nsid), 4);
        assert_eq!(std::mem::offset_of!(NvmeAdminCmd, metadata), 16);
        assert_eq!(std::mem::offset_of!(NvmeAdminCmd, addr), 24);
        assert_eq!(std::mem::offset_of!(NvmeAdminCmd, data_len), 36);
        assert_eq!(std::mem::offset_of!(NvmeAdminCmd, cdw10), 40);
        assert_eq!(std::mem::offset_of!(NvmeAdminCmd, timeout_ms), 64);
        assert_eq!(std::mem::offset_of!(NvmeAdminCmd, result), 68);
        assert_eq!(NVME_IOCTL_ADMIN_CMD, 0xC048_4E41);
    }

    #[test]
    fn nvme_log_cdw10_rae_fallback_clears_rae_bit() {
        let with_rae = nvme_log_cdw10(true);
        let without_rae = nvme_log_cdw10(false);
        assert_eq!(with_rae, 0x007F_8002);
        assert_eq!(without_rae, 0x007F_0002);
        assert_eq!(clear_rae(with_rae), without_rae);
        assert_eq!(clear_rae(with_rae) & NVME_LOG_RAE_BIT, 0);
        assert_eq!(with_rae & 0xFF, NVME_LOG_LID_SMART);
    }

    #[test]
    fn sat16_smart_cdb_bits_match_kernel_abi() {
        let data_in = build_sat16_smart_cdb(ATA_SMART_READ_DATA, true, false);
        assert_eq!(data_in[0], 0x85);
        assert_eq!(data_in[1], 0x08);
        assert_eq!(data_in[2], 0x0E);
        assert_eq!(data_in[4], 0xD0);
        assert_eq!(data_in[6], 1);
        assert_eq!(data_in[10], 0x4F);
        assert_eq!(data_in[12], 0xC2);
        assert_eq!(data_in[14], 0xB0);

        let no_data = build_sat16_smart_cdb(ATA_SMART_RETURN_STATUS, false, true);
        assert_eq!(no_data[0], 0x85);
        assert_eq!(no_data[1], 0x06);
        assert_eq!(no_data[2], 0x20);
        assert_eq!(no_data[4], 0xDA);
        assert_eq!(no_data[10], 0x4F);
        assert_eq!(no_data[12], 0xC2);
        assert_eq!(no_data[14], 0xB0);
    }

    #[test]
    fn rejects_short_sg_io_and_empty_ata_payloads() {
        assert!(sg_io_data_transfer_complete(0));
        assert!(!sg_io_data_transfer_complete(512));
        assert!(!sg_io_data_transfer_complete(-1));

        let zero = [0u8; NVME_LOG_PAGE_LEN];
        let Some(empty) = parse_ata_smart_0xd0(&zero) else {
            panic!("expected zero ATA response to parse");
        };
        assert!(!ata_smart_response_has_data(&empty));

        let mut populated = [0u8; NVME_LOG_PAGE_LEN];
        populated[2] = 5;
        populated[3..5].copy_from_slice(&0x0001u16.to_le_bytes());
        populated[5] = 100;
        populated[6] = 100;
        let Some(data) = parse_ata_smart_0xd0(&populated) else {
            panic!("expected populated ATA response to parse");
        };
        assert!(ata_smart_response_has_data(&data));
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn sg_io_header_matches_linux_layout() {
        assert_eq!(std::mem::size_of::<SgIoHdr>(), 88);
        assert_eq!(std::mem::offset_of!(SgIoHdr, dxferp), 16);
        assert_eq!(std::mem::offset_of!(SgIoHdr, cmdp), 24);
        assert_eq!(std::mem::offset_of!(SgIoHdr, sbp), 32);
        assert_eq!(std::mem::offset_of!(SgIoHdr, status), 64);
        assert_eq!(std::mem::offset_of!(SgIoHdr, host_status), 68);
        assert_eq!(std::mem::offset_of!(SgIoHdr, driver_status), 70);
        assert_eq!(std::mem::offset_of!(SgIoHdr, info), 80);
        assert_eq!(SG_IO, 0x2285);
    }
}
