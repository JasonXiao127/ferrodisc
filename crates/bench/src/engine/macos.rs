//! macOS Tier 2 `F_NOCACHE` benchmark engine using synchronous `pread`/`pwrite`.
//!
//! macOS has no `O_DIRECT`. This engine opens the existing benchmark file read+write without
//! truncation, disables unified-buffer-cache data caching with `fcntl(fd, F_NOCACHE, 1)`, and
//! issues synchronous `pread`/`pwrite` calls with 16 KiB-aligned buffers. Durability barriers use
//! `fcntl(fd, F_FULLFSYNC)`.
//!
//! Alignment: read buffers are allocated with `AlignedBuf` at an alignment of at least
//! `PLATFORM_MIN_ALIGNMENT` (16 KiB on macOS); the shared `BufferPool` is also at least 16 KiB
//! aligned. File offsets come from `WorkerContext::workload` and are multiples of
//! `block_size_bytes`. Because `F_NOCACHE` does not require `O_DIRECT`-style alignment, smaller
//! power-of-two block sizes remain block-aligned while blocks of 16 KiB or more are also 16 KiB
//! aligned.
//!
//! Drain safety: each `pread`/`pwrite` syscall completes synchronously before returning; the
//! kernel retains no outstanding DMA reference to the buffer after the syscall. The read buffer
//! lives for the whole worker loop, and the pool write slice stays alive across `pwrite`, so no
//! asynchronous drain guard is required for this Tier 2 stub.
//!
//! Durability policy: in `DurabilityMode::WriteThrough`, `F_FULLFSYNC` runs after every write;
//! otherwise `F_FULLFSYNC` runs once before returning from a worker that performed writes.
//!
//! This synchronous stub issues one request at a time per worker thread (`queue_depth` collapses
//! to one in-flight synchronous operation per thread).

use super::{IoCompletion, PhaseEngine, WorkerContext};
use crate::aligned_buf::{AlignedBuf, PLATFORM_MIN_ALIGNMENT};
use ferrodisc_core::{DiskError, DurabilityMode};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Default)]
pub struct MacosEngine;

impl MacosEngine {
    pub fn new() -> Self {
        Self
    }
}

impl PhaseEngine for MacosEngine {
    fn engine_name(&self) -> &'static str {
        "macos"
    }

    fn run_worker(&self, ctx: &mut WorkerContext<'_>) -> Result<(), DiskError> {
        let path = ctx.path;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|err| map_io_error(err, format!("open {}", path.display())))?;
        let fd = file.as_raw_fd();
        set_nocache(fd, path)?;
        let outcome = run_io_loop(ctx, fd, path);
        ctx.sink.flush();
        outcome
    }
}

fn run_io_loop(ctx: &mut WorkerContext<'_>, fd: RawFd, path: &Path) -> Result<(), DiskError> {
    let spec = ctx.spec;
    if spec.block_size_bytes == 0 {
        return Err(DiskError::InvalidConfig(
            "macos engine requires block_size_bytes > 0".to_string(),
        ));
    }
    if spec.read_percent > 100 {
        return Err(DiskError::InvalidConfig(format!(
            "macos engine requires read_percent <= 100, got {}",
            spec.read_percent
        )));
    }
    let block_size = usize::try_from(spec.block_size_bytes).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "block_size_bytes does not fit usize: {}",
            spec.block_size_bytes
        ))
    })?;
    let block_bytes = u64::from(spec.block_size_bytes);
    let config_alignment = usize::try_from(ctx.config.alignment_bytes).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "alignment_bytes does not fit usize: {}",
            ctx.config.alignment_bytes
        ))
    })?;
    let alignment = config_alignment.max(PLATFORM_MIN_ALIGNMENT);
    let pool = ctx.pool.as_ref();
    if pool.len() < block_size {
        return Err(DiskError::InvalidConfig(format!(
            "buffer pool ({} B) is smaller than block_size_bytes ({block_size} B)",
            pool.len()
        )));
    }
    let durability = ctx.config.durability;
    let thread_id = u64::try_from(ctx.thread_id).unwrap_or(u64::MAX);
    let mut read_buf = if spec.read_percent > 0 {
        Some(AlignedBuf::new(block_size, alignment, alignment)?)
    } else {
        None
    };
    let mut seq = 0u64;
    let mut wrote_any = false;

    while !ctx.is_cancelled() && !ctx.is_past_deadline() {
        let offset = ctx.workload.next_offset();
        let is_write = select_write(spec.read_percent, seq, thread_id);
        let started_at = Instant::now();
        if is_write {
            let src = pool.block_slice(block_size, seq, thread_id);
            if src.len() != block_size {
                return Err(DiskError::InvalidConfig(format!(
                    "buffer pool slice ({} B) is smaller than block_size_bytes ({block_size} B)",
                    src.len()
                )));
            }
            pwrite_block(fd, src, offset, path)?;
            if durability == DurabilityMode::WriteThrough {
                fullfsync(fd, path)?;
            }
            wrote_any = true;
        } else {
            let Some(buffer) = read_buf.as_mut() else {
                return Err(DiskError::InvalidConfig(
                    "macos read buffer missing for read workload".to_string(),
                ));
            };
            pread_block(fd, buffer.as_mut_slice(), offset, path)?;
        }
        let completed_at = Instant::now();
        let latency_ns = u64::try_from(
            completed_at
                .saturating_duration_since(started_at)
                .as_nanos(),
        )
        .unwrap_or(u64::MAX);
        ctx.sink.record(IoCompletion {
            completed_at,
            latency_ns,
            bytes: block_bytes,
            is_write,
        });
        seq = seq.wrapping_add(1);
    }

    if wrote_any && durability != DurabilityMode::WriteThrough {
        fullfsync(fd, path)?;
    }
    Ok(())
}

/// Deterministic read/write mix: 100 = read-only, 0 = write-only, otherwise a staggered cycle.
fn select_write(read_percent: u8, seq: u64, thread_id: u64) -> bool {
    if read_percent == 0 {
        return true;
    }
    if read_percent >= 100 {
        return false;
    }
    let slot = seq.wrapping_add(thread_id) % 100;
    slot >= u64::from(read_percent)
}

fn set_nocache(fd: RawFd, path: &Path) -> Result<(), DiskError> {
    loop {
        // SAFETY: `fd` is a valid open file descriptor for the duration of this call, and
        // `F_NOCACHE` expects a single integer argument passed as a C variadic `int`.
        let rc = unsafe { libc::fcntl(fd, libc::F_NOCACHE, 1) };
        if rc != -1 {
            return Ok(());
        }
        let errno = last_errno();
        if errno == libc::EINTR {
            continue;
        }
        return Err(DiskError::Io {
            os_code: Some(errno),
            message: format!(
                "fcntl(F_NOCACHE) on {}: {}",
                path.display(),
                io::Error::from_raw_os_error(errno)
            ),
        });
    }
}

fn fullfsync(fd: RawFd, path: &Path) -> Result<(), DiskError> {
    loop {
        // SAFETY: `fd` is a valid open file descriptor for the duration of this call, and
        // `F_FULLFSYNC` takes no third argument.
        let rc = unsafe { libc::fcntl(fd, libc::F_FULLFSYNC) };
        if rc == 0 {
            return Ok(());
        }
        let errno = last_errno();
        if errno == libc::EINTR {
            continue;
        }
        return Err(DiskError::Io {
            os_code: Some(errno),
            message: format!(
                "fcntl(F_FULLFSYNC) on {}: {}",
                path.display(),
                io::Error::from_raw_os_error(errno)
            ),
        });
    }
}

fn pread_block(fd: RawFd, buf: &mut [u8], offset: u64, path: &Path) -> Result<(), DiskError> {
    let offset = off_t_from_u64(offset, path, "pread")?;
    let expected = buf.len();
    let dst = buf.as_mut_ptr().cast::<libc::c_void>();
    loop {
        // SAFETY: `fd` is open for reading and alive for this call; `dst` points to `expected`
        // writable bytes in `buf`, and `offset` is a valid file offset within `off_t`.
        // `pread` completes synchronously and does not alter the seek offset.
        let rc = unsafe { libc::pread(fd, dst, expected, offset) };
        if rc >= 0 {
            let transferred = usize::try_from(rc).map_err(|_| DiskError::Io {
                os_code: None,
                message: format!("pread {} returned invalid count {rc}", path.display()),
            })?;
            if transferred != expected {
                return Err(short_transfer_error(
                    "pread",
                    path,
                    offset,
                    expected,
                    transferred,
                ));
            }
            return Ok(());
        }
        let errno = last_errno();
        if errno == libc::EINTR || errno == libc::EAGAIN {
            continue;
        }
        return Err(map_errno(errno, &format!("pread {}", path.display())));
    }
}

fn pwrite_block(fd: RawFd, buf: &[u8], offset: u64, path: &Path) -> Result<(), DiskError> {
    let offset = off_t_from_u64(offset, path, "pwrite")?;
    let expected = buf.len();
    let src = buf.as_ptr().cast::<libc::c_void>();
    loop {
        // SAFETY: `fd` is open for writing and alive for this call; `src` points to `expected`
        // readable bytes in `buf`, and `offset` is a valid file offset within `off_t`.
        // `pwrite` completes synchronously and does not alter the seek offset.
        let rc = unsafe { libc::pwrite(fd, src, expected, offset) };
        if rc >= 0 {
            let transferred = usize::try_from(rc).map_err(|_| DiskError::Io {
                os_code: None,
                message: format!("pwrite {} returned invalid count {rc}", path.display()),
            })?;
            if transferred != expected {
                return Err(short_transfer_error(
                    "pwrite",
                    path,
                    offset,
                    expected,
                    transferred,
                ));
            }
            return Ok(());
        }
        let errno = last_errno();
        if errno == libc::EINTR || errno == libc::EAGAIN {
            continue;
        }
        return Err(map_errno(errno, &format!("pwrite {}", path.display())));
    }
}

fn short_transfer_error(
    op: &str,
    path: &Path,
    offset: libc::off_t,
    expected: usize,
    transferred: usize,
) -> DiskError {
    DiskError::Io {
        os_code: None,
        message: format!(
            "{op} {} at offset {offset}: expected {expected} B, got {transferred} B",
            path.display()
        ),
    }
}

fn off_t_from_u64(offset: u64, path: &Path, op: &str) -> Result<libc::off_t, DiskError> {
    libc::off_t::try_from(offset).map_err(|_| DiskError::Io {
        os_code: None,
        message: format!("{op} offset {offset} exceeds off_t on {}", path.display()),
    })
}

fn last_errno() -> i32 {
    io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}

fn map_io_error(err: io::Error, context: impl AsRef<str>) -> DiskError {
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

fn map_errno(errno: i32, context: &str) -> DiskError {
    let err = io::Error::from_raw_os_error(errno);
    if errno == libc::EACCES || errno == libc::EPERM {
        DiskError::PermissionDenied(format!("{context}: {err}"))
    } else {
        DiskError::Io {
            os_code: Some(errno),
            message: format!("{context}: {err}"),
        }
    }
}
