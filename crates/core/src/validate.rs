use crate::types::{BenchConfig, DiskError};

const MIN_ALIGNMENT_BYTES: u32 = 512;
const MIN_TICK_INTERVAL_MS: u64 = 20;
const MAX_BLOCK_SIZE_BYTES: u32 = 64 * 1024 * 1024;
const MAX_THREADS: u32 = 64;
const MAX_IN_FLIGHT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_SEGMENT_DURATION_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

fn invalid(message: impl Into<String>) -> DiskError {
    DiskError::InvalidConfig(message.into())
}

/// Pure structural validation with zero filesystem calls.
///
/// The caller is responsible for checking that `config.target_dir` exists and is writable.
pub fn validate_config(config: &BenchConfig) -> Result<(), DiskError> {
    if config.phases.is_empty() {
        return Err(invalid("at least one benchmark phase is required"));
    }
    if config.alignment_bytes < MIN_ALIGNMENT_BYTES {
        return Err(invalid(format!(
            "alignment_bytes must be >= {MIN_ALIGNMENT_BYTES}, got {}",
            config.alignment_bytes
        )));
    }
    if !config.alignment_bytes.is_power_of_two() {
        return Err(invalid(format!(
            "alignment_bytes must be a power of two, got {}",
            config.alignment_bytes
        )));
    }
    if config.tick_interval_ms < MIN_TICK_INTERVAL_MS {
        return Err(invalid(format!(
            "tick_interval_ms must be >= {MIN_TICK_INTERVAL_MS}, got {}",
            config.tick_interval_ms
        )));
    }

    for (idx, phase) in config.phases.iter().enumerate() {
        let bs = phase.block_size_bytes;
        if bs == 0 || !bs.is_power_of_two() {
            return Err(invalid(format!(
                "phase {idx}: block_size_bytes must be a nonzero power of two, got {bs}"
            )));
        }
        if bs > MAX_BLOCK_SIZE_BYTES {
            return Err(invalid(format!(
                "phase {idx}: block_size_bytes must be <= {MAX_BLOCK_SIZE_BYTES}, got {bs}"
            )));
        }
        if !bs.is_multiple_of(config.alignment_bytes) {
            return Err(invalid(format!(
                "phase {idx}: block_size_bytes {bs} must be a multiple of alignment_bytes {}",
                config.alignment_bytes
            )));
        }
        if phase.queue_depth < 1 {
            return Err(invalid(format!(
                "phase {idx}: queue_depth must be >= 1, got {}",
                phase.queue_depth
            )));
        }
        if phase.threads < 1 || phase.threads > MAX_THREADS {
            return Err(invalid(format!(
                "phase {idx}: threads must be in 1..={MAX_THREADS}, got {}",
                phase.threads
            )));
        }

        let per_thread = u64::from(bs)
            .checked_mul(u64::from(phase.queue_depth))
            .ok_or_else(|| invalid(format!("phase {idx}: block_size * queue_depth overflowed")))?;
        let total_in_flight = per_thread
            .checked_mul(u64::from(phase.threads))
            .ok_or_else(|| {
                invalid(format!(
                    "phase {idx}: block_size * queue_depth * threads overflowed"
                ))
            })?;
        if total_in_flight > MAX_IN_FLIGHT_BYTES {
            return Err(invalid(format!(
                "phase {idx}: in-flight buffer (block_size * queue_depth * threads = {total_in_flight} B) exceeds {MAX_IN_FLIGHT_BYTES} B (512 MiB)"
            )));
        }

        if phase.read_percent > 100 {
            return Err(invalid(format!(
                "phase {idx}: read_percent must be <= 100, got {}",
                phase.read_percent
            )));
        }
        if phase.duration_ms < 1 || phase.duration_ms > MAX_SEGMENT_DURATION_MS {
            return Err(invalid(format!(
                "phase {idx}: duration_ms must be in 1..={MAX_SEGMENT_DURATION_MS}, got {}",
                phase.duration_ms
            )));
        }
        if phase.warmup_ms > MAX_SEGMENT_DURATION_MS {
            return Err(invalid(format!(
                "phase {idx}: warmup_ms must be <= {MAX_SEGMENT_DURATION_MS}, got {}",
                phase.warmup_ms
            )));
        }
        if phase.passes < 1 {
            return Err(invalid(format!(
                "phase {idx}: passes must be >= 1, got {}",
                phase.passes
            )));
        }

        let block_bytes = u64::from(bs);
        if !config.test_file_size_bytes.is_multiple_of(block_bytes) {
            return Err(invalid(format!(
                "phase {idx}: test_file_size_bytes {} must be a multiple of block_size_bytes {block_bytes}",
                config.test_file_size_bytes
            )));
        }
        let blocks = config.test_file_size_bytes / block_bytes;
        if blocks < u64::from(phase.threads) {
            return Err(invalid(format!(
                "phase {idx}: test file has {blocks} blocks, fewer than threads {}",
                phase.threads
            )));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{AccessPattern, BenchConfig, BenchPhaseSpec, DurabilityMode, FillMode};
    use std::path::PathBuf;

    fn valid_config() -> BenchConfig {
        BenchConfig {
            // Deliberately nonexistent: validate_config must never touch the filesystem.
            target_dir: PathBuf::from("/definitely/not/a/real/ferrodisc/bench/target"),
            test_file_size_bytes: 1_073_741_824,
            fill_mode: FillMode::Random,
            durability: DurabilityMode::Unbuffered,
            alignment_bytes: 4_096,
            tick_interval_ms: 100,
            thermal_abort_c: None,
            phases: vec![BenchPhaseSpec {
                pattern: AccessPattern::Sequential,
                block_size_bytes: 1_048_576,
                queue_depth: 8,
                threads: 1,
                read_percent: 100,
                warmup_ms: 1_000,
                duration_ms: 5_000,
                passes: 3,
            }],
        }
    }

    fn assert_invalid(cfg: &BenchConfig, needle: &str) {
        match validate_config(cfg) {
            Err(DiskError::InvalidConfig(msg)) => {
                assert!(msg.contains(needle), "message {msg:?} missing {needle:?}");
            }
            other => panic!("expected InvalidConfig containing {needle:?}, got {other:?}"),
        }
    }

    #[test]
    fn valid_config_passes_without_touching_filesystem() {
        let cfg = valid_config();
        assert!(validate_config(&cfg).is_ok());
        assert!(!cfg.target_dir.exists());
    }

    #[test]
    fn rejects_empty_phases() {
        let mut cfg = valid_config();
        cfg.phases.clear();
        assert_invalid(&cfg, "at least one");
    }

    #[test]
    fn rejects_bad_alignment_and_tick_interval() {
        let mut cfg = valid_config();
        cfg.alignment_bytes = 256;
        assert_invalid(&cfg, "alignment_bytes");

        let mut cfg = valid_config();
        cfg.alignment_bytes = 6_000;
        assert_invalid(&cfg, "power of two");

        let mut cfg = valid_config();
        cfg.tick_interval_ms = 19;
        assert_invalid(&cfg, "tick_interval_ms");

        let mut cfg = valid_config();
        cfg.tick_interval_ms = 20;
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn rejects_bad_block_size_and_alignment_multiple() {
        let mut cfg = valid_config();
        cfg.phases[0].block_size_bytes = 3_000;
        assert_invalid(&cfg, "power of two");

        let mut cfg = valid_config();
        cfg.phases[0].block_size_bytes = 0;
        assert_invalid(&cfg, "nonzero power of two");

        let mut cfg = valid_config();
        cfg.alignment_bytes = 512;
        cfg.phases[0].block_size_bytes = 2_048;
        assert!(validate_config(&cfg).is_ok());

        let mut cfg = valid_config();
        cfg.alignment_bytes = 512;
        cfg.phases[0].block_size_bytes = 512;
        cfg.phases[0].threads = 1;
        cfg.phases[0].queue_depth = 1;
        assert!(validate_config(&cfg).is_ok());

        let mut cfg = valid_config();
        cfg.alignment_bytes = 4_096;
        cfg.phases[0].block_size_bytes = 2_048;
        assert_invalid(&cfg, "multiple of alignment_bytes");
    }

    #[test]
    fn rejects_block_size_above_64_mib() {
        let mut cfg = valid_config();
        cfg.phases[0].block_size_bytes = 128 * 1024 * 1024;
        cfg.phases[0].queue_depth = 1;
        cfg.test_file_size_bytes = 2 * 1024 * 1024 * 1024;
        assert_invalid(&cfg, "67108864");
    }

    #[test]
    fn rejects_bad_queue_depth_and_threads() {
        let mut cfg = valid_config();
        cfg.phases[0].queue_depth = 0;
        assert_invalid(&cfg, "queue_depth");

        let mut cfg = valid_config();
        cfg.phases[0].threads = 0;
        assert_invalid(&cfg, "threads");

        let mut cfg = valid_config();
        cfg.phases[0].threads = 65;
        assert_invalid(&cfg, "threads");

        let mut cfg = valid_config();
        cfg.phases[0].threads = 64;
        cfg.phases[0].block_size_bytes = 4_096;
        cfg.phases[0].queue_depth = 1;
        cfg.test_file_size_bytes = 4_096 * 64;
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn enforces_512_mib_in_flight_ram_cap_with_checked_math() {
        // Exactly 512 MiB: 64 MiB * 8 * 1 -> allowed.
        let mut cfg = valid_config();
        cfg.phases[0].block_size_bytes = 64 * 1024 * 1024;
        cfg.phases[0].queue_depth = 8;
        cfg.phases[0].threads = 1;
        cfg.test_file_size_bytes = 64 * 1024 * 1024;
        assert!(validate_config(&cfg).is_ok());

        // One byte-ish step over via queue depth 9 -> rejected.
        cfg.phases[0].queue_depth = 9;
        assert_invalid(&cfg, "512 MiB");

        // Maximal fields multiply without u64 overflow but still violate the RAM cap.
        let mut cfg = valid_config();
        cfg.phases[0].block_size_bytes = 64 * 1024 * 1024;
        cfg.phases[0].queue_depth = u32::MAX;
        cfg.phases[0].threads = 64;
        cfg.test_file_size_bytes = 64 * 1024 * 1024 * 64;
        assert_invalid(&cfg, "512 MiB");
    }

    #[test]
    fn rejects_bad_read_percent_duration_and_passes() {
        let mut cfg = valid_config();
        cfg.phases[0].read_percent = 101;
        assert_invalid(&cfg, "read_percent");

        let mut cfg = valid_config();
        cfg.phases[0].duration_ms = 0;
        assert_invalid(&cfg, "duration_ms");

        let mut cfg = valid_config();
        cfg.phases[0].duration_ms = u64::MAX;
        assert_invalid(&cfg, "duration_ms");

        let mut cfg = valid_config();
        cfg.phases[0].warmup_ms = u64::MAX;
        assert_invalid(&cfg, "warmup_ms");

        let mut cfg = valid_config();
        cfg.phases[0].passes = 0;
        assert_invalid(&cfg, "passes");

        let mut cfg = valid_config();
        cfg.phases[0].read_percent = 100;
        cfg.phases[0].duration_ms = 1;
        cfg.phases[0].warmup_ms = MAX_SEGMENT_DURATION_MS;
        cfg.phases[0].passes = 1;
        assert!(validate_config(&cfg).is_ok());
    }

    #[test]
    fn enforces_test_file_multiple_and_thread_coverage() {
        let mut cfg = valid_config();
        cfg.test_file_size_bytes = 1_048_576 + 4_096;
        assert_invalid(&cfg, "multiple of block_size_bytes");

        let mut cfg = valid_config();
        cfg.phases[0].block_size_bytes = 4_096;
        cfg.phases[0].queue_depth = 1;
        cfg.phases[0].threads = 4;
        cfg.test_file_size_bytes = 4_096 * 3;
        assert_invalid(&cfg, "fewer than threads");

        cfg.test_file_size_bytes = 4_096 * 4;
        assert!(validate_config(&cfg).is_ok());
    }
}
