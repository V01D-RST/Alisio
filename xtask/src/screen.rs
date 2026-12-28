//! Reads the kernel's text from a picture of the virtual machine's screen, by comparing
//! it with the kernel's own font.

use alisio_kcore::terminal::{Color, Layout};

/// Text shown in a binary PPM picture, one line per row. `None` if it is not such a file,
/// for example because it is still being written. Anything that is not text becomes `?`.
pub fn read(picture: &[u8]) -> Option<String> {
    let mut rest = picture;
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
    if field()? != "255" || rest.len() != width * height * 3 {
        return None;
    }
    let pixel = |x: usize, y: usize| {
        let start = (y * width + x) * 3;
        Color(u32::from_be_bytes([0, rest[start], rest[start + 1], rest[start + 2]]))
    };
    let layout = Layout::for_screen(width, height);
    let line = |row| {
        let text: String = (0..layout.columns).map(|c| layout.read(c, row, pixel).unwrap_or('?')).collect();
        text.trim_end().to_owned()
    };
    Some((0..layout.rows).map(line).collect::<Vec<_>>().join("\n").trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alisio_kcore::terminal::{Canvas, Cell, Terminal};
    use std::fmt::Write;

    struct Picture(Vec<u8>);

    impl Canvas for &mut Picture {
        fn size(&self) -> (usize, usize) {
            (320, 200)
        }

        fn write_row(&mut self, x: usize, y: usize, pixels: &[Color]) {
            let bytes = pixels.iter().flat_map(|p| p.0.to_be_bytes().into_iter().skip(1));
            for (target, byte) in self.0[(y * 320 + x) * 3..].iter_mut().zip(bytes) {
                *target = byte;
            }
        }
    }

    #[test]
    fn reads_what_the_kernel_writes() {
        let mut picture = Picture(vec![0; 320 * 200 * 3]);
        let mut cells = [Cell::UNUSED; 53 * 20];
        Terminal::new(&mut picture, &mut cells).unwrap().write_str("Alisio kernel\n\n{0x1f} ok\n").unwrap();
        let mut file = b"P6\n320 200\n255\n".to_vec();
        file.extend(&picture.0);
        assert_eq!(read(&file).as_deref(), Some("Alisio kernel\n\n{0x1f} ok"));
        assert_eq!(read(&file[..file.len() - 1]), None);
        assert_eq!(read(b""), None);
        assert_eq!(read(b"P5\n1 1\n255\n0"), None);
    }
}
