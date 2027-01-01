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

//! Reads the log back from the QR codes in a picture of the virtual machine's screen.
//!
//! This is not a reader for photos: it needs exact pixels. That other readers understand the codes is
//! something that the tests of the encoder make sure of, by comparing it with another one.

use alisio_kcore::qr::{self, Code, MAX_VERSION, MIN_VERSION, QUIET_ZONE};
use alisio_text::terminal::Color;

use crate::screen::Picture;

const WHITE: Color = Color(0xff_ffff);

/// The text of all the codes, joined, without the first line of each one.
pub fn read(picture: &Picture) -> Result<String, String> {
    let codes: Vec<_> = find(picture);
    let mut log = Vec::new();
    for (i, &(x, y, side)) in codes.iter().enumerate() {
        let text = decode(picture, x, y, side).map_err(|e| format!("code at {x},{y}: {e}"))?;
        let header = format!("Alisio log {}/{}\n", i + 1, codes.len());
        log.extend(text.strip_prefix(header.as_bytes()).ok_or(format!("code at {x},{y} is not {header}"))?);
    }
    if codes.is_empty() {
        return Err("there are no codes".into());
    }
    String::from_utf8(log).map_err(|e| e.to_string())
}

/// Large white squares, row by row: the top left corner of each one and its side.
fn find(picture: &Picture) -> Vec<(usize, usize, usize)> {
    let is_white = |x: usize, y: usize| picture.pixel(x, y) == WHITE;
    let is_corner = |x: usize, y: usize| {
        is_white(x, y) && (x == 0 || !is_white(x - 1, y)) && (y == 0 || !is_white(x, y - 1))
    };
    let mut found: Vec<(usize, usize, usize)> = Vec::new();
    for y in 0..picture.height {
        for x in (0..picture.width).filter(|&x| is_corner(x, y)) {
            let is_inside = |&(left, top, side): &_| (left..left + side).contains(&x) && y < top + side;
            let side = (x..picture.width).take_while(|&x| is_white(x, y)).count();
            // Letters are white too, but not so large.
            if side >= qr::size(MIN_VERSION) && !found.iter().any(is_inside) {
                found.push((x, y, side));
            }
        }
    }
    found
}

fn decode(picture: &Picture, left: usize, top: usize, side: usize) -> Result<Vec<u8>, String> {
    if top + side > picture.height {
        return Err("it is cut".into());
    }
    let pixels = (0..side).take_while(|i| picture.pixel(left + i, top + i) == WHITE).count() / QUIET_ZONE;
    let version = (MIN_VERSION..=MAX_VERSION)
        .find(|&version| (qr::size(version) + 2 * QUIET_ZONE) * pixels == side)
        .ok_or("it has a strange size")?;
    let is_dark = |x: usize, y: usize| {
        let at = |module: usize| (QUIET_ZONE + module) * pixels + pixels / 2;
        picture.pixel(left + at(x), top + at(y)) != WHITE
    };

    let bits: Vec<_> =
        qr::text_modules(version).map(|(x, y)| is_dark(x, y) ^ qr::is_inverted(x, y)).collect();
    let mut codewords = vec![0; bits.len() / 8];
    for (place, bits) in bits.as_chunks::<8>().0.iter().enumerate() {
        codewords[qr::order(version, place)] = bits.iter().fold(0, |byte, &bit| byte << 1 | u8::from(bit));
    }
    // Half a byte that says that these are bytes, two with how many, and the text.
    let byte = |i: usize| codewords[i] << 4 | codewords[i + 1] >> 4;
    let len = usize::from(u16::from_be_bytes([byte(0), byte(1)]));
    if codewords[0] >> 4 != 0b0100 || len > qr::capacity(version) {
        return Err("it does not have bytes".into());
    }
    let text: Vec<_> = (2..2 + len).map(byte).collect();

    // Instead of checking the error correction and everything else.
    let mut again = Box::new(Code::EMPTY);
    again.write(version, &[&text]);
    let modules = (0..again.size()).flat_map(|y| (0..again.size()).map(move |x| (x, y)));
    let wrong = modules.filter(|&(x, y)| again.is_dark(x, y) != is_dark(x, y)).count();
    if wrong == 0 { Ok(text) } else { Err(format!("{wrong} modules are wrong")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::tests::Screen;
    use alisio_kcore::log_codes;
    use alisio_text::terminal::{Cell, Style, Terminal};
    use std::fmt::Write;

    #[test]
    fn the_log_comes_back_from_the_screen() {
        let text: String =
            (0..700u64).map(|i| format!("line {i} of the log: {:#x}\n", i * i * 7919)).collect();
        for (width, height) in [(640, 480), (1920, 1080), (1080, 1920)] {
            for len in [0, 1700, 4000] {
                let mut screen = Screen::new(width, height);
                let mut cells = vec![Cell::UNUSED; 2 * 16 * 1024];
                let mut terminal = Terminal::new(&mut screen, &mut cells).unwrap();
                terminal.write_str("earlier\n").unwrap();
                // White letters, as the codes are.
                terminal.set_style(Style::Alert);
                terminal.write_str("KERNEL PANIC: this is wrong\nrip 0000\n").unwrap();
                let top = terminal.make_room(terminal.rows_in_style(), 6);
                let parts = text.as_bytes()[..len].split_at(len / 3);
                let mut code = Box::new(Code::EMPTY);
                assert!(log_codes::show(terminal.canvas(), top, [parts.0, parts.1], &mut code));
                let picture = Picture::parse(&screen.file).unwrap();
                assert_eq!(read(&picture).as_deref(), Ok(&text[..len]), "{width}x{height}");
                assert!(crate::screen::read(&picture).starts_with("KERNEL PANIC: this is wrong\nrip 0000"));
            }
        }
    }

    #[test]
    fn a_wrong_dot_is_noticed() {
        let mut screen = Screen::new(640, 480);
        let mut code = Box::new(Code::EMPTY);
        assert!(log_codes::show(&mut &mut screen, 0, [b"some text", b""], &mut code));
        assert!(read(&Picture::parse(&screen.file).unwrap()).is_ok());
        // As large as one of its dots, to be sure that it touches the middle of one.
        for y in 240..248 {
            let start = screen.file.len() - (480 - y) * 640 * 3 + 320 * 3;
            screen.file[start..start + 8 * 3].iter_mut().for_each(|byte| *byte ^= 0xff);
        }
        assert!(read(&Picture::parse(&screen.file).unwrap()).is_err());
    }

    #[test]
    fn a_screen_without_codes_has_none() {
        assert!(read(&Picture::parse(&Screen::new(640, 480).file).unwrap()).is_err());
    }
}
