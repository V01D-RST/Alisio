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

//! Hands out physical memory, in blocks of 2^order pages aligned to their size (a buddy
//! allocator: blocks are split in halves, and halves join again when both are free).
//!
//! The bookkeeping is kept apart from the pages, so that a stray write to a page that was
//! already freed cannot corrupt it, and every call to [`PageAllocator::free`] is checked.

use alisio_abi::boot::{MemoryKind, MemoryRegion, PAGE_SIZE};

/// The largest block is 2 MiB, the size of a large page.
pub const MAX_ORDER: usize = 9;

/// The first megabyte is never handed out: some firmware writes there even after the
/// system has started, and other CPUs need a page of it to start.
pub const LOWEST: u64 = 1 << 20;

/// Where the bookkeeping goes, and how much memory it describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Physical address, in usable memory.
    pub address: u64,
    pub pages: u64,
    /// Pages from address 0 to the end of RAM.
    span: usize,
}

impl Layout {
    /// `regions` must have passed [`usable_bytes`](crate::memory::usable_bytes). `None` if
    /// the bookkeeping does not fit in any region, or there is more than 4 TiB.
    pub fn new(regions: &[MemoryRegion]) -> Option<Self> {
        let end = regions.iter().filter(|r| r.kind.is_ram()).map(MemoryRegion::end).max()?;
        let span = usize::try_from(end / PAGE_SIZE).ok().filter(|span| *span <= FreeSet::MAX_LIMIT)?;
        let mut layout = Self { address: 0, pages: 0, span };
        layout.pages = (layout.words() as u64 * 8 + span as u64 * (4 + 2)).div_ceil(PAGE_SIZE);
        let size = layout.pages * PAGE_SIZE;
        // At the end of the last region with room, away from the scarce low memory.
        let region =
            regions.iter().rfind(|r| r.kind == MemoryKind::USABLE && usable_start(r) + size <= r.end())?;
        layout.address = region.end() - size;
        Some(layout)
    }

    /// Address and length of the storage for [`PageUsers`](crate::page_users::PageUsers).
    pub fn users(&self) -> (u64, usize) {
        (self.address + self.words() as u64 * 8, self.span)
    }

    /// The same for [`PageOwners`](crate::accounts::PageOwners).
    pub fn owners(&self) -> (u64, usize) {
        let (users, count) = self.users();
        (users + count as u64 * 4, count)
    }

    /// Size of the storage for [`PageAllocator::new`], which is at the beginning.
    pub fn words(&self) -> usize {
        let free: usize = (0..=MAX_ORDER).map(|order| FreeSet::words(self.span >> order)).sum();
        self.span.div_ceil(64) + free
    }
}

fn usable_start(region: &MemoryRegion) -> u64 {
    region.start.max(LOWEST)
}

/// A block that was not allocated, at least in part, or that is not aligned to its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAllocated;

/// Every page of RAM that is ours is either in one block of `free` or in `allocated`.
pub struct PageAllocator<'a> {
    /// For each order, the free blocks of that size, numbered from address 0. Two halves of
    /// the same block are never both here: they are together in the next order.
    free: [FreeSet<'a>; MAX_ORDER + 1],
    /// One bit per page.
    allocated: &'a mut [u64],
    span: usize,
    free_pages: u64,
}

impl<'a> PageAllocator<'a> {
    /// All usable memory starts free, except for the bookkeeping. What the loader set up
    /// starts allocated, and can be freed when it is no longer needed.
    ///
    /// `storage` is the memory that `layout` describes, with [`Layout::words`] words.
    pub fn new(regions: &[MemoryRegion], layout: &Layout, storage: &'a mut [u64]) -> Self {
        assert_eq!(storage.len(), layout.words());
        storage.fill(0);
        let (allocated, mut rest) = storage.split_at_mut(layout.span.div_ceil(64));
        let free = core::array::from_fn(|order| FreeSet::new(layout.span >> order, &mut rest));
        let mut new = Self { free, allocated, span: layout.span, free_pages: 0 };
        let page = |address: u64| (address / PAGE_SIZE) as usize;
        for region in regions {
            match region.kind {
                MemoryKind::USABLE => {
                    let (start, mut end) = (usable_start(region), region.end());
                    if start <= layout.address && layout.address < end {
                        end = layout.address; // the bookkeeping reaches the end of its region
                    }
                    if start < end {
                        new.add(page(start), page(end));
                    }
                }
                MemoryKind::BOOT_DATA | MemoryKind::ACPI_TABLES => {
                    let (start, end) = (page(usable_start(region)), page(region.end()));
                    for (word, mask) in masks(start, end.saturating_sub(start)) {
                        new.allocated[word] |= mask;
                    }
                }
                _ => {}
            }
        }
        new
    }

    /// Adds the free pages `[start, end)`, in the largest blocks that fit.
    fn add(&mut self, mut start: usize, end: usize) {
        while start < end {
            let order = (start.trailing_zeros().min((end - start).ilog2()) as usize).min(MAX_ORDER);
            self.insert(start, order);
            start += 1 << order;
        }
    }

    /// Adds a free block, joined with its other half as many times as possible.
    fn insert(&mut self, page: usize, mut order: usize) {
        self.free_pages += 1 << order;
        let mut block = page >> order;
        while order < MAX_ORDER && self.free[order].remove(block ^ 1) {
            block >>= 1;
            order += 1;
        }
        self.free[order].insert(block);
    }

    pub fn free_pages(&self) -> u64 {
        self.free_pages
    }

    /// Physical address of a block of `2^order` pages, with whatever they held.
    pub fn allocate(&mut self, order: usize) -> Option<u64> {
        // The smallest block that is enough. The highest one, because some devices only
        // reach the lowest 4 GiB.
        let (found, mut block) =
            (order..=MAX_ORDER).find_map(|from| Some((from, self.free[from].last()?)))?;
        self.free[found].remove(block);
        for smaller in (order..found).rev() {
            block *= 2;
            self.free[smaller].insert(block);
            block += 1;
        }
        self.free_pages -= 1 << order;
        let page = block << order;
        for (word, mask) in masks(page, 1 << order) {
            self.allocated[word] |= mask;
        }
        Some(page as u64 * PAGE_SIZE)
    }

    /// Takes back pages from [`allocate`](Self::allocate), all of a block or a part of it.
    pub fn free(&mut self, address: u64, order: usize) -> Result<(), NotAllocated> {
        let page = usize::try_from(address / PAGE_SIZE).map_err(|_| NotAllocated)?;
        let ours = order <= MAX_ORDER
            && address.is_multiple_of(PAGE_SIZE << order)
            && page < self.span
            && self.span - page >= 1 << order
            && masks(page, 1 << order).all(|(word, mask)| self.allocated[word] & mask == mask);
        if !ours {
            return Err(NotAllocated);
        }
        for (word, mask) in masks(page, 1 << order) {
            self.allocated[word] &= !mask;
        }
        self.insert(page, order);
        Ok(())
    }
}

/// The words, with a mask each, that hold bits `[start, start + count)`.
fn masks(start: usize, count: usize) -> impl Iterator<Item = (usize, u64)> {
    let end = start + count;
    (start / 64..end.div_ceil(64)).map(move |word| {
        let from = start.saturating_sub(word * 64);
        let to = (end - word * 64).min(64);
        (word, (u64::MAX << from) & (u64::MAX >> (64 - to)))
    })
}

const LEVELS: usize = 5;

/// A set of numbers below a limit that finds its largest one quickly. It is a tree: each bit
/// of a level tells whether a word of the level below has any bit set.
struct FreeSet<'a> {
    /// The first level has a bit for each number, and the last one in use a single word.
    levels: [&'a mut [u64]; LEVELS],
    height: usize,
}

impl<'a> FreeSet<'a> {
    const MAX_LIMIT: usize = 1 << (6 * LEVELS);

    /// Words in each level for numbers below `limit`.
    fn level_words(limit: usize) -> impl Iterator<Item = usize> {
        let mut bits = limit;
        core::iter::from_fn(move || {
            let words = bits.div_ceil(64);
            bits = if words > 1 { words } else { 0 };
            (words > 0).then_some(words)
        })
    }

    fn words(limit: usize) -> usize {
        Self::level_words(limit).sum()
    }

    /// Takes what it needs from the start of `storage`, which must be zeroed.
    fn new(limit: usize, storage: &mut &'a mut [u64]) -> Self {
        let mut levels: [&mut [u64]; LEVELS] = core::array::from_fn(|_| &mut [][..]);
        let mut height = 0;
        for words in Self::level_words(limit) {
            (levels[height], *storage) = core::mem::take(storage).split_at_mut(words);
            height += 1;
        }
        Self { levels, height }
    }

    fn insert(&mut self, mut number: usize) {
        for level in &mut self.levels[..self.height] {
            let word = &mut level[number / 64];
            let was_empty = *word == 0;
            *word |= 1 << (number % 64);
            if !was_empty {
                break;
            }
            number /= 64;
        }
    }

    /// Returns whether it was there.
    fn remove(&mut self, mut number: usize) -> bool {
        if self.levels[0].get(number / 64).is_none_or(|word| *word & 1 << (number % 64) == 0) {
            return false;
        }
        for level in &mut self.levels[..self.height] {
            let word = &mut level[number / 64];
            *word &= !(1 << (number % 64));
            if *word != 0 {
                break;
            }
            number /= 64;
        }
        true
    }

    fn last(&self) -> Option<usize> {
        let mut number = 0;
        for level in self.levels[..self.height].iter().rev() {
            let word = level[number];
            number = number * 64 + word.checked_ilog2()? as usize;
        }
        (self.height > 0).then_some(number)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::memory::usable_bytes;
    use crate::random::Random;
    use std::vec;
    use std::vec::Vec;

    const U: MemoryKind = MemoryKind::USABLE;
    const B: MemoryKind = MemoryKind::BOOT_DATA;
    const A: MemoryKind = MemoryKind::ACPI_TABLES;
    const N: MemoryKind = MemoryKind::ACPI_NVS;
    const F: MemoryKind = MemoryKind::FIRMWARE;
    const R: MemoryKind = MemoryKind::RESERVED;

    /// Start, end and kind. From the kernel log of an HP EliteBook 840 G5 (board 83B2, firmware
    /// Q78 01.16.00, 8 GB): <https://www.opensuse-forum.de/wcf/attachment/15360>.
    const HP_ELITEBOOK_840_G5: &[(u64, u64, MemoryKind)] = &[
        (0x0, 0x5_8000, U),
        (0x5_8000, 0x5_9000, R),
        (0x5_9000, 0x9_e000, U),
        (0x9_e000, 0x10_0000, R),
        (0x10_0000, 0x4000_0000, U),
        (0x4000_0000, 0x4040_0000, R),
        (0x4040_0000, 0x8551_7000, U),
        (0x8551_7000, 0x8551_8000, N),
        (0x8551_8000, 0x8551_9000, R),
        (0x8551_9000, 0x96f9_b000, U),
        (0x96f9_b000, 0x97d7_f000, R),
        (0x97d7_f000, 0x97f7_f000, N),
        (0x97f7_f000, 0x97ff_f000, A),
        (0x97ff_f000, 0x9800_0000, U),
        (0x9800_0000, 0x9e80_0000, R),
        (0xf000_0000, 0xf800_0000, R),
        (0xfe01_0000, 0xfe01_1000, R),
        (0x1_0000_0000, 0x2_5f80_0000, U),
    ];

    /// From the kernel log of a Lenovo LOQ 15IAX9 (83GS, firmware NECN46WW, 12 GB):
    /// <https://bbs.archlinux.org/viewtopic.php?id=309085>.
    const LENOVO_LOQ_15IAX9: &[(u64, u64, MemoryKind)] = &[
        (0x0, 0x9_f000, U),
        (0x9_f000, 0x10_0000, R),
        (0x10_0000, 0x6c22_9000, U),
        (0x6c22_9000, 0x6cb2_9000, R),
        (0x6cb2_9000, 0x6e93_f000, U),
        (0x6e93_f000, 0x709d_f000, R),
        (0x709d_f000, 0x7398_f000, N),
        (0x7398_f000, 0x73af_f000, A),
        (0x73af_f000, 0x73b0_0000, U),
        (0x73b0_0000, 0x7800_0000, R),
        (0x7880_0000, 0x78a0_0000, R),
        (0x78e0_0000, 0x8040_0000, R),
        (0xc000_0000, 0xd000_0000, R),
        (0xfed2_0000, 0xfed8_0000, R),
        (0xff00_0000, 0x1_0000_0000, R),
        (0x1_0000_0000, 0x3_7fc0_0000, U),
    ];

    /// What our loader hands over in QEMU with 2 GiB.
    const QEMU: &[(u64, u64, MemoryKind)] = &[
        (0x0, 0xa_0000, U),
        (0x10_0000, 0x80_0000, U),
        (0x80_0000, 0x80_8000, N),
        (0x80_8000, 0x80_b000, U),
        (0x80_b000, 0x80_c000, N),
        (0x80_c000, 0x81_0000, U),
        (0x81_0000, 0x90_0000, N),
        (0x90_0000, 0x800_0000, U),
        (0x800_0000, 0x801_0000, B),
        (0x801_0000, 0x7e45_e000, U),
        (0x7e45_e000, 0x7e4b_a000, B),
        (0x7e4b_a000, 0x7e4c_4000, U),
        (0x7e4c_4000, 0x7e4c_6000, B),
        (0x7e4c_6000, 0x7ea4_2000, U),
        (0x7ea4_2000, 0x7ea4_4000, B),
        (0x7ea4_4000, 0x7ea4_a000, U),
        (0x7ea4_a000, 0x7ea4_b000, B),
        (0x7ea4_b000, 0x7ed3_f000, U),
        (0x7ed3_f000, 0x7ee0_0000, F),
        (0x7ee0_0000, 0x7f8e_d000, U),
        (0x7f8e_d000, 0x7fae_d000, F),
        (0x7fae_d000, 0x7fb6_d000, R),
        (0x7fb6_d000, 0x7fb7_f000, A),
        (0x7fb7_f000, 0x7fbf_f000, N),
        (0x7fbf_f000, 0x7fed_c000, U),
        (0x7fed_c000, 0x7ff6_0000, F),
        (0x7ff6_0000, 0x8000_0000, N),
        (0xe000_0000, 0xf000_0000, R),
        (0xffc0_0000, 0x1_0000_0000, R),
        (0xfd_0000_0000, 0x100_0000_0000, R),
    ];

    fn regions(map: &[(u64, u64, MemoryKind)]) -> Vec<MemoryRegion> {
        map.iter()
            .map(|&(start, end, kind)| MemoryRegion::new(start, (end - start) / PAGE_SIZE, kind))
            .collect()
    }

    /// Who owns each page, kept in the simplest possible way.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Page {
        Forbidden,
        Free,
        Allocated,
    }

    struct Model(Vec<Page>);

    impl Model {
        fn new(regions: &[MemoryRegion], layout: &Layout) -> Self {
            let end = regions.iter().filter(|r| r.kind.is_ram()).map(MemoryRegion::end).max().unwrap();
            let mut pages = vec![Page::Forbidden; (end / PAGE_SIZE) as usize];
            for region in regions.iter().filter(|r| r.kind == U) {
                let start = region.start.max(LOWEST);
                (start..region.end().max(start))
                    .step_by(4096)
                    .for_each(|a| pages[(a >> 12) as usize] = Page::Free);
            }
            let bookkeeping = layout.address..layout.address + layout.pages * PAGE_SIZE;
            for address in bookkeeping.step_by(4096) {
                let page = &mut pages[(address >> 12) as usize];
                assert_eq!(*page, Page::Free, "the bookkeeping is on memory that is not usable");
                *page = Page::Forbidden;
            }
            Self(pages)
        }

        fn count(&self, state: Page) -> u64 {
            self.0.iter().filter(|p| **p == state).count() as u64
        }

        fn change(&mut self, address: u64, order: usize, from: Page, to: Page) {
            assert!(
                address.is_multiple_of(PAGE_SIZE << order),
                "{address:#x} is not aligned to order {order}"
            );
            for page in &mut self.0[(address >> 12) as usize..][..1 << order] {
                assert_eq!(*page, from, "{address:#x}, order {order}");
                *page = to;
            }
        }
    }

    /// Random use, then everything there is, then everything back.
    fn exercise(regions: &[MemoryRegion], random: &mut Random, operations: usize) {
        usable_bytes(regions).unwrap();
        let layout = Layout::new(regions).unwrap();
        let mut storage = vec![!0; layout.words()];
        let (users, count) = layout.users();
        assert_eq!(users, layout.address + storage.len() as u64 * 8);
        assert_eq!(layout.owners(), (users + count as u64 * 4, count));
        assert!(users + count as u64 * 6 <= layout.address + layout.pages * PAGE_SIZE);
        assert!(regions.iter().filter(|r| r.kind.is_ram()).all(|r| r.end() <= count as u64 * PAGE_SIZE));
        let mut model = Model::new(regions, &layout);
        let total = model.count(Page::Free);
        PageAllocator::new(regions, &layout, &mut storage);
        let untouched = storage.clone();

        let mut pages = PageAllocator::new(regions, &layout, &mut storage);
        assert_eq!(pages.free_pages(), total);
        let mut blocks = Vec::new();
        for _ in 0..operations {
            if random.below(5) < 3 {
                let order = random.below(MAX_ORDER as u64 + 1) as usize;
                if let Some(address) = pages.allocate(order) {
                    model.change(address, order, Page::Free, Page::Allocated);
                    blocks.push((address, order));
                }
            } else if !blocks.is_empty() {
                let (address, order) = blocks.swap_remove(random.below(blocks.len() as u64) as usize);
                model.change(address, order, Page::Allocated, Page::Free);
                pages.free(address, order).unwrap();
                assert_eq!(pages.free(address, order), Err(NotAllocated));
            }
        }
        assert_eq!(pages.free_pages(), model.count(Page::Free));
        for order in (0..=MAX_ORDER).rev() {
            while let Some(address) = pages.allocate(order) {
                model.change(address, order, Page::Free, Page::Allocated);
                blocks.push((address, order));
            }
        }
        assert_eq!((pages.free_pages(), model.count(Page::Free)), (0, 0), "pages were lost");
        while !blocks.is_empty() {
            let (address, order) = blocks.swap_remove(random.below(blocks.len() as u64) as usize);
            pages.free(address, order).unwrap();
        }
        assert_eq!(pages.free_pages(), total);
        assert!(storage == untouched, "free halves did not join again");
    }

    #[test]
    fn real_memory_maps_are_used_whole_and_without_overlaps() {
        for (map, mib) in [(HP_ELITEBOOK_840_G5, 8035), (LENOVO_LOQ_15IAX9, 11995), (QEMU, 2041)] {
            let regions = regions(map);
            assert_eq!(usable_bytes(&regions).unwrap() >> 20, mib);
            exercise(&regions, &mut Random(mib), 20_000);
        }
    }

    #[test]
    fn random_memory_maps_are_used_whole_and_without_overlaps() {
        let mut random = Random(1);
        for _ in 0..300 {
            let mut at = random.below(600);
            let mut map = Vec::new();
            for _ in 0..1 + random.below(40) {
                at += if random.below(3) == 0 { random.below(2000) } else { 0 };
                let largest = [4, 64, 3000][random.below(3) as usize];
                let pages = 1 + random.below(largest);
                map.push(MemoryRegion::new(
                    at * PAGE_SIZE,
                    pages,
                    [U, U, B, A, N, F, R][random.below(7) as usize],
                ));
                at += pages;
            }
            // Room for the bookkeeping, which takes less than 8 bytes for each page.
            map.push(MemoryRegion::new(at.max(256) * PAGE_SIZE, 8 + at / 512, U));
            exercise(&map, &mut random, 500);
        }
    }

    #[test]
    fn every_single_page_can_be_handed_out() {
        let regions = regions(QEMU);
        let layout = Layout::new(&regions).unwrap();
        let mut storage = vec![0; layout.words()];
        let mut model = Model::new(&regions, &layout);
        let mut pages = PageAllocator::new(&regions, &layout, &mut storage);
        for _ in 0..pages.free_pages() {
            model.change(pages.allocate(0).unwrap(), 0, Page::Free, Page::Allocated);
        }
        assert_eq!((pages.allocate(0), pages.free_pages(), model.count(Page::Free)), (None, 0, 0));
    }

    /// 1 MiB to 9 MiB usable, then a megabyte from the loader.
    fn small(storage: &mut Vec<u64>) -> (PageAllocator<'_>, Layout) {
        let map = [
            MemoryRegion::new(0, 256, U),
            MemoryRegion::new(0x10_0000, 2048, U),
            MemoryRegion::new(0x90_0000, 256, B),
            MemoryRegion::new(0xa0_0000, 256, F),
        ];
        let layout = Layout::new(&map).unwrap();
        storage.resize(layout.words(), 0);
        (PageAllocator::new(&map, &layout, storage), layout)
    }

    #[test]
    fn impossible_requests_are_refused() {
        let mut storage = Vec::new();
        let (mut pages, _) = small(&mut storage);
        assert_eq!(pages.allocate(MAX_ORDER + 1), None);
        assert_eq!(pages.allocate(usize::MAX), None);
        while pages.allocate(MAX_ORDER).is_some() {}
        assert!(pages.allocate(0).is_some());
    }

    #[test]
    fn only_what_was_allocated_can_be_freed() {
        let mut storage = Vec::new();
        let (mut pages, layout) = small(&mut storage);
        let before = pages.free_pages();
        let block = pages.allocate(2).unwrap();
        for (address, order) in [
            (0, 0),              // below the first megabyte
            (0x20_0000, 0),      // free
            (layout.address, 0), // the bookkeeping
            (0xa0_0000, 0),      // the firmware's
            (0x100_0000, 0),     // beyond the end of RAM
            (!0xfff, 0),
            (block + 1, 0),         // not a page
            (block + PAGE_SIZE, 1), // not aligned to its size
            (block & !0x7fff, 3),   // more than the block
            (block, MAX_ORDER + 1),
            (block, usize::MAX),
        ] {
            assert_eq!(pages.free(address, order), Err(NotAllocated), "{address:#x}, order {order}");
        }
        assert_eq!(pages.free_pages(), before - 4);
        // In parts is fine, but each part once.
        pages.free(block + 2 * PAGE_SIZE, 1).unwrap();
        pages.free(block, 0).unwrap();
        assert_eq!(pages.free(block, 2), Err(NotAllocated));
        assert_eq!(pages.free(block, 0), Err(NotAllocated));
        pages.free(block + PAGE_SIZE, 0).unwrap();
        assert_eq!(pages.free_pages(), before);
    }

    #[test]
    fn memory_from_the_loader_can_be_freed_later() {
        let mut storage = Vec::new();
        let (mut pages, _) = small(&mut storage);
        let before = pages.free_pages();
        pages.free(0x90_0000, 8).unwrap();
        assert_eq!(pages.free_pages(), before + 256);
        assert_eq!(pages.free(0x90_0000, 8), Err(NotAllocated));
        assert_eq!(pages.free(0xa0_0000, 8), Err(NotAllocated));
    }

    #[test]
    fn the_first_megabyte_stays_out_even_if_the_loader_used_it() {
        let map = [MemoryRegion::new(0x9_0000, 128, B), MemoryRegion::new(0x20_0000, 64, U)];
        let layout = Layout::new(&map).unwrap();
        let mut storage = vec![0; layout.words()];
        let mut pages = PageAllocator::new(&map, &layout, &mut storage);
        let before = pages.free_pages();
        assert_eq!(pages.free(0xf_f000, 0), Err(NotAllocated));
        assert_eq!(pages.free_pages(), before);
        pages.free(0x10_0000, 0).unwrap();
        assert_eq!(pages.free_pages(), before + 1);
    }

    #[test]
    fn maps_without_room_for_the_bookkeeping_are_refused() {
        assert_eq!(Layout::new(&[]), None);
        assert_eq!(Layout::new(&[MemoryRegion::new(0, 256, U)]), None); // only the first megabyte
        // 64 GiB need more than one page.
        let sparse = [MemoryRegion::new(0x10_0000, 1, U), MemoryRegion::new(64 << 30, 1, B)];
        assert_eq!(Layout::new(&sparse), None);
        let huge = [MemoryRegion::new(0x10_0000, 1 << 31, U)];
        assert_eq!(Layout::new(&huge), None);
    }
}
