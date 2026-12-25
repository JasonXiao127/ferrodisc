//! Aligned heap buffer suitable for direct I/O.

use ferrodisc_core::DiskError;
use std::alloc::{Layout, alloc_zeroed, dealloc, handle_alloc_error};
use std::ptr::NonNull;

/// Platform minimum alignment for direct I/O buffers.
pub const PLATFORM_MIN_ALIGNMENT: usize = if cfg!(target_os = "macos") {
    16_384
} else {
    4_096
};

pub struct AlignedBuf {
    ptr: NonNull<u8>,
    len: usize,
    layout: Layout,
}

impl std::fmt::Debug for AlignedBuf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlignedBuf")
            .field("ptr", &self.ptr)
            .field("len", &self.len)
            .field("alignment", &self.layout.align())
            .finish()
    }
}

impl AlignedBuf {
    /// Allocate `size` bytes aligned to `max(4096 [macOS: 16384], logical_block_size, extra_align)`.
    pub fn new(
        size: usize,
        logical_block_size: usize,
        extra_align: usize,
    ) -> Result<Self, DiskError> {
        let align = PLATFORM_MIN_ALIGNMENT
            .max(logical_block_size)
            .max(extra_align);
        let alloc_size = size.max(1);
        let layout = Layout::from_size_align(alloc_size, align).map_err(|err| {
            DiskError::InvalidConfig(format!(
                "invalid aligned buffer layout (size={alloc_size}, align={align}): {err}"
            ))
        })?;

        // SAFETY: `layout` has non-zero size and valid power-of-two alignment.
        let raw = unsafe { alloc_zeroed(layout) };
        let ptr = match NonNull::new(raw) {
            Some(ptr) => ptr,
            None => handle_alloc_error(layout),
        };

        Ok(Self {
            ptr,
            len: size,
            layout,
        })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn alignment(&self) -> usize {
        self.layout.align()
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.ptr.as_ptr()
    }

    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    /// Raw mutable pointer that may be shared across scoped worker threads.
    pub fn raw_mut_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: the pointer is non-null and aligned, and `len` (including zero) is valid for
        // the underlying allocation.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `&mut self` guarantees exclusive access; pointer and length are valid.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` was allocated by `std::alloc::alloc_zeroed` with this exact layout.
        unsafe { dealloc(self.ptr.as_ptr(), self.layout) };
    }
}

// SAFETY: `AlignedBuf` owns its heap allocation exclusively; moving it across threads is safe.
unsafe impl Send for AlignedBuf {}

// SAFETY: shared access only exposes read-only slices or raw pointers that require unsafe
// dereferencing by callers.
unsafe impl Sync for AlignedBuf {}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn alignment_honors_platform_minimum_and_requested_alignment() {
        assert_send_sync::<AlignedBuf>();

        let buf = match AlignedBuf::new(8_192, 512, 512) {
            Ok(buf) => buf,
            Err(err) => panic!("unexpected allocation error: {err}"),
        };
        assert_eq!(buf.len(), 8_192);
        assert_eq!(buf.alignment(), PLATFORM_MIN_ALIGNMENT);
        assert_eq!(buf.as_ptr() as usize % PLATFORM_MIN_ALIGNMENT, 0);

        let buf = match AlignedBuf::new(4_096, 512, 32_768) {
            Ok(buf) => buf,
            Err(err) => panic!("unexpected allocation error: {err}"),
        };
        assert_eq!(buf.alignment(), 32_768);
        assert_eq!(buf.as_ptr() as usize % 32_768, 0);
    }

    #[test]
    fn slices_are_writable_and_zero_length_is_handled() {
        let mut buf = match AlignedBuf::new(4_096, 4_096, 4_096) {
            Ok(buf) => buf,
            Err(err) => panic!("unexpected allocation error: {err}"),
        };
        buf.as_mut_slice()[..4].copy_from_slice(&[1, 2, 3, 4]);
        assert_eq!(&buf.as_slice()[..4], &[1, 2, 3, 4]);

        let empty = match AlignedBuf::new(0, 4_096, 4_096) {
            Ok(buf) => buf,
            Err(err) => panic!("unexpected allocation error: {err}"),
        };
        assert!(empty.is_empty());
        assert!(empty.as_slice().is_empty());
    }

    #[test]
    fn invalid_alignment_is_rejected() {
        match AlignedBuf::new(4_096, 4_096, 5_000) {
            Err(DiskError::InvalidConfig(message)) => {
                assert!(message.contains("layout"));
            }
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
    }
}
