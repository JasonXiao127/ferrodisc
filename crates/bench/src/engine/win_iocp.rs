//! Windows IOCP direct-I/O engine (one overlapped file handle + one completion port per worker).
//!
//! Every worker opens its own handle with `FILE_FLAG_OVERLAPPED | FILE_FLAG_NO_BUFFERING`,
//! associates it with a private I/O completion port, and keeps all `OVERLAPPED` structures in
//! pinned `Box<OverlappedSlot>` allocations whose `OVERLAPPED` is field 0. Completions are always
//! dequeued until `in_flight == 0`; the drain guard cancels and drains before handles, slots, or
//! buffers can be freed, and leaks wedged in-flight slots after the 5-second safety budget.

use super::{CompletionSink, IoCompletion, PhaseEngine, WorkerContext};
use crate::aligned_buf::AlignedBuf;
use crate::buffer_pool::BufferPool;
use ferrodisc_core::{DiskError, DurabilityMode};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_DEVICE_NOT_CONNECTED,
    ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_IO_PENDING, ERROR_NOT_FOUND,
    ERROR_NOT_SUPPORTED, ERROR_OPERATION_ABORTED, ERROR_REQUEST_ABORTED, GENERIC_READ,
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED,
    FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{
    CancelIoEx, CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED, OVERLAPPED_0,
    OVERLAPPED_0_0,
};
use windows::core::{Error as WinError, PCWSTR};

const POLL_TIMEOUT_MS: u32 = 50;
const DRAIN_BUDGET: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
pub struct WinIocpEngine;

impl WinIocpEngine {
    pub fn new() -> Self {
        Self
    }
}

impl PhaseEngine for WinIocpEngine {
    fn engine_name(&self) -> &'static str {
        "win-iocp"
    }

    fn run_worker(&self, ctx: &mut WorkerContext<'_>) -> Result<(), DiskError> {
        let result = run_iocp_worker(ctx);
        ctx.sink.flush();
        result
    }
}

fn run_iocp_worker(ctx: &mut WorkerContext<'_>) -> Result<(), DiskError> {
    let mut worker = IocpWorker::new(ctx)?;
    let mut op_index: u64 = 0;

    loop {
        if ctx.is_cancelled() || ctx.is_past_deadline() {
            break;
        }

        while worker.in_flight < worker.queue_depth {
            if ctx.is_cancelled() || ctx.is_past_deadline() {
                break;
            }
            let is_write = should_write(ctx.spec.read_percent, op_index);
            match worker.try_submit(ctx, is_write)? {
                SubmitOutcome::Submitted => {
                    op_index = op_index.wrapping_add(1);
                }
                SubmitOutcome::NoPoolBlock | SubmitOutcome::QueueFull => break,
            }
        }

        if ctx.is_cancelled() || ctx.is_past_deadline() {
            break;
        }

        let poll = raw_poll(worker.port.raw(), POLL_TIMEOUT_MS);
        worker.process_poll(poll, Some(&mut *ctx.sink), false)?;
    }

    let cancel_mode = ctx.is_cancelled();
    worker.drain_outstanding(ctx, cancel_mode)?;
    Ok(())
}

fn should_write(read_percent: u8, op_index: u64) -> bool {
    match read_percent {
        0 => true,
        1..=99 => (op_index % 100) >= u64::from(read_percent),
        _ => false,
    }
}

/// One stable overlapped-I/O slot. `OVERLAPPED` MUST be the first field so its address is stable
/// and identical to the start of the slot, as required by the IOCP drain-safety invariant.
#[repr(C)]
pub(crate) struct OverlappedSlot {
    overlapped: OVERLAPPED,
    read_buf: Option<AlignedBuf>,
    in_flight: bool,
    is_write: bool,
    submitted_at: Instant,
    pool_block: Option<usize>,
}

const _: () = assert!(core::mem::offset_of!(OverlappedSlot, overlapped) == 0);

/// Heap-pinned owner of one [`OverlappedSlot`].
///
/// Wrapping the `Box` keeps each slot at a stable heap address while avoiding a direct
/// `Vec<Box<OverlappedSlot>>` layout, and `std::mem::forget` on this wrapper still leaks the
/// inner allocation without running `OverlappedSlot`'s drop glue.
struct PinnedSlot(Box<OverlappedSlot>);

impl PinnedSlot {
    fn from_slot(slot: OverlappedSlot) -> Self {
        Self(Box::new(slot))
    }

    fn as_mut(&mut self) -> &mut OverlappedSlot {
        &mut self.0
    }
}

impl std::ops::Deref for PinnedSlot {
    type Target = OverlappedSlot;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for PinnedSlot {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl std::fmt::Debug for OverlappedSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlappedSlot")
            .field("in_flight", &self.in_flight)
            .field("is_write", &self.is_write)
            .field("pool_block", &self.pool_block)
            .finish()
    }
}

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid handle owned by this wrapper and is closed once here.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

enum SubmitOutcome {
    Submitted,
    QueueFull,
    NoPoolBlock,
}

enum RawPoll {
    Timeout,
    Error {
        error: WinError,
    },
    Completion {
        overlapped: *mut OVERLAPPED,
        bytes_transferred: u32,
        status: Result<(), WinError>,
    },
}

/// Owns the file handle, completion port, and overlapped slots for one worker.
///
/// The `Drop` implementation is the DMA drain guard: it runs before the owned fields are
/// dropped, cancels all outstanding requests, and drains queued completions until `in_flight == 0`.
/// If the kernel stays wedged beyond `DRAIN_BUDGET`, in-flight `Box<OverlappedSlot>` allocations
/// (including their pinned `OVERLAPPED` and owned read buffers) are leaked with `mem::forget`
/// instead of freeing memory the kernel may still reference, along with the worker's cloned
/// `Arc<BufferPool>` handle; abandonment is also signaled to the runner.
struct IocpWorker {
    file: OwnedHandle,
    port: OwnedHandle,
    slots: Vec<PinnedSlot>,
    free_slots: Vec<usize>,
    in_flight: usize,
    pool_in_use: Vec<bool>,
    pool: Option<Arc<BufferPool>>,
    pool_abandoned: Arc<AtomicBool>,
    block_size: usize,
    block_size_u64: u64,
    alignment_u64: u64,
    queue_depth: usize,
    thread_id: usize,
    pass_idx: u32,
    is_warmup: bool,
    write_seq: u64,
}

impl IocpWorker {
    fn new(ctx: &WorkerContext<'_>) -> Result<Self, DiskError> {
        let block_size = usize::try_from(ctx.spec.block_size_bytes).map_err(|_| {
            DiskError::InvalidConfig(format!(
                "block_size_bytes does not fit usize: {}",
                ctx.spec.block_size_bytes
            ))
        })?;
        let alignment = usize::try_from(ctx.config.alignment_bytes).map_err(|_| {
            DiskError::InvalidConfig(format!(
                "alignment_bytes does not fit usize: {}",
                ctx.config.alignment_bytes
            ))
        })?;
        if block_size == 0 || alignment == 0 || !block_size.is_multiple_of(alignment) {
            return Err(DiskError::InvalidConfig(format!(
                "direct-I/O block size {block_size} must be a nonzero multiple of alignment {alignment}"
            )));
        }
        let queue_depth = usize::try_from(ctx.spec.queue_depth).map_err(|_| {
            DiskError::InvalidConfig(format!(
                "queue_depth does not fit usize: {}",
                ctx.spec.queue_depth
            ))
        })?;
        if queue_depth == 0 {
            return Err(DiskError::InvalidConfig(
                "queue_depth must be >= 1".to_string(),
            ));
        }
        if ctx.pool.len() < block_size || ctx.pool.alignment() < alignment {
            return Err(DiskError::InvalidConfig(format!(
                "buffer pool too small or misaligned for block size {block_size} and alignment {alignment}"
            )));
        }
        let num_pool_blocks = ctx.pool.len() / block_size;
        if num_pool_blocks == 0 {
            return Err(DiskError::InvalidConfig(format!(
                "buffer pool of {} bytes has no {block_size}-byte blocks",
                ctx.pool.len()
            )));
        }

        let file = open_overlapped_file(ctx.path, ctx.config.durability)?;
        let port = create_completion_port(&file, ctx.thread_id)?;

        let mut slots: Vec<PinnedSlot> = Vec::new();
        slots.try_reserve_exact(queue_depth).map_err(|_| {
            DiskError::InvalidConfig(format!(
                "failed to reserve {queue_depth} IOCP overlapped slots"
            ))
        })?;
        let needs_read_buffers = ctx.spec.read_percent > 0;
        for _ in 0..queue_depth {
            let read_buf = if needs_read_buffers {
                Some(AlignedBuf::new(block_size, alignment, alignment)?)
            } else {
                None
            };
            slots.push(PinnedSlot::from_slot(OverlappedSlot {
                overlapped: OVERLAPPED::default(),
                read_buf,
                in_flight: false,
                is_write: false,
                submitted_at: Instant::now(),
                pool_block: None,
            }));
        }

        let free_slots: Vec<usize> = (0..queue_depth).rev().collect();
        let pool_in_use = vec![false; num_pool_blocks];
        Ok(Self {
            file,
            port,
            slots,
            free_slots,
            in_flight: 0,
            pool_in_use,
            pool: Some(Arc::clone(&ctx.pool)),
            pool_abandoned: Arc::clone(&ctx.pool_abandoned),
            block_size,
            block_size_u64: u64::from(ctx.spec.block_size_bytes),
            alignment_u64: u64::from(ctx.config.alignment_bytes),
            queue_depth,
            thread_id: ctx.thread_id,
            pass_idx: ctx.pass_idx,
            is_warmup: ctx.is_warmup,
            write_seq: 0,
        })
    }

    fn allocate_pool_block(&mut self, pool: &BufferPool) -> Option<(usize, usize)> {
        let num_blocks = self.pool_in_use.len();
        if num_blocks == 0 {
            return None;
        }
        let thread_u64 = u64::try_from(self.thread_id).unwrap_or(u64::MAX);
        for _ in 0..num_blocks {
            let seq = self.write_seq;
            self.write_seq = self.write_seq.wrapping_add(1);
            let offset = pool.block_offset(self.block_size, seq, thread_u64);
            let in_bounds = offset
                .checked_add(self.block_size)
                .is_some_and(|end| end <= pool.len());
            if !in_bounds {
                continue;
            }
            let block_idx = offset / self.block_size;
            if let Some(in_use) = self.pool_in_use.get_mut(block_idx)
                && !*in_use
            {
                *in_use = true;
                return Some((block_idx, offset));
            }
        }
        None
    }

    fn release_pool_block(&mut self, block_idx: usize) {
        if let Some(in_use) = self.pool_in_use.get_mut(block_idx) {
            *in_use = false;
        }
    }

    fn try_submit(
        &mut self,
        ctx: &mut WorkerContext<'_>,
        is_write: bool,
    ) -> Result<SubmitOutcome, DiskError> {
        let Some(slot_idx) = self.free_slots.last().copied() else {
            return Ok(SubmitOutcome::QueueFull);
        };

        let pool_reservation = if is_write {
            match self.allocate_pool_block(ctx.pool.as_ref()) {
                Some(reservation) => Some(reservation),
                None => return Ok(SubmitOutcome::NoPoolBlock),
            }
        } else {
            None
        };
        let pool_block_idx = pool_reservation.map(|(idx, _)| idx);

        let offset = ctx.workload.next_offset();
        let file_size = ctx.workload.file_size_bytes();
        let Some(request_end) = offset.checked_add(self.block_size_u64) else {
            if let Some(block_idx) = pool_block_idx {
                self.release_pool_block(block_idx);
            }
            return Err(DiskError::InvalidConfig(format!(
                "workload offset {offset} plus block size {} overflows u64",
                self.block_size_u64
            )));
        };
        if request_end > file_size || !offset.is_multiple_of(self.alignment_u64) {
            if let Some(block_idx) = pool_block_idx {
                self.release_pool_block(block_idx);
            }
            return Err(DiskError::InvalidConfig(format!(
                "invalid direct-I/O request: offset {offset}, block size {}, alignment {}, file size {file_size}",
                self.block_size_u64, self.alignment_u64
            )));
        }

        let overlapped = OVERLAPPED {
            Anonymous: OVERLAPPED_0 {
                Anonymous: OVERLAPPED_0_0 {
                    Offset: offset as u32,
                    OffsetHigh: (offset >> 32) as u32,
                },
            },
            ..OVERLAPPED::default()
        };
        let submitted_at = Instant::now();
        {
            let slot = self.slots[slot_idx].as_mut();
            slot.overlapped = overlapped;
            slot.is_write = is_write;
            slot.submitted_at = submitted_at;
            slot.pool_block = pool_block_idx;
        }

        let handle = self.file.raw();
        let submit_result = match (is_write, pool_reservation) {
            (true, Some((_, pool_offset))) => {
                // SAFETY: `allocate_pool_block` verified `pool_offset + block_size <= pool.len()`;
                // the pool allocation is zeroed and aligned, the reserved block is not reused
                // while in flight, and the pool outlives the worker's lifetime.
                let write_slice = unsafe {
                    let ptr = ctx.pool.as_ptr().wrapping_add(pool_offset);
                    core::slice::from_raw_parts(ptr, self.block_size)
                };
                let slot = self.slots[slot_idx].as_mut();
                // SAFETY: `handle` is a valid overlapped handle associated with our port;
                // `write_slice` is aligned, has length `block_size`, and stays valid until the
                // completion is drained; `overlapped` is uniquely owned in the pinned slot,
                // zeroed above with the full 64-bit offset set, and no completion-skip mode is set.
                unsafe {
                    WriteFile(
                        handle,
                        Some(write_slice),
                        None,
                        Some(core::ptr::from_mut(&mut slot.overlapped)),
                    )
                }
            }
            (false, None) => {
                if self.slots[slot_idx].as_mut().read_buf.is_none() {
                    return Err(DiskError::InvalidConfig(
                        "IOCP read staging buffer missing for read workload".to_string(),
                    ));
                }
                let slot = self.slots[slot_idx].as_mut();
                let overlapped_ptr = core::ptr::from_mut(&mut slot.overlapped);
                let read_slice = match slot.read_buf.as_mut() {
                    Some(buffer) => buffer.as_mut_slice(),
                    None => {
                        return Err(DiskError::InvalidConfig(
                            "IOCP read staging buffer missing for read workload".to_string(),
                        ));
                    }
                };
                // SAFETY: `handle` is a valid overlapped handle associated with our port;
                // `read_slice` is aligned, has length `block_size`, and stays alive in the
                // pinned slot until the completion is drained; `overlapped_ptr` points to the
                // uniquely owned OVERLAPPED in that slot, zeroed above with the full 64-bit
                // offset set, and no completion-skip mode is set.
                unsafe { ReadFile(handle, Some(read_slice), None, Some(overlapped_ptr)) }
            }
            (_, _) => {
                if let Some(block_idx) = pool_block_idx {
                    self.release_pool_block(block_idx);
                }
                let slot = self.slots[slot_idx].as_mut();
                slot.pool_block = None;
                slot.is_write = false;
                return Err(DiskError::InvalidConfig(
                    "internal IOCP submission state mismatch".to_string(),
                ));
            }
        };

        match submit_result {
            Ok(()) => {}
            Err(error) if is_io_pending(&error) => {}
            Err(error) => {
                let slot = self.slots[slot_idx].as_mut();
                slot.pool_block = None;
                slot.is_write = false;
                if let Some(block_idx) = pool_block_idx {
                    self.release_pool_block(block_idx);
                }
                return Err(map_request_error(&error, is_write));
            }
        }

        let popped = self.free_slots.pop();
        debug_assert_eq!(popped, Some(slot_idx));
        let slot = self.slots[slot_idx].as_mut();
        slot.in_flight = true;
        self.in_flight = self.in_flight.saturating_add(1);
        Ok(SubmitOutcome::Submitted)
    }

    fn find_slot_index(&self, overlapped: *mut OVERLAPPED) -> Option<usize> {
        let target = overlapped.cast_const();
        self.slots
            .iter()
            .position(|slot| core::ptr::from_ref(&slot.overlapped) == target)
    }

    fn process_poll(
        &mut self,
        poll: RawPoll,
        sink: Option<&mut dyn CompletionSink>,
        cancel_mode: bool,
    ) -> Result<bool, DiskError> {
        match poll {
            RawPoll::Timeout => Ok(false),
            RawPoll::Error { error } => Err(map_win32_error(&error, "GetQueuedCompletionStatus")),
            RawPoll::Completion {
                overlapped,
                bytes_transferred,
                status,
            } => {
                let Some(slot_idx) = self.find_slot_index(overlapped) else {
                    let thread_id = self.thread_id;
                    let pass_idx = self.pass_idx;
                    let is_warmup = self.is_warmup;
                    return Err(DiskError::Io {
                        os_code: None,
                        message: format!(
                            "IOCP completion for unknown OVERLAPPED pointer on thread {thread_id} pass {pass_idx} warmup {is_warmup}"
                        ),
                    });
                };

                let (was_in_flight, is_write, submitted_at, pool_block) = {
                    let slot = self.slots[slot_idx].as_mut();
                    let was_in_flight = slot.in_flight;
                    let is_write = slot.is_write;
                    let submitted_at = slot.submitted_at;
                    let pool_block = slot.pool_block;
                    slot.in_flight = false;
                    slot.pool_block = None;
                    (was_in_flight, is_write, submitted_at, pool_block)
                };
                if !was_in_flight {
                    let thread_id = self.thread_id;
                    let pass_idx = self.pass_idx;
                    let is_warmup = self.is_warmup;
                    return Err(DiskError::Io {
                        os_code: None,
                        message: format!(
                            "IOCP completion for idle slot on thread {thread_id} pass {pass_idx} warmup {is_warmup}"
                        ),
                    });
                }
                self.in_flight = self.in_flight.saturating_sub(1);
                if let Some(block_idx) = pool_block {
                    self.release_pool_block(block_idx);
                }
                self.free_slots.push(slot_idx);

                match status {
                    Ok(()) => {
                        if usize::try_from(bytes_transferred).ok() != Some(self.block_size) {
                            let thread_id = self.thread_id;
                            let pass_idx = self.pass_idx;
                            let is_warmup = self.is_warmup;
                            let block_size = self.block_size;
                            let direction = if is_write { "write" } else { "read" };
                            return Err(DiskError::Io {
                                os_code: None,
                                message: format!(
                                    "short overlapped {direction} completion: {bytes_transferred} bytes, expected {block_size} (thread {thread_id} pass {pass_idx} warmup {is_warmup})"
                                ),
                            });
                        }
                        let completed_at = Instant::now();
                        let latency_ns = u64::try_from(
                            completed_at
                                .saturating_duration_since(submitted_at)
                                .as_nanos(),
                        )
                        .unwrap_or(u64::MAX);
                        if let Some(sink) = sink {
                            sink.record(IoCompletion {
                                completed_at,
                                latency_ns,
                                bytes: u64::from(bytes_transferred),
                                is_write,
                            });
                        }
                        Ok(true)
                    }
                    Err(error) => {
                        if is_aborted_error(&error) && cancel_mode {
                            Ok(true)
                        } else if is_write {
                            Err(map_win32_error(&error, "overlapped WriteFile failed"))
                        } else {
                            Err(map_win32_error(&error, "overlapped ReadFile failed"))
                        }
                    }
                }
            }
        }
    }

    fn cancel_all(&self) -> Result<(), DiskError> {
        if self.in_flight == 0 {
            return Ok(());
        }
        // SAFETY: `self.file` owns a valid overlapped file handle; passing `None` cancels every
        // outstanding overlapped request associated with that handle.
        match unsafe { CancelIoEx(self.file.raw(), None) } {
            Ok(()) => Ok(()),
            Err(error) => {
                if WIN32_ERROR::from_error(&error).is_some_and(|code| code == ERROR_NOT_FOUND) {
                    Ok(())
                } else {
                    Err(map_win32_error(&error, "CancelIoEx"))
                }
            }
        }
    }

    fn leak_in_flight_slots(&mut self) {
        self.pool_abandoned.store(true, Ordering::Release);
        if let Some(pool) = self.pool.take() {
            // Leak our `Arc<BufferPool>` clone so the allocation backing in-flight writes is
            // never freed while Windows may still reference it.
            std::mem::forget(pool);
        }
        let slots = std::mem::take(&mut self.slots);
        let mut kept = Vec::with_capacity(slots.len().saturating_sub(self.in_flight));
        for slot in slots {
            if slot.in_flight {
                // The kernel/completion port may still reference this OVERLAPPED and its read
                // buffer; leaking the Box keeps both allocations alive.
                std::mem::forget(slot);
            } else {
                kept.push(slot);
            }
        }
        self.slots = kept;
        self.free_slots.clear();
        self.pool_in_use.fill(false);
        self.in_flight = 0;
    }

    fn drain_outstanding(
        &mut self,
        ctx: &mut WorkerContext<'_>,
        cancel_mode: bool,
    ) -> Result<(), DiskError> {
        let mut cancel_mode = cancel_mode;
        if cancel_mode && self.in_flight > 0 {
            let _ = self.cancel_all();
        }
        if self.in_flight == 0 {
            return Ok(());
        }

        let start = Instant::now();
        let deadline = start.checked_add(DRAIN_BUDGET).unwrap_or(start);
        while self.in_flight > 0 {
            if !cancel_mode && ctx.is_cancelled() {
                cancel_mode = true;
                let _ = self.cancel_all();
            }
            let now = Instant::now();
            if now >= deadline {
                let abandoned = self.in_flight;
                let _ = self.cancel_all();
                self.leak_in_flight_slots();
                if !cancel_mode {
                    let thread_id = self.thread_id;
                    return Err(DiskError::Io {
                        os_code: None,
                        message: format!(
                            "timed out draining {abandoned} outstanding IOCP operations after 5 s on thread {thread_id}; leaked kernel-referenced slots"
                        ),
                    });
                }
                break;
            }
            let timeout_ms = drain_poll_timeout_ms(deadline.saturating_duration_since(now));
            let poll = raw_poll(self.port.raw(), timeout_ms);
            self.process_poll(poll, Some(&mut *ctx.sink), cancel_mode)?;
        }
        Ok(())
    }
}

impl Drop for IocpWorker {
    fn drop(&mut self) {
        if self.in_flight == 0 {
            return;
        }
        let _ = self.cancel_all();
        let start = Instant::now();
        let deadline = start.checked_add(DRAIN_BUDGET).unwrap_or(start);
        while self.in_flight > 0 {
            let now = Instant::now();
            if now >= deadline {
                let _ = self.cancel_all();
                self.leak_in_flight_slots();
                break;
            }
            let timeout_ms = drain_poll_timeout_ms(deadline.saturating_duration_since(now));
            let poll = raw_poll(self.port.raw(), timeout_ms);
            if matches!(&poll, RawPoll::Error { .. }) {
                self.leak_in_flight_slots();
                break;
            }
            let _ = self.process_poll(poll, None, true);
        }
    }
}

fn open_overlapped_file(path: &Path, durability: DurabilityMode) -> Result<OwnedHandle, DiskError> {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0u16))
        .collect();
    let mut flags = FILE_ATTRIBUTE_NORMAL | FILE_FLAG_NO_BUFFERING | FILE_FLAG_OVERLAPPED;
    if durability == DurabilityMode::WriteThrough {
        flags |= FILE_FLAG_WRITE_THROUGH;
    }

    // SAFETY: `wide` is NUL-terminated and valid for the duration of the call; `OPEN_EXISTING`
    // opens an existing file without creating or truncating it; security attributes and template
    // handle are null; the wrapper validates the returned handle and captures GetLastError.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map_err(|error| map_open_error(&error, path))?;
    Ok(OwnedHandle(handle))
}

fn create_completion_port(
    file: &OwnedHandle,
    completion_key: usize,
) -> Result<OwnedHandle, DiskError> {
    // SAFETY: `INVALID_HANDLE_VALUE` with no existing port creates a new I/O completion port;
    // zero concurrency lets the OS select the default; the wrapper validates the result.
    let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 0) }
        .map_err(|error| map_win32_error(&error, "CreateIoCompletionPort(new)"))?;
    let port = OwnedHandle(port);

    // SAFETY: `file` owns a valid overlapped file handle and `port` owns a valid completion port
    // handle; the returned handle is the same port handle owned by `port`, not a new resource.
    let associated =
        unsafe { CreateIoCompletionPort(file.raw(), Some(port.raw()), completion_key, 0) }
            .map_err(|error| map_win32_error(&error, "CreateIoCompletionPort(associate)"))?;
    debug_assert_eq!(associated, port.raw());
    Ok(port)
}

fn raw_poll(port: HANDLE, timeout_ms: u32) -> RawPoll {
    let mut bytes_transferred: u32 = 0;
    let mut completion_key: usize = 0;
    let mut overlapped: *mut OVERLAPPED = core::ptr::null_mut();
    // SAFETY: `port` is a valid open completion-port handle; all three out-pointers are valid
    // for the duration of the call; `timeout_ms` is bounded.
    let result = unsafe {
        GetQueuedCompletionStatus(
            port,
            &mut bytes_transferred,
            &mut completion_key,
            &mut overlapped,
            timeout_ms,
        )
    };

    match result {
        Ok(()) => {
            if overlapped.is_null() {
                RawPoll::Timeout
            } else {
                RawPoll::Completion {
                    overlapped,
                    bytes_transferred,
                    status: Ok(()),
                }
            }
        }
        Err(error) => {
            if !overlapped.is_null() {
                RawPoll::Completion {
                    overlapped,
                    bytes_transferred,
                    status: Err(error),
                }
            } else if is_timeout_error(&error) || is_aborted_error(&error) {
                RawPoll::Timeout
            } else {
                RawPoll::Error { error }
            }
        }
    }
}

fn drain_poll_timeout_ms(remaining: Duration) -> u32 {
    let ms = remaining
        .as_millis()
        .clamp(1u128, u128::from(POLL_TIMEOUT_MS));
    u32::try_from(ms).unwrap_or(POLL_TIMEOUT_MS)
}

fn is_io_pending(error: &WinError) -> bool {
    WIN32_ERROR::from_error(error).is_some_and(|code| code == ERROR_IO_PENDING)
}

fn is_timeout_error(error: &WinError) -> bool {
    WIN32_ERROR::from_error(error).is_some_and(|code| code.0 == WAIT_TIMEOUT.0)
}

fn is_aborted_error(error: &WinError) -> bool {
    WIN32_ERROR::from_error(error).is_some_and(|code| {
        code == ERROR_OPERATION_ABORTED || code == ERROR_CANCELLED || code == ERROR_REQUEST_ABORTED
    })
}

fn map_open_error(error: &WinError, path: &Path) -> DiskError {
    let context = format!("open direct-I/O handle {}", path.display());
    let win32 = WIN32_ERROR::from_error(error);
    if win32 == Some(ERROR_ACCESS_DENIED) {
        return DiskError::PermissionDenied(format!("{context}: {error}"));
    }
    if win32 == Some(ERROR_INVALID_PARAMETER)
        || win32 == Some(ERROR_INVALID_FUNCTION)
        || win32 == Some(ERROR_NOT_SUPPORTED)
    {
        return DiskError::DirectIoUnsupported(format!("{context}: {error}"));
    }
    map_win32_error(error, &context)
}

fn map_request_error(error: &WinError, is_write: bool) -> DiskError {
    let context = if is_write { "WriteFile" } else { "ReadFile" };
    if WIN32_ERROR::from_error(error) == Some(ERROR_INVALID_PARAMETER) {
        DiskError::DirectIoUnsupported(format!("{context}: {error}"))
    } else {
        map_win32_error(error, context)
    }
}

fn map_win32_error(error: &WinError, context: &str) -> DiskError {
    let win32 = WIN32_ERROR::from_error(error);
    if win32 == Some(ERROR_ACCESS_DENIED) {
        return DiskError::PermissionDenied(format!("{context}: {error}"));
    }
    if win32 == Some(ERROR_DEVICE_NOT_CONNECTED) {
        return DiskError::DeviceDisconnected(format!("{context}: {error}"));
    }
    let os_code = match win32 {
        Some(code) => i32::try_from(code.0).unwrap_or(error.code().0),
        None => error.code().0,
    };
    DiskError::Io {
        os_code: Some(os_code),
        message: format!("{context}: {error}"),
    }
}
