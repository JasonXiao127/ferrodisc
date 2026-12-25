//! Deterministic sequential/random block workloads for benchmark workers.

use crate::prng::Xoshiro256PlusPlus;
use ferrodisc_core::{AccessPattern, BenchConfig, BenchPhaseSpec, DiskError};

#[derive(Debug, Clone)]
pub struct Workload {
    pattern: AccessPattern,
    file_size_bytes: u64,
    block_size_bytes: u32,
    num_blocks: u64,
    slice_start_block: u64,
    slice_len_blocks: u64,
    seq_pos: u64,
    rng: Xoshiro256PlusPlus,
}

impl Workload {
    pub fn new(
        pattern: AccessPattern,
        test_file_size_bytes: u64,
        block_size_bytes: u32,
        threads: u32,
        thread_id: u32,
        base_seed: u64,
    ) -> Result<Self, DiskError> {
        if block_size_bytes == 0 {
            return Err(DiskError::InvalidConfig(
                "workload block_size_bytes must be > 0".to_string(),
            ));
        }
        if threads == 0 {
            return Err(DiskError::InvalidConfig(
                "workload threads must be > 0".to_string(),
            ));
        }
        if thread_id >= threads {
            return Err(DiskError::InvalidConfig(format!(
                "workload thread_id {thread_id} out of range for {threads} threads"
            )));
        }
        let block_size = u64::from(block_size_bytes);
        if !test_file_size_bytes.is_multiple_of(block_size) {
            return Err(DiskError::InvalidConfig(format!(
                "test_file_size_bytes {test_file_size_bytes} not a multiple of block size {block_size}"
            )));
        }
        let num_blocks = test_file_size_bytes / block_size;
        if num_blocks < u64::from(threads) {
            return Err(DiskError::InvalidConfig(format!(
                "workload has {num_blocks} blocks, fewer than threads {threads}"
            )));
        }

        let (slice_start_block, slice_len_blocks) = match pattern {
            AccessPattern::Sequential => seq_block_range(num_blocks, threads, thread_id),
            AccessPattern::Random => (0, num_blocks),
        };
        if pattern == AccessPattern::Sequential && slice_len_blocks == 0 {
            return Err(DiskError::InvalidConfig(format!(
                "thread {thread_id} received an empty sequential slice"
            )));
        }

        let seed = base_seed ^ (u64::from(thread_id) + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        Ok(Self {
            pattern,
            file_size_bytes: test_file_size_bytes,
            block_size_bytes,
            num_blocks,
            slice_start_block,
            slice_len_blocks,
            seq_pos: 0,
            rng: Xoshiro256PlusPlus::from_seed(seed),
        })
    }

    pub fn from_phase(
        spec: &BenchPhaseSpec,
        config: &BenchConfig,
        thread_id: u32,
        base_seed: u64,
    ) -> Result<Self, DiskError> {
        Self::new(
            spec.pattern,
            config.test_file_size_bytes,
            spec.block_size_bytes,
            spec.threads,
            thread_id,
            base_seed,
        )
    }

    pub fn pattern(&self) -> AccessPattern {
        self.pattern
    }

    pub fn block_size_bytes(&self) -> u32 {
        self.block_size_bytes
    }

    pub fn file_size_bytes(&self) -> u64 {
        self.file_size_bytes
    }

    pub fn next_offset(&mut self) -> u64 {
        let block = match self.pattern {
            AccessPattern::Sequential => {
                let local = self.seq_pos % self.slice_len_blocks;
                let block = self.slice_start_block + local;
                self.seq_pos = (self.seq_pos + 1) % self.slice_len_blocks;
                block
            }
            AccessPattern::Random => self.rng.next_u64() % self.num_blocks,
        };
        let offset = block.saturating_mul(u64::from(self.block_size_bytes));
        assert!(
            offset < self.file_size_bytes,
            "workload offset {offset} out of bounds for file size {}",
            self.file_size_bytes
        );
        offset
    }
}

/// Compute `[thread_id * num_blocks / threads, (thread_id + 1) * num_blocks / threads)` in u128.
fn seq_block_range(num_blocks: u64, threads: u32, thread_id: u32) -> (u64, u64) {
    let num = u128::from(num_blocks);
    let threads128 = u128::from(threads);
    let t = u128::from(thread_id);
    let start = t * num / threads128;
    let end = (t + 1) * num / threads128;
    // `end <= num_blocks <= u64::MAX`, so both conversions fit.
    let start64 = start as u64;
    let len64 = (end - start) as u64;
    (start64, len64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const FIVE_GIB: u64 = 5 * 1024 * 1024 * 1024;

    #[test]
    fn seq_slices_are_disjoint_and_cover_file_above_4_gib() {
        let block_size = 1024 * 1024u32;
        let threads = 3u32;
        let num_blocks = FIVE_GIB / u64::from(block_size);
        assert!(FIVE_GIB > u64::from(u32::MAX));

        let mut all_offsets = HashSet::new();
        let mut saw_above_4_gib = false;

        for thread_id in 0..threads {
            let (expected_start, expected_len) = seq_block_range(num_blocks, threads, thread_id);
            let mut workload = match Workload::new(
                AccessPattern::Sequential,
                FIVE_GIB,
                block_size,
                threads,
                thread_id,
                42,
            ) {
                Ok(workload) => workload,
                Err(err) => panic!("unexpected workload error: {err}"),
            };

            let first = workload.next_offset();
            assert_eq!(first, expected_start * u64::from(block_size));
            let mut count = 1usize;
            let mut last = first;
            all_offsets.insert(first);
            while count < expected_len as usize {
                let offset = workload.next_offset();
                assert!(offset < FIVE_GIB);
                assert_eq!(offset % u64::from(block_size), 0);
                assert!(all_offsets.insert(offset), "duplicate offset {offset}");
                if offset >= 4 * 1024 * 1024 * 1024 {
                    saw_above_4_gib = true;
                }
                last = offset;
                count += 1;
            }
            assert_eq!(
                last,
                (expected_start + expected_len - 1) * u64::from(block_size)
            );
            // Next call wraps back to the start of this thread's slice.
            assert_eq!(workload.next_offset(), first);
        }

        assert_eq!(all_offsets.len() as u64, num_blocks);
        assert!(saw_above_4_gib);
    }

    #[test]
    fn seq_large_block_math_uses_u128_without_overflow() {
        // A huge block count (> 2^32) exercises the u128 split arithmetic.
        let num_blocks = 1u64 << 40;
        let ranges: Vec<(u64, u64)> = (0..4)
            .map(|thread_id| seq_block_range(num_blocks, 4, thread_id))
            .collect();
        assert_eq!(ranges[0], (0, 1u64 << 38));
        assert_eq!(ranges[1].0, 1u64 << 38);
        assert_eq!(ranges[2].0, 1u64 << 39);
        assert_eq!(ranges[3].0, (1u64 << 38) * 3);
        let total: u64 = ranges.iter().map(|(_, len)| *len).sum();
        assert_eq!(total, num_blocks);
        for pair in ranges.windows(2) {
            assert_eq!(pair[0].0 + pair[0].1, pair[1].0);
        }
    }

    #[test]
    fn rnd_seed_sequence_matches_formula_and_bounds() {
        let block_size = 1024 * 1024u32;
        let base_seed = 0x1234_5678_9ABC_DEF0;
        let mut workload =
            match Workload::new(AccessPattern::Random, FIVE_GIB, block_size, 2, 0, base_seed) {
                Ok(workload) => workload,
                Err(err) => panic!("unexpected workload error: {err}"),
            };
        let mut reference =
            Xoshiro256PlusPlus::from_seed(base_seed ^ 1u64.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let num_blocks = FIVE_GIB / u64::from(block_size);
        let expected_first = (reference.next_u64() % num_blocks) * u64::from(block_size);
        assert_eq!(workload.next_offset(), expected_first);

        let mut other =
            match Workload::new(AccessPattern::Random, FIVE_GIB, block_size, 2, 1, base_seed) {
                Ok(workload) => workload,
                Err(err) => panic!("unexpected workload error: {err}"),
            };
        let mut saw_above_4_gib = false;
        for _ in 0..2_000 {
            let offset = workload.next_offset();
            assert!(offset < FIVE_GIB);
            assert_eq!(offset % u64::from(block_size), 0);
            if offset >= 4 * 1024 * 1024 * 1024 {
                saw_above_4_gib = true;
            }
            let other_offset = other.next_offset();
            assert!(other_offset < FIVE_GIB);
        }
        assert!(saw_above_4_gib);

        // Same seed and thread id reproduce the same stream.
        let mut again =
            match Workload::new(AccessPattern::Random, FIVE_GIB, block_size, 2, 1, base_seed) {
                Ok(workload) => workload,
                Err(err) => panic!("unexpected workload error: {err}"),
            };
        let mut first_stream =
            match Workload::new(AccessPattern::Random, FIVE_GIB, block_size, 2, 1, base_seed) {
                Ok(workload) => workload,
                Err(err) => panic!("unexpected workload error: {err}"),
            };
        for _ in 0..32 {
            assert_eq!(again.next_offset(), first_stream.next_offset());
        }
    }

    #[test]
    fn rejects_invalid_workload_parameters() {
        let cases = [
            (AccessPattern::Sequential, 4_096u64, 0u32, 1u32, 0u32),
            (AccessPattern::Sequential, 4_096, 4_096, 0, 0),
            (AccessPattern::Sequential, 4_096, 4_096, 1, 1),
            (AccessPattern::Sequential, 4_096, 4_096, 4, 0),
            (AccessPattern::Sequential, 5_000, 4_096, 1, 0),
        ];
        for (pattern, file_size, block_size, threads, thread_id) in cases {
            match Workload::new(pattern, file_size, block_size, threads, thread_id, 0) {
                Err(DiskError::InvalidConfig(_)) => {}
                other => panic!("expected InvalidConfig, got {other:?}"),
            }
        }
    }
}
