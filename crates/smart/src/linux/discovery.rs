//! Linux drive discovery via sysfs and `/proc/self/mountinfo`.

use ferrodisc_core::{BusType, MountTarget, PhysicalDrive};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const SYS_BLOCK: &str = "/sys/block";
const SYS_CLASS_BLOCK: &str = "/sys/class/block";
const SYS_CLASS_NVME: &str = "/sys/class/nvme";
const SYS_DEV_BLOCK: &str = "/sys/dev/block";
const MOUNTINFO_PATH: &str = "/proc/self/mountinfo";

/// Discover physical block drives and their backing mount targets.
pub(crate) fn discover_drives() -> Vec<PhysicalDrive> {
    let mount_map = mount_targets_by_disk();
    let Ok(entries) = fs::read_dir(SYS_BLOCK) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort_unstable();

    let mut drives = Vec::new();
    for name in names {
        let block_path = Path::new(SYS_BLOCK).join(name.as_str());
        if is_skipped_block_device(&name, &block_path) {
            continue;
        }
        let Some(capacity_bytes) =
            read_sysfs_u64(&block_path.join("size")).and_then(capacity_bytes_from_sectors)
        else {
            continue;
        };
        let bus = detect_bus(&name, &block_path);
        if bus == BusType::Virtual {
            continue;
        }
        let device_path = fs::canonicalize(block_path.join("device")).ok();
        let controller_name = if bus == BusType::Nvme || name.starts_with("nvme") {
            resolve_nvme_controller_name(&name, &block_path)
        } else {
            None
        };
        let controller_path = resolve_controller_path(&name, &block_path, bus);
        let queue_path = block_path.join("queue");

        let model = read_model(
            &block_path,
            device_path.as_deref(),
            controller_name.as_deref(),
        )
        .unwrap_or_else(|| name.clone());
        let serial = read_serial(
            &block_path,
            device_path.as_deref(),
            controller_name.as_deref(),
        );
        let firmware = read_firmware(device_path.as_deref(), controller_name.as_deref());
        let is_rotational = read_sysfs_u64(&queue_path.join("rotational")).map(|value| value != 0);
        let is_removable =
            read_sysfs_u64(&block_path.join("removable")).is_some_and(|value| value != 0);
        let logical_block_size = read_sysfs_u64(&queue_path.join("logical_block_size"))
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0)
            .unwrap_or(512);
        let physical_block_size = read_sysfs_u64(&queue_path.join("physical_block_size"))
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0);

        drives.push(PhysicalDrive {
            id: format!("linux:/dev/{name}"),
            model,
            serial,
            firmware,
            capacity_bytes,
            bus,
            interface_desc: interface_desc(bus).to_string(),
            is_rotational,
            is_removable,
            logical_block_size,
            physical_block_size,
            controller_path,
            mount_points: mount_map.get(&name).cloned().unwrap_or_default(),
        });
    }
    drives
}

/// Linux sysfs `size` is always in 512-byte logical sectors, even for 4Kn devices.
pub(crate) fn capacity_bytes_from_sectors(sectors: u64) -> Option<u64> {
    sectors.checked_mul(512)
}

/// Extract the `/dev` block device name from a ferroDisc Linux drive id.
pub(crate) fn drive_device_name(drive_id: &str) -> Option<&str> {
    let path = drive_id.strip_prefix("linux:").unwrap_or(drive_id);
    let name = path.strip_prefix("/dev/").unwrap_or(path);
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return None;
    }
    Some(name)
}

/// Prefix check for virtual block devices that must not be reported as physical drives.
pub(crate) fn is_virtual_name(name: &str) -> bool {
    const VIRTUAL_PREFIXES: &[&str] = &[
        "loop", "ram", "zram", "dm-", "md", "nbd", "rbd", "drbd", "vd", "xvd", "sr", "fd",
        "mtdblock", "ubd", "zd",
    ];
    VIRTUAL_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn is_skipped_block_device(name: &str, block_path: &Path) -> bool {
    if is_virtual_name(name) {
        return true;
    }
    // Physical disks always expose a `device` link; virtual devices often do not.
    if !block_path.join("device").exists() {
        return true;
    }
    // `/sys/block` should only contain whole disks, but ignore any stray partition.
    if block_path.join("partition").exists() {
        return true;
    }
    false
}

/// Parse a bare `nvmeX`, `nvmeXnY`, or `nvmeXcYnZ` device name to its controller name.
pub(crate) fn nvme_controller_from_name(dev_name: &str) -> Option<String> {
    let rest = dev_name.strip_prefix("nvme")?;
    let digits_len = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits_len == 0 {
        return None;
    }
    let digits = &rest[..digits_len];
    let suffix = &rest[digits_len..];
    if suffix.is_empty() || suffix.starts_with('n') || suffix.starts_with('c') {
        Some(format!("nvme{digits}"))
    } else {
        None
    }
}

/// Whether `name` is a bare NVMe controller name such as `nvme0`.
pub(crate) fn is_nvme_controller_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("nvme") else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())
}

/// Resolve the NVMe controller name for a block device, handling native multipath namespaces.
pub(crate) fn resolve_nvme_controller_name(dev_name: &str, block_path: &Path) -> Option<String> {
    let base = nvme_controller_from_name(dev_name)?;
    let sys_class_nvme = Path::new(SYS_CLASS_NVME);

    if let Ok(device_target) = fs::canonicalize(block_path.join("device")) {
        if let Some(name) = device_target.file_name().and_then(|name| name.to_str())
            && is_nvme_controller_name(name)
        {
            return Some(name.to_string());
        }
        // Multipath namespace heads link `device` to `nvme-subsysN`; find a controller
        // whose `subsys` resolves to the same canonical path.
        if let Ok(entries) = fs::read_dir(sys_class_nvme) {
            let mut controllers: Vec<String> = entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| is_nvme_controller_name(name.as_str()))
                .collect();
            controllers.sort_unstable();
            for controller in controllers {
                if let Ok(subsys) =
                    fs::canonicalize(sys_class_nvme.join(controller.as_str()).join("subsys"))
                    && subsys == device_target
                {
                    return Some(controller);
                }
            }
        }
    }

    if sys_class_nvme.join(base.as_str()).exists() {
        return Some(base);
    }
    None
}

fn resolve_controller_path(name: &str, block_path: &Path, bus: BusType) -> Option<String> {
    if bus != BusType::Nvme && !name.starts_with("nvme") {
        return None;
    }
    resolve_nvme_controller_name(name, block_path).map(|controller| format!("/dev/{controller}"))
}

fn detect_bus(name: &str, block_path: &Path) -> BusType {
    let device_link = block_path.join("device");
    let device_path = fs::canonicalize(&device_link).ok();
    let path_text = device_path
        .as_deref()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();

    if path_text.contains("/virtio") || path_text.contains("/xen") || path_text.contains("/vmbus") {
        return BusType::Virtual;
    }
    if let Some(path) = device_path.as_deref()
        && has_subsystem_ancestor(path, "usb")
    {
        return BusType::UsbBridge;
    }
    if name.starts_with("nvme")
        || path_text.contains("/nvme/")
        || device_path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|file_name| file_name.to_str())
            .is_some_and(|file_name| file_name.starts_with("nvme"))
    {
        return BusType::Nvme;
    }
    if name.starts_with("hd")
        || path_text.contains("/ata")
        || device_path
            .as_deref()
            .is_some_and(|path| has_subsystem_ancestor(path, "ata_port"))
    {
        return BusType::Sata;
    }
    if name.starts_with("sd")
        || device_path
            .as_deref()
            .is_some_and(|path| has_subsystem_ancestor(path, "scsi"))
    {
        return BusType::Scsi;
    }
    BusType::Unknown
}

fn has_subsystem_ancestor(device_path: &Path, wanted: &str) -> bool {
    let mut current = Some(device_path);
    for _ in 0..12 {
        let Some(path) = current else {
            break;
        };
        if let Ok(subsystem) = fs::read_link(path.join("subsystem"))
            && subsystem.file_name().and_then(|name| name.to_str()) == Some(wanted)
        {
            return true;
        }
        current = path.parent();
    }
    false
}

fn interface_desc(bus: BusType) -> &'static str {
    match bus {
        BusType::Nvme => "NVMe",
        BusType::Sata => "SATA",
        BusType::UsbBridge => "USB",
        BusType::Scsi => "SCSI",
        BusType::Virtual => "Virtual",
        BusType::Unknown => "Unknown",
    }
}

fn read_model(
    block_path: &Path,
    device_path: Option<&Path>,
    controller: Option<&str>,
) -> Option<String> {
    if let Some(controller) = controller {
        let model_path = Path::new(SYS_CLASS_NVME).join(controller).join("model");
        if let Some(model) = read_trimmed(&model_path) {
            return Some(model);
        }
    }
    if let Some(device_path) = device_path {
        if let Some(model) = read_trimmed(&device_path.join("model")) {
            return Some(model);
        }
        if let Some(vendor) = read_trimmed(&device_path.join("vendor")) {
            return Some(vendor);
        }
    }
    read_trimmed(&block_path.join("device/model"))
}

fn read_serial(
    block_path: &Path,
    device_path: Option<&Path>,
    controller: Option<&str>,
) -> Option<String> {
    if let Some(controller) = controller {
        let serial_path = Path::new(SYS_CLASS_NVME).join(controller).join("serial");
        if let Some(serial) = read_trimmed(&serial_path) {
            return Some(serial);
        }
    }
    for relative in ["device/serial", "device/wwid", "serial"] {
        if let Some(serial) = read_trimmed(&block_path.join(relative)) {
            return Some(serial);
        }
    }
    read_usb_ancestor_serial(device_path)
}

fn read_usb_ancestor_serial(device_path: Option<&Path>) -> Option<String> {
    let device_path = device_path?;
    if !device_path.to_string_lossy().contains("/usb") {
        return None;
    }
    let mut current = Some(device_path);
    for _ in 0..8 {
        let path = current?;
        if let Some(serial) = read_trimmed(&path.join("serial")) {
            return Some(serial);
        }
        current = path.parent();
    }
    None
}

fn read_firmware(device_path: Option<&Path>, controller: Option<&str>) -> Option<String> {
    if let Some(controller) = controller {
        let firmware_path = Path::new(SYS_CLASS_NVME)
            .join(controller)
            .join("firmware_rev");
        if let Some(firmware) = read_trimmed(&firmware_path) {
            return Some(firmware);
        }
    }
    let device_path = device_path?;
    for relative in ["firmware_rev", "rev"] {
        if let Some(firmware) = read_trimmed(&device_path.join(relative)) {
            return Some(firmware);
        }
    }
    None
}

pub(crate) fn read_trimmed(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let trimmed =
        text.trim_matches(|character: char| character.is_whitespace() || character == '\0');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn read_sysfs_u64(path: &Path) -> Option<u64> {
    let text = fs::read_to_string(path).ok()?;
    text.trim().parse::<u64>().ok()
}

/// One parsed `/proc/self/mountinfo` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MountInfoEntry {
    pub mount_point: String,
    pub major_minor: String,
    pub fs_type: String,
    pub mount_source: String,
}

/// Parse mountinfo lines by locating the literal `"-"` separator field.
///
/// Optional fields before the separator can vary in count and content; fields after it are
/// `fs_type = sep + 1` and `mount_source = sep + 2`.
pub(crate) fn parse_mountinfo(content: &str) -> Vec<MountInfoEntry> {
    let mut entries = Vec::new();
    for line in content.lines() {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        let Some(separator) = fields.iter().position(|field| *field == "-") else {
            continue;
        };
        let Some(major_minor) = fields.get(2) else {
            continue;
        };
        let Some(mount_point) = fields.get(4) else {
            continue;
        };
        let Some(fs_type) = fields.get(separator + 1) else {
            continue;
        };
        let Some(mount_source) = fields.get(separator + 2) else {
            continue;
        };
        entries.push(MountInfoEntry {
            mount_point: unescape_mountinfo(mount_point),
            major_minor: unescape_mountinfo(major_minor),
            fs_type: unescape_mountinfo(fs_type),
            mount_source: unescape_mountinfo(mount_source),
        });
    }
    entries
}

/// Decode mountinfo octal escapes (`\040`, `\011`, `\012`, `\134`).
pub(crate) fn unescape_mountinfo(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && index + 3 < bytes.len()
            && let (Some(first), Some(second), Some(third)) = (
                octal_digit(bytes[index + 1]),
                octal_digit(bytes[index + 2]),
                octal_digit(bytes[index + 3]),
            )
        {
            let value = (first << 6) | (second << 3) | third;
            output.push(value);
            index += 4;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn octal_digit(byte: u8) -> Option<u8> {
    if (b'0'..=b'7').contains(&byte) {
        Some(byte - b'0')
    } else {
        None
    }
}

fn mount_targets_by_disk() -> HashMap<String, Vec<MountTarget>> {
    let Ok(content) = fs::read_to_string(MOUNTINFO_PATH) else {
        return HashMap::new();
    };
    let entries = parse_mountinfo(&content);

    let mut by_disk: HashMap<String, Vec<MountTarget>> = HashMap::new();
    for entry in entries {
        if !entry.mount_source.starts_with("/dev/") {
            continue;
        }
        let Some(block_name) = canonical_block_name(
            &entry.mount_source,
            &entry.major_minor,
            Path::new(SYS_DEV_BLOCK),
        ) else {
            continue;
        };
        let disks = resolve_whole_disks(&block_name);
        if disks.is_empty() {
            continue;
        }
        let (total_bytes, available_bytes) = mount_space(&entry.mount_point);
        let label = lookup_fs_label(&entry.mount_source);
        let mount_path = PathBuf::from(entry.mount_point.as_str());
        let is_multi_device = disks.len() > 1;
        let target = MountTarget {
            path: mount_path.clone(),
            label,
            fs_type: entry.fs_type,
            total_bytes,
            available_bytes,
            is_multi_device,
        };
        for disk in disks {
            let targets = by_disk.entry(disk).or_default();
            if !targets.iter().any(|existing| existing.path == mount_path) {
                targets.push(target.clone());
            }
        }
    }
    for targets in by_disk.values_mut() {
        targets.sort_unstable_by_key(|target| target.path.clone());
    }
    by_disk
}

fn canonical_block_name(
    mount_source: &str,
    major_minor: &str,
    sys_dev_block_root: &Path,
) -> Option<String> {
    if let Ok(canonical) = fs::canonicalize(mount_source)
        && let Some(name) = path_file_name(&canonical)
    {
        return Some(name);
    }
    if let Some(name) = sys_dev_block_name(major_minor, sys_dev_block_root) {
        return Some(name);
    }
    path_file_name(Path::new(mount_source))
}

fn path_file_name(path: &Path) -> Option<String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(ToString::to_string)
}

/// Validate the mountinfo `major:minor` field shape (`digits:digits`) before using it as a path.
fn is_valid_major_minor(value: &str) -> bool {
    let Some((major, minor)) = value.split_once(':') else {
        return false;
    };
    !major.is_empty()
        && !minor.is_empty()
        && major.bytes().all(|byte| byte.is_ascii_digit())
        && minor.bytes().all(|byte| byte.is_ascii_digit())
}

/// Resolve a block device name via the `/sys/dev/block/<major>:<minor>` symlink.
fn sys_dev_block_name(major_minor: &str, sys_dev_block_root: &Path) -> Option<String> {
    if !is_valid_major_minor(major_minor) {
        return None;
    }
    let link_path = sys_dev_block_root.join(major_minor);
    let resolved = fs::canonicalize(&link_path)
        .or_else(|_| fs::read_link(&link_path))
        .ok()?;
    path_file_name(&resolved)
}

/// Resolve a block device to one or more whole-disk names.
///
/// Partitions resolve through `/sys/class/block/<dev>/..`; device-mapper and MD devices walk
/// their `slaves/` directories recursively.
pub(crate) fn resolve_whole_disks(dev_name: &str) -> Vec<String> {
    let mut disks = BTreeSet::new();
    let mut visited = HashSet::new();
    collect_whole_disks(dev_name, &mut visited, &mut disks);
    disks.into_iter().collect()
}

fn collect_whole_disks(
    dev_name: &str,
    visited: &mut HashSet<String>,
    disks: &mut BTreeSet<String>,
) {
    if !visited.insert(dev_name.to_string()) {
        return;
    }
    let Ok(canonical) = fs::canonicalize(Path::new(SYS_CLASS_BLOCK).join(dev_name)) else {
        return;
    };

    let slaves_dir = canonical.join("slaves");
    if let Ok(entries) = fs::read_dir(&slaves_dir) {
        let mut slaves: Vec<String> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        slaves.sort_unstable();
        if !slaves.is_empty() {
            for slave in slaves {
                collect_whole_disks(&slave, visited, disks);
            }
            return;
        }
    }

    if canonical.join("partition").exists()
        && let Some(parent) = canonical
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
        && parent != "block"
    {
        collect_whole_disks(parent, visited, disks);
        return;
    }

    if let Some(name) = canonical.file_name().and_then(|name| name.to_str()) {
        disks.insert(name.to_string());
    }
}

fn mount_space(mount_point: &str) -> (u64, u64) {
    match rustix::fs::statvfs(mount_point) {
        Ok(stats) => {
            let block_size = if stats.f_frsize > 0 {
                stats.f_frsize
            } else {
                stats.f_bsize
            };
            let total = stats.f_blocks.saturating_mul(block_size);
            let available = stats.f_bavail.saturating_mul(block_size);
            (total, available)
        }
        Err(_) => (0, 0),
    }
}

fn lookup_fs_label(mount_source: &str) -> Option<String> {
    let canonical_source = fs::canonicalize(mount_source).ok()?;
    let entries = fs::read_dir("/dev/disk/by-label").ok()?;
    for entry in entries.flatten() {
        let candidate = entry.path();
        if let Ok(resolved) = fs::canonicalize(&candidate)
            && resolved == canonical_source
        {
            return entry
                .file_name()
                .into_string()
                .ok()
                .map(|label| decode_udev_label(&label));
        }
    }
    None
}

fn decode_udev_label(label: &str) -> String {
    let bytes = label.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && index + 3 < bytes.len()
            && bytes[index + 1] == b'x'
            && let Ok(hex) = std::str::from_utf8(&bytes[index + 2..index + 4])
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            index += 4;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_is_always_size_sectors_times_512() {
        assert_eq!(capacity_bytes_from_sectors(0), Some(0));
        assert_eq!(capacity_bytes_from_sectors(1), Some(512));
        assert_eq!(capacity_bytes_from_sectors(2_097_152), Some(1_073_741_824));
        // 4Kn drives still report 512-byte sectors in `/sys/block/<dev>/size`.
        assert_eq!(capacity_bytes_from_sectors(1_000), Some(512_000));
        assert_eq!(capacity_bytes_from_sectors(u64::MAX), None);
    }

    #[test]
    fn mountinfo_finds_literal_dash_and_unescapes_fields() {
        let content = concat!(
            "36 35 98:0 / /mnt/data\\040disk rw,noatime shared:1 master:2 - ext4 /dev/sda1 rw\n",
            "37 35 0:42 / / rw shared:3 - overlay overlay rw\n",
            "38 35 8:1 / /mnt/by\\011tab ro - xfs /dev/disk/by-uuid/abc\\040def ro\n",
            "39 35 8:2 / /mnt/missing rw -\n",
            "-\n",
            "not a mountinfo line\n",
        );
        let entries = parse_mountinfo(content);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].mount_point, "/mnt/data disk");
        assert_eq!(entries[0].major_minor, "98:0");
        assert_eq!(entries[0].fs_type, "ext4");
        assert_eq!(entries[0].mount_source, "/dev/sda1");
        assert_eq!(entries[1].mount_point, "/");
        assert_eq!(entries[1].major_minor, "0:42");
        assert_eq!(entries[1].fs_type, "overlay");
        assert_eq!(entries[1].mount_source, "overlay");
        assert_eq!(entries[2].mount_point, "/mnt/by\ttab");
        assert_eq!(entries[2].major_minor, "8:1");
        assert_eq!(entries[2].fs_type, "xfs");
        assert_eq!(entries[2].mount_source, "/dev/disk/by-uuid/abc def");
    }

    #[derive(Debug)]
    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn unique_temp_dir(label: &str) -> std::io::Result<PathBuf> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "ferrodisc-discovery-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    #[test]
    fn sys_dev_block_fallback_resolves_block_name() -> std::io::Result<()> {
        let temp_root = unique_temp_dir("sys-dev-block")?;
        let _guard = TempDirGuard(temp_root.clone());
        let sys_dev_block_root = temp_root.join("sys/dev/block");
        fs::create_dir_all(&sys_dev_block_root)?;

        // Dangling link target: canonicalize fails, read_link fallback yields the name.
        let expected_nvme = temp_root.join("devices/pci0000:00/block/nvme0n1/nvme0n1p2");
        std::os::unix::fs::symlink(&expected_nvme, sys_dev_block_root.join("259:2"))?;

        // Existing link target: canonicalize resolves it directly.
        let existing_sda = temp_root.join("devices/pci0000:00/block/sda/sda1");
        fs::create_dir_all(&existing_sda)?;
        std::os::unix::fs::symlink(&existing_sda, sys_dev_block_root.join("8:1"))?;

        assert_eq!(
            sys_dev_block_name("259:2", &sys_dev_block_root).as_deref(),
            Some("nvme0n1p2")
        );
        assert_eq!(
            sys_dev_block_name("8:1", &sys_dev_block_root).as_deref(),
            Some("sda1")
        );

        // A missing `/dev/disk/by-uuid/...` mount source falls back to sysfs.
        assert_eq!(
            canonical_block_name(
                "/dev/disk/by-uuid/does-not-exist-for-ferrodisc-test",
                "259:2",
                &sys_dev_block_root,
            )
            .as_deref(),
            Some("nvme0n1p2")
        );

        // Existing mount source canonicalizes directly and yields its block name.
        fs::create_dir_all(temp_root.join("dev"))?;
        let existing_source = temp_root.join("dev/sda1");
        fs::write(&existing_source, b"")?;
        let source_str = existing_source
            .to_str()
            .ok_or_else(|| std::io::Error::other("temp path is not valid UTF-8"))?;
        assert_eq!(
            canonical_block_name(source_str, "8:1", &sys_dev_block_root).as_deref(),
            Some("sda1")
        );

        // Missing symlink and malformed major:minor values must return None.
        assert_eq!(sys_dev_block_name("259:3", &sys_dev_block_root), None);
        for malformed in [
            "",
            "259",
            "259:",
            ":2",
            "259:2:3",
            "259:a",
            "a:2",
            "../etc",
            "259:2/../../etc",
            " 259:2",
            "259:2 ",
        ] {
            assert_eq!(
                sys_dev_block_name(malformed, &sys_dev_block_root),
                None,
                "malformed major:minor {malformed:?} should be rejected"
            );
        }

        Ok(())
    }

    #[test]
    fn lookup_fs_label_returns_none_for_missing_mount_source() {
        assert_eq!(
            lookup_fs_label("/nonexistent/ferrodisc-test-mount-source"),
            None
        );
        assert_eq!(lookup_fs_label(""), None);
    }

    #[test]
    fn decodes_full_udev_label_hex_escapes() {
        assert_eq!(decode_udev_label("My\\x20Disk"), "My Disk");
        assert_eq!(decode_udev_label("Data\\x2d01"), "Data-01");
        assert_eq!(decode_udev_label("plain"), "plain");
        assert_eq!(decode_udev_label("bad\\xZZ"), "bad\\xZZ");
    }

    #[test]
    fn mountinfo_unescape_handles_octal_and_literal_text() {
        assert_eq!(
            unescape_mountinfo("a\\040b\\011c\\012d\\134e"),
            "a b\tc\nd\\e"
        );
        assert_eq!(unescape_mountinfo("plain-text"), "plain-text");
        assert_eq!(unescape_mountinfo("bad\\04"), "bad\\04");
        assert_eq!(unescape_mountinfo("bad\\x20"), "bad\\x20");
    }

    #[test]
    fn nvme_controller_names_resolve_multipath_and_namespace_forms() {
        assert_eq!(
            nvme_controller_from_name("nvme0n1").as_deref(),
            Some("nvme0")
        );
        assert_eq!(
            nvme_controller_from_name("nvme12c3n1").as_deref(),
            Some("nvme12")
        );
        assert_eq!(nvme_controller_from_name("nvme0").as_deref(), Some("nvme0"));
        assert_eq!(nvme_controller_from_name("sda"), None);
        assert_eq!(nvme_controller_from_name("nvme"), None);
        assert_eq!(nvme_controller_from_name("nvmeXn1"), None);

        assert!(is_nvme_controller_name("nvme0"));
        assert!(is_nvme_controller_name("nvme12"));
        assert!(!is_nvme_controller_name("nvme0n1"));
        assert!(!is_nvme_controller_name("sda"));
    }

    #[test]
    fn virtual_block_names_are_skipped() {
        for name in [
            "loop0", "ram0", "zram0", "dm-0", "md0", "nbd0", "vda", "xvda", "sr0",
        ] {
            assert!(is_virtual_name(name), "{name} should be virtual");
        }
        assert!(!is_virtual_name("sda"));
        assert!(!is_virtual_name("nvme0n1"));
        assert!(!is_virtual_name("hda"));
    }

    #[test]
    fn drive_device_name_strips_prefixes_and_rejects_traversal() {
        assert_eq!(drive_device_name("linux:/dev/nvme0n1"), Some("nvme0n1"));
        assert_eq!(drive_device_name("/dev/sda1"), Some("sda1"));
        assert_eq!(drive_device_name("linux:/dev/../../etc"), None);
        assert_eq!(drive_device_name("linux:/dev/"), None);
        assert_eq!(drive_device_name(""), None);
    }
}
