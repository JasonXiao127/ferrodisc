//! Crash-safe temporary benchmark file creation, free-space checks, and orphan cleanup.

use ferrodisc_core::{DiskError, DurabilityMode};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MIN_FREE_SPACE_MARGIN_BYTES: u64 = 128 * 1024 * 1024;
const MAX_CREATE_ATTEMPTS: u32 = 32;

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(0);
static PANIC_PATHS: OnceLock<Mutex<Vec<PanicPathEntry>>> = OnceLock::new();
static PANIC_HOOK_INIT: Once = Once::new();

#[derive(Debug, Clone)]
struct PanicPathEntry {
    pid: u32,
    thread_id: std::thread::ThreadId,
    path: PathBuf,
}

#[derive(Debug)]
pub struct TempFile {
    path: PathBuf,
    file: Option<File>,
}

impl TempFile {
    /// Create a unique `.bench_<pid>_<nonce>.tmp` file after checking free space.
    pub fn create(
        dir: &Path,
        size_bytes: u64,
        durability: DurabilityMode,
    ) -> Result<Self, DiskError> {
        check_free_space(dir, size_bytes)?;
        let (path, file) = create_unique_file(dir, durability)?;
        register_panic_path(&path);

        #[cfg(target_os = "linux")]
        apply_nocow_best_effort(&file);

        #[cfg(windows)]
        apply_disable_compression_best_effort(&file);

        Ok(Self {
            path,
            file: Some(file),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn file_mut(&mut self) -> Result<&mut File, DiskError> {
        self.file.as_mut().ok_or_else(|| DiskError::Io {
            os_code: None,
            message: format!(
                "temp file creator handle already closed: {}",
                self.path.display()
            ),
        })
    }

    /// Close the creator handle before worker engines open their own handles.
    pub fn close_handle(&mut self) {
        drop(self.file.take());
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        drop(self.file.take());
        unregister_panic_path(&self.path);
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn required_space_bytes(size: u64) -> u64 {
    let margin = (size / 10).max(MIN_FREE_SPACE_MARGIN_BYTES);
    size.saturating_add(margin)
}

fn check_free_space(dir: &Path, size_bytes: u64) -> Result<(), DiskError> {
    let required_bytes = required_space_bytes(size_bytes);
    let available_bytes = available_space_bytes(dir)?;
    if available_bytes < required_bytes {
        return Err(DiskError::InsufficientSpace {
            required_bytes,
            available_bytes,
        });
    }
    Ok(())
}

#[cfg(unix)]
fn available_space_bytes(dir: &Path) -> Result<u64, DiskError> {
    let stat = rustix::fs::statvfs(dir)
        .map_err(|errno| map_io_errno(errno, &format!("statvfs {}", dir.display())))?;
    let bytes = u128::from(stat.f_bavail) * u128::from(stat.f_frsize);
    Ok(bytes.min(u128::from(u64::MAX)) as u64)
}

#[cfg(windows)]
fn available_space_bytes(dir: &Path) -> Result<u64, DiskError> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;

    let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut available: u64 = 0;
    // SAFETY: `wide` is NUL-terminated and valid for the duration of the call; `available` is a
    // valid, aligned out pointer.
    let result =
        unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut available), None, None) };
    match result {
        Ok(()) => Ok(available),
        Err(err) => {
            let code = err.code().0;
            let message = format!("GetDiskFreeSpaceExW {}: {err}", dir.display());
            if code == 0x8007_0005u32 as i32 {
                Err(DiskError::PermissionDenied(message))
            } else {
                Err(DiskError::Io {
                    os_code: Some(code),
                    message,
                })
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn available_space_bytes(_dir: &Path) -> Result<u64, DiskError> {
    Err(DiskError::DirectIoUnsupported(
        "free-space query unsupported on this platform".to_string(),
    ))
}

fn next_nonce() -> u64 {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_nanos()).unwrap_or(0))
        .unwrap_or(0);
    let count = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    time ^ count.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(std::process::id())
}

fn temp_file_name(pid: u32, nonce: u64) -> String {
    format!(".bench_{pid}_{nonce:016x}.tmp")
}

fn create_unique_file(
    dir: &Path,
    durability: DurabilityMode,
) -> Result<(PathBuf, File), DiskError> {
    let pid = std::process::id();

    for _ in 0..MAX_CREATE_ATTEMPTS {
        let nonce = next_nonce();
        let path = dir.join(temp_file_name(pid, nonce));

        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags};

            let mut flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
            if durability == DurabilityMode::WriteThrough {
                flags |= OFlags::DSYNC;
            }
            #[cfg(target_os = "linux")]
            {
                flags |= OFlags::DIRECT;
            }
            let mode = Mode::RUSR | Mode::WUSR;
            match rustix::fs::open(&path, flags, mode) {
                Ok(fd) => {
                    let file = File::from(fd);
                    #[cfg(target_os = "macos")]
                    if let Err(err) = apply_macos_nocache(&file, &path) {
                        drop(file);
                        let _ = std::fs::remove_file(&path);
                        return Err(err);
                    }
                    return Ok((path, file));
                }
                Err(rustix::io::Errno::EXIST) => continue,
                Err(errno) => return Err(map_direct_open_errno(errno, &path)),
            }
        }

        #[cfg(windows)]
        {
            use std::fs::OpenOptions;
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
            use windows::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_NORMAL, FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH,
                FILE_SHARE_READ, FILE_SHARE_WRITE,
            };

            let mut flags = FILE_FLAG_NO_BUFFERING.0 | FILE_ATTRIBUTE_NORMAL.0;
            if durability == DurabilityMode::WriteThrough {
                flags |= FILE_FLAG_WRITE_THROUGH.0;
            }
            let mut options = OpenOptions::new();
            options
                .access_mode(GENERIC_READ.0 | GENERIC_WRITE.0)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                .create_new(true)
                .custom_flags(flags);
            match options.open(&path) {
                Ok(file) => return Ok((path, file)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(map_windows_create_error(err, &path));
                }
            }
        }

        #[cfg(not(any(unix, windows)))]
        {
            let _ = durability;
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => return Ok((path, file)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(map_std_error(err, format!("open {}", path.display())));
                }
            }
        }
    }

    Err(DiskError::Io {
        os_code: None,
        message: format!(
            "failed to create a unique temporary file in {} after {MAX_CREATE_ATTEMPTS} attempts",
            dir.display()
        ),
    })
}

#[cfg(unix)]
fn map_io_errno(errno: rustix::io::Errno, context: &str) -> DiskError {
    if errno == rustix::io::Errno::ACCESS || errno == rustix::io::Errno::PERM {
        DiskError::PermissionDenied(format!("{context}: {errno}"))
    } else {
        DiskError::Io {
            os_code: Some(errno.raw_os_error()),
            message: format!("{context}: {errno}"),
        }
    }
}

#[cfg(unix)]
fn map_direct_open_errno(errno: rustix::io::Errno, path: &Path) -> DiskError {
    #[cfg(target_os = "linux")]
    if errno == rustix::io::Errno::INVAL {
        return DiskError::DirectIoUnsupported(format!(
            "{}: open with O_DIRECT failed with EINVAL ({errno})",
            path.display()
        ));
    }
    map_io_errno(errno, &format!("open {}", path.display()))
}

#[cfg(target_os = "macos")]
fn apply_macos_nocache(file: &File, path: &Path) -> Result<(), DiskError> {
    use std::os::fd::AsRawFd;

    let fd = file.as_raw_fd();
    loop {
        // SAFETY: `fd` is a valid open descriptor and `F_NOCACHE` expects one integer argument.
        let rc = unsafe { libc::fcntl(fd, libc::F_NOCACHE, 1) };
        if rc != -1 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(map_std_error(
            err,
            format!("fcntl(F_NOCACHE) {}", path.display()),
        ));
    }
}

#[cfg(windows)]
fn map_windows_create_error(err: io::Error, path: &Path) -> DiskError {
    const ERROR_INVALID_PARAMETER: i32 = 87;
    if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER) {
        return DiskError::DirectIoUnsupported(format!(
            "open {} with FILE_FLAG_NO_BUFFERING failed with ERROR_INVALID_PARAMETER ({ERROR_INVALID_PARAMETER}): {err}",
            path.display()
        ));
    }
    map_std_error(err, format!("open {}", path.display()))
}

fn map_std_error(err: io::Error, context: impl AsRef<str>) -> DiskError {
    let context = context.as_ref();
    if err.kind() == io::ErrorKind::PermissionDenied {
        DiskError::PermissionDenied(format!("{context}: {err}"))
    } else {
        DiskError::Io {
            os_code: err.raw_os_error(),
            message: format!("{context}: {err}"),
        }
    }
}

#[cfg(target_os = "linux")]
fn apply_nocow_best_effort(file: &File) {
    use std::os::fd::AsRawFd;

    const BTRFS_SUPER_MAGIC: u64 = 0x9123_683E;
    const FS_IOC_GETFLAGS: libc::c_ulong = 0x8008_6601;
    const FS_IOC_SETFLAGS: libc::c_ulong = 0x4008_6602;
    const FS_NOCOW_FL: libc::c_int = 0x0080_0000;

    let stat = match rustix::fs::fstatfs(file) {
        Ok(stat) => stat,
        Err(_) => return,
    };
    if (stat.f_type as u64) != BTRFS_SUPER_MAGIC {
        return;
    }

    let fd = file.as_raw_fd();
    let mut flags: libc::c_int = 0;
    // SAFETY: `fd` is a valid open file descriptor and `FS_IOC_GETFLAGS` writes one int into
    // the valid `flags` out pointer.
    let get_rc = unsafe { libc::ioctl(fd, FS_IOC_GETFLAGS as _, &mut flags) };
    if get_rc != 0 || (flags & FS_NOCOW_FL) != 0 {
        return;
    }
    let new_flags = flags | FS_NOCOW_FL;
    // SAFETY: `fd` is valid and `FS_IOC_SETFLAGS` reads one int from the valid `new_flags`.
    let _ = unsafe { libc::ioctl(fd, FS_IOC_SETFLAGS as _, &new_flags) };
}

#[cfg(windows)]
fn apply_disable_compression_best_effort(file: &File) {
    use core::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::FSCTL_SET_COMPRESSION;

    let handle = HANDLE(file.as_raw_handle());
    let compression: u16 = 0u16;
    // SAFETY: `handle` is valid while `file` is alive; the input buffer points to a valid u16
    // and `DeviceIoControl` is called synchronously with no output buffer.
    let _ = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_COMPRESSION,
            Some((&compression as *const u16).cast::<c_void>()),
            u32::try_from(std::mem::size_of::<u16>()).unwrap_or(2),
            None,
            0,
            None,
            None,
        )
    };
}

fn panic_paths() -> &'static Mutex<Vec<PanicPathEntry>> {
    PANIC_PATHS.get_or_init(|| Mutex::new(Vec::new()))
}

fn lock_panic_paths() -> std::sync::MutexGuard<'static, Vec<PanicPathEntry>> {
    match panic_paths().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn take_panic_paths_for(
    entries: &mut Vec<PanicPathEntry>,
    pid: u32,
    thread_id: std::thread::ThreadId,
) -> Vec<PathBuf> {
    let mut owned = Vec::new();
    entries.retain(|entry| {
        if entry.pid == pid && entry.thread_id == thread_id {
            owned.push(entry.path.clone());
            false
        } else {
            true
        }
    });
    owned
}

fn ensure_panic_hook() {
    PANIC_HOOK_INIT.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let pid = std::process::id();
            let thread_id = std::thread::current().id();
            let paths = {
                let mut entries = lock_panic_paths();
                take_panic_paths_for(&mut entries, pid, thread_id)
            };
            for path in paths {
                let _ = std::fs::remove_file(path);
            }
            previous(info);
        }));
    });
}

fn register_panic_path(path: &Path) {
    ensure_panic_hook();
    let entry = PanicPathEntry {
        pid: std::process::id(),
        thread_id: std::thread::current().id(),
        path: path.to_path_buf(),
    };
    let mut entries = lock_panic_paths();
    entries.push(entry);
}

fn unregister_panic_path(path: &Path) {
    let mut entries = lock_panic_paths();
    entries.retain(|entry| entry.path != path);
}

fn parse_orphan_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(".bench_")?.strip_suffix(".tmp")?;
    let (pid, nonce) = rest.split_once('_')?;
    if nonce.len() != 16 || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    pid.parse::<u32>().ok()
}

fn pid_guard_allows(pid: u32) -> bool {
    pid > 0 && pid <= i32::MAX as u32
}

fn process_is_alive(pid: u32) -> bool {
    if !pid_guard_allows(pid) {
        return false;
    }

    #[cfg(unix)]
    {
        // SAFETY: `pid` was validated as `1..=i32::MAX`, so signal 0 probes a single process
        // without sending a signal and cannot target a process group.
        let rc = unsafe { libc::kill(pid as i32, 0) };
        if rc == 0 {
            true
        } else {
            io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
        }
    }

    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{
            CloseHandle, ERROR_INVALID_PARAMETER, STILL_ACTIVE, WIN32_ERROR,
        };
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        // SAFETY: `pid` is nonzero and valid; only query access is requested.
        match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(handle) => {
                let mut code: u32 = 0;
                // SAFETY: `handle` is valid until `CloseHandle`; `&mut code` is a valid out ptr.
                let query = unsafe { GetExitCodeProcess(handle, &mut code) };
                // SAFETY: `handle` was returned by OpenProcess and is closed exactly once here.
                let _ = unsafe { CloseHandle(handle) };
                match query {
                    Ok(()) => code == STILL_ACTIVE.0 as u32,
                    // Conservatively treat an unqueryable PID as alive so its temp file is kept.
                    Err(_) => true,
                }
            }
            // ERROR_INVALID_PARAMETER means the PID does not exist; access-denied or other
            // errors may belong to a live elevated/protected process and must be treated alive.
            Err(error) => WIN32_ERROR::from_error(&error) != Some(ERROR_INVALID_PARAMETER),
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Remove orphaned `.bench_<pid>_<nonce>.tmp` files left by dead processes.
///
/// Live processes are never unlinked regardless of file age, so a long-running benchmark's
/// temp file cannot be removed by a concurrent sweep or by PID reuse assumptions.
pub fn sweep_orphans(dir: &Path) -> Result<usize, DiskError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|err| map_std_error(err, format!("read_dir {}", dir.display())))?;
    let current_pid = std::process::id();
    let mut removed = 0usize;

    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(pid) = parse_orphan_pid(name) else {
            continue;
        };
        if pid == current_pid {
            continue;
        }
        let path = entry.path();
        if !process_is_alive(pid) && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn workspace_test_dir(name: &str) -> io::Result<PathBuf> {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/bench-tests");
        let dir = base.join(format!("{name}-{}-{}", std::process::id(), next_nonce()));
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    #[test]
    fn required_space_formula_adds_ten_percent_or_128_mib() {
        assert_eq!(required_space_bytes(0), 128 * 1024 * 1024);
        assert_eq!(
            required_space_bytes(1024 * 1024 * 1024),
            1024 * 1024 * 1024 + 128 * 1024 * 1024
        );
        let size = 4 * 1024 * 1024 * 1024u64;
        assert_eq!(required_space_bytes(size), size + size / 10);
    }

    #[test]
    fn pid_guard_rejects_zero_and_values_above_i32_max() {
        assert!(!pid_guard_allows(0));
        assert!(!pid_guard_allows(i32::MAX as u32 + 1));
        assert!(!pid_guard_allows(u32::MAX));
        assert!(pid_guard_allows(1));
        assert!(pid_guard_allows(i32::MAX as u32));

        // Guard failures must return false without invoking kill(pid, 0).
        assert!(!process_is_alive(0));
        assert!(!process_is_alive(i32::MAX as u32 + 1));
        assert!(!process_is_alive(u32::MAX));
        assert!(process_is_alive(std::process::id()));
    }

    #[test]
    fn panic_path_cleanup_only_matches_current_pid_and_thread() {
        let current = PanicPathEntry {
            pid: std::process::id(),
            thread_id: std::thread::current().id(),
            path: PathBuf::from("/tmp/.bench_current.tmp"),
        };
        let other_pid = PanicPathEntry {
            pid: std::process::id().wrapping_add(1),
            thread_id: current.thread_id,
            path: PathBuf::from("/tmp/.bench_other_pid.tmp"),
        };
        let other_thread = PanicPathEntry {
            pid: current.pid,
            thread_id: std::thread::spawn(|| std::thread::current().id())
                .join()
                .unwrap_or(current.thread_id),
            path: PathBuf::from("/tmp/.bench_other_thread.tmp"),
        };
        if other_thread.thread_id == current.thread_id {
            // Extremely unlikely thread-id reuse; skip the thread distinction assertion.
            assert_eq!(other_thread.pid, current.pid);
        }
        let mut entries = vec![current.clone(), other_pid.clone(), other_thread.clone()];
        let taken = take_panic_paths_for(&mut entries, current.pid, current.thread_id);
        assert!(taken.contains(&current.path));
        assert!(!taken.contains(&other_pid.path));
        if other_thread.thread_id != current.thread_id {
            assert!(!taken.contains(&other_thread.path));
        }
        assert!(entries.iter().any(|entry| entry.path == other_pid.path));
    }

    #[test]
    fn sweep_orphans_removes_dead_files_and_keeps_live_files()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = workspace_test_dir("sweep")?;
        let pid = std::process::id();
        let dead_zero = dir.join(".bench_0_0000000000000001.tmp");
        let dead_large = dir.join(format!(
            ".bench_{}_0000000000000002.tmp",
            i32::MAX as u32 + 1
        ));
        let alive = dir.join(format!(".bench_{pid}_0000000000000003.tmp"));
        let old = dir.join(format!(".bench_{pid}_0000000000000004.tmp"));
        let malformed_pid = dir.join(".bench_notapid_x.tmp");
        let malformed_nonce = dir.join(format!(".bench_{pid}_notes.tmp"));
        let unrelated = dir.join("keep.tmp");

        for path in [
            &dead_zero,
            &dead_large,
            &alive,
            &old,
            &malformed_pid,
            &malformed_nonce,
            &unrelated,
        ] {
            std::fs::write(path, b"data")?;
        }

        let old_time = SystemTime::now()
            .checked_sub(Duration::from_secs(25 * 60 * 60))
            .unwrap_or(UNIX_EPOCH);
        let old_file = std::fs::OpenOptions::new().write(true).open(&old)?;
        old_file.set_times(std::fs::FileTimes::new().set_modified(old_time))?;
        drop(old_file);

        let removed = sweep_orphans(&dir)?;
        assert_eq!(removed, 2);
        assert!(!dead_zero.exists());
        assert!(!dead_large.exists());
        assert!(alive.exists());
        assert!(
            old.exists(),
            "live process temp files are never unlinked by age"
        );
        assert!(malformed_pid.exists());
        assert!(malformed_nonce.exists());
        assert!(unrelated.exists());

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn tempfile_uses_exclusive_unique_name_and_drop_unlinks()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = workspace_test_dir("create_drop")?;
        let first = match TempFile::create(&dir, 64 * 1024, DurabilityMode::Unbuffered) {
            Ok(temp) => temp,
            Err(DiskError::DirectIoUnsupported(_)) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Ok(());
            }
            Err(DiskError::InsufficientSpace { .. }) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Ok(());
            }
            Err(err) => panic!("unexpected TempFile::create error: {err}"),
        };
        let first_path = first.path().to_path_buf();
        let first_name = first_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        assert!(first_name.starts_with(&format!(".bench_{}_", std::process::id())));
        assert!(first_name.ends_with(".tmp"));
        assert!(first_path.is_file());

        let mut first = first;
        assert!(first.file_mut().is_ok());
        first.close_handle();
        assert!(matches!(first.file_mut(), Err(DiskError::Io { .. })));

        let second = match TempFile::create(&dir, 64 * 1024, DurabilityMode::Unbuffered) {
            Ok(temp) => temp,
            Err(DiskError::DirectIoUnsupported(_)) => {
                drop(first);
                let _ = std::fs::remove_dir_all(&dir);
                return Ok(());
            }
            Err(DiskError::InsufficientSpace { .. }) => {
                drop(first);
                let _ = std::fs::remove_dir_all(&dir);
                return Ok(());
            }
            Err(err) => panic!("unexpected second TempFile::create error: {err}"),
        };
        let second_path = second.path().to_path_buf();
        assert_ne!(first_path, second_path);
        assert!(second_path.is_file());

        drop(first);
        assert!(!first_path.exists());
        assert!(second_path.is_file());
        drop(second);
        assert!(!second_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn insufficient_space_is_reported_before_file_creation() {
        let dir = match workspace_test_dir("space") {
            Ok(dir) => dir,
            Err(err) => panic!("failed to create test dir: {err}"),
        };
        let result = TempFile::create(&dir, u64::MAX / 2, DurabilityMode::Unbuffered);
        assert!(matches!(result, Err(DiskError::InsufficientSpace { .. })));
        let leftovers = std::fs::read_dir(&dir)
            .map(|entries| entries.count())
            .unwrap_or(usize::MAX);
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn direct_io_einval_maps_to_direct_io_unsupported() {
        #[cfg(target_os = "linux")]
        {
            let err =
                map_direct_open_errno(rustix::io::Errno::INVAL, Path::new("/tmp/.bench_test.tmp"));
            match err {
                DiskError::DirectIoUnsupported(message) => {
                    assert!(message.contains("O_DIRECT"));
                }
                other => panic!("expected DirectIoUnsupported, got {other:?}"),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = Path::new("/tmp");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tmpfs_direct_open_is_reported_as_direct_io_unsupported() {
        const TMPFS_MAGIC: i64 = 0x0102_1994;
        for candidate in ["/dev/shm", "/tmp"] {
            let dir = Path::new(candidate);
            if !dir.is_dir() {
                continue;
            }
            let stat = match rustix::fs::statfs(dir) {
                Ok(stat) => stat,
                Err(_) => continue,
            };
            if stat.f_type as i64 != TMPFS_MAGIC {
                continue;
            }
            match TempFile::create(dir, 4_096, DurabilityMode::Unbuffered) {
                Err(DiskError::DirectIoUnsupported(_)) => return,
                Err(DiskError::InsufficientSpace { .. }) => continue,
                Ok(temp) => {
                    // Newer kernels support O_DIRECT on tmpfs; the EINVAL mapping is covered by
                    // the pure errno unit test above.
                    drop(temp);
                    return;
                }
                Err(other) => panic!("unexpected tmpfs error: {other}"),
            }
        }
    }
}
