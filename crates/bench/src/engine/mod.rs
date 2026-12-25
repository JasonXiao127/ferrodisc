//! Minimal I/O engine contract and dispatch surface for T1.2 OS-specific engines.

use crate::buffer_pool::BufferPool;
use crate::workload::Workload;
use ferrodisc_core::{BenchConfig, BenchPhaseSpec, DiskError};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

#[cfg(target_os = "linux")]
pub mod linux_pread;
#[cfg(target_os = "linux")]
pub mod linux_uring;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod win_iocp;

/// Single completed I/O operation reported by an engine worker.
#[derive(Debug, Clone, Copy)]
pub struct IoCompletion {
    pub completed_at: Instant,
    pub latency_ns: u64,
    pub bytes: u64,
    pub is_write: bool,
}

/// Sink that batches worker completions into the runner's time-bucket aggregator.
pub trait CompletionSink: Send {
    fn record(&mut self, completion: IoCompletion);
    fn flush(&mut self);
}

/// Per-thread context handed to an engine worker for one warmup or timed segment.
pub struct WorkerContext<'a> {
    pub path: &'a Path,
    pub config: &'a BenchConfig,
    pub spec: BenchPhaseSpec,
    pub pass_idx: u32,
    pub thread_id: usize,
    pub is_warmup: bool,
    pub end_at: Instant,
    pub cancel: &'a AtomicBool,
    pub pool: Arc<BufferPool>,
    /// Set when an engine abandons in-flight DMA and leaks its pool ownership; the runner must
    /// never reuse or drop the old pool for later phases after this is set.
    pub pool_abandoned: Arc<AtomicBool>,
    pub workload: &'a mut Workload,
    pub sink: &'a mut dyn CompletionSink,
}

impl std::fmt::Debug for WorkerContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerContext")
            .field("path", &self.path)
            .field("pass_idx", &self.pass_idx)
            .field("thread_id", &self.thread_id)
            .field("is_warmup", &self.is_warmup)
            .field("end_at", &self.end_at)
            .field("block_size_bytes", &self.spec.block_size_bytes)
            .field("queue_depth", &self.spec.queue_depth)
            .finish()
    }
}

impl WorkerContext<'_> {
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn is_past_deadline(&self) -> bool {
        Instant::now() >= self.end_at
    }
}

/// Platform I/O engine implemented by T1.2 (`linux_uring`, `linux_pread`, `win_iocp`, `macos`).
pub trait PhaseEngine: Send + Sync {
    fn engine_name(&self) -> &'static str;

    /// Run I/O on one worker thread until `ctx.end_at` or cancellation.
    fn run_worker(&self, ctx: &mut WorkerContext<'_>) -> Result<(), DiskError>;
}

/// T1.1 placeholder engine; T1.2 replaces this dispatch with the OS-specific engines.
#[derive(Debug, Default)]
pub struct UnsupportedEngine;

impl PhaseEngine for UnsupportedEngine {
    fn engine_name(&self) -> &'static str {
        if cfg!(target_os = "windows") {
            "win-iocp"
        } else if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux-pread-fallback"
        }
    }

    fn run_worker(&self, _ctx: &mut WorkerContext<'_>) -> Result<(), DiskError> {
        Err(DiskError::DirectIoUnsupported(
            "benchmark I/O engine is not implemented yet".to_string(),
        ))
    }
}

#[cfg(target_os = "linux")]
pub fn default_engine() -> Box<dyn PhaseEngine> {
    Box::new(linux_uring::LinuxUringEngine::new())
}

#[cfg(windows)]
pub fn default_engine() -> Box<dyn PhaseEngine> {
    Box::new(win_iocp::WinIocpEngine::new())
}

#[cfg(target_os = "macos")]
pub fn default_engine() -> Box<dyn PhaseEngine> {
    Box::new(macos::MacosEngine::new())
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub fn default_engine() -> Box<dyn PhaseEngine> {
    Box::new(UnsupportedEngine)
}
