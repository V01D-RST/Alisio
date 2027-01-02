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

//! QR codes with the log, for a phone to read it from the screen. Section numbers refer to
//! ISO/IEC 18004:2015.
//!
//! Only what this needs: bytes, the lowest level of error correction (L), as a screen has no dirt
//! nor scratches, and no small codes. It neither reserves memory nor uses much stack, as it has
//! to work after a crash.

/// Smaller ones store the length of the text in another way.
pub const MIN_VERSION: usize = 10;
pub const MAX_VERSION: usize = 40;
/// White modules that must surround a code (5.3.8).
pub const QUIET_ZONE: usize = 4;

/// Codewords of all kinds, those of error correction in each block, and blocks (table 9).
struct Version {
    codewords: u16,
    correction: u8,
    blocks: u8,
}

const fn version(codewords: u16, correction: u8, blocks: u8) -> Version {
    Version { codewords, correction, blocks }
}

/// From [`MIN_VERSION`] on.
const VERSIONS: [Version; MAX_VERSION - MIN_VERSION + 1] = [
    version(346, 18, 4),
    version(404, 20, 4),
    version(466, 24, 4),
    version(532, 26, 4),
    version(581, 30, 4),
    version(655, 22, 6),
    version(733, 24, 6),
    version(815, 28, 6),
    version(901, 30, 6),
    version(991, 28, 7),
    version(1085, 28, 8),
    version(1156, 28, 8),
    version(1258, 28, 9),
    version(1364, 30, 9),
    version(1474, 30, 10),
    version(1588, 26, 12),
    version(1706, 28, 12),
    version(1828, 30, 12),
    version(1921, 30, 13),
    version(2051, 30, 14),
    version(2185, 30, 15),
    version(2323, 30, 16),
    version(2465, 30, 17),
    version(2611, 30, 18),
    version(2761, 30, 19),
    version(2876, 30, 19),
    version(3034, 30, 20),
    version(3196, 30, 21),
    version(3362, 30, 22),
    version(3532, 30, 24),
    version(3706, 30, 25),
];

const MAX_CODEWORDS: usize = 3706;
const MAX_CORRECTION: usize = 30;
const MAX_SIZE: usize = size(MAX_VERSION);

impl Version {
    /// Codewords for the text and what goes with it.
    const fn data(&self) -> usize {
        self.codewords as usize - self.correction as usize * self.blocks as usize
    }

    /// Where the data of a block is. The last blocks have one codeword more if they cannot all be
    /// the same (7.5.2).
    fn block(&self, number: usize) -> core::ops::Range<usize> {
        let blocks = usize::from(self.blocks);
        let (len, longer) = (self.data() / blocks, self.data() % blocks);
        let first_longer = blocks - longer;
        let start = number * len + number.saturating_sub(first_longer);
        start..start + len + usize::from(number >= first_longer)
    }
}

/// Modules on each side.
pub const fn size(version: usize) -> usize {
    17 + 4 * version
}

/// Bytes of text that fit: before them come 4 bits that say that they are bytes, and 16 with how
/// many. The 4 bits that are left are the mark of the end (7.4.5, 7.4.9).
pub const fn capacity(version: usize) -> usize {
    VERSIONS[version - MIN_VERSION].data() - 3
}

pub struct Code {
    version: usize,
    /// A bit for each module, set if it is dark.
    modules: [u8; (MAX_SIZE * MAX_SIZE).div_ceil(8)],
    /// Text, then its error correction.
    codewords: [u8; MAX_CODEWORDS],
}

impl Code {
    /// All zeros, so that a static one takes no room in the image.
    pub const EMPTY: Self =
        Self { version: 0, modules: [0; (MAX_SIZE * MAX_SIZE).div_ceil(8)], codewords: [0; MAX_CODEWORDS] };

    pub fn size(&self) -> usize {
        size(self.version)
    }

    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        let at = y * self.size() + x;
        self.modules[at / 8] >> (at % 8) & 1 != 0
    }

    /// Replaces the code by one with all the `parts` of a text, which must fit.
    pub fn write(&mut self, version: usize, parts: &[&[u8]]) {
        let len = parts.iter().map(|part| part.len()).sum();
        assert!(len <= capacity(version), "{len} bytes: it does not fit in a code of version {version}");
        self.version = version;
        let shape = &VERSIONS[version - MIN_VERSION];
        self.store(shape, len, parts.iter().flat_map(|part| part.iter().copied()));
        self.correct(shape);
        self.draw();
    }

    /// The text as codewords (7.4).
    fn store(&mut self, shape: &Version, len: usize, text: impl Iterator<Item = u8>) {
        const BYTES: u8 = 0b0100;
        const PADDING: [u8; 2] = [0b1110_1100, 0b0001_0001];
        let data = &mut self.codewords[..shape.data()];
        let [high, low] = (len as u16).to_be_bytes();
        // Everything is half a byte after where it would be easier.
        let mut pending = BYTES;
        let bytes = [high, low].into_iter().chain(text).chain([0]);
        for (codeword, byte) in data.iter_mut().zip(bytes) {
            *codeword = pending << 4 | byte >> 4;
            pending = byte;
        }
        let padding = PADDING.into_iter().cycle();
        data[len + 3..].iter_mut().zip(padding).for_each(|(codeword, byte)| *codeword = byte);
    }

    /// The error correction of each block: what is left of dividing its data, as a polynomial, by
    /// (x - 1)(x - 2)(x - 4)... with as many factors as codewords (7.5.2, annex A).
    fn correct(&mut self, shape: &Version) {
        let count = usize::from(shape.correction);
        let mut divisor = [0; MAX_CORRECTION];
        let divisor = &mut divisor[..count];
        // Without its first coefficient, which is always 1.
        divisor[count - 1] = 1;
        let mut root = 1;
        for _ in 0..count {
            for i in 0..count {
                divisor[i] = multiply(divisor[i], root) ^ divisor.get(i + 1).copied().unwrap_or(0);
            }
            root = multiply(root, 2);
        }
        let (data, correction) = self.codewords.split_at_mut(shape.data());
        for (number, rest) in correction.chunks_exact_mut(count).take(usize::from(shape.blocks)).enumerate() {
            rest.fill(0);
            for byte in &data[shape.block(number)] {
                let factor = byte ^ rest[0];
                rest.rotate_left(1);
                rest[count - 1] = 0;
                rest.iter_mut().zip(&*divisor).for_each(|(r, d)| *r ^= multiply(*d, factor));
            }
        }
    }

    fn draw(&mut self) {
        self.modules.fill(0);
        let codewords = usize::from(VERSIONS[self.version - MIN_VERSION].codewords);
        for (place, (x, y)) in text_modules(self.version).enumerate() {
            // The last ones are not enough for another codeword.
            let codeword = place / 8;
            let codeword =
                if codeword < codewords { self.codewords[order(self.version, codeword)] } else { 0 };
            self.set(x, y, (codeword >> (7 - place % 8) & 1 != 0) ^ is_inverted(x, y));
        }
        for y in 0..self.size() {
            for x in 0..self.size() {
                if let Some(dark) = fixed(self.version, x, y) {
                    self.set(x, y, dark);
                }
            }
        }
    }

    fn set(&mut self, x: usize, y: usize, dark: bool) {
        let at = y * self.size() + x;
        self.modules[at / 8] |= u8::from(dark) << (at % 8);
    }
}

/// Where the bits of the codewords go, as column and row: in pairs of columns from right to left, one
/// up and the next one down, skipping one column that has nothing but a pattern (7.7.3).
pub fn text_modules(version: usize) -> impl Iterator<Item = (usize, usize)> {
    let last = size(version) - 1;
    let pairs = (0..last / 2).map(move |pair| {
        let right = last - 2 * pair;
        (pair, if right > 6 { right } else { right - 1 })
    });
    let modules = pairs.flat_map(move |(pair, right)| {
        (0..=last).flat_map(move |step| {
            let y = if pair % 2 == 0 { last - step } else { step };
            [(right, y), (right - 1, y)]
        })
    });
    modules.filter(move |&(x, y)| fixed(version, x, y).is_none())
}

/// Which codeword, counting the data and then the correction, is in a place of the code: the blocks
/// take turns, so that a bit of dirt does not hurt only one (7.6).
pub fn order(version: usize, place: usize) -> usize {
    let shape = &VERSIONS[version - MIN_VERSION];
    let (blocks, data) = (usize::from(shape.blocks), shape.data());
    let (turn, block) = (place / blocks, place % blocks);
    if turn < data / blocks {
        shape.block(block).start + turn
    } else if place < data {
        // Only the last blocks have a turn more.
        shape.block(block + blocks - data % blocks).end - 1
    } else {
        let (turn, block) = ((place - data) / blocks, (place - data) % blocks);
        data + block * usize::from(shape.correction) + turn
    }
}

/// Which modules of the text are inverted, so that no large part has only one colour: pattern 0 of
/// the 8 that there are (7.8.2). The standard chooses the best one with some rules, but with logs
/// none was easier to read than another: docs/adr/0011.
pub fn is_inverted(x: usize, y: usize) -> bool {
    (x + y).is_multiple_of(2)
}
const LEVEL_L: u32 = 0b01;
const MASK: u32 = 0b000;

/// The module at column `x` and row `y`, if it does not depend on the text: whether it is dark.
fn fixed(version: usize, x: usize, y: usize) -> Option<bool> {
    let size = size(version);
    let last = size - 1;
    // Squares in three corners, each inside a white line (6.3.3, 6.3.4).
    for (centre_x, centre_y) in [(3, 3), (last - 3, 3), (3, last - 3)] {
        let distance = x.abs_diff(centre_x).max(y.abs_diff(centre_y));
        if distance <= 4 {
            return Some(distance != 2 && distance != 4);
        }
    }
    // Next to them, twice, which mask and level this is (7.9). Bit 0 is the last one.
    let format = LEVEL_L << 3 | MASK;
    let format = with_check(format, 10, 0x537) ^ 0x5412;
    let bit = |of: u32, number: usize| Some(of >> number & 1 != 0);
    match (x, y) {
        (8, 0..=5) => return bit(format, y),
        (8, 7..=8) => return bit(format, y - 1),
        (7, 8) => return bit(format, 8),
        (0..=5, 8) => return bit(format, 14 - x),
        (_, 8) if x + 8 >= size => return bit(format, last - x),
        (8, _) if y + 8 == size => return Some(true),
        (8, _) if y + 7 >= size => return bit(format, y + 15 - size),
        _ => (),
    }
    // And, also twice, the version (7.10).
    for (along, across) in [(x, y), (y, x)] {
        if across < 6 && (size - 11..size - 8).contains(&along) {
            return bit(with_check(version as u32, 12, 0x1f25), across * 3 + along + 11 - size);
        }
    }
    // Small squares all over, except where the large ones are (6.3.6, annex E).
    if let (Some((at_x, from_x)), Some((at_y, from_y))) = (alignment(version, x), alignment(version, y)) {
        let last = size - 7;
        if ![(6, 6), (6, last), (last, 6)].contains(&(at_x, at_y)) {
            return Some(from_x.max(from_y) != 1);
        }
    }
    // Lines between the large squares (6.3.5).
    if x == 6 || y == 6 { Some((x + y).is_multiple_of(2)) } else { None }
}

/// The centre of the small squares nearest to a column or row, and how far it is, if they reach it.
fn alignment(version: usize, at: usize) -> Option<(usize, usize)> {
    let last = size(version) - 7;
    let gaps = version / 7 + 1;
    // As even as possible from the last one: only the first gap is different (table E.1).
    let gap = if version == 32 { 26 } else { (last - 6).div_ceil(2 * gaps) * 2 };
    let centres = (0..gaps).map(|i| last - i * gap).chain([6]);
    centres.map(|centre| (centre, at.abs_diff(centre))).find(|&(_, distance)| distance <= 2)
}

/// A number followed by `bits` that check it: what is left of dividing it by `divisor`, without
/// carrying (annexes C and D).
fn with_check(number: u32, bits: u32, divisor: u32) -> u32 {
    let mut rest = number << bits;
    while rest >> bits != 0 {
        rest ^= divisor << (rest.ilog2() - bits);
    }
    number << bits | rest
}

/// In the field with 256 elements that the standard uses (7.5.2).
fn multiply(a: u8, b: u8) -> u8 {
    const MODULUS: u32 = 0b1_0001_1101;
    let product = (0..8).filter(|i| b >> i & 1 != 0).fold(0, |sum, i| sum ^ u32::from(a) << i);
    (8..15).rev().fold(product, |rest, i| if rest >> i & 1 != 0 { rest ^ MODULUS << (i - 8) } else { rest })
        as u8
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::boxed::Box;
    use std::vec::Vec;

    /// What an independent encoder (qrcodegen 1.8.0, for Python) draws for the text of the test below, in each version:
    /// 64-bit FNV-1a of its modules, one byte each.
    const REFERENCE: [u64; VERSIONS.len()] = [
        0x6c861fc8a3b6b74f,
        0x7960fa0d2235f2f3,
        0x9bb0ee536e940527,
        0x601f5f5477e025b1,
        0xbc1e330c4a3a7995,
        0x86d4c4898a97dfaf,
        0xb89bc36b058a12f1,
        0xd4514e2663876003,
        0xeeb3683ac3e4b777,
        0x7b1177e388d89b0f,
        0x0b4643e2c83d2513,
        0x9fc3f8f93f244b29,
        0x51a851c3bbc2f31d,
        0xfa76515c04e4b909,
        0x55879676d59389db,
        0xdb348e8b11d7a74f,
        0xa6648de784da74f1,
        0xc0ae2d15e3c0f725,
        0x18bce2262ffa4803,
        0x3fab87e960891101,
        0x6e6e43736a4ccd81,
        0xcbd5f16d3520a7c7,
        0x6e081d562a075f93,
        0x050d698b304a8871,
        0x6ffecef91def76f3,
        0x0e5fb3f445219e7d,
        0x45b1165c2b7d8d6d,
        0xcf960c89dfb186cf,
        0x465cbe83484fc7e7,
        0xf1ed34f33cf94fab,
        0x885fdf446dd31e7d,
    ];

    #[test]
    fn it_draws_the_same_as_another_encoder() {
        let mut code = Box::new(Code::EMPTY);
        for (version, reference) in (MIN_VERSION..=MAX_VERSION).zip(REFERENCE) {
            let len = capacity(version) - version % 5;
            let text: Vec<u8> = (0..len).map(|i| (i * i + version * 7 + i / 3) as u8).collect();
            let (first, second) = text.split_at(len / 3);
            code.write(version, &[first, &[], second]);
            assert_eq!(code.size(), size(version));
            let modules = (0..code.size()).flat_map(|y| (0..code.size()).map(move |x| (x, y)));
            let hash = modules.fold(0xcbf2_9ce4_8422_2325, |hash: u64, (x, y)| {
                (hash ^ u64::from(code.is_dark(x, y))).wrapping_mul(0x0000_0100_0000_01b3)
            });
            assert_eq!(hash, reference, "version {version}");
        }
    }

    #[test]
    fn every_length_that_fits_can_be_written() {
        let mut code = Box::new(Code::EMPTY);
        let text = [b'x'; 300];
        for len in 0..=capacity(MIN_VERSION) {
            code.write(MIN_VERSION, &[&text[..len]]);
        }
        assert_eq!(capacity(MIN_VERSION), 271);
        assert_eq!(capacity(MAX_VERSION), 2953);
    }

    #[test]
    #[should_panic(expected = "does not fit")]
    fn what_does_not_fit_is_a_mistake_of_the_caller() {
        let mut code = Box::new(Code::EMPTY);
        code.write(MIN_VERSION, &[&[0; 272]]);
    }
}
