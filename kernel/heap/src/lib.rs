// Copyright 2027 V01D-RST
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Memory for objects of any size, taken in blocks of pages from somewhere else.
//!
//! Small objects share a block with others of the same size. Which places are free is noted
//! at the start of the block, not in the places themselves, so writing to an object after
//! freeing it does not damage the heap, and freeing twice is noticed.
#![cfg_attr(not(test), no_std)]

use core::alloc::Layout;
use core::ptr::NonNull;

const PAGE_SIZE: usize = 4096;

/// Small objects have sizes from 16 bytes to 2 KiB, doubling. Each size, its own slabs.
const SMALLEST: usize = 16;
const LARGEST: usize = 2048;
const SIZES: usize = (LARGEST / SMALLEST).ilog2() as usize + 1;
const SLAB_ORDER: usize = 2;
const SLAB_SIZE: usize = PAGE_SIZE << SLAB_ORDER;

/// Lends blocks of memory.
///
/// # Safety
/// A block must be memory that can be read and written, aligned to its size, and that nobody
/// else uses until it is given back.
pub unsafe trait PageSource {
    /// A block of `2^order` pages with any contents, or `None` if there is none.
    fn allocate(&mut self, order: usize) -> Option<NonNull<u8>>;

    /// # Safety
    /// `block` must come from [`allocate`](Self::allocate), with the same `order`, and not be
    /// used any more.
    unsafe fn free(&mut self, block: NonNull<u8>, order: usize);
}

pub struct Heap<P> {
    pages: P,
    /// For each size, a list of the slabs that have some free place.
    slabs: [Option<NonNull<Slab>>; SIZES],
    /// Whether the last slab of each size stays when it is empty, in case another object is needed soon.
    keeps_blocks: bool,
}

/// The start of a block that small objects of the same size share. It takes the first places.
struct Slab {
    /// Neighbours in the list. Meaningless when there is no free place.
    next: Option<NonNull<Slab>>,
    previous: Option<NonNull<Slab>>,
    /// Size of each object.
    size: usize,
    free_count: usize,
    /// A bit for each place, set if it is free.
    free: [u64; SLAB_SIZE / SMALLEST / 64],
}

impl Slab {
    fn new(size: usize) -> Self {
        let places = first_place(size)..SLAB_SIZE / size;
        let mut free = [0; _];
        places.clone().for_each(|i| free[i / 64] |= 1 << (i % 64));
        Self { next: None, previous: None, size, free_count: places.len(), free }
    }

    fn take(&mut self) -> Option<usize> {
        let word = self.free.iter().position(|word| *word != 0)?;
        let bit = self.free[word].trailing_zeros() as usize;
        self.free[word] &= !(1 << bit);
        self.free_count -= 1;
        Some(word * 64 + bit)
    }

    fn give_back(&mut self, place: usize) {
        let (word, bit) = (&mut self.free[place / 64], 1 << (place % 64));
        assert!(*word & bit == 0, "memory freed twice");
        *word |= bit;
        self.free_count += 1;
    }

    fn is_empty(&self) -> bool {
        self.free_count == SLAB_SIZE / self.size - first_place(self.size)
    }
}

/// Places that the [`Slab`] itself takes.
const fn first_place(size: usize) -> usize {
    size_of::<Slab>().div_ceil(size)
}

/// How to serve a request.
enum Kind {
    /// In a slab for objects of `SMALLEST << index` bytes.
    Small { index: usize },
    /// In pages of its own.
    Large { order: usize },
}

impl Kind {
    fn of(layout: Layout) -> Self {
        // Every object is aligned to its rounded size.
        let size = layout.size().max(layout.align()).max(SMALLEST);
        if size <= LARGEST {
            Self::Small { index: size.div_ceil(SMALLEST).next_power_of_two().ilog2() as usize }
        } else {
            Self::Large { order: size.div_ceil(PAGE_SIZE).next_power_of_two().ilog2() as usize }
        }
    }
}

// SAFETY: only the heap has pointers to its slabs.
unsafe impl<P: Send> Send for Heap<P> {}

impl<P: PageSource> Heap<P> {
    pub const fn new(pages: P) -> Self {
        Self { pages, slabs: [None; SIZES], keeps_blocks: true }
    }

    /// If not, this does not have any memory while there are no objects.
    pub fn keep_blocks(&mut self, keeps: bool) {
        self.keeps_blocks = keeps;
        if keeps {
            return;
        }
        for index in 0..SIZES {
            let mut next = self.slabs[index];
            // SAFETY: slabs in the lists are valid, and nobody else refers to them. The empty ones do
            // not have any object.
            unsafe {
                while let Some(slab) = next {
                    next = slab.as_ref().next;
                    if slab.as_ref().is_empty() {
                        self.unlink(index, slab);
                        self.pages.free(slab.cast(), SLAB_ORDER);
                    }
                }
            }
        }
    }

    /// The start of the block of pages where an object is.
    ///
    /// # Safety
    /// It must come from [`allocate`](Self::allocate), with the same `layout`.
    pub unsafe fn block_of(object: NonNull<u8>, layout: Layout) -> NonNull<u8> {
        match Kind::of(layout) {
            // SAFETY: slabs are aligned to their size, so this stays in the same one.
            Kind::Small { .. } => unsafe { object.sub(object.addr().get() % SLAB_SIZE) },
            Kind::Large { .. } => object,
        }
    }

    /// Never waits: `None` if there is not enough memory.
    pub fn allocate(&mut self, layout: Layout) -> Option<NonNull<u8>> {
        let index = match Kind::of(layout) {
            Kind::Small { index } => index,
            Kind::Large { order } => return self.pages.allocate(order),
        };
        let size = SMALLEST << index;
        let mut slab = match self.slabs[index] {
            Some(slab) => slab,
            None => {
                let block = self.pages.allocate(SLAB_ORDER)?.cast::<Slab>();
                // SAFETY: the block is ours, larger than a `Slab` and aligned to its size.
                unsafe {
                    block.write(Slab::new(size));
                    self.link(index, block);
                }
                block
            }
        };
        // SAFETY: slabs in the lists are valid, and nobody else refers to them. The place is
        // inside the block.
        unsafe {
            let place = slab.as_mut().take()?;
            if slab.as_ref().free_count == 0 {
                self.unlink(index, slab);
            }
            Some(slab.cast::<u8>().add(place * size))
        }
    }

    /// # Safety
    /// `object` must come from [`allocate`](Self::allocate), with the same `layout`, and not
    /// be used any more.
    pub unsafe fn free(&mut self, object: NonNull<u8>, layout: Layout) {
        let index = match Kind::of(layout) {
            Kind::Small { index } => index,
            // SAFETY: promised by the caller.
            Kind::Large { order } => return unsafe { self.pages.free(object, order) },
        };
        let size = SMALLEST << index;
        let offset = object.addr().get() % SLAB_SIZE;
        // SAFETY: promised by the caller. The slab is valid while it has objects, and nobody else
        // refers to it.
        unsafe {
            let mut slab = Self::block_of(object, layout).cast::<Slab>();
            let was_full = slab.as_ref().free_count == 0;
            assert!(
                slab.as_ref().size == size
                    && offset.is_multiple_of(size)
                    && offset / size >= first_place(size),
                "not an object of this size"
            );
            slab.as_mut().give_back(offset / size);
            if was_full {
                self.link(index, slab);
            }
            let is_alone = slab.as_ref().next.is_none() && slab.as_ref().previous.is_none();
            if slab.as_ref().is_empty() && !(is_alone && self.keeps_blocks) {
                self.unlink(index, slab);
                self.pages.free(slab.cast(), SLAB_ORDER);
            }
        }
    }

    /// Adds a slab at the start of its list.
    ///
    /// # Safety
    /// It must be valid, for objects of that size, and not in the list.
    unsafe fn link(&mut self, index: usize, mut slab: NonNull<Slab>) {
        let next = self.slabs[index].replace(slab);
        // SAFETY: promised by the caller; those in the list are valid too.
        unsafe {
            slab.as_mut().next = next;
            slab.as_mut().previous = None;
            if let Some(mut next) = next {
                next.as_mut().previous = Some(slab);
            }
        }
    }

    /// # Safety
    /// The slab must be in that list.
    unsafe fn unlink(&mut self, index: usize, slab: NonNull<Slab>) {
        // SAFETY: promised by the caller; its neighbours are in the list too.
        unsafe {
            let Slab { next, previous, .. } = *slab.as_ref();
            match previous {
                Some(mut previous) => previous.as_mut().next = next,
                None => self.slabs[index] = next,
            }
            if let Some(mut next) = next {
                next.as_mut().previous = previous;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Real memory, up to a limit, filled with garbage before and after each use.
    struct Pages {
        left: usize,
        lent: HashMap<usize, usize>,
    }

    impl Pages {
        fn new(limit: usize) -> Self {
            Self { left: limit, lent: HashMap::new() }
        }

        fn layout(order: usize) -> Layout {
            Layout::from_size_align(PAGE_SIZE << order, PAGE_SIZE << order).unwrap()
        }
    }

    // SAFETY: blocks come from the system's allocator, aligned to their size.
    unsafe impl PageSource for Pages {
        fn allocate(&mut self, order: usize) -> Option<NonNull<u8>> {
            if order > 9 || self.left < 1 << order {
                return None;
            }
            self.left -= 1 << order;
            let layout = Self::layout(order);
            // SAFETY: the size is not zero, and the garbage fits.
            let block = unsafe {
                let block = NonNull::new(std::alloc::alloc(layout)).unwrap();
                block.write_bytes(0xaa, layout.size());
                block
            };
            self.lent.insert(block.addr().get(), order);
            Some(block)
        }

        unsafe fn free(&mut self, block: NonNull<u8>, order: usize) {
            assert_eq!(self.lent.remove(&block.addr().get()), Some(order), "not a block that was lent");
            self.left += 1 << order;
            // SAFETY: it was allocated with this layout, as just checked.
            unsafe {
                block.write_bytes(0xdd, PAGE_SIZE << order);
                std::alloc::dealloc(block.as_ptr(), Self::layout(order));
            }
        }
    }

    impl Drop for Pages {
        fn drop(&mut self) {
            for (address, order) in std::mem::take(&mut self.lent) {
                let block = std::ptr::with_exposed_provenance_mut(address);
                // SAFETY: still lent, so not deallocated yet, and the heap is gone.
                unsafe { std::alloc::dealloc(block, Self::layout(order)) };
            }
        }
    }

    /// An object filled with a value that only it has.
    struct Object {
        start: NonNull<u8>,
        layout: Layout,
        value: u8,
    }

    impl Object {
        fn new(heap: &mut Heap<Pages>, layout: Layout, value: u8) -> Option<Self> {
            let start = heap.allocate(layout)?;
            assert!(start.addr().get().is_multiple_of(layout.align()), "{layout:?}");
            // SAFETY: that much was asked for.
            unsafe { start.write_bytes(value, layout.size()) };
            Some(Self { start, layout, value })
        }

        fn free(self, heap: &mut Heap<Pages>) {
            // SAFETY: written in `new`, and freed only here.
            unsafe {
                let bytes = core::slice::from_raw_parts(self.start.as_ptr(), self.layout.size());
                assert!(bytes.iter().all(|b| *b == self.value), "{:?} was overwritten", self.layout);
                heap.free(self.start, self.layout);
            }
        }
    }

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    /// The most that an empty heap keeps: one block for each size of small objects.
    const KEPT_PAGES: usize = 8 * 4;

    #[test]
    fn objects_of_every_size_and_alignment_keep_their_contents() {
        let mut heap = Heap::new(Pages::new(20_000));
        let mut objects = Vec::new();
        for size in (1..300).chain([511, 512, 513, 2048, 2049, 4096, 4097, 100_000, 1 << 21]) {
            for align in [1, 8, 16, 64, 1024, 4096, 1 << 16] {
                objects.push(Object::new(&mut heap, layout(size, align), objects.len() as u8).unwrap());
            }
        }
        for object in objects {
            object.free(&mut heap);
        }
        assert!(20_000 - heap.pages.left <= KEPT_PAGES);
    }

    #[test]
    fn a_heap_can_give_back_even_the_last_block() {
        const LIMIT: usize = 100;
        let mut heap = Heap::new(Pages::new(LIMIT));
        let sizes = [16, 16, 100, 2000, 5000];
        let mut objects: Vec<_> =
            sizes.iter().map(|size| Object::new(&mut heap, layout(*size, 8), 7).unwrap()).collect();
        objects.pop().unwrap().free(&mut heap);
        objects.pop().unwrap().free(&mut heap);
        // Two sizes are in use, and the block of the other one is there just in case.
        assert_eq!(LIMIT - heap.pages.left, 3 * 4);
        heap.keep_blocks(false);
        assert_eq!(LIMIT - heap.pages.left, 2 * 4);
        objects.into_iter().for_each(|object| object.free(&mut heap));
        assert_eq!(heap.pages.left, LIMIT);
        // It can still be used, but it does not keep anything.
        Object::new(&mut heap, layout(16, 8), 7).unwrap().free(&mut heap);
        assert_eq!(heap.pages.left, LIMIT);
        heap.keep_blocks(true);
        Object::new(&mut heap, layout(16, 8), 7).unwrap().free(&mut heap);
        assert_eq!(LIMIT - heap.pages.left, 4);
    }

    #[test]
    fn an_empty_block_is_found_wherever_it_is() {
        const LIMIT: usize = 100;
        const PLACES: usize = SLAB_SIZE / 2048 - 1;
        let mut heap = Heap::new(Pages::new(LIMIT));
        let mut objects: Vec<_> =
            (0..=PLACES).map(|_| Object::new(&mut heap, layout(2048, 8), 7).unwrap()).collect();
        // The second block is empty, and then the first one also has a free place.
        objects.pop().unwrap().free(&mut heap);
        objects.pop().unwrap().free(&mut heap);
        assert_eq!(LIMIT - heap.pages.left, 2 * 4);
        heap.keep_blocks(false);
        assert_eq!(LIMIT - heap.pages.left, 4);
        objects.into_iter().for_each(|object| object.free(&mut heap));
        assert_eq!(heap.pages.left, LIMIT);
    }

    #[test]
    fn the_block_of_an_object_is_known() {
        let mut heap = Heap::new(Pages::new(2000));
        for size in [16, 100, 2048, 2049, 100_000] {
            for _ in 0..30 {
                let layout = layout(size, 8);
                let object = heap.allocate(layout).unwrap();
                // SAFETY: it comes from there.
                let block = unsafe { Heap::<Pages>::block_of(object, layout) }.addr().get();
                assert!(heap.pages.lent.contains_key(&block), "{size}");
            }
        }
    }

    #[test]
    fn random_use_neither_mixes_objects_nor_loses_memory() {
        /// SplitMix64, in the public domain.
        fn next(state: &mut u64) -> usize {
            *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = *state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (z ^ (z >> 31)) as usize
        }
        const LIMIT: usize = 600;
        for seed in 0..20 {
            let random = &mut (seed as u64);
            let mut heap = Heap::new(Pages::new(LIMIT));
            let mut objects: Vec<Object> = Vec::new();
            let (mut refused, mut most) = (0, 0);
            for _ in 0..20_000 {
                // First it tends to grow, and later to shrink.
                if next(random) % 100 < if refused < 200 { 60 } else { 45 } {
                    let size = 1 + next(random) % [40, 300, 3000, 30_000][next(random) % 4];
                    let layout = layout(size, 1 << (next(random) % 8));
                    match Object::new(&mut heap, layout, next(random) as u8) {
                        Some(object) => objects.push(object),
                        None => refused += 1,
                    }
                } else if !objects.is_empty() {
                    objects.swap_remove(next(random) % objects.len()).free(&mut heap);
                }
                most = most.max(objects.len());
            }
            assert!(refused > 0 && most > 200, "refused {refused}, {most} at once");
            for object in objects {
                object.free(&mut heap);
            }
            assert!(LIMIT - heap.pages.left <= KEPT_PAGES, "seed {seed}: {} left", heap.pages.left);
        }
    }

    #[test]
    fn running_out_of_memory_is_an_error_that_passes() {
        for size in [16, 100, 2048, 5000] {
            let mut heap = Heap::new(Pages::new(64));
            let mut objects = Vec::new();
            while let Some(object) = Object::new(&mut heap, layout(size, 1), objects.len() as u8) {
                objects.push(object);
            }
            let count = objects.len();
            assert!(count * size.next_power_of_two() * 10 > 64 * PAGE_SIZE * 8, "{count} of {size}");
            objects.pop().unwrap().free(&mut heap);
            objects.push(Object::new(&mut heap, layout(size, 1), 1).unwrap());
            assert!(heap.allocate(layout(size, 1)).is_none());
            for object in objects {
                object.free(&mut heap);
            }
            assert!(heap.allocate(layout(size, 1)).is_some());
        }
    }

    #[test]
    fn impossible_sizes_are_refused() {
        let mut heap = Heap::new(Pages::new(10_000));
        assert_eq!(heap.allocate(layout((1 << 21) + 1, 1)), None);
        assert_eq!(heap.allocate(layout(1, 1 << 22)), None);
        assert_eq!(heap.allocate(layout(isize::MAX as usize, 1)), None);
    }

    #[test]
    fn using_one_object_over_and_over_does_not_move_pages() {
        let mut heap = Heap::new(Pages::new(1000));
        let object = heap.allocate(layout(32, 8)).unwrap();
        let left = heap.pages.left;
        // SAFETY: each object is freed once, and never used.
        unsafe {
            heap.free(object, layout(32, 8));
            assert_eq!(heap.pages.left, left);
            let again = heap.allocate(layout(32, 8)).unwrap();
            assert_eq!((again, heap.pages.left), (object, left));
        }
    }

    #[test]
    #[should_panic = "freed twice"]
    fn freeing_twice_is_noticed() {
        let mut heap = Heap::new(Pages::new(1000));
        let (_other, object) = (heap.allocate(layout(32, 8)), heap.allocate(layout(32, 8)).unwrap());
        // SAFETY: not safe by design. The memory is still lent, so nothing bad can happen.
        unsafe {
            heap.free(object, layout(32, 8));
            heap.free(object, layout(32, 8));
        }
    }

    #[test]
    #[should_panic = "not an object of this size"]
    fn freeing_with_another_size_is_noticed() {
        let mut heap = Heap::new(Pages::new(1000));
        let object = heap.allocate(layout(32, 8)).unwrap();
        // SAFETY: as above.
        unsafe { heap.free(object, layout(64, 8)) };
    }
}
