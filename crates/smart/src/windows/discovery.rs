//! Windows physical disk and volume discovery (zero WMI).

use super::ioctl::{DeviceHandle, to_wide_null};
use crate::ata_parse::read_cstr_at;
use ferrodisc_core::{BusType, MountTarget, PhysicalDrive};
use std::collections::BTreeMap;
use std::mem::{offset_of, size_of};
use std::path::PathBuf;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BusTypeAta, BusTypeAtapi, BusTypeFibre, BusTypeFileBackedVirtual, BusTypeNvme, BusTypeRAID,
    BusTypeSas, BusTypeSata, BusTypeScsi, BusTypeSpaces, BusTypeUsb, BusTypeVirtual, BusTypeiScsi,
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW, GetVolumeInformationW,
    GetVolumePathNamesForVolumeNameW, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
};
use windows::Win32::System::Ioctl::{
    DEVICE_SEEK_PENALTY_DESCRIPTOR, DISK_EXTENT, DISK_GEOMETRY, GUID_DEVINTERFACE_DISK,
    IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_GET_DEVICE_NUMBER,
    IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR,
    STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY,
    StorageAccessAlignmentProperty, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
    VOLUME_DISK_EXTENTS,
};
use windows::core::PCWSTR;

const MAX_INTERFACE_LIST_CHARS: usize = 1 << 20;
const MAX_VOLUMES: usize = 512;
const MAX_MOUNT_PATH_CHARS: usize = 32_768;
const MAX_PROPERTY_BUFFER: usize = 65_536;
const MAX_VOLUME_EXTENTS: usize = 64;
const DISK_GEOMETRY_EXTRA_BYTES: usize = 216;
const VOLUME_EXTENTS_OFFSET: usize = offset_of!(VOLUME_DISK_EXTENTS, Extents);
const DISK_EXTENT_SIZE: usize = size_of::<DISK_EXTENT>();
const MAX_VOLUME_EXTENT_BUFFER: usize =
    VOLUME_EXTENTS_OFFSET + MAX_VOLUME_EXTENTS * DISK_EXTENT_SIZE;

/// Discover all Windows physical drives and attach their mounted volumes.
pub(super) fn discover_drives() -> Vec<PhysicalDrive> {
    let mut disks: BTreeMap<u32, PhysicalDrive> = BTreeMap::new();
    for interface in enumerate_disk_interfaces() {
        let Some(info) = query_disk(&interface) else {
            continue;
        };
        if disks.contains_key(&info.number) {
            continue;
        }
        let device_path = format!("\\\\.\\PhysicalDrive{}", info.number);
        let drive = PhysicalDrive {
            id: format!("win:{device_path}"),
            model: info.model,
            serial: info.serial,
            firmware: info.firmware,
            capacity_bytes: info.capacity_bytes,
            bus: info.bus,
            interface_desc: info.interface_desc,
            is_rotational: info.is_rotational,
            is_removable: info.is_removable,
            logical_block_size: info.logical_block_size,
            physical_block_size: info.physical_block_size,
            controller_path: Some(interface),
            mount_points: Vec::new(),
        };
        disks.insert(info.number, drive);
    }
    if !disks.is_empty() {
        attach_volume_mounts(&mut disks);
    }
    disks.into_values().collect()
}

#[derive(Debug)]
struct DiskInfo {
    number: u32,
    model: String,
    serial: Option<String>,
    firmware: Option<String>,
    capacity_bytes: u64,
    bus: BusType,
    interface_desc: String,
    is_rotational: Option<bool>,
    is_removable: bool,
    logical_block_size: u32,
    physical_block_size: Option<u32>,
}

fn enumerate_disk_interfaces() -> Vec<String> {
    for _ in 0..4 {
        let mut required: u32 = 0;
        // SAFETY: `required` is a valid local out pointer, the GUID is a static constant, and a
        // null device-instance ID asks for all interfaces in the class.
        let cr = unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut required,
                &GUID_DEVINTERFACE_DISK,
                PCWSTR::null(),
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if cr != CR_SUCCESS || required == 0 {
            return Vec::new();
        }
        let Ok(len) = usize::try_from(required) else {
            return Vec::new();
        };
        if len > MAX_INTERFACE_LIST_CHARS {
            return Vec::new();
        }
        let mut buffer = vec![0u16; len];
        // SAFETY: `buffer` is writable for `buffer.len()` UTF-16 code units, the GUID is static,
        // and the API writes at most the buffer length reported by the size query.
        let cr = unsafe {
            CM_Get_Device_Interface_ListW(
                &GUID_DEVINTERFACE_DISK,
                PCWSTR::null(),
                &mut buffer,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if cr == CR_SUCCESS {
            return parse_multi_sz_utf16(&buffer);
        }
        if cr != CR_BUFFER_SMALL {
            return Vec::new();
        }
    }
    Vec::new()
}

fn parse_multi_sz_utf16(buffer: &[u16]) -> Vec<String> {
    let mut items = Vec::new();
    let mut start = 0usize;
    while start < buffer.len() {
        let Some(relative_end) = buffer[start..].iter().position(|&unit| unit == 0) else {
            break;
        };
        if relative_end == 0 {
            break;
        }
        let end = start + relative_end;
        let text = String::from_utf16_lossy(&buffer[start..end]);
        if !text.is_empty() {
            items.push(text);
        }
        start = end + 1;
    }
    items
}

fn utf16_nul_to_string(buffer: &[u16]) -> Option<String> {
    let end = buffer.iter().position(|&unit| unit == 0)?;
    if end == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..end]))
}

fn query_disk(interface_path: &str) -> Option<DiskInfo> {
    let handle = DeviceHandle::open(interface_path).ok()?;
    let mut device_number = STORAGE_DEVICE_NUMBER::default();
    let returned = handle
        .ioctl_fixed_output(IOCTL_STORAGE_GET_DEVICE_NUMBER, &mut device_number)
        .ok()?;
    if usize::try_from(returned).ok()? < size_of::<STORAGE_DEVICE_NUMBER>() {
        return None;
    }

    let descriptor_bytes = query_property_bytes(&handle, StorageDeviceProperty, 1024)?;
    let descriptor = parse_device_descriptor(&descriptor_bytes)?;
    let is_rotational = query_seek_penalty(&handle);
    let (geometry_logical_block_size, capacity_bytes) = query_geometry(&handle);
    let (alignment_logical_block_size, physical_block_size) = query_alignment(&handle);
    let logical_block_size = if geometry_logical_block_size > 0 {
        geometry_logical_block_size
    } else {
        alignment_logical_block_size.unwrap_or(512)
    };

    Some(DiskInfo {
        number: device_number.DeviceNumber,
        model: descriptor.model,
        serial: descriptor.serial,
        firmware: descriptor.firmware,
        capacity_bytes,
        bus: descriptor.bus,
        interface_desc: descriptor.interface_desc,
        is_rotational,
        is_removable: descriptor.is_removable,
        logical_block_size,
        physical_block_size,
    })
}

fn property_query(property_id: STORAGE_PROPERTY_ID) -> STORAGE_PROPERTY_QUERY {
    STORAGE_PROPERTY_QUERY {
        PropertyId: property_id,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    }
}

fn query_property_bytes(
    handle: &DeviceHandle,
    property: STORAGE_PROPERTY_ID,
    initial_size: usize,
) -> Option<Vec<u8>> {
    for size in [initial_size, 4096, 16_384, MAX_PROPERTY_BUFFER] {
        if size == 0 || size > MAX_PROPERTY_BUFFER {
            continue;
        }
        let query = property_query(property);
        let mut buffer = vec![0u8; size];
        match handle.ioctl_input_output(IOCTL_STORAGE_QUERY_PROPERTY, &query, &mut buffer) {
            Ok(returned) => {
                let returned_len = if returned == 0 {
                    buffer.len()
                } else {
                    usize::try_from(returned).ok()?
                };
                if returned_len == 0 {
                    return None;
                }
                buffer.truncate(returned_len.min(buffer.len()));
                return Some(buffer);
            }
            Err(code) if code == ERROR_INSUFFICIENT_BUFFER.0 => continue,
            Err(_) => return None,
        }
    }
    None
}

fn read_u32_le(buffer: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = buffer.get(offset..end)?;
    let bytes: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn parse_device_descriptor(data: &[u8]) -> Option<DescriptorInfo> {
    let min_len = offset_of!(STORAGE_DEVICE_DESCRIPTOR, RawPropertiesLength) + size_of::<u32>();
    if data.len() < min_len {
        return None;
    }
    let removable_offset = offset_of!(STORAGE_DEVICE_DESCRIPTOR, RemovableMedia);
    let is_removable = data.get(removable_offset).copied().unwrap_or(0) != 0;
    let bus_raw = i32::try_from(read_u32_le(
        data,
        offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType),
    )?)
    .ok()?;
    let (bus, interface_desc) = describe_bus(bus_raw);

    let vendor = descriptor_string(data, offset_of!(STORAGE_DEVICE_DESCRIPTOR, VendorIdOffset));
    let product = descriptor_string(data, offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset));
    let firmware = descriptor_string(
        data,
        offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductRevisionOffset),
    );
    let serial = descriptor_string(
        data,
        offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset),
    );
    let model = match (vendor, product) {
        (Some(vendor), Some(product)) => format!("{vendor} {product}"),
        (Some(vendor), None) => vendor,
        (None, Some(product)) => product,
        (None, None) => "Unknown".to_string(),
    };

    Some(DescriptorInfo {
        model,
        serial,
        firmware,
        bus,
        interface_desc: interface_desc.to_string(),
        is_removable,
    })
}

#[derive(Debug)]
struct DescriptorInfo {
    model: String,
    serial: Option<String>,
    firmware: Option<String>,
    bus: BusType,
    interface_desc: String,
    is_removable: bool,
}

fn descriptor_string(data: &[u8], offset_field: usize) -> Option<String> {
    let offset = read_u32_le(data, offset_field)?;
    if offset == 0 {
        return None;
    }
    let text = read_cstr_at(data, usize::try_from(offset).ok()?)?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn describe_bus(raw: i32) -> (BusType, &'static str) {
    if raw == BusTypeNvme.0 {
        (BusType::Nvme, "NVMe")
    } else if raw == BusTypeSata.0 || raw == BusTypeAta.0 || raw == BusTypeAtapi.0 {
        (BusType::Sata, "SATA")
    } else if raw == BusTypeUsb.0 {
        (BusType::UsbBridge, "USB")
    } else if raw == BusTypeSas.0 {
        (BusType::Scsi, "SAS")
    } else if raw == BusTypeScsi.0 {
        (BusType::Scsi, "SCSI")
    } else if raw == BusTypeiScsi.0 {
        (BusType::Scsi, "iSCSI")
    } else if raw == BusTypeFibre.0 {
        (BusType::Scsi, "Fibre")
    } else if raw == BusTypeRAID.0 {
        (BusType::Scsi, "RAID")
    } else if raw == BusTypeVirtual.0 {
        (BusType::Virtual, "Virtual")
    } else if raw == BusTypeFileBackedVirtual.0 {
        (BusType::Virtual, "FileBackedVirtual")
    } else if raw == BusTypeSpaces.0 {
        (BusType::Virtual, "StorageSpaces")
    } else {
        (BusType::Unknown, "Unknown")
    }
}

fn query_seek_penalty(handle: &DeviceHandle) -> Option<bool> {
    let query = property_query(StorageDeviceSeekPenaltyProperty);
    let mut descriptor = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let returned = handle
        .ioctl_in_out_fixed(IOCTL_STORAGE_QUERY_PROPERTY, &query, &mut descriptor)
        .ok()?;
    let min_len = offset_of!(DEVICE_SEEK_PENALTY_DESCRIPTOR, IncursSeekPenalty) + size_of::<u8>();
    if usize::try_from(returned).ok()? < min_len {
        return None;
    }
    Some(descriptor.IncursSeekPenalty != 0)
}

fn query_alignment(handle: &DeviceHandle) -> (Option<u32>, Option<u32>) {
    let query = property_query(StorageAccessAlignmentProperty);
    let mut descriptor = STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR::default();
    let Ok(returned) =
        handle.ioctl_in_out_fixed(IOCTL_STORAGE_QUERY_PROPERTY, &query, &mut descriptor)
    else {
        return (None, None);
    };
    let min_len =
        offset_of!(STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR, BytesPerPhysicalSector) + size_of::<u32>();
    if usize::try_from(returned).unwrap_or(0) < min_len {
        return (None, None);
    }
    let logical = if descriptor.BytesPerLogicalSector > 0 {
        Some(descriptor.BytesPerLogicalSector)
    } else {
        None
    };
    let physical = if descriptor.BytesPerPhysicalSector > 0 {
        Some(descriptor.BytesPerPhysicalSector)
    } else {
        None
    };
    (logical, physical)
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct DiskGeometryExBuf {
    geometry: DISK_GEOMETRY,
    disk_size: i64,
    data: [u8; DISK_GEOMETRY_EXTRA_BYTES],
}

const _: () = assert!(offset_of!(DiskGeometryExBuf, disk_size) == size_of::<DISK_GEOMETRY>());
const _: () =
    assert!(offset_of!(DiskGeometryExBuf, data) == size_of::<DISK_GEOMETRY>() + size_of::<i64>());

fn query_geometry(handle: &DeviceHandle) -> (u32, u64) {
    let mut buffer = DiskGeometryExBuf {
        geometry: DISK_GEOMETRY::default(),
        disk_size: 0,
        data: [0u8; DISK_GEOMETRY_EXTRA_BYTES],
    };
    let mut logical_block_size = 0u32;
    let mut capacity_bytes = 0u64;
    if let Ok(returned) = handle.ioctl_fixed_output(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &mut buffer)
        && usize::try_from(returned).unwrap_or(0) >= offset_of!(DiskGeometryExBuf, data)
    {
        logical_block_size = buffer.geometry.BytesPerSector;
        if buffer.disk_size > 0 {
            capacity_bytes = u64::try_from(buffer.disk_size).unwrap_or(0);
        }
    }
    if capacity_bytes == 0 {
        let mut length: i64 = 0;
        if handle
            .ioctl_fixed_output(IOCTL_DISK_GET_LENGTH_INFO, &mut length)
            .is_ok()
            && length > 0
        {
            capacity_bytes = u64::try_from(length).unwrap_or(0);
        }
    }
    (logical_block_size, capacity_bytes)
}

#[derive(Debug)]
struct VolumeFindGuard(HANDLE);

impl Drop for VolumeFindGuard {
    fn drop(&mut self) {
        // SAFETY: The handle was returned by `FindFirstVolumeW` and is closed exactly once here.
        let _ = unsafe { FindVolumeClose(self.0) };
    }
}

fn enumerate_volume_names() -> Vec<String> {
    let mut names = Vec::new();
    let mut buffer = vec![0u16; 1024];
    // SAFETY: `buffer` is valid for writes of `buffer.len()` UTF-16 code units.
    let first = unsafe { FindFirstVolumeW(buffer.as_mut_slice()) };
    let Ok(first_handle) = first else {
        return names;
    };
    let guard = VolumeFindGuard(first_handle);
    for _ in 0..MAX_VOLUMES {
        if let Some(name) = utf16_nul_to_string(&buffer)
            && !names.contains(&name)
        {
            names.push(name);
        }
        // SAFETY: `guard.0` is the active volume enumeration handle and `buffer` is writable for
        // its full length.
        if unsafe { FindNextVolumeW(guard.0, buffer.as_mut_slice()) }.is_err() {
            break;
        }
    }
    names
}

fn attach_volume_mounts(disks: &mut BTreeMap<u32, PhysicalDrive>) {
    for volume_name in enumerate_volume_names() {
        let disk_numbers = read_volume_disk_numbers(&volume_name);
        if disk_numbers.is_empty() {
            continue;
        }
        let mount_paths = volume_mount_paths(&volume_name);
        if mount_paths.is_empty() {
            continue;
        }
        let is_multi_device = disk_numbers.len() > 1;
        let (label, fs_type) = volume_label_and_fs(&volume_name);
        for mount_path in mount_paths {
            let (total_bytes, available_bytes) = volume_space(&mount_path);
            let path = PathBuf::from(mount_path);
            let target = MountTarget {
                path,
                label: label.clone(),
                fs_type: fs_type.clone(),
                total_bytes,
                available_bytes,
                is_multi_device,
            };
            for disk_number in &disk_numbers {
                if let Some(drive) = disks.get_mut(disk_number)
                    && !drive
                        .mount_points
                        .iter()
                        .any(|existing| existing.path == target.path)
                {
                    drive.mount_points.push(target.clone());
                }
            }
        }
    }
}

fn read_volume_disk_numbers(volume_name: &str) -> Vec<u32> {
    let Ok(handle) = DeviceHandle::open(volume_name) else {
        return Vec::new();
    };
    let mut size = size_of::<VOLUME_DISK_EXTENTS>().max(VOLUME_EXTENTS_OFFSET + DISK_EXTENT_SIZE);
    let mut buffer = vec![0u8; size];
    for _ in 0..4 {
        if buffer.len() != size {
            buffer.resize(size, 0);
        }
        buffer.fill(0);
        match handle.ioctl_no_input(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &mut buffer) {
            Ok(returned) => {
                let returned_len = usize::try_from(returned).unwrap_or(0).min(buffer.len());
                return parse_volume_disk_extents(&buffer[..returned_len]);
            }
            Err(code) if code == ERROR_MORE_DATA.0 => {
                let count = read_u32_le(&buffer, 0)
                    .and_then(|value| usize::try_from(value).ok())
                    .unwrap_or(0);
                let next_size = if count > 0 && count <= MAX_VOLUME_EXTENTS {
                    VOLUME_EXTENTS_OFFSET.saturating_add(count.saturating_mul(DISK_EXTENT_SIZE))
                } else {
                    size.saturating_mul(2)
                };
                let next_size = next_size
                    .max(size.saturating_mul(2))
                    .min(MAX_VOLUME_EXTENT_BUFFER);
                if next_size <= size {
                    return Vec::new();
                }
                size = next_size;
            }
            Err(_) => return Vec::new(),
        }
    }
    Vec::new()
}

fn parse_volume_disk_extents(data: &[u8]) -> Vec<u32> {
    let Some(count) = read_u32_le(data, 0).and_then(|value| usize::try_from(value).ok()) else {
        return Vec::new();
    };
    if data.len() < VOLUME_EXTENTS_OFFSET {
        return Vec::new();
    }
    let max_by_len = (data.len() - VOLUME_EXTENTS_OFFSET) / DISK_EXTENT_SIZE;
    let count = count.min(max_by_len).min(MAX_VOLUME_EXTENTS);
    let mut disk_numbers = Vec::new();
    for index in 0..count {
        let base = VOLUME_EXTENTS_OFFSET + index * DISK_EXTENT_SIZE;
        let disk_offset = base + offset_of!(DISK_EXTENT, DiskNumber);
        let Some(disk_number) = read_u32_le(data, disk_offset) else {
            break;
        };
        if !disk_numbers.contains(&disk_number) {
            disk_numbers.push(disk_number);
        }
    }
    disk_numbers
}

fn volume_mount_paths(volume_name: &str) -> Vec<String> {
    let wide = to_wide_null(volume_name);
    let mut buffer = vec![0u16; 1024];
    let mut return_len: u32 = 0;
    // SAFETY: `wide` is NUL-terminated, `buffer` is writable for its full length, and
    // `return_len` is a valid local out pointer.
    let first = unsafe {
        GetVolumePathNamesForVolumeNameW(
            PCWSTR::from_raw(wide.as_ptr()),
            Some(buffer.as_mut_slice()),
            &mut return_len,
        )
    };
    if first.is_err() {
        let Ok(needed) = usize::try_from(return_len) else {
            return Vec::new();
        };
        if needed == 0 || needed > MAX_MOUNT_PATH_CHARS || needed <= buffer.len() {
            return Vec::new();
        }
        buffer = vec![0u16; needed];
        return_len = 0;
        // SAFETY: `wide` is NUL-terminated, the resized `buffer` is writable for `needed` code
        // units, and `return_len` is a valid local out pointer.
        let second = unsafe {
            GetVolumePathNamesForVolumeNameW(
                PCWSTR::from_raw(wide.as_ptr()),
                Some(buffer.as_mut_slice()),
                &mut return_len,
            )
        };
        if second.is_err() {
            return Vec::new();
        }
    }
    let used = match usize::try_from(return_len) {
        Ok(len) if len > 0 => len.min(buffer.len()),
        _ => buffer.len(),
    };
    parse_multi_sz_utf16(&buffer[..used])
}

fn volume_label_and_fs(volume_name: &str) -> (Option<String>, String) {
    let wide = to_wide_null(volume_name);
    let mut label_buffer = [0u16; 261];
    let mut fs_buffer = [0u16; 64];
    // SAFETY: `wide` is NUL-terminated; both buffers are valid for their full lengths for the
    // duration of the call; the serial, component-length and flags pointers are null.
    let result = unsafe {
        GetVolumeInformationW(
            PCWSTR::from_raw(wide.as_ptr()),
            Some(&mut label_buffer[..]),
            None,
            None,
            None,
            Some(&mut fs_buffer[..]),
        )
    };
    if result.is_err() {
        return (None, "Unknown".to_string());
    }
    let label = utf16_nul_to_string(&label_buffer)
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let fs_type = utf16_nul_to_string(&fs_buffer)
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "Unknown".to_string());
    (label, fs_type)
}

fn volume_space(mount_path: &str) -> (u64, u64) {
    let wide = to_wide_null(mount_path);
    let mut available: u64 = 0;
    let mut total: u64 = 0;
    // SAFETY: `wide` is NUL-terminated and both local u64 out pointers are valid; total free bytes
    // is not requested.
    let result = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR::from_raw(wide.as_ptr()),
            Some(&mut available),
            Some(&mut total),
            None,
        )
    };
    if result.is_ok() {
        (total, available)
    } else {
        (0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_u32_le(buffer: &mut [u8], offset: usize, value: u32) {
        if let Some(slot) = buffer.get_mut(offset..offset + 4) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
    }

    #[test]
    fn parses_multi_sz_bounds_safely() {
        let mut buffer = Vec::new();
        for item in [r"\\?\Volume{1}\", r"C:\"] {
            buffer.extend(item.encode_utf16());
            buffer.push(0);
        }
        buffer.push(0);
        assert_eq!(
            parse_multi_sz_utf16(&buffer),
            vec![r"\\?\Volume{1}\".to_string(), r"C:\".to_string()]
        );
        assert!(parse_multi_sz_utf16(&[0, 0]).is_empty());
        assert!(
            parse_multi_sz_utf16(&"unterminated".encode_utf16().collect::<Vec<_>>()).is_empty()
        );
        assert_eq!(
            utf16_nul_to_string(&[u16::from(b'C'), u16::from(b':'), 0]),
            Some("C:".to_string())
        );
        assert_eq!(utf16_nul_to_string(&[0, u16::from(b'X')]), None);
        assert_eq!(utf16_nul_to_string(&[u16::from(b'X')]), None);
    }

    #[test]
    fn parses_volume_disk_extents_with_bounds() {
        let mut data = vec![0u8; VOLUME_EXTENTS_OFFSET + 2 * DISK_EXTENT_SIZE];
        write_u32_le(&mut data, 0, 2);
        let first = VOLUME_EXTENTS_OFFSET;
        let second = VOLUME_EXTENTS_OFFSET + DISK_EXTENT_SIZE;
        let disk_field = offset_of!(DISK_EXTENT, DiskNumber);
        write_u32_le(&mut data, first + disk_field, 3);
        write_u32_le(&mut data, second + disk_field, 1);
        assert_eq!(parse_volume_disk_extents(&data), vec![3, 1]);

        let truncated = &data[..VOLUME_EXTENTS_OFFSET + DISK_EXTENT_SIZE];
        assert_eq!(parse_volume_disk_extents(truncated), vec![3]);

        write_u32_le(&mut data, 0, u32::MAX);
        assert_eq!(parse_volume_disk_extents(&data), vec![3, 1]);
        assert!(parse_volume_disk_extents(&[]).is_empty());
    }

    #[test]
    fn parses_storage_device_descriptor_with_read_cstr() {
        let mut buffer = vec![0u8; 256];
        write_u32_le(
            &mut buffer,
            offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType),
            u32::try_from(BusTypeNvme.0).unwrap_or(0),
        );
        buffer[offset_of!(STORAGE_DEVICE_DESCRIPTOR, RemovableMedia)] = 1;
        let fields = [
            (
                offset_of!(STORAGE_DEVICE_DESCRIPTOR, VendorIdOffset),
                "ACME",
            ),
            (
                offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset),
                "NVMe Disk",
            ),
            (
                offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductRevisionOffset),
                "FW1",
            ),
            (
                offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset),
                "SN123",
            ),
        ];
        let mut next =
            offset_of!(STORAGE_DEVICE_DESCRIPTOR, RawPropertiesLength) + size_of::<u32>();
        for (field_offset, text) in fields {
            write_u32_le(&mut buffer, field_offset, u32::try_from(next).unwrap_or(0));
            let bytes = text.as_bytes();
            if let Some(slot) = buffer.get_mut(next..next + bytes.len()) {
                slot.copy_from_slice(bytes);
            }
            next += bytes.len();
            if let Some(slot) = buffer.get_mut(next) {
                *slot = 0;
            }
            next += 1;
        }
        let Some(descriptor) = parse_device_descriptor(&buffer[..next]) else {
            panic!("expected descriptor to parse");
        };
        assert_eq!(descriptor.model, "ACME NVMe Disk");
        assert_eq!(descriptor.serial.as_deref(), Some("SN123"));
        assert_eq!(descriptor.firmware.as_deref(), Some("FW1"));
        assert_eq!(descriptor.bus, BusType::Nvme);
        assert_eq!(descriptor.interface_desc, "NVMe");
        assert!(descriptor.is_removable);

        write_u32_le(
            &mut buffer,
            offset_of!(STORAGE_DEVICE_DESCRIPTOR, VendorIdOffset),
            u32::MAX,
        );
        let Some(fallback) = parse_device_descriptor(&buffer[..next]) else {
            panic!("expected descriptor with invalid string offset to parse");
        };
        assert_eq!(fallback.model, "NVMe Disk");
        assert!(parse_device_descriptor(&[0u8; 8]).is_none());
    }

    #[test]
    fn maps_storage_bus_types() {
        assert_eq!(describe_bus(BusTypeNvme.0), (BusType::Nvme, "NVMe"));
        assert_eq!(describe_bus(BusTypeSata.0), (BusType::Sata, "SATA"));
        assert_eq!(describe_bus(BusTypeUsb.0), (BusType::UsbBridge, "USB"));
        assert_eq!(describe_bus(BusTypeRAID.0), (BusType::Scsi, "RAID"));
        assert_eq!(
            describe_bus(BusTypeVirtual.0),
            (BusType::Virtual, "Virtual")
        );
        assert_eq!(describe_bus(i32::MIN), (BusType::Unknown, "Unknown"));
    }
}
