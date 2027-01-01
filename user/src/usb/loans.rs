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

//! Memory of the drivers that the controller reads and writes by itself, for what does not fit in a message.

use super::blocks::Block;
use super::devices::Interface;
use super::memory::PAGE;

/// How big each one can be, and how many there can be with one controller.
pub const MOST_PAGES: usize = 32;
pub const MOST_LOANS: usize = 64;
/// How many of them the driver of one interface can have.
pub const MOST_OF_ONE: usize = 8;
/// How many pages something that moves at once can touch.
pub const MOST_TOUCHED: usize = 16;

/// One of them.
pub(super) struct Loan {
    pub owner: Interface,
    /// Where each page is for the controller.
    pages: [u64; MOST_PAGES],
    count: usize,
    /// Its driver does not want it any more, or is not there.
    pub is_over: bool,
}

impl Loan {
    pub fn new(owner: Interface, pages: &[u64]) -> Option<Self> {
        let mut all = [0; MOST_PAGES];
        let place = all.get_mut(..pages.len()).filter(|place| !place.is_empty())?;
        place.copy_from_slice(pages);
        Some(Self { owner, pages: all, count: pages.len(), is_over: false })
    }

    /// Whether that is a part of it that can move at once.
    pub fn has(&self, offset: usize, len: usize) -> bool {
        is_there(self.count, offset, len)
    }

    /// How to tell the controller to move that part, in packets of that size.
    pub fn blocks(&self, offset: usize, len: usize, max_packet: usize) -> Blocks {
        assert!(self.has(offset, len) && max_packet > 0);
        let mut blocks = Blocks { all: [Block::default(); _], count: 0 };
        let end = offset + len;
        let mut from = offset;
        while from < end {
            // No page has to be after the one before.
            let to = end.min((from / PAGE + 1) * PAGE);
            let address = self.pages[from / PAGE] + (from % PAGE) as u64;
            let size = (to - from) as u32;
            // Section 4.11.2.4.
            let packets = len.div_ceil(max_packet) - (to - offset) / max_packet;
            blocks.all[blocks.count] = if to == end {
                Block::normal(address, size)
            } else {
                Block::part(address, size, packets as u32)
            };
            blocks.count += 1;
            from = to;
        }
        blocks
    }
}

/// Whether that is a part of something with that many pages, and can move at once.
pub fn is_there(pages: usize, offset: usize, len: usize) -> bool {
    let end = offset.checked_add(len).filter(|end| len > 0 && *end <= pages * PAGE);
    end.is_some_and(|end| end.div_ceil(PAGE) - offset / PAGE <= MOST_TOUCHED)
}

/// What a ring gets for that.
pub(super) struct Blocks {
    all: [Block; MOST_TOUCHED],
    count: usize,
}

impl Blocks {
    pub fn get(&self) -> &[Block] {
        &self.all[..self.count]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGES: [u64; 3] = [0x5000, 0x12_3456_7000, 0x9000];

    fn loan(pages: &[u64]) -> Loan {
        Loan::new(Interface::EXAMPLE, pages).expect("it has pages")
    }

    #[test]
    fn what_goes_through_several_pages_has_a_block_for_each_one() {
        let loan = loan(&PAGES);
        let one = loan.blocks(0x10, 0x100, 512);
        assert_eq!(one.get(), [Block::normal(0x5010, 0x100)]);
        let all = loan.blocks(0, 3 * PAGE, 1024);
        assert_eq!(
            all.get(),
            [Block::part(0x5000, 4096, 8), Block::part(0x12_3456_7000, 4096, 4), Block::normal(0x9000, 4096)]
        );
        // The packet in the middle is in both, and nobody has sent it after the first one.
        let some = loan.blocks(PAGE - 0x300, 0x500, 512);
        assert_eq!(some.get(), [Block::part(0x5d00, 0x300, 2), Block::normal(0x12_3456_7000, 0x200)]);
    }

    #[test]
    fn nothing_moves_outside_of_it() {
        let loan = loan(&PAGES);
        assert!(loan.has(0, 3 * PAGE) && loan.has(3 * PAGE - 1, 1) && loan.has(5, 7));
        assert!(!loan.has(0, 0) && !loan.has(0, 3 * PAGE + 1) && !loan.has(3 * PAGE, 1));
        assert!(!loan.has(usize::MAX, 1) && !loan.has(1, usize::MAX));
        assert!(Loan::new(Interface::EXAMPLE, &[]).is_none());
        assert!(Loan::new(Interface::EXAMPLE, &[0x1000; MOST_PAGES + 1]).is_none());
    }

    #[test]
    fn what_moves_at_once_has_a_limit() {
        let loan = loan(&[0x5000; MOST_PAGES]);
        let most = MOST_TOUCHED * PAGE;
        assert!(loan.has(0, most) && loan.has(3 * PAGE, most) && loan.has(1, most - 1));
        assert!(!loan.has(1, most) && !loan.has(0, most + 1));
        assert_eq!(loan.blocks(1, most - 1, 64).get().len(), MOST_TOUCHED);
        // There is no room to say how many there are.
        assert_eq!(loan.blocks(0, most, 64).get()[0], Block::part(0x5000, 4096, 31));
    }
}
