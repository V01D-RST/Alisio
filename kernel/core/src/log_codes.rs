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

//! The whole log on the screen, as QR codes, for when it cannot be saved anywhere else.
//!
//! Each code is plain text: a line that says which one it is, and a part of the log. So any phone
//! can read them, and the parts make the log again just by joining them.

use core::fmt::{self, Write};

use crate::qr::{self, Code, MAX_VERSION, MIN_VERSION, QUIET_ZONE, capacity};
use alisio_text::terminal::{Canvas, Color};

const DARK: Color = Color(0);
const LIGHT: Color = Color(0xff_ffff);

/// The number of one has to be a single digit, and somebody has to scan them.
const MAX_CODES: usize = 9;
/// Bytes for the first line of each code.
const HEADER: usize = 64;
/// Larger dots do not help.
const MAX_PIXELS: usize = 8;
/// Smallest dots, in pixels, and densest code, from what a phone reads best to what it barely does.
/// Measured with simulated photos: docs/adr/0011.
const PREFERENCES: [(usize, usize); 4] = [(4, 25), (4, MAX_VERSION), (3, MAX_VERSION), (2, MAX_VERSION)];

/// Draws as few codes as it can with all of `text`, whose two parts go one after the other, below row
/// `top` of the screen. If there is no room for everything, the oldest part is what is left out.
/// Returns whether there is any code.
pub fn show(canvas: &mut impl Canvas, top: usize, text: [&[u8]; 2], code: &mut Code) -> bool {
    let (width, height) = canvas.size();
    let height = height.saturating_sub(top);
    let Some(plan) = plan(text[0].len() + text[1].len(), width, height) else { return false };
    for number in 0..plan.codes {
        let mut header = Header::new();
        header.fill(number + 1, plan.codes, plan.missing_before(&text));
        let [first, second] = plan.part(number, text);
        code.write(plan.version, &[header.bytes(), first, second]);
        let (left, y) = plan.place(number, width, height);
        draw(canvas, left, top + y, plan.pixels, code);
    }
    true
}

fn draw(canvas: &mut impl Canvas, left: usize, top: usize, pixels: usize, code: &Code) {
    let side = code.size() + 2 * QUIET_ZONE;
    let is_dark = |x: usize, y: usize| {
        let inside = |at: usize| at.checked_sub(QUIET_ZONE).filter(|&at| at < code.size());
        matches!((inside(x), inside(y)), (Some(x), Some(y)) if code.is_dark(x, y))
    };
    for y in 0..side * pixels {
        for x in 0..side {
            let color = if is_dark(x, y / pixels) { DARK } else { LIGHT };
            canvas.write_row(left + x * pixels, top + y, &[color; MAX_PIXELS][..pixels]);
        }
    }
}

struct Plan {
    codes: usize,
    version: usize,
    /// On each side of a module.
    pixels: usize,
    /// Bytes at the beginning that do not fit.
    missing: usize,
}

/// Bytes of the log in each code. A character is never cut, and it may have three bytes more.
fn room(version: usize) -> usize {
    capacity(version) - HEADER - 3
}

/// How many codes fit in an area, and in each row of it.
fn grid(version: usize, pixels: usize, width: usize, height: usize) -> (usize, usize) {
    let side = (qr::size(version) + 2 * QUIET_ZONE) * pixels;
    ((width / side) * (height / side), width / side)
}

/// `None` if not even one code fits.
fn plan(len: usize, width: usize, height: usize) -> Option<Plan> {
    let fits = |codes, version, pixels| {
        codes * room(version) >= len && codes <= grid(version, pixels, width, height).0
    };
    for (min_pixels, max_version) in PREFERENCES {
        for codes in 1..=MAX_CODES {
            for pixels in (min_pixels..=MAX_PIXELS).rev() {
                if let Some(version) = (MIN_VERSION..=max_version).find(|&v| fits(codes, v, pixels)) {
                    return Some(Plan { codes, version, pixels, missing: 0 });
                }
            }
        }
    }
    let (pixels, _) = PREFERENCES[PREFERENCES.len() - 1];
    let largest = |version| {
        let codes = grid(version, pixels, width, height).0.min(MAX_CODES);
        Plan { codes, version, pixels, missing: len.saturating_sub(codes * room(version)) }
    };
    let plans = (MIN_VERSION..=MAX_VERSION).map(largest);
    plans.filter(|plan| plan.codes > 0).min_by_key(|plan| plan.missing)
}

impl Plan {
    /// Pixels on each side of a code, with what surrounds it.
    fn side(&self) -> usize {
        (qr::size(self.version) + 2 * QUIET_ZONE) * self.pixels
    }

    /// Where the top left corner of a code goes: in rows, and all as far from each other as possible.
    fn place(&self, number: usize, width: usize, height: usize) -> (usize, usize) {
        let columns = grid(self.version, self.pixels, width, height).1.min(self.codes);
        let rows = self.codes.div_ceil(columns);
        let middle =
            |number: usize, of: usize, all: usize| (2 * number + 1) * all / (2 * of) - self.side() / 2;
        (middle(number % columns, columns, width), middle(number / columns, rows, height))
    }

    /// Bytes that are not in any code.
    fn missing_before(&self, text: &[&[u8]; 2]) -> usize {
        self.start(0, text)
    }

    /// The part of the text for a code.
    fn part<'a>(&self, number: usize, text: [&'a [u8]; 2]) -> [&'a [u8]; 2] {
        let (start, end) = (self.start(number, &text), self.start(number + 1, &text));
        let [first, second] = text;
        let cut = |at: usize| at.min(first.len());
        let cut_second = |at: usize| at.saturating_sub(first.len());
        [&first[cut(start)..cut(end)], &second[cut_second(start)..cut_second(end)]]
    }

    /// Where the part for a code starts: all are about as long, and no character is cut.
    fn start(&self, number: usize, text: &[&[u8]; 2]) -> usize {
        let len = text[0].len() + text[1].len();
        let start = self.missing + (len - self.missing) * number / self.codes;
        let byte = |at: usize| text[0].get(at).or_else(|| text[1].get(at - text[0].len()));
        let skipped = (start..len).take_while(|&at| byte(at).is_some_and(|&b| is_inside_character(b)));
        if start == 0 { 0 } else { start + skipped.count() }
    }
}

/// Whether a byte of UTF-8 is not the first one of its character.
fn is_inside_character(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

/// The first line of a code.
struct Header {
    text: [u8; HEADER],
    len: usize,
}

impl Header {
    fn new() -> Self {
        Self { text: [0; HEADER], len: 0 }
    }

    fn fill(&mut self, number: usize, codes: usize, missing: usize) {
        let _ = write!(self, "Alisio log {number}/{codes}");
        if missing > 0 {
            let _ = write!(self, ", without the first {missing} bytes");
        }
        let _ = writeln!(self);
    }

    fn bytes(&self) -> &[u8] {
        &self.text[..self.len]
    }
}

impl Write for Header {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let room = self.text.get_mut(self.len..self.len + text.len()).ok_or(fmt::Error)?;
        room.copy_from_slice(text.as_bytes());
        self.len += text.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;

    /// What is left below the report of a crash on usual screens.
    const AREAS: [(usize, usize); 5] = [(1920, 555), (1280, 460), (1366, 440), (3840, 1100), (1024, 420)];

    #[test]
    fn usual_logs_get_few_codes_with_large_dots() {
        let plan = |len, width, height| {
            let Plan { codes, version, pixels, missing, .. } = plan(len, width, height).unwrap();
            assert_eq!(missing, 0);
            (codes, version, pixels)
        };
        assert_eq!(plan(1000, 1920, 555), (1, 23, 4));
        assert_eq!(plan(2000, 1920, 555), (2, 23, 4));
        assert_eq!(plan(3500, 1920, 555), (3, 25, 4));
        // Dense codes before small dots, and small dots before losing anything.
        assert_eq!(plan(4300, 1920, 555), (3, 28, 4));
        assert_eq!(plan(8000, 1920, 555), (3, 39, 3));
        assert_eq!(plan(13_000, 1920, 555).2, 2);
    }

    #[test]
    fn everything_fits_in_its_place() {
        for (width, height) in AREAS {
            for len in (0..20_000).step_by(37) {
                let plan = plan(len, width, height).unwrap();
                let side = plan.side();
                let places: Vec<_> = (0..plan.codes).map(|i| plan.place(i, width, height)).collect();
                for (i, &(x, y)) in places.iter().enumerate() {
                    assert!(x + side <= width && y + side <= height, "{len} in {width}x{height}");
                    let apart = |&(a, b): &(usize, usize)| x.abs_diff(a) >= side || y.abs_diff(b) >= side;
                    assert!(places[..i].iter().all(apart));
                }
                assert!(plan.missing == 0 || plan.codes * room(plan.version) + plan.missing == len);
            }
        }
    }

    #[test]
    fn the_parts_make_the_whole_text() {
        for text in ["plain text ".repeat(900), "eñe € 😀 ".repeat(900)] {
            for len in (0..text.len()).step_by(41) {
                // Not even the beginning has to be that of a character: the log turns around.
                let bytes = &text.as_bytes()[text.len() - len..];
                let plan = plan(len, 1920, 555).unwrap();
                let split = bytes.split_at(len / 3);
                let mut joined = vec![];
                for i in 0..plan.codes {
                    let part = plan.part(i, [split.0, split.1]).concat();
                    assert!(part.len() <= capacity(plan.version) - HEADER);
                    let next = bytes.get(plan.missing + joined.len() + part.len());
                    assert!(!next.is_some_and(|&byte| is_inside_character(byte)));
                    joined.extend(part);
                }
                assert_eq!(joined, bytes);
            }
        }
    }

    #[test]
    fn the_end_is_what_stays_if_there_is_no_room() {
        let text = "0123456789€".repeat(3000);
        let plan = plan(text.len(), 1280, 460).unwrap();
        assert!(plan.missing > 0);
        let parts: Vec<_> = (0..plan.codes).map(|i| plan.part(i, [text.as_bytes(), b""]).concat()).collect();
        let all = parts.concat();
        assert!(text.as_bytes().ends_with(&all) && str::from_utf8(&all).is_ok());
        assert!(all.len() + 3 > plan.codes * room(plan.version));
        assert_eq!(plan.missing_before(&[text.as_bytes(), b""]), text.len() - all.len());
    }

    #[test]
    fn tiny_places_get_none() {
        assert!(plan(100, 1920, 100).is_none());
        assert!(plan(100, 100, 1080).is_none());
        assert!(plan(100, 0, 0).is_none());
        assert!(plan(100, 130, 130).is_some());
    }

    #[test]
    fn headers_have_room() {
        let mut header = Header::new();
        header.fill(MAX_CODES, MAX_CODES, usize::MAX);
        assert!(header.bytes().ends_with(b"\n"));
        let mut header = Header::new();
        header.fill(2, 3, 0);
        assert_eq!(header.bytes(), b"Alisio log 2/3\n");
    }
}
