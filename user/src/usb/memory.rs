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

//! What the controller and this program see at the same time.

use core::ops::Range;
use core::sync::atomic::{AtomicU32, Ordering};

pub const PAGE: usize = 4096;
const WORD: usize = size_of::<u32>();

/// Some pages. Where each one is for the controller has nothing to do with the others, so nothing that it reads
/// can go from one to the next.
///
/// Whoever writes there first and then gives it to the other side has to do it in that order, and that is how
/// it is seen there. What is between two pieces of text is in bytes from the start.
#[derive(Clone, Copy, Debug)]
pub struct Shared<'a> {
    words: &'a [AtomicU32],
    pages: &'a [u64],
}

impl<'a> Shared<'a> {
    /// `pages` says where each one is for the controller.
    pub fn new(words: &'a [AtomicU32], pages: &'a [u64]) -> Self {
        assert_eq!(words.len() * WORD, pages.len() * PAGE);
        Self { words, pages }
    }

    /// Where that is for the controller.
    pub fn address(&self, place: usize) -> u64 {
        self.pages[place / PAGE] + (place % PAGE) as u64
    }

    fn word(&self, place: usize) -> &AtomicU32 {
        assert!(place.is_multiple_of(WORD), "it is not the start of a word");
        &self.words[place / WORD]
    }

    /// Whatever the controller wrote before this can be seen after it.
    pub fn read(&self, place: usize) -> u32 {
        self.word(place).load(Ordering::Acquire)
    }

    /// Whatever this program wrote before can be seen by whoever sees this.
    pub fn write(&self, place: usize, value: u32) {
        self.word(place).store(value, Ordering::Release);
    }

    pub fn write_all(&self, place: usize, words: &[u32]) {
        words.iter().enumerate().for_each(|(index, word)| self.write(place + index * WORD, *word));
    }

    /// The controller must not be looking at it, because it could see only a half.
    pub fn write_long(&self, place: usize, value: u64) {
        self.write_all(place, &split(value));
    }

    pub fn clear(&self, places: Range<usize>) {
        places.step_by(WORD).for_each(|place| self.write(place, 0));
    }

    /// From the start of a word.
    pub fn read_bytes(&self, place: usize, bytes: &mut [u8]) {
        for (index, part) in bytes.chunks_mut(WORD).enumerate() {
            part.copy_from_slice(&self.read(place + index * WORD).to_le_bytes()[..part.len()]);
        }
    }

    /// From the start of a word. In the last one, what is left is 0.
    pub fn write_bytes(&self, place: usize, bytes: &[u8]) {
        for (index, part) in bytes.chunks(WORD).enumerate() {
            let mut word = [0; WORD];
            word[..part.len()].copy_from_slice(part);
            self.write(place + index * WORD, u32::from_le_bytes(word));
        }
    }
}

/// As the controller wants it.
pub fn split(value: u64) -> [u32; 2] {
    [value as u32, (value >> 32) as u32]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_page_is_where_the_controller_was_told() {
        let words: Vec<_> = (0..2 * PAGE / WORD).map(|_| AtomicU32::new(0)).collect();
        let shared = Shared::new(&words, &[0x7000, 0x12_3456_7000]);
        assert_eq!(shared.address(0x10), 0x7010);
        assert_eq!(shared.address(PAGE - 4), 0x7ffc);
        assert_eq!(shared.address(PAGE + 8), 0x12_3456_7008);
        shared.write_long(PAGE, 0x1234_5678_9abc_def0);
        assert_eq!([shared.read(PAGE), shared.read(PAGE + 4)], [0x9abc_def0, 0x1234_5678]);
        shared.clear(PAGE..PAGE + 4);
        assert_eq!([shared.read(PAGE), shared.read(PAGE + 4)], [0, 0x1234_5678]);
    }

    #[test]
    fn bytes_are_the_same_at_the_other_side() {
        let words: Vec<_> = (0..PAGE / WORD).map(|_| AtomicU32::new(!0)).collect();
        let shared = Shared::new(&words, &[0x7000]);
        shared.write_bytes(8, b"seven b");
        assert_eq!(shared.read(8), u32::from_le_bytes(*b"seve"));
        assert_eq!([shared.read(4), shared.read(12) >> 24, shared.read(16)], [!0, 0, !0]);
        let mut bytes = [0xff; 6];
        shared.read_bytes(8, &mut bytes);
        assert_eq!(&bytes, b"seven ");
    }
}
