//! Lets the kernel use `Box`, `Vec` and the rest of `alloc`.
//!
//! Running out of memory is an error, never a wait. Whatever depends on a size that comes
//! from outside must ask first, with functions such as `Vec::try_reserve`: those that
//! cannot report an error end in a panic.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::{NonNull, null_mut};

use alisio_heap::Heap;

use crate::accounts::{self, AccountId};
use crate::crash;
use crate::lock::{Guard, Lock};
use crate::memory::{self, KernelPages};

/// Each account has a heap, so that a whole block of memory is always of the same one.
struct Heaps {
    of_kernel: Lock<Heap<KernelPages>>,
}

#[global_allocator]
static HEAPS: Heaps = Heaps { of_kernel: Lock::new(Heap::new(KernelPages::of(AccountId::KERNEL))) };

impl Heaps {
    /// Waits if another CPU is using it. During a crash there is none: whoever was using it
    /// has stopped for good, so the report has to do without memory.
    fn of(&self, account: AccountId) -> Option<Guard<'_, Heap<KernelPages>>> {
        let heap = accounts::heap_of(account).unwrap_or(&self.of_kernel);
        (!crash::is_being_reported()).then(|| heap.lock())
    }
}

// SAFETY: `Heap` returns memory with the layout it is asked for and never panics to refuse
// it: `None` becomes a null pointer.
unsafe impl GlobalAlloc for Heaps {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let object = self.of(accounts::current()).and_then(|mut heap| heap.allocate(layout));
        object.map_or(null_mut(), NonNull::as_ptr)
    }

    unsafe fn dealloc(&self, object: *mut u8, layout: Layout) {
        let Some(object) = NonNull::new(object) else { return };
        // Whoever frees it can have another account.
        // SAFETY: promised by the caller.
        let account = memory::owner_of(unsafe { Heap::<KernelPages>::block_of(object, layout) });
        if let Some(mut heap) = self.of(account) {
            // SAFETY: promised by the caller, and that heap has the block.
            unsafe { heap.free(object, layout) };
        }
    }
}
