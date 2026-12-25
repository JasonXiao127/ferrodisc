//! Single contiguous aligned buffer pool shared by benchmark worker threads.

use crate::aligned_buf::AlignedBuf;
use ferrodisc_core::DiskError;

/// Minimum buffer-pool allocation (16 MiB).
pub const MIN_POOL_BYTES: usize = 16 * 1024 * 1024;
/// Maximum in-flight buffer budget validated by the core configuration rules (512 MiB).
pub const MAX_POOL_BYTES: usize = 512 * 1024 * 1024;

pub struct BufferPool {
    buf: AlignedBuf,
}

impl std::fmt::Debug for BufferPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BufferPool")
            .field("len", &self.buf.len())
            .field("alignment", &self.buf.alignment())
            .finish()
    }
}

fn pool_size_bytes(max_block_size: usize, min_bytes: usize) -> Result<usize, DiskError> {
    if max_block_size == 0 {
        return Err(DiskError::InvalidConfig(
            "buffer pool max_block_size must be > 0".to_string(),
        ));
    }
    if max_block_size > MAX_POOL_BYTES || min_bytes > MAX_POOL_BYTES {
        return Err(DiskError::InvalidConfig(format!(
            "buffer pool request (block {max_block_size} B, minimum {min_bytes} B) exceeds {MAX_POOL_BYTES} B in-flight budget"
        )));
    }
    let mut size = MIN_POOL_BYTES.max(max_block_size);
    if min_bytes > size {
        let blocks = min_bytes
            .div_ceil(max_block_size)
            .checked_next_power_of_two()
            .ok_or_else(|| {
                DiskError::InvalidConfig(format!(
                    "buffer pool block count overflow for {min_bytes} B required at {max_block_size} B blocks"
                ))
            })?;
        size = blocks.checked_mul(max_block_size).ok_or_else(|| {
            DiskError::InvalidConfig(format!(
                "buffer pool size overflow for {blocks} blocks of {max_block_size} B"
            ))
        })?;
    }
    if size > MAX_POOL_BYTES {
        return Err(DiskError::InvalidConfig(format!(
            "buffer pool size {size} B exceeds {MAX_POOL_BYTES} B in-flight budget"
        )));
    }
    Ok(size)
}

impl BufferPool {
    /// Allocate one contiguous buffer of `max(16 MiB, max_block_size)`.
    pub fn new(
        max_block_size: usize,
        logical_block_size: usize,
        extra_align: usize,
    ) -> Result<Self, DiskError> {
        Self::new_with_min_bytes(max_block_size, 0, logical_block_size, extra_align)
    }

    /// Allocate one contiguous buffer large enough for `min_bytes` of concurrent in-flight
    /// writes, rounded up so the block count is a power of two and bounded by the 512 MiB
    /// in-flight budget. Also guarantees at least `max(16 MiB, max_block_size)`.
    pub fn new_with_min_bytes(
        max_block_size: usize,
        min_bytes: usize,
        logical_block_size: usize,
        extra_align: usize,
    ) -> Result<Self, DiskError> {
        let size = pool_size_bytes(max_block_size, min_bytes)?;
        let buf = AlignedBuf::new(size, logical_block_size, extra_align)?;
        Ok(Self { buf })
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn alignment(&self) -> usize {
        self.buf.alignment()
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.buf.as_ptr()
    }

    /// Raw mutable base pointer for zero-copy worker writes.
    pub fn as_mut_ptr(&self) -> *mut u8 {
        self.buf.raw_mut_ptr()
    }

    pub fn bytes(&self) -> &[u8] {
        self.buf.as_slice()
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        self.buf.as_mut_slice()
    }

    /// Zero-copy write slot offset:
    /// `((seq * 7 + thread_id) % num_blocks) * block_size`.
    pub fn block_offset(&self, block_size: usize, seq: u64, thread_id: u64) -> usize {
        if block_size == 0 {
            return 0;
        }
        let num_blocks = self.buf.len() / block_size;
        if num_blocks == 0 {
            return 0;
        }
        let offset =
            ((seq.wrapping_mul(7).wrapping_add(thread_id)) % num_blocks as u64) * block_size as u64;
        let offset = usize::try_from(offset).unwrap_or(0);
        debug_assert!(offset % block_size == 0);
        debug_assert!(offset + block_size <= self.buf.len());
        offset
    }

    pub fn block_slice(&self, block_size: usize, seq: u64, thread_id: u64) -> &[u8] {
        let offset = self.block_offset(block_size, seq, thread_id);
        let end = offset.saturating_add(block_size).min(self.buf.len());
        &self.buf.as_slice()[offset..end]
    }

    pub fn block_slice_mut(&mut self, block_size: usize, seq: u64, thread_id: u64) -> &mut [u8] {
        let offset = self.block_offset(block_size, seq, thread_id);
        let end = offset.saturating_add(block_size).min(self.buf.len());
        &mut self.buf.as_mut_slice()[offset..end]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_is_at_least_16_mib_or_max_block_size() {
        let pool = match BufferPool::new(4_096, 4_096, 4_096) {
            Ok(pool) => pool,
            Err(err) => panic!("unexpected allocation error: {err}"),
        };
        assert_eq!(pool.len(), MIN_POOL_BYTES);
        assert_eq!(pool.as_ptr() as usize % pool.alignment(), 0);

        let large = 17 * 1024 * 1024;
        let pool = match BufferPool::new(large, 4_096, 4_096) {
            Ok(pool) => pool,
            Err(err) => panic!("unexpected allocation error: {err}"),
        };
        assert_eq!(pool.len(), large);
        assert_eq!(pool.as_ptr() as usize % pool.alignment(), 0);
    }

    #[test]
    fn block_offset_matches_formula_and_stays_in_bounds() {
        let mut pool = match BufferPool::new(4_096, 4_096, 4_096) {
            Ok(pool) => pool,
            Err(err) => panic!("unexpected allocation error: {err}"),
        };
        let len = pool.len() as u64;

        for block_size in [512usize, 4_096, 1_048_576] {
            let num_blocks = len / block_size as u64;
            for seq in [0u64, 1, 7, 123_456, u64::MAX] {
                for thread_id in [0u64, 1, 2, 63, u64::MAX] {
                    let offset = pool.block_offset(block_size, seq, thread_id);
                    let expected = (((seq.wrapping_mul(7).wrapping_add(thread_id)) % num_blocks)
                        * block_size as u64) as usize;
                    assert_eq!(offset, expected);
                    assert_eq!(offset % block_size, 0);
                    assert!(offset + block_size <= pool.len());

                    let slice = pool.block_slice_mut(block_size, seq, thread_id);
                    assert_eq!(slice.len(), block_size);
                }
            }
        }

        let slice = pool.block_slice_mut(4_096, 3, 2);
        slice[0] = 0xAB;
        assert_eq!(pool.bytes()[23 * 4_096], 0xAB);
    }

    #[test]
    fn block_slice_is_limited_when_block_exceeds_pool() {
        let pool = match BufferPool::new(4_096, 4_096, 4_096) {
            Ok(pool) => pool,
            Err(err) => panic!("unexpected allocation error: {err}"),
        };
        assert_eq!(pool.block_offset(0, 1, 2), 0);
        assert_eq!(pool.block_offset(MIN_POOL_BYTES * 2, 1, 2), 0);
        assert_eq!(
            pool.block_slice(MIN_POOL_BYTES * 2, 1, 2).len(),
            MIN_POOL_BYTES
        );
    }

    #[test]
    fn sizing_covers_high_queue_depth_large_blocks_without_overflow() {
        let large_block = 64 * 1024 * 1024;
        let required = large_block * 8;
        let size = match pool_size_bytes(large_block, required) {
            Ok(size) => size,
            Err(err) => panic!("unexpected pool sizing error: {err}"),
        };
        assert_eq!(size, 512 * 1024 * 1024);
        assert_eq!(size % large_block, 0);
        assert!(size / large_block >= 8);

        let block = 4 * 1024 * 1024;
        let required = block * 8;
        let pool = match BufferPool::new_with_min_bytes(block, required, 4_096, 4_096) {
            Ok(pool) => pool,
            Err(err) => panic!("unexpected allocation error: {err}"),
        };
        assert_eq!(pool.len(), 32 * 1024 * 1024);
        assert!(pool.len() / block >= 8);
        assert_eq!(pool.len() % block, 0);

        for seq in 0..8u64 {
            let offset = pool.block_offset(block, seq, 0);
            assert_eq!(offset % block, 0);
            assert!(offset + block <= pool.len());
        }

        assert!(pool_size_bytes(large_block, MAX_POOL_BYTES + 1).is_err());
        assert!(pool_size_bytes(0, 0).is_err());
    }
}
