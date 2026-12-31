//! Rings: lists of [`Block`]s where one side writes and the other one reads (xHCI, section 4.9). Each block
//! says with its cycle bit whether it has been written since the last time round.

use super::blocks::{Block, CYCLE};
use super::memory::Shared;

/// The size of a [`Block`].
pub const BLOCK: usize = 16;
/// Where the cycle bit is.
const LAST_WORD: usize = 12;

/// One where this program writes: commands, or what an endpoint has to do. At its end there is a link to its
/// start. It has no way to know whether it is full, so nobody can leave there more than what fits.
#[derive(Clone, Copy, Debug)]
pub struct Writer {
    start: usize,
    /// How many blocks fit, without the link.
    len: usize,
    next: usize,
    cycle: bool,
}

impl Writer {
    /// In that place, which cannot cross a page. The controller must not be looking at it.
    pub fn new(shared: &Shared, start: usize, size: usize) -> Self {
        shared.clear(start..start + size);
        let len = size / BLOCK - 1;
        shared.write_all(start + len * BLOCK, &Block::link(shared.address(start)).0);
        Self { start, len, next: 0, cycle: true }
    }

    /// Leaves some for the controller, which finds all of them or none. It still has to be told. Gives the
    /// address of each one.
    pub fn add<const N: usize>(&mut self, shared: &Shared, blocks: [Option<Block>; N]) -> [Option<u64>; N] {
        // Until the end, the first one is as if nobody had written there.
        let mut first = None;
        let addresses = blocks.map(|block| {
            let Block([a, b, c, control]) = block?;
            let place = self.start + self.next * BLOCK;
            shared.write_all(place, &[a, b, c]);
            let last = place + LAST_WORD;
            let bit = u32::from(self.cycle);
            match first {
                None => {
                    shared.write(last, control | (bit ^ CYCLE));
                    first = Some((last, control | bit));
                }
                Some(_) => shared.write(last, control | bit),
            }
            self.advance(shared);
            Some(shared.address(place))
        });
        first.into_iter().for_each(|(place, control)| shared.write(place, control));
        addresses
    }

    fn advance(&mut self, shared: &Shared) {
        self.next += 1;
        if self.next == self.len {
            let place = self.start + self.len * BLOCK + LAST_WORD;
            shared.write(place, shared.read(place) & !CYCLE | u32::from(self.cycle));
            (self.next, self.cycle) = (0, !self.cycle);
        }
    }

    /// Where the next one will be, and its cycle: from there, the controller does not find any of those that it
    /// has not read yet.
    pub fn end(&self, shared: &Shared) -> (u64, bool) {
        (shared.address(self.start + self.next * BLOCK), self.cycle)
    }
}

/// The one where the controller writes what happens. It has no link: its size is said elsewhere.
#[derive(Debug)]
pub struct Reader {
    start: usize,
    len: usize,
    next: usize,
    cycle: bool,
}

impl Reader {
    /// In that place, which cannot cross a page. The controller must not be looking at it.
    pub fn new(shared: &Shared, start: usize, size: usize) -> Self {
        shared.clear(start..start + size);
        Self { start, len: size / BLOCK, next: 0, cycle: true }
    }

    /// The last word of the next one, if the controller has written it. The rest is there by then.
    fn look(&self, shared: &Shared) -> Option<u32> {
        let control = shared.read(self.start + self.next * BLOCK + LAST_WORD);
        ((control & CYCLE != 0) == self.cycle).then_some(control)
    }

    pub fn is_empty(&self, shared: &Shared) -> bool {
        self.look(shared).is_none()
    }

    /// The next one, if the controller has written it.
    pub fn next(&mut self, shared: &Shared) -> Option<Block> {
        let control = self.look(shared)?;
        let place = self.start + self.next * BLOCK;
        let [a, b, c] = [0, 4, 8].map(|offset| shared.read(place + offset));
        self.next += 1;
        if self.next == self.len {
            (self.next, self.cycle) = (0, !self.cycle);
        }
        Some(Block([a, b, c, control]))
    }

    /// Where the next one will be, for the controller.
    pub fn address(&self, shared: &Shared) -> u64 {
        shared.address(self.start + self.next * BLOCK)
    }
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::{AtomicU32, Ordering};
    use std::thread;

    use super::super::memory::PAGE;
    use super::*;

    const START: usize = 0x200;
    const PAGES: [u64; 1] = [0x12_3456_7000];

    fn with(test: impl FnOnce(&Shared)) {
        let words: Vec<_> = (0..PAGE / 4).map(|_| AtomicU32::new(!0)).collect();
        test(&Shared::new(&words, &PAGES));
    }

    /// What a controller finds from there, as the manual says that it looks. Gives where it stops.
    fn follow(shared: &Shared, mut place: usize, mut cycle: bool) -> (Vec<u32>, usize, bool) {
        let mut found = Vec::new();
        loop {
            let control = shared.read(place + LAST_WORD);
            if (control & 1 != 0) != cycle {
                return (found, place, cycle);
            }
            if control >> 10 & 0x3f == 6 {
                assert_eq!(control & !0xfc01, 2, "it changes the cycle, and nothing else");
                let start = u64::from(shared.read(place)) | u64::from(shared.read(place + 4)) << 32;
                place = (start - PAGES[0]) as usize;
                cycle = !cycle;
                continue;
            }
            found.push(shared.read(place));
            place += BLOCK;
        }
    }

    fn block(number: u32) -> Option<Block> {
        Some(Block([number, 0, 0, 1 << 10]))
    }

    #[test]
    fn the_controller_finds_what_is_written_and_nothing_else() {
        with(|shared| {
            let mut writer = Writer::new(shared, START, 4 * BLOCK);
            let (mut place, mut cycle) = (START, true);
            let mut number = 0;
            // In all the positions, and several times round.
            for count in [1, 2, 3, 1, 1, 3, 3, 2, 2, 1, 3, 1, 2, 3] {
                assert_eq!(writer.end(shared), (PAGES[0] + place as u64 % 0x1000, cycle), "before {number}");
                let blocks = [0, 1, 2].map(|index| block(number + index).filter(|_| index < count));
                let addresses = writer.add(shared, blocks);
                let found;
                (found, place, cycle) = follow(shared, place, cycle);
                assert_eq!(found, Vec::from_iter(number..number + count));
                let last = addresses[count as usize - 1].expect("it was written");
                assert_eq!(shared.read((last - PAGES[0]) as usize), number + count - 1);
                assert_eq!(addresses.iter().flatten().count(), count as usize);
                number += count;
                // The controller jumps as soon as it gets there, or when there is something else.
                if place == START + 3 * BLOCK {
                    (place, cycle) = (START, !cycle);
                }
            }
        });
    }

    #[test]
    fn the_controller_never_finds_a_half() {
        const ROUNDS: u32 = 20_000;
        with(|shared| {
            let mut writer = Writer::new(shared, START, 4 * BLOCK);
            let read = AtomicU32::new(0);
            thread::scope(|scope| {
                let reader = scope.spawn(|| {
                    let (mut place, mut cycle) = (START, true);
                    for round in 0..ROUNDS {
                        let found = loop {
                            let found;
                            (found, place, cycle) = follow(shared, place, cycle);
                            if !found.is_empty() {
                                break found;
                            }
                            thread::yield_now();
                        };
                        assert_eq!(found, [2 * round, 2 * round + 1]);
                        read.store(round + 1, Ordering::Release);
                    }
                });
                for round in 0..ROUNDS {
                    writer.add(shared, [block(2 * round), block(2 * round + 1)]);
                    loop {
                        let is_over = reader.is_finished();
                        if read.load(Ordering::Acquire) > round {
                            break;
                        }
                        assert!(!is_over, "it found something wrong");
                        thread::yield_now();
                    }
                }
            });
        });
    }

    #[test]
    fn a_reader_finds_each_event_once() {
        with(|shared| {
            let mut reader = Reader::new(shared, START, 4 * BLOCK);
            let mut write = {
                let (mut next, mut cycle) = (0, 1);
                move |number: u32| {
                    shared.write_all(START + next * BLOCK, &[number, 2, 3, 33 << 10 | cycle]);
                    next += 1;
                    if next == 4 {
                        (next, cycle) = (0, cycle ^ 1);
                    }
                }
            };
            let mut number = 0;
            for count in [0, 1, 3, 2, 4, 4, 1, 3] {
                let at = START as u64 + u64::from(number % 4) * BLOCK as u64;
                assert_eq!(reader.address(shared), PAGES[0] + at);
                assert!(reader.is_empty(shared));
                (number..number + count).for_each(&mut write);
                for expected in number..number + count {
                    assert!(!reader.is_empty(shared));
                    let Block([found, 2, 3, _]) = reader.next(shared).expect("it is there") else {
                        panic!("something else is there")
                    };
                    assert_eq!(found, expected);
                }
                assert_eq!(reader.next(shared), None);
                number += count;
            }
        });
    }
}
