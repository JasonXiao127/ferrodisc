//! Linux `io_uring` direct-I/O benchmark engine.
//!
//! Each worker call creates one `IoUring` sized to the next power of two >= `queue_depth` and
//! opens the benchmark file with `O_RDWR | O_DIRECT` (adding `O_DSYNC` only for
//! `DurabilityMode::WriteThrough`). `STATX_DIOALIGN` is validated before any I/O is issued; if
//! the ring setup itself fails with `ENOSYS`, `EPERM`, or `EINVAL`, or the ring lacks the
//! `IORING_FEAT_EXT_ARG` feature needed for the timed wait, that worker call delegates to
//! [`LinuxPreadEngine`] and the engine latches `"linux-pread-fallback"` in `engine_name()`.
//!
//! Up to `queue_depth` requests are kept in flight, using distinct tracking slots. Each
//! completion's `user_data` encodes the slot index and the `is_warmup` tag. Reads target aligned
//! slices of an `AlignedBuf` owned by the worker; writes are zero-copy from the shared
//! `BufferPool` via `BufferPool::block_offset(block_size, seq, thread_id)`. A per-worker pool
//! block bitmap ensures the worker never reuses a pool slot while one of its own in-flight
//! writes still references it (in-flight writes are bounded by both `queue_depth` and the pool
//! block count, which may be smaller than `queue_depth`).
//!
//! Waiting uses `submit_with_args(1, &SubmitArgs::new().timespec(&ts))` with a 50 ms timeout
//! only when `in_flight > 0 && ring.completion().is_empty()`; otherwise queued SQEs are sent with
//! a plain `submit()`. `-ETIME`/`-EINTR` are benign wakeups and `-EAGAIN` is retried on the next
//! iteration. Every completion is checked: `res <= 0` maps `-res` to an errno, and a positive
//! result must equal `block_size_bytes`.
//!
//! DMA drain safety: `DrainGuard` owns the ring, tracking slots, pool-slot bitmap, aligned read
//! storage, and a cloned `Arc<BufferPool>` handle. Its `Drop` runs before those fields are
//! dropped. Normal shutdown drains all in-flight completions (recording them through the sink);
//! if draining is wedged for >5 s, or the ring cannot make progress, the guard `mem::forget`s the
//! ring, read storage, slot metadata, and pool handle instead of freeing memory the kernel might
//! still reference, and signals pool abandonment to the runner.

use super::linux_pread::{
    LinuxPreadEngine, duration_ns, map_errno_code, map_io_error, prepare_direct_io,
};
use super::{CompletionSink, IoCompletion, PhaseEngine, WorkerContext};
use crate::aligned_buf::AlignedBuf;
use crate::buffer_pool::BufferPool;
use ferrodisc_core::DiskError;
use io_uring::types::{SubmitArgs, Timespec};
use io_uring::{IoUring, opcode, types};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const RING_WAIT_NS: u32 = 50_000_000;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const WARMUP_TAG_BIT: u64 = 1u64 << 63;
const SLOT_INDEX_MASK: u64 = !WARMUP_TAG_BIT;

#[derive(Debug)]
pub struct LinuxUringEngine {
    fallback_used: AtomicBool,
}

impl Default for LinuxUringEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxUringEngine {
    pub fn new() -> Self {
        Self {
            fallback_used: AtomicBool::new(false),
        }
    }
}

impl PhaseEngine for LinuxUringEngine {
    fn engine_name(&self) -> &'static str {
        if self.fallback_used.load(Ordering::Relaxed) {
            "linux-pread-fallback"
        } else {
            "linux-io_uring"
        }
    }

    fn run_worker(&self, ctx: &mut WorkerContext<'_>) -> Result<(), DiskError> {
        if self.fallback_used.load(Ordering::Relaxed) {
            return LinuxPreadEngine::new().run_worker(ctx);
        }
        let entries = ring_entries(ctx.spec.queue_depth)?;
        let ring = match IoUring::new(entries) {
            Ok(ring) => ring,
            Err(err) if is_setup_fallback(&err) => {
                self.fallback_used.store(true, Ordering::Relaxed);
                return LinuxPreadEngine::new().run_worker(ctx);
            }
            Err(err) => return Err(map_io_error(&err, "create io_uring")),
        };
        if !ring.params().is_feature_ext_arg() {
            self.fallback_used.store(true, Ordering::Relaxed);
            return LinuxPreadEngine::new().run_worker(ctx);
        }
        let result = run_uring_worker(ctx, ring);
        ctx.sink.flush();
        result
    }
}

fn ring_entries(queue_depth: u32) -> Result<u32, DiskError> {
    queue_depth
        .max(1)
        .checked_next_power_of_two()
        .ok_or_else(|| {
            DiskError::InvalidConfig(format!("io_uring queue_depth {queue_depth} is too large"))
        })
}

fn is_setup_fallback(err: &std::io::Error) -> bool {
    err.raw_os_error()
        .is_some_and(|code| code == libc::ENOSYS || code == libc::EPERM || code == libc::EINVAL)
}

fn is_benign_uring_error(code: Option<i32>) -> bool {
    // -ETIME and -EINTR are benign wakeups; -EAGAIN is retried on the next loop iteration.
    code.is_some_and(|code| code == libc::ETIME || code == libc::EINTR || code == libc::EAGAIN)
}

fn check_uring_syscall(result: std::io::Result<usize>, context: &str) -> Result<(), DiskError> {
    match result {
        Ok(_) => Ok(()),
        Err(err) if is_benign_uring_error(err.raw_os_error()) => Ok(()),
        Err(err) => Err(map_io_error(&err, context)),
    }
}

fn encode_user_data(slot_idx: usize, is_warmup: bool) -> u64 {
    let slot = u64::try_from(slot_idx).unwrap_or(u64::MAX) & SLOT_INDEX_MASK;
    let tag = if is_warmup { WARMUP_TAG_BIT } else { 0 };
    slot | tag
}

fn decode_user_data(user_data: u64) -> (usize, bool) {
    let slot = usize::try_from(user_data & SLOT_INDEX_MASK).unwrap_or(usize::MAX);
    let is_warmup = (user_data & WARMUP_TAG_BIT) != 0;
    (slot, is_warmup)
}

#[derive(Debug, Clone, Copy)]
struct InFlight {
    submitted_at: Instant,
    is_write: bool,
    pool_block: Option<usize>,
    offset: u64,
}

struct DrainGuard {
    ring: Option<IoUring>,
    slots: Vec<Option<InFlight>>,
    free_slots: Vec<usize>,
    pool_in_flight: Vec<bool>,
    pool: Option<Arc<BufferPool>>,
    pool_abandoned: Arc<AtomicBool>,
    read_storage: Option<AlignedBuf>,
    read_stride: usize,
    block_size: usize,
    next_seq: u64,
    in_flight: usize,
    abandoned: bool,
}

impl DrainGuard {
    fn completion_is_empty(&mut self) -> Option<bool> {
        let ring = self.ring.as_mut()?;
        let cq = ring.completion();
        Some(cq.is_empty())
    }

    fn submission_has_queued(&mut self) -> Option<bool> {
        let ring = self.ring.as_mut()?;
        let sq = ring.submission();
        Some(!sq.is_empty())
    }

    fn run_loop(&mut self, ctx: &mut WorkerContext<'_>, raw_fd: RawFd) -> Result<(), DiskError> {
        loop {
            let _ = self.reap_completions(Some(ctx.is_warmup), Some(&mut *ctx.sink))?;
            if ctx.is_cancelled() || ctx.is_past_deadline() {
                return Ok(());
            }
            self.fill_submissions(ctx, raw_fd)?;
            if ctx.is_cancelled() || ctx.is_past_deadline() {
                return Ok(());
            }

            let Some(cq_empty) = self.completion_is_empty() else {
                return Ok(());
            };
            if self.in_flight > 0 && cq_empty {
                let Some(ring) = self.ring.as_ref() else {
                    return Ok(());
                };
                check_uring_syscall(submit_and_wait_timeout(ring), "io_uring submit_and_wait")?;
            } else {
                let Some(has_queued) = self.submission_has_queued() else {
                    return Ok(());
                };
                if has_queued {
                    let Some(ring) = self.ring.as_ref() else {
                        return Ok(());
                    };
                    check_uring_syscall(ring.submit(), "io_uring submit")?;
                }
            }
        }
    }

    fn fill_submissions(
        &mut self,
        ctx: &mut WorkerContext<'_>,
        raw_fd: RawFd,
    ) -> Result<(), DiskError> {
        let thread_id = u64::try_from(ctx.thread_id).unwrap_or(u64::MAX);
        let Some(ring) = self.ring.as_mut() else {
            return Ok(());
        };
        let mut queue = ring.submission();
        while !self.free_slots.is_empty() && self.in_flight < self.slots.len() {
            if ctx.is_cancelled() || ctx.is_past_deadline() || queue.is_full() {
                break;
            }
            let seq = self.next_seq;
            let is_read = (seq % 100) < u64::from(ctx.spec.read_percent);
            let pool_block = if is_read {
                None
            } else {
                let pool_offset = ctx.pool.block_offset(self.block_size, seq, thread_id);
                let block = pool_offset / self.block_size;
                if block >= self.pool_in_flight.len() {
                    return Err(DiskError::InvalidConfig(format!(
                        "computed pool block {block} out of range for {} blocks",
                        self.pool_in_flight.len()
                    )));
                }
                if self.pool_in_flight[block] {
                    break;
                }
                Some(block)
            };
            let Some(slot_idx) = self.free_slots.pop() else {
                break;
            };
            let offset = ctx.workload.next_offset();
            let user_data = encode_user_data(slot_idx, ctx.is_warmup);
            let entry = if is_read {
                let Some(storage) = self.read_storage.as_ref() else {
                    return Err(DiskError::InvalidConfig(
                        "read buffer storage was not allocated for a read workload".to_string(),
                    ));
                };
                let slot_offset = slot_idx.checked_mul(self.read_stride).ok_or_else(|| {
                    DiskError::InvalidConfig("read slot offset overflow".to_string())
                })?;
                if slot_offset
                    .checked_add(self.block_size)
                    .is_none_or(|end| end > storage.len())
                {
                    return Err(DiskError::InvalidConfig(
                        "read slot exceeds allocated read buffer storage".to_string(),
                    ));
                }
                // SAFETY: `slot_offset + block_size <= storage.len()`, the storage allocation is
                // sized for all slots and aligned, and the pointer remains valid until the drain
                // guard finishes draining or leaks the storage rather than freeing it.
                let slot_ptr = unsafe { storage.raw_mut_ptr().add(slot_offset) };
                opcode::Read::new(types::Fd(raw_fd), slot_ptr, ctx.spec.block_size_bytes)
                    .offset(offset)
                    .build()
                    .user_data(user_data)
            } else {
                let slice = ctx.pool.block_slice(self.block_size, seq, thread_id);
                if slice.len() != self.block_size {
                    return Err(DiskError::InvalidConfig(format!(
                        "buffer pool slice ({} B) is smaller than block size ({} B)",
                        slice.len(),
                        self.block_size
                    )));
                }
                opcode::Write::new(types::Fd(raw_fd), slice.as_ptr(), ctx.spec.block_size_bytes)
                    .offset(offset)
                    .build()
                    .user_data(user_data)
            };
            // SAFETY: the SQE references either an aligned read slot owned by `read_storage` or a
            // read-only slice of the shared `BufferPool`; both allocations stay alive until the
            // drain guard has drained or forgotten all in-flight requests.
            let push_result = unsafe { queue.push(&entry) };
            if push_result.is_err() {
                self.free_slots.push(slot_idx);
                break;
            }
            self.slots[slot_idx] = Some(InFlight {
                submitted_at: Instant::now(),
                is_write: !is_read,
                pool_block,
                offset,
            });
            if let Some(block) = pool_block {
                self.pool_in_flight[block] = true;
            }
            self.in_flight += 1;
            self.next_seq = seq.wrapping_add(1);
        }
        Ok(())
    }

    fn reap_completions(
        &mut self,
        expected_warmup: Option<bool>,
        mut sink: Option<&mut dyn CompletionSink>,
    ) -> Result<usize, DiskError> {
        let expected_bytes = i32::try_from(self.block_size).map_err(|_| {
            DiskError::InvalidConfig(format!("block size {} does not fit i32", self.block_size))
        })?;
        let Some(ring) = self.ring.as_mut() else {
            return Ok(0);
        };
        let mut reaped = 0usize;
        let cq = ring.completion();
        for cqe in cq {
            reaped += 1;
            let user_data = cqe.user_data();
            let (slot_idx, tagged_warmup) = decode_user_data(user_data);
            let strict = sink.is_some();
            let slot = if slot_idx < self.slots.len() {
                self.slots[slot_idx].take()
            } else {
                None
            };
            let Some(slot) = slot else {
                if strict {
                    return Err(DiskError::Io {
                        os_code: None,
                        message: format!(
                            "io_uring invalid/idle slot {slot_idx} (user_data {user_data:#x})"
                        ),
                    });
                }
                continue;
            };
            self.in_flight = self.in_flight.saturating_sub(1);
            self.free_slots.push(slot_idx);
            let pool_in_flight = &mut self.pool_in_flight;
            if let Some(in_use) = slot
                .pool_block
                .and_then(|block| pool_in_flight.get_mut(block))
            {
                *in_use = false;
            }
            if expected_warmup.is_some_and(|expected| expected != tagged_warmup) {
                return Err(DiskError::Io {
                    os_code: None,
                    message: format!(
                        "io_uring warmup tag mismatch: expected {:?}, got {tagged_warmup}",
                        expected_warmup
                    ),
                });
            }
            let result = cqe.result();
            if let Some(recorder) = sink.as_mut() {
                let op = if slot.is_write { "write" } else { "read" };
                if result < 0 {
                    let os_code = result.saturating_neg();
                    return Err(map_errno_code(
                        os_code,
                        &format!(
                            "io_uring {op} at offset {} (cqe result {result})",
                            slot.offset
                        ),
                    ));
                }
                if result == 0 || result != expected_bytes {
                    return Err(DiskError::Io {
                        os_code: None,
                        message: format!(
                            "io_uring {op} at {} returned {result} B, expected {expected_bytes} B",
                            slot.offset
                        ),
                    });
                }
                let completed_at = Instant::now();
                let latency_ns = duration_ns(slot.submitted_at, completed_at);
                let bytes = u64::try_from(result).unwrap_or(u64::MAX);
                recorder.record(IoCompletion {
                    completed_at,
                    latency_ns,
                    bytes,
                    is_write: slot.is_write,
                });
            }
        }
        Ok(reaped)
    }

    fn abandon(&mut self) {
        if self.abandoned {
            return;
        }
        self.abandoned = true;
        self.in_flight = 0;
        self.pool_abandoned.store(true, Ordering::Release);
        if let Some(pool) = self.pool.take() {
            // Leak our `Arc<BufferPool>` clone so the allocation backing in-flight writes is
            // never freed while the kernel may still reference it.
            std::mem::forget(pool);
        }
        if let Some(ring) = self.ring.take() {
            std::mem::forget(ring);
        }
        if let Some(storage) = self.read_storage.take() {
            std::mem::forget(storage);
        }
        let slots = std::mem::take(&mut self.slots);
        std::mem::forget(slots);
        let pool_in_flight = std::mem::take(&mut self.pool_in_flight);
        std::mem::forget(pool_in_flight);
        self.free_slots.clear();
    }

    fn drain_remaining(&mut self, ctx: &mut WorkerContext<'_>) -> Result<(), DiskError> {
        let start = Instant::now();
        let deadline = start.checked_add(DRAIN_TIMEOUT).unwrap_or(start);
        while self.in_flight > 0 {
            let reaped = self.reap_completions(Some(ctx.is_warmup), Some(&mut *ctx.sink))?;
            if self.in_flight == 0 {
                break;
            }
            if Instant::now() >= deadline {
                let abandoned = self.in_flight;
                self.abandon();
                return Err(DiskError::Io {
                    os_code: None,
                    message: format!(
                        "timed out draining {abandoned} outstanding io_uring operations after 5 s; leaked kernel-referenced ring/buffers"
                    ),
                });
            }
            if reaped == 0 {
                let Some(cq_empty) = self.completion_is_empty() else {
                    self.abandon();
                    return Err(DiskError::Io {
                        os_code: None,
                        message: "io_uring completion queue unavailable while draining in-flight operations; leaked kernel-referenced ring/buffers".to_string(),
                    });
                };
                if !cq_empty {
                    continue;
                }
                let Some(ring) = self.ring.as_ref() else {
                    self.abandon();
                    return Err(DiskError::Io {
                        os_code: None,
                        message: "io_uring ring unavailable while draining in-flight operations; leaked kernel-referenced ring/buffers".to_string(),
                    });
                };
                check_uring_syscall(
                    submit_and_wait_timeout(ring),
                    "io_uring drain submit_and_wait",
                )?;
            }
        }
        Ok(())
    }
}

impl Drop for DrainGuard {
    fn drop(&mut self) {
        if self.abandoned {
            return;
        }
        let start = Instant::now();
        let deadline = start.checked_add(DRAIN_TIMEOUT).unwrap_or(start);
        while self.in_flight > 0 {
            let Ok(reaped) = self.reap_completions(None, None) else {
                break;
            };
            if self.in_flight == 0 {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            if reaped == 0 {
                let Some(cq_empty) = self.completion_is_empty() else {
                    break;
                };
                if !cq_empty {
                    continue;
                }
                let Some(ring) = self.ring.as_ref() else {
                    break;
                };
                if check_uring_syscall(submit_and_wait_timeout(ring), "io_uring drop drain")
                    .is_err()
                {
                    break;
                }
            }
        }
        if self.in_flight > 0 {
            self.abandon();
        }
    }
}

fn run_uring_worker(ctx: &mut WorkerContext<'_>, ring: IoUring) -> Result<(), DiskError> {
    let spec = ctx.spec;
    if spec.block_size_bytes == 0 {
        return Err(DiskError::InvalidConfig(
            "linux io_uring engine requires block_size_bytes > 0".to_string(),
        ));
    }
    if spec.read_percent > 100 {
        return Err(DiskError::InvalidConfig(format!(
            "linux io_uring engine requires read_percent <= 100, got {}",
            spec.read_percent
        )));
    }
    let block_size = usize::try_from(spec.block_size_bytes).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "block_size_bytes does not fit usize: {}",
            spec.block_size_bytes
        ))
    })?;
    if i32::try_from(block_size).is_err() {
        return Err(DiskError::InvalidConfig(format!(
            "block_size_bytes {block_size} does not fit i32 for io_uring result validation"
        )));
    }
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
    let raw_fd = prepared.fd.as_raw_fd();
    let mem_align = prepared.mem_align;
    let num_pool_blocks = ctx.pool.len() / block_size;
    if num_pool_blocks == 0 {
        return Err(DiskError::InvalidConfig(format!(
            "buffer pool ({} B) is smaller than block_size_bytes ({block_size} B)",
            ctx.pool.len()
        )));
    }
    let max_inflight = usize::try_from(spec.queue_depth.max(1)).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "queue_depth {} does not fit usize",
            spec.queue_depth
        ))
    })?;
    let (read_storage, read_stride) = if spec.read_percent > 0 {
        let align_unit = base_align.max(mem_align).max(1);
        let stride = block_size
            .div_ceil(align_unit)
            .checked_mul(align_unit)
            .ok_or_else(|| {
                DiskError::InvalidConfig(format!(
                    "read stride overflow for block {block_size} B and align {align_unit} B"
                ))
            })?;
        let storage_len = stride.checked_mul(max_inflight).ok_or_else(|| {
            DiskError::InvalidConfig(format!(
                "read buffer storage size overflow for {max_inflight} slots of stride {stride}"
            ))
        })?;
        let storage = AlignedBuf::new(storage_len, base_align, mem_align)?;
        (Some(storage), stride)
    } else {
        (None, block_size)
    };

    let slots = vec![None; max_inflight];
    let free_slots: Vec<usize> = (0..max_inflight).rev().collect();
    let pool_in_flight = vec![false; num_pool_blocks];
    let mut guard = DrainGuard {
        ring: Some(ring),
        slots,
        free_slots,
        pool_in_flight,
        pool: Some(Arc::clone(&ctx.pool)),
        pool_abandoned: Arc::clone(&ctx.pool_abandoned),
        read_storage,
        read_stride,
        block_size,
        next_seq: 0,
        in_flight: 0,
        abandoned: false,
    };
    guard.run_loop(ctx, raw_fd)?;
    guard.drain_remaining(ctx)?;
    drop(guard);
    Ok(())
}

fn submit_and_wait_timeout(ring: &IoUring) -> std::io::Result<usize> {
    let ts = Timespec::new().nsec(RING_WAIT_NS);
    ring.submitter()
        .submit_with_args(1, &SubmitArgs::new().timespec(&ts))
}
