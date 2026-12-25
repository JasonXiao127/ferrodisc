//! Linux threaded synchronous `O_DIRECT` `pread`/`pwrite` fallback engine.
//!
//! The engine opens the existing benchmark file with `O_RDWR | O_DIRECT` (plus `O_DSYNC` only
//! for `DurabilityMode::WriteThrough`), never truncating it. Before issuing I/O it queries
//! `STATX_DIOALIGN` and rejects configurations whose block size or shared pool alignment cannot
//! satisfy the filesystem's direct-I/O requirements.
//!
//! Read destinations use an `AlignedBuf`; writes are zero-copy from the shared `BufferPool` using
//! `BufferPool::block_offset(block_size, seq, thread_id)`. The read/write mix is deterministic:
//! operation sequence `seq` is a read when `seq % 100 < read_percent`. Each operation runs to
//! completion synchronously; `EINTR`/`EAGAIN` retry the full operation, and any transfer shorter
//! than `block_size_bytes` is reported as an I/O error. Because synchronous calls complete before
//! returning, the kernel retains no buffer reference after the call.

use super::{IoCompletion, PhaseEngine, WorkerContext};
use crate::aligned_buf::AlignedBuf;
use crate::buffer_pool::BufferPool;
use ferrodisc_core::{DiskError, DurabilityMode};
use rustix::fs::{AtFlags, Mode, OFlags, StatxFlags};
use rustix::io::Errno;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Default)]
pub struct LinuxPreadEngine;

impl LinuxPreadEngine {
    pub fn new() -> Self {
        Self
    }
}

impl PhaseEngine for LinuxPreadEngine {
    fn engine_name(&self) -> &'static str {
        "linux-pread-fallback"
    }

    fn run_worker(&self, ctx: &mut WorkerContext<'_>) -> Result<(), DiskError> {
        let result = run_pread_worker(ctx);
        ctx.sink.flush();
        result
    }
}

#[derive(Debug)]
pub(crate) struct PreparedDirectIo {
    pub fd: OwnedFd,
    pub mem_align: usize,
}

fn run_pread_worker(ctx: &mut WorkerContext<'_>) -> Result<(), DiskError> {
    let spec = ctx.spec;
    if spec.block_size_bytes == 0 {
        return Err(DiskError::InvalidConfig(
            "linux pread engine requires block_size_bytes > 0".to_string(),
        ));
    }
    if spec.read_percent > 100 {
        return Err(DiskError::InvalidConfig(format!(
            "linux pread engine requires read_percent <= 100, got {}",
            spec.read_percent
        )));
    }
    let block_size = usize::try_from(spec.block_size_bytes).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "block_size_bytes does not fit usize: {}",
            spec.block_size_bytes
        ))
    })?;
    let base_align = usize::try_from(ctx.config.alignment_bytes).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "alignment_bytes does not fit usize: {}",
            ctx.config.alignment_bytes
        ))
    })?;
    if base_align == 0 {
        return Err(DiskError::InvalidConfig(
            "alignment_bytes must be > 0".to_string(),
        ));
    }
    let needs_write = spec.read_percent < 100;
    let prepared = prepare_direct_io(
        ctx.path,
        ctx.config.durability,
        base_align,
        ctx.pool.as_ref(),
        block_size,
        needs_write,
    )?;
    let mem_align = prepared.mem_align;
    let fd = prepared.fd;
    let mut read_buf = if spec.read_percent > 0 {
        Some(AlignedBuf::new(block_size, base_align, mem_align)?)
    } else {
        None
    };
    let thread_id = u64::try_from(ctx.thread_id).unwrap_or(u64::MAX);
    let mut seq = 0u64;

    while !ctx.is_cancelled() && !ctx.is_past_deadline() {
        let offset = ctx.workload.next_offset();
        let is_read = (seq % 100) < u64::from(spec.read_percent);
        let started_at = Instant::now();
        let transferred = loop {
            let op_result = if is_read {
                let Some(buf) = read_buf.as_mut() else {
                    return Err(DiskError::InvalidConfig(
                        "read buffer was not allocated for a read workload".to_string(),
                    ));
                };
                rustix::io::pread(&fd, buf.as_mut_slice(), offset)
            } else {
                let slice = ctx.pool.block_slice(block_size, seq, thread_id);
                rustix::io::pwrite(&fd, slice, offset)
            };
            match op_result {
                Ok(count) => break count,
                Err(errno) if errno == Errno::INTR || errno == Errno::AGAIN => continue,
                Err(errno) => {
                    let op = if is_read { "pread" } else { "pwrite" };
                    return Err(map_errno(
                        errno,
                        &format!("{op} at offset {offset} on {}", ctx.path.display()),
                    ));
                }
            }
        };
        if transferred != block_size {
            let op = if is_read { "pread" } else { "pwrite" };
            return Err(DiskError::Io {
                os_code: None,
                message: format!(
                    "short {op} on {} at {offset}: expected {block_size} B, got {transferred} B",
                    ctx.path.display()
                ),
            });
        }
        let completed_at = Instant::now();
        let latency_ns = duration_ns(started_at, completed_at);
        let bytes = u64::try_from(transferred).unwrap_or(u64::MAX);
        ctx.sink.record(IoCompletion {
            completed_at,
            latency_ns,
            bytes,
            is_write: !is_read,
        });
        seq = seq.wrapping_add(1);
    }
    Ok(())
}

fn open_direct_file(path: &Path, durability: DurabilityMode) -> Result<OwnedFd, DiskError> {
    let mut flags = OFlags::RDWR | OFlags::DIRECT | OFlags::CLOEXEC;
    if durability == DurabilityMode::WriteThrough {
        flags |= OFlags::DSYNC;
    }
    match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => Ok(fd),
        Err(errno) => {
            let context = format!("open {} with O_DIRECT", path.display());
            if errno == Errno::INVAL {
                Err(DiskError::DirectIoUnsupported(format!(
                    "{context}: {errno}"
                )))
            } else {
                Err(map_errno(errno, &context))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct DioAlignment {
    mem_align: usize,
    offset_align: usize,
}

fn query_dio_alignment(path: &Path) -> Result<DioAlignment, DiskError> {
    let stat = match rustix::fs::statx(
        rustix::fs::CWD,
        path,
        AtFlags::empty(),
        StatxFlags::DIOALIGN,
    ) {
        Ok(stat) => stat,
        Err(errno) if is_statx_unsupported(errno) => return Ok(DioAlignment::default()),
        Err(errno) => {
            return Err(map_errno(
                errno,
                &format!("statx DIOALIGN on {}", path.display()),
            ));
        }
    };
    if (stat.stx_mask & StatxFlags::DIOALIGN.bits()) == 0 {
        return Ok(DioAlignment::default());
    }
    Ok(DioAlignment {
        mem_align: usize::try_from(stat.stx_dio_mem_align).unwrap_or(usize::MAX),
        offset_align: usize::try_from(stat.stx_dio_offset_align).unwrap_or(usize::MAX),
    })
}

fn is_statx_unsupported(errno: Errno) -> bool {
    errno == Errno::NOSYS
        || errno == Errno::OPNOTSUPP
        || errno == Errno::NOTSUP
        || errno == Errno::INVAL
}

/// Open the direct-I/O file and validate it against `STATX_DIOALIGN` for the configured block
/// size and buffer pool. Returns the open descriptor and the reported memory alignment (0 when
/// the filesystem did not report a requirement).
pub(crate) fn prepare_direct_io(
    path: &Path,
    durability: DurabilityMode,
    base_align: usize,
    pool: &BufferPool,
    block_size: usize,
    needs_write: bool,
) -> Result<PreparedDirectIo, DiskError> {
    if block_size == 0 {
        return Err(DiskError::InvalidConfig(
            "direct I/O requires block_size_bytes > 0".to_string(),
        ));
    }
    if base_align == 0 {
        return Err(DiskError::InvalidConfig(
            "direct I/O requires alignment_bytes > 0".to_string(),
        ));
    }
    if pool.len() < block_size {
        return Err(DiskError::InvalidConfig(format!(
            "buffer pool ({} B) is smaller than block size ({block_size} B)",
            pool.len()
        )));
    }
    let fd = open_direct_file(path, durability)?;
    let dio = query_dio_alignment(path)?;
    if dio.offset_align > 0 && !block_size.is_multiple_of(dio.offset_align) {
        return Err(DiskError::DirectIoUnsupported(format!(
            "STATX_DIOALIGN {} B offset alignment on {} not met by block_size {block_size} B",
            dio.offset_align,
            path.display()
        )));
    }
    if needs_write && dio.mem_align > 0 {
        let pool_base = pool.as_ptr() as usize;
        if !block_size.is_multiple_of(dio.mem_align) || !pool_base.is_multiple_of(dio.mem_align) {
            return Err(DiskError::DirectIoUnsupported(format!(
                "STATX_DIOALIGN {} B memory alignment on {} not met by pool/block {block_size} B",
                dio.mem_align,
                path.display()
            )));
        }
    }
    Ok(PreparedDirectIo {
        fd,
        mem_align: dio.mem_align,
    })
}

pub(crate) fn duration_ns(started_at: Instant, completed_at: Instant) -> u64 {
    u64::try_from(
        completed_at
            .saturating_duration_since(started_at)
            .as_nanos(),
    )
    .unwrap_or(u64::MAX)
}

pub(crate) fn map_errno_code(raw: i32, context: &str) -> DiskError {
    let err = std::io::Error::from_raw_os_error(raw);
    if raw == libc::EACCES || raw == libc::EPERM {
        DiskError::PermissionDenied(format!("{context}: {err}"))
    } else if raw == libc::ENODEV || raw == libc::ENXIO {
        DiskError::DeviceDisconnected(format!("{context}: {err}"))
    } else {
        DiskError::Io {
            os_code: Some(raw),
            message: format!("{context}: {err}"),
        }
    }
}

pub(crate) fn map_io_error(err: &std::io::Error, context: &str) -> DiskError {
    match err.raw_os_error() {
        Some(raw) => map_errno_code(raw, context),
        None => {
            if err.kind() == std::io::ErrorKind::PermissionDenied {
                DiskError::PermissionDenied(format!("{context}: {err}"))
            } else {
                DiskError::Io {
                    os_code: None,
                    message: format!("{context}: {err}"),
                }
            }
        }
    }
}

fn map_errno(errno: Errno, context: &str) -> DiskError {
    map_errno_code(errno.raw_os_error(), context)
}
