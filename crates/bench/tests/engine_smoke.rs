//! End-to-end 16 MiB smoke test and cancel-drain test for the bench engines.

use ferrodisc_bench::run_benchmark;
#[cfg(target_os = "linux")]
use ferrodisc_bench::run_benchmark_with_engine;
use ferrodisc_core::{
    AccessPattern, BenchConfig, BenchEvent, BenchPhaseSpec, DiskError, DurabilityMode, FillMode,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TEST_FILE_BYTES: u64 = 16 * 1024 * 1024;
const BLOCK_SIZE: u32 = 64 * 1024;

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir {
    path: PathBuf,
    base_is_owned: bool,
}

impl TestDir {
    fn create(tag: &str) -> Result<Self, std::io::Error> {
        let (base, base_is_owned) = match std::env::var_os("BENCH_TEST_DIR") {
            Some(dir) => (PathBuf::from(dir), false),
            None => (
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/bench-engine-smoke"),
                true,
            ),
        };
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let counter = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!("{tag}-{}-{nanos}-{counter}", std::process::id()));
        std::fs::create_dir_all(&path)?;
        Ok(Self {
            path,
            base_is_owned,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
        if self.base_is_owned
            && let Some(base) = self.path.parent()
        {
            let _ = std::fs::remove_dir(base);
        }
    }
}

fn phase(
    pattern: AccessPattern,
    read_percent: u8,
    duration_ms: u64,
    queue_depth: u32,
    threads: u32,
) -> BenchPhaseSpec {
    BenchPhaseSpec {
        pattern,
        block_size_bytes: BLOCK_SIZE,
        queue_depth,
        threads,
        read_percent,
        warmup_ms: 0,
        duration_ms,
        passes: 1,
    }
}

fn smoke_config(target_dir: &Path) -> BenchConfig {
    BenchConfig {
        target_dir: target_dir.to_path_buf(),
        test_file_size_bytes: TEST_FILE_BYTES,
        fill_mode: FillMode::Zero,
        durability: DurabilityMode::Unbuffered,
        alignment_bytes: 4_096,
        tick_interval_ms: 20,
        thermal_abort_c: None,
        phases: vec![
            phase(AccessPattern::Sequential, 100, 120, 4, 2),
            phase(AccessPattern::Sequential, 0, 120, 4, 2),
        ],
    }
}

fn assert_phase_results(
    config: &BenchConfig,
    result: &Result<ferrodisc_core::BenchReport, DiskError>,
) {
    let report = match result {
        Ok(report) => report,
        Err(err) => panic!("smoke benchmark failed: {err}"),
    };
    assert_eq!(report.phases.len(), config.phases.len());
    assert!(
        !report.ticks.is_empty(),
        "expected at least one emitted tick"
    );

    let read_phase = &report.phases[0];
    assert!(read_phase.read_bytes > 0, "read phase transferred no reads");
    assert_eq!(read_phase.write_bytes, 0);
    assert!(read_phase.ops_completed > 0);
    assert!(read_phase.avg_mb_s.is_finite());
    assert!(read_phase.avg_mb_s > 0.0);

    let write_phase = &report.phases[1];
    assert_eq!(write_phase.read_bytes, 0);
    assert!(
        write_phase.write_bytes > 0,
        "write phase transferred no writes"
    );
    assert!(write_phase.ops_completed > 0);
    assert!(write_phase.avg_mb_s.is_finite());
    assert!(write_phase.avg_mb_s > 0.0);
}

fn assert_dir_has_no_temp_files(dir: &Path) -> Result<(), std::io::Error> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        assert!(
            !name.to_string_lossy().starts_with(".bench_"),
            "leftover benchmark temp file: {}",
            entry.path().display()
        );
    }
    Ok(())
}

#[test]
fn smoke_16_mib_default_engine_end_to_end() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TestDir::create("smoke-default")?;
    let config = smoke_config(dir.path());
    let cancel = AtomicBool::new(false);
    let mut events: Vec<BenchEvent> = Vec::new();
    let mut on_event = |event: BenchEvent| events.push(event);

    let result = run_benchmark(&config, Instant::now(), &cancel, &mut on_event);
    assert_phase_results(&config, &result);

    let report = match result {
        Ok(report) => report,
        Err(err) => panic!("smoke benchmark failed: {err}"),
    };
    #[cfg(target_os = "linux")]
    assert!(
        matches!(
            report.engine_name.as_str(),
            "linux-io_uring" | "linux-pread-fallback"
        ),
        "unexpected Linux engine name: {}",
        report.engine_name
    );
    #[cfg(windows)]
    assert_eq!(report.engine_name, "win-iocp");
    #[cfg(target_os = "macos")]
    assert_eq!(report.engine_name, "macos");

    assert!(
        events
            .iter()
            .any(|event| matches!(event, BenchEvent::PhaseCompleted { .. })),
        "expected PhaseCompleted events"
    );
    assert_dir_has_no_temp_files(dir.path())?;
    drop(dir);
    Ok(())
}

#[test]
fn cancel_drains_in_flight_io_and_cleans_up() -> Result<(), Box<dyn std::error::Error>> {
    let dir = TestDir::create("cancel-drain")?;
    let mut config = smoke_config(dir.path());
    config.phases = vec![phase(AccessPattern::Sequential, 0, 60_000, 8, 2)];

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_from_event = Arc::clone(&cancel);
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();

    let watchdog_cancel = Arc::clone(&cancel);
    let watchdog = std::thread::spawn(move || {
        if matches!(
            done_rx.recv_timeout(Duration::from_secs(3)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            watchdog_cancel.store(true, Ordering::Relaxed);
        }
    });

    let mut on_event = |event: BenchEvent| {
        if matches!(event, BenchEvent::Tick(_)) {
            cancel_from_event.store(true, Ordering::Relaxed);
        }
    };
    let started = Instant::now();
    let result = run_benchmark(&config, Instant::now(), cancel.as_ref(), &mut on_event);
    let elapsed = started.elapsed();
    drop(done_tx);
    let _ = watchdog.join();

    match result {
        Err(DiskError::Cancelled) => {}
        other => panic!("expected Cancelled after draining in-flight I/O, got {other:?}"),
    }
    assert!(
        elapsed < Duration::from_secs(5),
        "cancel drain took too long: {elapsed:?}"
    );
    assert_dir_has_no_temp_files(dir.path())?;
    drop(dir);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn smoke_16_mib_explicit_linux_engines() -> Result<(), Box<dyn std::error::Error>> {
    use ferrodisc_bench::engine::linux_pread::LinuxPreadEngine;
    use ferrodisc_bench::engine::linux_uring::LinuxUringEngine;

    let engines: [(&str, Box<dyn ferrodisc_bench::PhaseEngine>); 2] = [
        ("uring", Box::new(LinuxUringEngine::new())),
        ("pread", Box::new(LinuxPreadEngine::new())),
    ];

    for (label, engine) in engines {
        let dir = TestDir::create(&format!("smoke-{label}"))?;
        let config = smoke_config(dir.path());
        let cancel = AtomicBool::new(false);
        let mut on_event = |_event: BenchEvent| {};
        let result = run_benchmark_with_engine(
            &config,
            Instant::now(),
            &cancel,
            &mut on_event,
            engine.as_ref(),
        );
        assert_phase_results(&config, &result);
        if label == "pread" {
            let report = match result {
                Ok(report) => report,
                Err(err) => panic!("pread smoke failed: {err}"),
            };
            assert_eq!(report.engine_name, "linux-pread-fallback");
        }
        assert_dir_has_no_temp_files(dir.path())?;
        drop(dir);
    }
    Ok(())
}
