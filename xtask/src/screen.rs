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

//! Reads the kernel's text from a picture of the virtual machine's screen, by comparing
//! it with the font of the system.

use alisio_text::terminal::{Color, Layout};

/// A binary PPM picture.
pub struct Picture<'a> {
    pub width: usize,
    pub height: usize,
    pixels: &'a [u8],
}

impl<'a> Picture<'a> {
    /// `None` if it is not such a file, for example because it is still being written.
    pub fn parse(file: &'a [u8]) -> Option<Self> {
        let mut rest = file;
        let mut field = || {
            let end = rest.iter().position(u8::is_ascii_whitespace)?;
            let text = std::str::from_utf8(&rest[..end]).ok()?;
            rest = &rest[end + 1..];
            Some(text)
        };
        if field()? != "P6" {
            return None;
        }
        let (width, height): (usize, usize) = (field()?.parse().ok()?, field()?.parse().ok()?);
        (field()? == "255" && rest.len() == width * height * 3).then_some(Self {
            width,
            height,
            pixels: rest,
        })
    }

    pub fn pixel(&self, x: usize, y: usize) -> Color {
        let start = (y * self.width + x) * 3;
        Color(u32::from_be_bytes([0, self.pixels[start], self.pixels[start + 1], self.pixels[start + 2]]))
    }
}

/// Text shown in a picture, one line per row. Anything that is not text becomes `?`.
pub fn read(picture: &Picture) -> String {
    let layout = Layout::for_screen(picture.width, picture.height);
    let line = |row| {
        let read = |column| layout.read(column, row, |x, y| picture.pixel(x, y));
        let text: String = (0..layout.columns).map(|column| read(column).unwrap_or('?')).collect();
        text.trim_end().to_owned()
    };
    (0..layout.rows).map(line).collect::<Vec<_>>().join("\n").trim_end().to_owned()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use alisio_text::terminal::{Canvas, Cell, Terminal};
    use std::fmt::Write;

    /// A screen, as a picture that has just been taken.
    pub struct Screen {
        size: (usize, usize),
        head: usize,
        pub file: Vec<u8>,
    }

    impl Screen {
        pub fn new(width: usize, height: usize) -> Self {
            let mut file = format!("P6\n{width} {height}\n255\n").into_bytes();
            let head = file.len();
            file.resize(head + width * height * 3, 0);
            Self { size: (width, height), head, file }
        }
    }

    impl Canvas for &mut Screen {
        fn size(&self) -> (usize, usize) {
            self.size
        }

        fn write_row(&mut self, x: usize, y: usize, pixels: &[Color]) {
            let bytes = pixels.iter().flat_map(|p| p.0.to_be_bytes().into_iter().skip(1));
            for (target, byte) in self.file[self.head + (y * self.size.0 + x) * 3..].iter_mut().zip(bytes) {
                *target = byte;
            }
        }
    }

    #[test]
    fn reads_what_the_kernel_writes() {
        let mut screen = Screen::new(320, 200);
        let mut cells = [Cell::UNUSED; 2 * 53 * 20];
        Terminal::new(&mut screen, &mut cells).unwrap().write_str("Alisio kernel\n\n{0x1f} ok\n").unwrap();
        assert_eq!(read(&Picture::parse(&screen.file).unwrap()), "Alisio kernel\n\n{0x1f} ok");
        assert!(Picture::parse(&screen.file[..screen.file.len() - 1]).is_none());
        assert!(Picture::parse(b"").is_none());
        assert!(Picture::parse(b"P5\n1 1\n255\n0").is_none());
    }
}
