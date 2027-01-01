//! Six-step benchmark runner orchestration and time-bucket aggregation.

use crate::aligned_buf::AlignedBuf;
use crate::buffer_pool::BufferPool;
use crate::engine::{CompletionSink, IoCompletion, PhaseEngine, WorkerContext, default_engine};
use crate::histogram::LatencyHistogram;
use crate::prng::Xoshiro256PlusPlus;
use crate::tempfile::{self, TempFile};
use crate::workload::Workload;
use ferrodisc_core::{
    BenchBackend, BenchConfig, BenchEvent, BenchPhaseSpec, BenchReport, BenchTick, DiskError,
    FillMode, PhaseSummary, sanitize_f64, validate_config,
};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PREFILL_CHUNK_BYTES: u64 = 16 * 1024 * 1024;
const ALLOCATING_STEP_BYTES: u64 = 16 * 1024 * 1024;
const PROBE_SEED: u64 = 0x5052_4F42_455F_3031;
const PREFILL_SEED: u64 = 0x4649_4C4C_5F50_524E;
const MIN_BUCKET_NS: u64 = 20_000_000;
const LIVE_FLUSH_GRACE_NS: u64 = 10_000_000;
const COMPLETION_FLUSH_THRESHOLD: usize = 256;
const COMPLETION_FLUSH_INTERVAL: Duration = Duration::from_millis(25);
const LIVE_RECV_TIMEOUT: Duration = Duration::from_millis(20);

pub struct BenchRunner {
    engine: Box<dyn PhaseEngine>,
}

impl std::fmt::Debug for BenchRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BenchRunner")
            .field("engine_name", &self.engine.engine_name())
            .finish()
    }
}

impl BenchRunner {
    pub fn new(engine: Box<dyn PhaseEngine>) -> Self {
        Self { engine }
    }

    pub fn system_default() -> Self {
        Self {
            engine: default_engine(),
        }
    }
}

impl BenchBackend for BenchRunner {
    fn engine_name(&self) -> &'static str {
        self.engine.engine_name()
    }

    fn run(
        &mut self,
        config: &BenchConfig,
        run_start: Instant,
        cancel: &AtomicBool,
        on_event: &mut (dyn FnMut(BenchEvent) + Send),
    ) -> Result<BenchReport, DiskError> {
        run_benchmark_with_engine(config, run_start, cancel, on_event, self.engine.as_ref())
    }
}

/// Run the benchmark using the platform-dispatched engine.
pub fn run_benchmark(
    config: &BenchConfig,
    run_start: Instant,
    cancel: &AtomicBool,
    on_event: &mut (dyn FnMut(BenchEvent) + Send),
) -> Result<BenchReport, DiskError> {
    let engine = default_engine();
    run_benchmark_with_engine(config, run_start, cancel, on_event, engine.as_ref())
}

fn required_pool_bytes(config: &BenchConfig) -> Result<usize, DiskError> {
    let mut required = 0u64;
    for (idx, phase) in config.phases.iter().enumerate() {
        let block_bytes = u64::from(phase.block_size_bytes);
        required = required.max(block_bytes);
        // The shared pool backs zero-copy writes only; read-only phases still need one block
        // for direct-I/O validation, but not queue_depth * threads * block bytes.
        if phase.read_percent >= 100 {
            continue;
        }
        let phase_bytes = block_bytes
            .checked_mul(u64::from(phase.queue_depth))
            .and_then(|value| value.checked_mul(u64::from(phase.threads)))
            .ok_or_else(|| {
                DiskError::InvalidConfig(format!(
                    "phase {idx}: block_size * queue_depth * threads overflowed"
                ))
            })?;
        required = required.max(phase_bytes);
    }
    usize::try_from(required).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "required buffer pool size {required} B does not fit usize"
        ))
    })
}

fn pool_abandoned_error() -> DiskError {
    DiskError::Io {
        os_code: None,
        message: "buffer pool abandoned after kernel I/O drain timeout".to_string(),
    }
}

/// Run the benchmark with an injected engine (used by T1.2 engines and unit tests).
pub fn run_benchmark_with_engine(
    config: &BenchConfig,
    run_start: Instant,
    cancel: &AtomicBool,
    on_event: &mut (dyn FnMut(BenchEvent) + Send),
    engine: &dyn PhaseEngine,
) -> Result<BenchReport, DiskError> {
    let started_at_epoch_ms = now_epoch_ms();

    // (1) Structural validation + target directory check.
    validate_config(config)?;
    if !config.target_dir.is_dir() {
        return Err(DiskError::InvalidConfig(format!(
            "target directory is not a directory: {}",
            config.target_dir.display()
        )));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(DiskError::Cancelled);
    }

    // (2) Orphan sweep + free space + temp file + compression/CoW flags.
    let _ = tempfile::sweep_orphans(&config.target_dir)?;
    let mut temp = TempFile::create(
        &config.target_dir,
        config.test_file_size_bytes,
        config.durability,
    )?;

    let alignment = usize::try_from(config.alignment_bytes).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "alignment_bytes does not fit usize: {}",
            config.alignment_bytes
        ))
    })?;
    let probe_block_bytes = config
        .phases
        .first()
        .map(|phase| phase.block_size_bytes)
        .ok_or_else(|| DiskError::InvalidConfig("at least one phase is required".to_string()))?;
    let probe_block_size = usize::try_from(probe_block_bytes).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "block_size_bytes does not fit usize: {probe_block_bytes}"
        ))
    })?;

    // (3) One-block direct-I/O probe with offset reset to 0 before read-back.
    {
        let file = temp.file_mut()?;
        probe_direct_io(file, probe_block_size, alignment, PROBE_SEED)?;
    }

    // (4) Full direct-I/O pre-fill, flush, and close the creator handle.
    {
        let file = temp.file_mut()?;
        prefill_file(file, config, cancel, run_start, on_event)?;
    }
    temp.close_handle();

    // (5) Per-phase scoped workers + time-bucket aggregation + phase flush barrier.
    let max_block_size = config
        .phases
        .iter()
        .map(|phase| phase.block_size_bytes as usize)
        .max()
        .unwrap_or(0);
    let min_pool_bytes = required_pool_bytes(config)?;
    let pool = Arc::new(BufferPool::new_with_min_bytes(
        max_block_size,
        min_pool_bytes,
        alignment,
        alignment,
    )?);
    let pool_abandoned = Arc::new(AtomicBool::new(false));

    let mut phases = Vec::with_capacity(config.phases.len());
    let mut ticks: Vec<BenchTick> = Vec::new();

    for (phase_idx, spec) in config.phases.iter().copied().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(DiskError::Cancelled);
        }
        if pool_abandoned.load(Ordering::Acquire) {
            return Err(pool_abandoned_error());
        }
        on_event(BenchEvent::PhaseStarted { phase_idx, spec });
        let phase_start = Instant::now();
        let mut accumulator = PhaseAccumulator::new(phase_idx, spec);

        thread::scope(|scope| -> Result<(), DiskError> {
            for pass_idx in 0..spec.passes {
                if cancel.load(Ordering::Relaxed) {
                    return Err(DiskError::Cancelled);
                }
                if spec.warmup_ms > 0 {
                    on_event(BenchEvent::WarmupStarted {
                        phase_idx,
                        pass_idx,
                    });
                    let _ = run_segment_scoped(
                        scope,
                        SegmentParams {
                            engine,
                            path: temp.path(),
                            config,
                            spec,
                            pool: &pool,
                            pool_abandoned: &pool_abandoned,
                            cancel,
                            run_start,
                            phase_start,
                            phase_idx,
                            pass_idx,
                            is_warmup: true,
                        },
                        on_event,
                        &mut ticks,
                    )?;
                    if pool_abandoned.load(Ordering::Acquire) {
                        return Err(pool_abandoned_error());
                    }
                }
                if cancel.load(Ordering::Relaxed) {
                    return Err(DiskError::Cancelled);
                }
                let result = run_segment_scoped(
                    scope,
                    SegmentParams {
                        engine,
                        path: temp.path(),
                        config,
                        spec,
                        pool: &pool,
                        pool_abandoned: &pool_abandoned,
                        cancel,
                        run_start,
                        phase_start,
                        phase_idx,
                        pass_idx,
                        is_warmup: false,
                    },
                    on_event,
                    &mut ticks,
                )?;
                if pool_abandoned.load(Ordering::Acquire) {
                    return Err(pool_abandoned_error());
                }
                accumulator.record_timed_pass(result);
            }
            Ok(())
        })?;

        on_event(BenchEvent::Flushing {
            phase_idx: Some(phase_idx),
            elapsed_ms: elapsed_ms_since(run_start, Instant::now()),
        });
        flush_barrier(temp.path())?;

        let summary = accumulator.finish();
        on_event(BenchEvent::PhaseCompleted {
            phase_idx,
            summary: summary.clone(),
        });
        phases.push(summary);
    }

    // (6) Return report with SMART fields unset.
    let duration_ms = elapsed_ms_since(run_start, Instant::now());
    Ok(BenchReport {
        schema_version: 1,
        privacy_masked: false,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        os_info: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        engine_name: engine.engine_name().to_string(),
        drive: None,
        config: config.clone(),
        started_at_epoch_ms,
        duration_ms,
        smart_before: None,
        smart_after: None,
        phases,
        ticks,
        thermal_samples: Vec::new(),
    })
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn elapsed_ms_since(origin: Instant, now: Instant) -> u64 {
    u64::try_from(now.saturating_duration_since(origin).as_millis()).unwrap_or(u64::MAX)
}

fn map_io_error(err: std::io::Error, context: impl AsRef<str>) -> DiskError {
    let context = context.as_ref();
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        DiskError::PermissionDenied(format!("{context}: {err}"))
    } else {
        DiskError::Io {
            os_code: err.raw_os_error(),
            message: format!("{context}: {err}"),
        }
    }
}

fn map_direct_io_error(err: std::io::Error, context: impl AsRef<str>) -> DiskError {
    let context = context.as_ref();
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        return DiskError::PermissionDenied(format!("{context}: {err}"));
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(libc::EINVAL) {
        return DiskError::DirectIoUnsupported(format!("{context}: {err}"));
    }
    #[cfg(windows)]
    if err.raw_os_error() == Some(87) {
        return DiskError::DirectIoUnsupported(format!("{context}: {err}"));
    }
    DiskError::Io {
        os_code: err.raw_os_error(),
        message: format!("{context}: {err}"),
    }
}

fn probe_direct_io(
    file: &mut File,
    block_size: usize,
    alignment: usize,
    seed: u64,
) -> Result<(), DiskError> {
    if block_size == 0 {
        return Err(DiskError::InvalidConfig(
            "direct-I/O probe block size must be > 0".to_string(),
        ));
    }
    let mut write_buf = AlignedBuf::new(block_size, alignment, alignment)?;
    let mut read_buf = AlignedBuf::new(block_size, alignment, alignment)?;
    let mut prng = Xoshiro256PlusPlus::from_seed(seed);
    prng.fill_bytes(write_buf.as_mut_slice());

    file.seek(SeekFrom::Start(0))
        .map_err(|err| map_direct_io_error(err, "probe seek to start"))?;
    file.write_all(write_buf.as_slice())
        .map_err(|err| map_direct_io_error(err, "probe write"))?;

    // Reset offset to 0 before reading back through the same handle.
    file.seek(SeekFrom::Start(0))
        .map_err(|err| map_direct_io_error(err, "probe seek to 0 before read-back"))?;
    file.read_exact(read_buf.as_mut_slice())
        .map_err(|err| map_direct_io_error(err, "probe read-back"))?;

    if write_buf.as_slice() != read_buf.as_slice() {
        return Err(DiskError::Io {
            os_code: None,
            message: "direct-I/O probe read-back mismatch".to_string(),
        });
    }
    Ok(())
}

fn prefill_file(
    file: &mut File,
    config: &BenchConfig,
    cancel: &AtomicBool,
    run_start: Instant,
    on_event: &mut (dyn FnMut(BenchEvent) + Send),
) -> Result<(), DiskError> {
    let total_bytes = config.test_file_size_bytes;
    let alignment = usize::try_from(config.alignment_bytes).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "alignment_bytes does not fit usize: {}",
            config.alignment_bytes
        ))
    })?;
    if alignment == 0 || total_bytes == 0 || !total_bytes.is_multiple_of(alignment as u64) {
        return Err(DiskError::InvalidConfig(
            "pre-fill size must be a nonzero multiple of alignment_bytes".to_string(),
        ));
    }
    let max_chunk = PREFILL_CHUNK_BYTES.max(alignment as u64);
    let chunk_u64 = total_bytes.min(max_chunk);
    let chunk_size = usize::try_from(chunk_u64).map_err(|_| {
        DiskError::InvalidConfig(format!(
            "pre-fill chunk size does not fit usize: {chunk_u64}"
        ))
    })?;
    let mut buf = AlignedBuf::new(chunk_size, alignment, alignment)?;
    let mut prng = Xoshiro256PlusPlus::from_seed(PREFILL_SEED);

    file.seek(SeekFrom::Start(0))
        .map_err(|err| map_direct_io_error(err, "pre-fill seek to start"))?;

    let mut written = 0u64;
    let mut last_reported = 0u64;
    while written < total_bytes {
        if cancel.load(Ordering::Relaxed) {
            return Err(DiskError::Cancelled);
        }
        let remaining = total_bytes - written;
        let len_u64 = remaining.min(chunk_size as u64);
        let len = usize::try_from(len_u64).map_err(|_| {
            DiskError::InvalidConfig(format!(
                "pre-fill write length does not fit usize: {len_u64}"
            ))
        })?;
        let slice = &mut buf.as_mut_slice()[..len];
        match config.fill_mode {
            FillMode::Random => prng.fill_bytes(slice),
            FillMode::Zero => slice.fill(0),
        }
        file.write_all(slice)
            .map_err(|err| map_direct_io_error(err, "pre-fill write"))?;
        written += len_u64;

        if written - last_reported >= ALLOCATING_STEP_BYTES || written == total_bytes {
            on_event(BenchEvent::Allocating {
                bytes_written: written,
                total_bytes,
            });
            last_reported = written;
        }
    }

    on_event(BenchEvent::Flushing {
        phase_idx: None,
        elapsed_ms: elapsed_ms_since(run_start, Instant::now()),
    });
    file.flush()
        .map_err(|err| map_io_error(err, "pre-fill flush"))?;
    file.sync_all()
        .map_err(|err| map_io_error(err, "pre-fill sync"))?;
    Ok(())
}

fn flush_barrier(path: &Path) -> Result<(), DiskError> {
    let file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|err| map_io_error(err, format!("open for flush {}", path.display())))?;
    file.sync_all()
        .map_err(|err| map_io_error(err, format!("flush barrier {}", path.display())))?;
    Ok(())
}

struct ChannelSink {
    tx: mpsc::Sender<Vec<IoCompletion>>,
    pending: Vec<IoCompletion>,
    last_flush: Instant,
}

impl ChannelSink {
    fn new(tx: mpsc::Sender<Vec<IoCompletion>>) -> Self {
        Self {
            tx,
            pending: Vec::new(),
            last_flush: Instant::now(),
        }
    }
}

impl CompletionSink for ChannelSink {
    fn record(&mut self, completion: IoCompletion) {
        self.pending.push(completion);
        if self.pending.len() >= COMPLETION_FLUSH_THRESHOLD
            || self.last_flush.elapsed() >= COMPLETION_FLUSH_INTERVAL
        {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.last_flush = Instant::now();
        if self.pending.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.pending);
        let _ = self.tx.send(batch);
    }
}

impl Drop for ChannelSink {
    fn drop(&mut self) {
        self.flush();
    }
}

struct Bucket {
    start_ns: u64,
    last_ns: u64,
    bytes: u64,
    ops: u64,
    hist: LatencyHistogram,
}

struct SegmentCollector {
    phase_idx: usize,
    pass_idx: u32,
    is_warmup: bool,
    segment_start: Instant,
    tick_ns: u64,
    buckets: BTreeMap<u64, Bucket>,
    flushed_through_bucket: u64,
    read_bytes: u64,
    write_bytes: u64,
    ops: u64,
    hist: LatencyHistogram,
}

impl SegmentCollector {
    fn new(
        phase_idx: usize,
        pass_idx: u32,
        is_warmup: bool,
        segment_start: Instant,
        tick_ns: u64,
    ) -> Self {
        Self {
            phase_idx,
            pass_idx,
            is_warmup,
            segment_start,
            tick_ns: tick_ns.max(1),
            buckets: BTreeMap::new(),
            flushed_through_bucket: 0,
            read_bytes: 0,
            write_bytes: 0,
            ops: 0,
            hist: LatencyHistogram::new(),
        }
    }

    fn ingest_batch(&mut self, batch: Vec<IoCompletion>) {
        for completion in batch {
            if completion.is_write {
                self.write_bytes = self.write_bytes.saturating_add(completion.bytes);
            } else {
                self.read_bytes = self.read_bytes.saturating_add(completion.bytes);
            }
            self.ops = self.ops.saturating_add(1);
            self.hist.record_ns(completion.latency_ns);

            let offset_ns = u64::try_from(
                completion
                    .completed_at
                    .saturating_duration_since(self.segment_start)
                    .as_nanos(),
            )
            .unwrap_or(u64::MAX);
            let bucket_idx = offset_ns / self.tick_ns;
            if bucket_idx < self.flushed_through_bucket {
                continue;
            }
            let bucket = self.buckets.entry(bucket_idx).or_insert_with(|| Bucket {
                start_ns: bucket_idx.saturating_mul(self.tick_ns),
                last_ns: offset_ns,
                bytes: 0,
                ops: 0,
                hist: LatencyHistogram::new(),
            });
            bucket.last_ns = bucket.last_ns.max(offset_ns);
            bucket.bytes = bucket.bytes.saturating_add(completion.bytes);
            bucket.ops = bucket.ops.saturating_add(1);
            bucket.hist.record_ns(completion.latency_ns);
        }
    }

    fn make_tick(
        &self,
        bucket: Bucket,
        span_end_ns: u64,
        run_start: Instant,
        phase_start: Instant,
    ) -> Option<BenchTick> {
        let span_ns = span_end_ns.saturating_sub(bucket.start_ns);
        if span_ns < MIN_BUCKET_NS || bucket.ops == 0 {
            return None;
        }
        let interval_mb_s = sanitize_f64(bucket.bytes as f64 * 1_000.0 / span_ns as f64);
        let interval_iops = sanitize_f64(bucket.ops as f64 * 1_000_000_000.0 / span_ns as f64);
        let end_instant = self
            .segment_start
            .checked_add(Duration::from_nanos(span_end_ns))
            .unwrap_or(self.segment_start);
        Some(BenchTick {
            phase_idx: self.phase_idx,
            pass_idx: self.pass_idx,
            is_warmup: self.is_warmup,
            elapsed_ms: elapsed_ms_since(run_start, end_instant),
            phase_elapsed_ms: elapsed_ms_since(phase_start, end_instant),
            interval_mb_s,
            interval_iops,
            interval_latency: bucket.hist.to_stats(),
        })
    }

    fn flush_ready(
        &mut self,
        now: Instant,
        run_start: Instant,
        phase_start: Instant,
        on_event: &mut (dyn FnMut(BenchEvent) + Send),
        ticks: &mut Vec<BenchTick>,
    ) {
        let now_offset_ns =
            u64::try_from(now.saturating_duration_since(self.segment_start).as_nanos())
                .unwrap_or(u64::MAX);
        let safe_offset = now_offset_ns.saturating_sub(LIVE_FLUSH_GRACE_NS);

        while let Some((&bucket_idx, _)) = self.buckets.first_key_value() {
            let bucket_end_ns = bucket_idx
                .saturating_mul(self.tick_ns)
                .saturating_add(self.tick_ns);
            if bucket_end_ns > safe_offset {
                break;
            }
            let Some((_, bucket)) = self.buckets.pop_first() else {
                break;
            };
            self.flushed_through_bucket = self
                .flushed_through_bucket
                .max(bucket_idx.saturating_add(1));
            if let Some(tick) = self.make_tick(bucket, bucket_end_ns, run_start, phase_start) {
                ticks.push(tick.clone());
                on_event(BenchEvent::Tick(tick));
            }
        }
    }

    fn finish(
        &mut self,
        end: Instant,
        run_start: Instant,
        phase_start: Instant,
        on_event: &mut (dyn FnMut(BenchEvent) + Send),
        ticks: &mut Vec<BenchTick>,
    ) -> SegmentResult {
        let end_offset_ns =
            u64::try_from(end.saturating_duration_since(self.segment_start).as_nanos())
                .unwrap_or(u64::MAX);

        while let Some((bucket_idx, bucket)) = self.buckets.pop_first() {
            self.flushed_through_bucket = self
                .flushed_through_bucket
                .max(bucket_idx.saturating_add(1));
            let bucket_end_ns = bucket_idx
                .saturating_mul(self.tick_ns)
                .saturating_add(self.tick_ns);
            let span_end_ns = bucket_end_ns
                .min(end_offset_ns)
                .max(bucket.last_ns)
                .min(bucket_end_ns);
            if let Some(tick) = self.make_tick(bucket, span_end_ns, run_start, phase_start) {
                ticks.push(tick.clone());
                on_event(BenchEvent::Tick(tick));
            }
        }

        SegmentResult {
            read_bytes: self.read_bytes,
            write_bytes: self.write_bytes,
            ops: self.ops,
            hist: std::mem::take(&mut self.hist),
            elapsed_ns: end_offset_ns,
        }
    }
}

#[derive(Debug)]
struct SegmentResult {
    read_bytes: u64,
    write_bytes: u64,
    ops: u64,
    hist: LatencyHistogram,
    elapsed_ns: u64,
}

struct PhaseAccumulator {
    phase_idx: usize,
    spec: BenchPhaseSpec,
    read_bytes: u64,
    write_bytes: u64,
    ops_completed: u64,
    total_timed_bytes: u128,
    total_timed_ops: u128,
    total_timed_elapsed_ns: u128,
    latency: LatencyHistogram,
    per_pass_mb_s: Vec<f64>,
}

impl PhaseAccumulator {
    fn new(phase_idx: usize, spec: BenchPhaseSpec) -> Self {
        Self {
            phase_idx,
            spec,
            read_bytes: 0,
            write_bytes: 0,
            ops_completed: 0,
            total_timed_bytes: 0,
            total_timed_ops: 0,
            total_timed_elapsed_ns: 0,
            latency: LatencyHistogram::new(),
            per_pass_mb_s: Vec::new(),
        }
    }

    fn record_timed_pass(&mut self, result: SegmentResult) {
        let elapsed_ns = result.elapsed_ns.max(1);
        let bytes = result.read_bytes.saturating_add(result.write_bytes);
        let mb_s = sanitize_f64(bytes as f64 * 1_000.0 / elapsed_ns as f64);
        self.per_pass_mb_s.push(mb_s);
        self.read_bytes = self.read_bytes.saturating_add(result.read_bytes);
        self.write_bytes = self.write_bytes.saturating_add(result.write_bytes);
        self.ops_completed = self.ops_completed.saturating_add(result.ops);
        self.total_timed_bytes += u128::from(bytes);
        self.total_timed_ops += u128::from(result.ops);
        self.total_timed_elapsed_ns += u128::from(elapsed_ns);
        self.latency.merge(&result.hist);
    }

    fn finish(&self) -> PhaseSummary {
        let (avg_mb_s, avg_iops) = if self.total_timed_elapsed_ns > 0 {
            let elapsed = self.total_timed_elapsed_ns as f64;
            (
                sanitize_f64(self.total_timed_bytes as f64 * 1_000.0 / elapsed),
                sanitize_f64(self.total_timed_ops as f64 * 1_000_000_000.0 / elapsed),
            )
        } else {
            (0.0, 0.0)
        };

        let mut sorted = self.per_pass_mb_s.clone();
        sorted.sort_by(f64::total_cmp);
        let best_mb_s = sorted.last().copied().map(sanitize_f64).unwrap_or(0.0);
        let median_mb_s = if sorted.is_empty() {
            0.0
        } else if sorted.len() % 2 == 1 {
            sorted[sorted.len() / 2]
        } else {
            sanitize_f64((sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0)
        };

        PhaseSummary {
            phase_idx: self.phase_idx,
            spec: self.spec,
            read_bytes: self.read_bytes,
            write_bytes: self.write_bytes,
            ops_completed: self.ops_completed,
            avg_mb_s,
            best_mb_s,
            median_mb_s,
            avg_iops,
            latency: self.latency.to_stats(),
            per_pass_mb_s: self.per_pass_mb_s.clone(),
        }
    }
}

struct SegmentParams<'a> {
    engine: &'a dyn PhaseEngine,
    path: &'a Path,
    config: &'a BenchConfig,
    spec: BenchPhaseSpec,
    pool: &'a Arc<BufferPool>,
    pool_abandoned: &'a Arc<AtomicBool>,
    cancel: &'a AtomicBool,
    run_start: Instant,
    phase_start: Instant,
    phase_idx: usize,
    pass_idx: u32,
    is_warmup: bool,
}

fn run_segment_scoped<'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    params: SegmentParams<'scope>,
    on_event: &mut (dyn FnMut(BenchEvent) + Send),
    ticks: &mut Vec<BenchTick>,
) -> Result<SegmentResult, DiskError> {
    let SegmentParams {
        engine,
        path,
        config,
        spec,
        pool,
        pool_abandoned,
        cancel,
        run_start,
        phase_start,
        phase_idx,
        pass_idx,
        is_warmup,
    } = params;
    let duration_ms = if is_warmup {
        spec.warmup_ms
    } else {
        spec.duration_ms
    };
    let segment_start = Instant::now();
    let end_at = segment_start
        .checked_add(Duration::from_millis(duration_ms))
        .ok_or_else(|| {
            DiskError::InvalidConfig(format!(
                "phase {phase_idx} pass {pass_idx}: duration {duration_ms} ms cannot be represented as an Instant deadline"
            ))
        })?;
    let tick_ns = config
        .tick_interval_ms
        .saturating_mul(1_000_000)
        .max(1_000_000);

    let base_seed = 0x6265_6E63_685F_3031u64 ^ ((phase_idx as u64) << 32) ^ u64::from(pass_idx);
    let mut workloads = Vec::with_capacity(spec.threads as usize);
    for thread_id in 0..spec.threads {
        workloads.push(Workload::from_phase(&spec, config, thread_id, base_seed)?);
    }

    let (tx, rx) = mpsc::channel::<Vec<IoCompletion>>();
    let mut handles = Vec::with_capacity(spec.threads as usize);
    for (thread_id, mut workload) in workloads.into_iter().enumerate() {
        let tx_clone = tx.clone();
        let pool_for_worker = Arc::clone(pool);
        let pool_abandoned_for_worker = Arc::clone(pool_abandoned);
        let handle = scope.spawn(move || -> Result<(), DiskError> {
            let mut sink = ChannelSink::new(tx_clone);
            let result = {
                let mut ctx = WorkerContext {
                    path,
                    config,
                    spec,
                    pass_idx,
                    thread_id,
                    is_warmup,
                    end_at,
                    cancel,
                    pool: pool_for_worker,
                    pool_abandoned: pool_abandoned_for_worker,
                    workload: &mut workload,
                    sink: &mut sink,
                };
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.run_worker(&mut ctx)
                })) {
                    Ok(result) => result,
                    Err(payload) => {
                        cancel.store(true, Ordering::Relaxed);
                        std::panic::resume_unwind(payload);
                    }
                }
            };
            if result.is_err() {
                cancel.store(true, Ordering::Relaxed);
            }
            sink.flush();
            result
        });
        handles.push(handle);
    }
    drop(tx);

    let mut collector =
        SegmentCollector::new(phase_idx, pass_idx, is_warmup, segment_start, tick_ns);

    loop {
        match rx.recv_timeout(LIVE_RECV_TIMEOUT) {
            Ok(batch) => {
                collector.ingest_batch(batch);
                while let Ok(extra) = rx.try_recv() {
                    collector.ingest_batch(extra);
                }
                collector.flush_ready(Instant::now(), run_start, phase_start, on_event, ticks);
            }
            Err(RecvTimeoutError::Timeout) => {
                collector.flush_ready(Instant::now(), run_start, phase_start, on_event, ticks);
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    let mut first_error: Option<DiskError> = None;
    for handle in handles {
        match handle.join() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
    if let Some(err) = first_error {
        return Err(err);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(DiskError::Cancelled);
    }

    let actual_end = Instant::now();
    Ok(collector.finish(actual_end, run_start, phase_start, on_event, ticks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::UnsupportedEngine;
    use ferrodisc_core::{AccessPattern, DurabilityMode};
    use std::path::PathBuf;

    fn valid_config(target_dir: PathBuf) -> BenchConfig {
        BenchConfig {
            target_dir,
            test_file_size_bytes: 64 * 4_096,
            fill_mode: FillMode::Zero,
            durability: DurabilityMode::Unbuffered,
            alignment_bytes: 4_096,
            tick_interval_ms: 50,
            thermal_abort_c: None,
            phases: vec![BenchPhaseSpec {
                pattern: AccessPattern::Sequential,
                block_size_bytes: 4_096,
                queue_depth: 1,
                threads: 1,
                read_percent: 100,
                warmup_ms: 0,
                duration_ms: 10,
                passes: 1,
            }],
        }
    }

    #[test]
    fn rejects_missing_or_nonexistent_target_dir() {
        let cancel = AtomicBool::new(false);
        let mut events: Vec<BenchEvent> = Vec::new();
        let mut on_event = |event: BenchEvent| events.push(event);

        let missing = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/definitely-not-a-real-bench-dir");
        assert!(!missing.exists());
        let config = valid_config(missing);
        match run_benchmark(&config, Instant::now(), &cancel, &mut on_event) {
            Err(DiskError::InvalidConfig(message)) => {
                assert!(message.contains("target directory"));
            }
            other => panic!("expected InvalidConfig, got {other:?}"),
        }

        let file_target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        assert!(file_target.is_file());
        let config = valid_config(file_target);
        match run_benchmark(&config, Instant::now(), &cancel, &mut on_event) {
            Err(DiskError::InvalidConfig(message)) => {
                assert!(message.contains("target directory"));
            }
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
    }

    #[test]
    fn validation_runs_before_filesystem_checks() {
        let cancel = AtomicBool::new(false);
        let mut event_count = 0usize;
        let mut on_event = |_event: BenchEvent| event_count += 1;
        let mut config = valid_config(PathBuf::from("/definitely/not/a/real/dir"));
        config.phases.clear();
        match run_benchmark(&config, Instant::now(), &cancel, &mut on_event) {
            Err(DiskError::InvalidConfig(message)) => {
                assert!(message.contains("at least one"));
            }
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
        assert_eq!(event_count, 0);
    }

    #[test]
    fn probe_writes_at_zero_and_resets_offset_before_readback()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!(
            ".ferrodisc_probe_test_{}_{}.bin",
            std::process::id(),
            now_epoch_ms()
        ));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)?;
        let original = vec![0xAAu8; 8_192];
        file.write_all(&original)?;
        file.seek(SeekFrom::End(0))?;

        let seed = 0xABCD_EF01_2345_6789;
        probe_direct_io(&mut file, 4_096, 4_096, seed)?;

        let mut expected = AlignedBuf::new(4_096, 4_096, 4_096)?;
        Xoshiro256PlusPlus::from_seed(seed).fill_bytes(expected.as_mut_slice());
        let mut first_block = vec![0u8; 4_096];
        let mut second_block = vec![0u8; 4_096];
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut first_block)?;
        file.read_exact(&mut second_block)?;
        assert_eq!(first_block, expected.as_slice());
        assert_eq!(second_block, vec![0xAAu8; 4_096]);

        drop(file);
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[test]
    fn segment_collector_emits_warmup_tick_and_skips_short_trailing_bucket() {
        let start = Instant::now();
        let run_start = start - Duration::from_millis(100);
        let phase_start = start - Duration::from_millis(50);
        let mut collector = SegmentCollector::new(2, 1, true, start, 100_000_000);
        collector.ingest_batch(vec![
            IoCompletion {
                completed_at: start + Duration::from_millis(10),
                latency_ns: 1_000_000,
                bytes: 1_000,
                is_write: false,
            },
            IoCompletion {
                completed_at: start + Duration::from_millis(110),
                latency_ns: 2_000_000,
                bytes: 2_000,
                is_write: true,
            },
        ]);

        let mut ticks = Vec::new();
        let mut events = Vec::new();
        let mut on_event = |event: BenchEvent| events.push(event);
        let result = collector.finish(
            start + Duration::from_millis(115),
            run_start,
            phase_start,
            &mut on_event,
            &mut ticks,
        );

        assert_eq!(ticks.len(), 1);
        let tick = &ticks[0];
        assert_eq!(tick.phase_idx, 2);
        assert_eq!(tick.pass_idx, 1);
        assert!(tick.is_warmup);
        assert_eq!(tick.elapsed_ms, 200);
        assert_eq!(tick.phase_elapsed_ms, 150);
        assert!((tick.interval_mb_s - 0.01).abs() < 1e-9);
        assert!((tick.interval_iops - 10.0).abs() < 1e-9);
        assert_eq!(result.read_bytes, 1_000);
        assert_eq!(result.write_bytes, 2_000);
        assert_eq!(result.ops, 2);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], BenchEvent::Tick(_)));
    }

    #[test]
    fn phase_accumulator_computes_aggregate_summary() {
        let spec = valid_config(PathBuf::from("/tmp")).phases[0];
        let mut acc = PhaseAccumulator::new(0, spec);

        let mut hist_a = LatencyHistogram::new();
        hist_a.record_ns(1_000_000);
        acc.record_timed_pass(SegmentResult {
            read_bytes: 1_000_000,
            write_bytes: 0,
            ops: 10,
            hist: hist_a,
            elapsed_ns: 1_000_000,
        });

        let mut hist_b = LatencyHistogram::new();
        hist_b.record_ns(2_000_000);
        acc.record_timed_pass(SegmentResult {
            read_bytes: 0,
            write_bytes: 1_000_000,
            ops: 10,
            hist: hist_b,
            elapsed_ns: 2_000_000,
        });

        let summary = acc.finish();
        assert_eq!(summary.read_bytes, 1_000_000);
        assert_eq!(summary.write_bytes, 1_000_000);
        assert_eq!(summary.ops_completed, 20);
        assert!((summary.per_pass_mb_s[0] - 1_000.0).abs() < 1e-6);
        assert!((summary.per_pass_mb_s[1] - 500.0).abs() < 1e-6);
        assert!((summary.best_mb_s - 1_000.0).abs() < 1e-6);
        assert!((summary.median_mb_s - 750.0).abs() < 1e-6);
        assert!((summary.avg_mb_s - 666.666_666).abs() < 1e-3);
        assert!((summary.avg_iops - 6_666.666_666).abs() < 1e-3);
        assert!(summary.latency.max_us >= 1_000);
    }

    #[test]
    fn stub_engine_run_cleans_up_temp_file() -> Result<(), Box<dyn std::error::Error>> {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/bench-tests");
        let dir = base.join(format!(
            "runner-stub-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir)?;
        let config = valid_config(dir.clone());
        let cancel = AtomicBool::new(false);
        let mut events: Vec<BenchEvent> = Vec::new();
        let mut on_event = |event: BenchEvent| events.push(event);
        let engine = UnsupportedEngine;
        let result =
            run_benchmark_with_engine(&config, Instant::now(), &cancel, &mut on_event, &engine);
        match result {
            Err(DiskError::DirectIoUnsupported(_)) => {}
            Err(DiskError::InsufficientSpace { .. }) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Ok(());
            }
            other => panic!("expected DirectIoUnsupported, got {other:?}"),
        }
        let leftovers = std::fs::read_dir(&dir)?
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(".bench_") && name.ends_with(".tmp"))
            })
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
