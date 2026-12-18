//! A simple bump allocator for the kernel heap.
//!
//! The OS is single-threaded and has no paging/disk yet. A 32 MiB static heap
//! is enough for smoltcp socket buffers, HTTP response bodies, the VFS and
//! downloaded package archives.  is a no-op: this is deliberate for
//! the MVP, because reclaiming bump-allocated blocks without a real allocator
//! would be unsafe. Long sessions can exhaust the heap; the alloc error handler
//! reports it on COM1 instead of corrupting memory.

use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicUsize, Ordering};

const HEAP_SIZE: usize = 32 * 1024 * 1024;

#[repr(align(16))]
struct Heap {
    bytes: [u8; HEAP_SIZE],
}

static mut HEAP: Heap = Heap {
    bytes: [0; HEAP_SIZE],
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// Bytes handed out so far, and the size of the heap in total.
pub fn usage() -> (usize, usize) {
    (NEXT.load(Ordering::Relaxed), HEAP_SIZE)
}

pub struct BumpAllocator;

unsafe impl GlobalAlloc for BumpAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let align = layout.align().max(16);
        let mut offset = NEXT.load(Ordering::Relaxed);
        let aligned = (offset + align - 1) & !(align - 1);
        let Some(end) = aligned.checked_add(layout.size()) else {
            return core::ptr::null_mut();
        };
        if end > HEAP_SIZE {
            return core::ptr::null_mut();
        }
        NEXT.store(end, Ordering::Relaxed);
        let base = core::ptr::addr_of_mut!(HEAP.bytes) as *mut u8;
        offset = aligned;
        unsafe { base.add(offset) }
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {
        // Bump allocator: intentionally never reclaims memory.
    }
}
