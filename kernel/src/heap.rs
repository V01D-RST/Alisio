//! Lets the kernel use `Box`, `Vec` and the rest of `alloc`.
//!
//! Running out of memory is an error, never a wait. Whatever depends on a size that comes
//! from outside must ask first, with functions such as `Vec::try_reserve`: those that
//! cannot report an error end in a panic.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::{NonNull, null_mut};

use alisio_heap::Heap;

use crate::lock::Lock;
use crate::memory::KernelPages;

struct KernelHeap(Lock<Heap<KernelPages>>);

#[global_allocator]
static HEAP: KernelHeap = KernelHeap(Lock::new(Heap::new(KernelPages)));

// The heap is only busy if a crash interrupted it, because interrupts wait. The report of the
// crash does not need memory, but if it did, this must not wait for something that will never
// continue.
//
// SAFETY: `Heap` returns memory with the layout it is asked for and never panics to refuse
// it: `None` becomes a null pointer.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0.try_lock().and_then(|mut heap| heap.allocate(layout)).map_or(null_mut(), NonNull::as_ptr)
    }

    unsafe fn dealloc(&self, object: *mut u8, layout: Layout) {
        if let (Some(mut heap), Some(object)) = (self.0.try_lock(), NonNull::new(object)) {
            // SAFETY: promised by the caller.
            unsafe { heap.free(object, layout) };
        }
    }
}
