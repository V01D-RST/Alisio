//! Text on a pixel screen: a grid of characters that wraps and scrolls.

use core::fmt;

use crate::font::{self, GLYPH_HEIGHT, GLYPH_WIDTH};

/// `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub u32);

/// Something to draw on.
pub trait Canvas {
    /// Width and height in pixels.
    fn size(&self) -> (usize, usize);
    /// Sets pixels from left to right. Callers stay inside the canvas.
    fn write_row(&mut self, x: usize, y: usize, pixels: &[Color]);
}

/// How the grid is placed on a screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Screen pixels per font pixel.
    pub scale: usize,
    pub columns: usize,
    pub rows: usize,
    /// Margins that centre the grid.
    pub left: usize,
    pub top: usize,
}

/// Font pixels per character, with one of separation in each direction.
const CELL_WIDTH: usize = GLYPH_WIDTH + 1;
const CELL_HEIGHT: usize = GLYPH_HEIGHT + 1;
/// Enough for screens 10 000 pixels wide; bounds the buffer in `draw`.
const MAX_SCALE: usize = 16;

impl Layout {
    /// About 100 columns whatever the resolution, so that text is never tiny.
    pub fn for_screen(width: usize, height: usize) -> Self {
        let scale = ((width + 256) / 640).clamp(1, MAX_SCALE);
        let (cell_width, cell_height) = (CELL_WIDTH * scale, CELL_HEIGHT * scale);
        // One character of margin at the sides and half a line above and below.
        let columns = (width / cell_width).saturating_sub(2);
        let rows = (height / cell_height).saturating_sub(1);
        let (left, top) = ((width - columns * cell_width) / 2, (height - rows * cell_height) / 2);
        Self { scale, columns, rows, left, top }
    }

    /// Top left pixel of a cell.
    fn origin(&self, column: usize, row: usize) -> (usize, usize) {
        (self.left + column * CELL_WIDTH * self.scale, self.top + row * CELL_HEIGHT * self.scale)
    }

    /// Reads a character back from the screen. Tests use it to see what a person would.
    pub fn read(&self, column: usize, row: usize, pixel: impl Fn(usize, usize) -> Color) -> Option<char> {
        let (left, top) = self.origin(column, row);
        let at = |x: usize, y: usize| pixel(left + x * self.scale, top + (1 + y) * self.scale);
        // The separation between characters is always background.
        let background = at(GLYPH_WIDTH, 0);
        let mut glyph = [0; GLYPH_HEIGHT];
        for (y, bits) in glyph.iter_mut().enumerate() {
            for x in 0..GLYPH_WIDTH {
                *bits = *bits << 1 | u8::from(at(x, y) != background);
            }
        }
        font::character(&glyph)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Normal,
    /// For the report after which nothing else will be written.
    Alert,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    character: char,
    style: Style,
}

impl Style {
    const fn foreground(self) -> Color {
        match self {
            Self::Normal => Color(0xd6_dbe1),
            Self::Alert => Color(0xff_ffff),
        }
    }

    const fn background(self) -> Color {
        match self {
            Self::Normal => Color(0x10_1418),
            Self::Alert => Color(0x9a_1c1c),
        }
    }
}

impl Cell {
    pub const BLANK: Self = Self { character: ' ', style: Style::Normal };
    /// Initial value for buffers. All zeros, so that static ones take no room in the image.
    pub const UNUSED: Self = Self { character: '\0', style: Style::Normal };
}

#[derive(Debug)]
pub struct Terminal<'a, C> {
    canvas: C,
    layout: Layout,
    /// What is on screen, so that it never has to be read back: that is very slow.
    cells: &'a mut [Cell],
    column: usize,
    row: usize,
    style: Style,
}

impl<'a, C: Canvas> Terminal<'a, C> {
    /// Clears the screen. `cells` limits how many rows are used; `None` if not even one fits.
    pub fn new(mut canvas: C, cells: &'a mut [Cell]) -> Option<Self> {
        let (width, height) = canvas.size();
        let mut layout = Layout::for_screen(width, height);
        layout.rows = layout.rows.min(cells.len().checked_div(layout.columns)?);
        if layout.rows == 0 {
            return None;
        }
        let background = [Style::Normal.background(); 64];
        for y in 0..height {
            for x in (0..width).step_by(background.len()) {
                canvas.write_row(x, y, &background[..background.len().min(width - x)]);
            }
        }
        cells.fill(Cell::BLANK);
        Some(Self { canvas, layout, cells, column: 0, row: 0, style: Style::Normal })
    }

    pub fn set_style(&mut self, style: Style) {
        self.style = style;
    }

    /// How many of the last rows with text are in the current style.
    pub fn rows_in_style(&self) -> usize {
        let is_in_style = |row: &usize| self.cells[row * self.layout.columns].style == self.style;
        (0..self.used_rows()).rev().take_while(is_in_style).count()
    }

    /// Leaves the lower part of the screen for something else: moves the last `kept` rows with text to
    /// the top, and from now on uses only those and `more` of them. Returns the first free row of
    /// pixels. There is nothing below it.
    pub fn make_room(&mut self, kept: usize, more: usize) -> usize {
        let used = self.used_rows();
        let kept = kept.min(used);
        for row in 0..self.layout.rows {
            for column in 0..self.layout.columns {
                let from = (row + used - kept) * self.layout.columns + column;
                let cell = if row < kept { self.cells[from] } else { Cell::BLANK };
                self.set(column, row, cell);
            }
        }
        self.row -= used - kept;
        self.layout.rows = self.layout.rows.min(kept + more);
        self.layout.origin(0, self.layout.rows).1
    }

    /// To draw where there is no text.
    pub fn canvas(&mut self) -> &mut C {
        &mut self.canvas
    }

    fn used_rows(&self) -> usize {
        self.row + usize::from(self.column > 0)
    }

    fn put(&mut self, character: char) {
        // Wrapping waits for the next character, so that a full line followed by a newline
        // does not leave an empty one. So does scrolling, to waste no row on a cursor.
        if self.column == self.layout.columns {
            self.end_line();
        }
        if self.row == self.layout.rows {
            self.scroll();
        }
        self.set(self.column, self.row, Cell { character, style: self.style });
        self.column += 1;
    }

    fn end_line(&mut self) {
        while self.column < self.layout.columns {
            self.put(' '); // gives the whole line the current background
        }
        self.column = 0;
        self.row += 1;
    }

    fn scroll(&mut self) {
        for row in 0..self.layout.rows {
            for column in 0..self.layout.columns {
                let below = self.cells.get((row + 1) * self.layout.columns + column);
                let cell = if row + 1 < self.layout.rows { below.copied() } else { None };
                self.set(column, row, cell.unwrap_or(Cell::BLANK));
            }
        }
        self.row -= 1;
    }

    fn set(&mut self, column: usize, row: usize, cell: Cell) {
        let shown = &mut self.cells[row * self.layout.columns + column];
        if *shown != cell {
            *shown = cell;
            self.draw(column, row, cell);
        }
    }

    fn draw(&mut self, column: usize, row: usize, cell: Cell) {
        let mut line = [cell.style.background(); CELL_WIDTH * MAX_SCALE];
        let scale = self.layout.scale;
        let (left, top) = self.layout.origin(column, row);
        let glyph = font::glyph(cell.character);
        for y in 0..CELL_HEIGHT {
            // The separation goes above, where there are no descenders to give air.
            let bits = if y == 0 { 0 } else { glyph[y - 1] };
            for (x, pixels) in line.chunks_mut(scale).take(GLYPH_WIDTH).enumerate() {
                let ink = bits >> (GLYPH_WIDTH - 1 - x) & 1 != 0;
                pixels.fill(if ink { cell.style.foreground() } else { cell.style.background() });
            }
            for repeat in 0..scale {
                self.canvas.write_row(left, top + y * scale + repeat, &line[..CELL_WIDTH * scale]);
            }
        }
    }
}

impl<C: Canvas> fmt::Write for Terminal<'_, C> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for character in text.chars() {
            match character {
                '\n' => self.end_line(),
                _ => self.put(character),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use core::fmt::Write;
    use std::string::String;
    use std::vec;
    use std::vec::Vec;

    struct Picture {
        width: usize,
        pixels: Vec<Color>,
        writes: usize,
    }

    impl Picture {
        fn new(width: usize, height: usize) -> Self {
            Self { width, pixels: vec![Color(0xbad); width * height], writes: 0 }
        }

        fn line(&self, row: usize) -> String {
            let layout = Layout::for_screen(self.width, self.pixels.len() / self.width);
            let read = |column| layout.read(column, row, |x, y| self.pixels[y * self.width + x]);
            (0..layout.columns).map(|c| read(c).unwrap_or('\u{fffd}')).collect::<String>().trim_end().into()
        }
    }

    impl Canvas for &mut Picture {
        fn size(&self) -> (usize, usize) {
            (self.width, self.pixels.len() / self.width)
        }

        fn write_row(&mut self, x: usize, y: usize, pixels: &[Color]) {
            assert!(x + pixels.len() <= self.width);
            self.pixels[y * self.width + x..][..pixels.len()].copy_from_slice(pixels);
            self.writes += pixels.len();
        }
    }

    /// 10 columns and 3 rows of text, plus margins.
    fn small() -> Picture {
        Picture::new(75, 42)
    }

    fn write(picture: &mut Picture, text: &str) {
        let mut cells = [Cell::BLANK; 30];
        Terminal::new(picture, &mut cells).unwrap().write_str(text).unwrap();
    }

    #[test]
    fn text_is_large_enough_on_every_screen() {
        for (width, height, scale, columns) in [
            (640, 480, 1, 104),
            (1024, 768, 2, 83),
            (1280, 800, 2, 104),
            (1920, 1080, 3, 104),
            (3840, 2160, 6, 104),
        ] {
            let layout = Layout::for_screen(width, height);
            assert_eq!((layout.scale, layout.columns), (scale, columns), "{width}x{height}");
            assert_eq!(layout.rows, height / (10 * scale) - 1);
            // Room for the rounded corners of laptop screens.
            assert!(layout.left >= 6 * scale && layout.top >= 5 * scale);
        }
    }

    #[test]
    fn the_whole_screen_is_cleared_and_text_can_be_read() {
        let mut picture = small();
        write(&mut picture, "Hi, {x}\nab_");
        assert!(!picture.pixels.contains(&Color(0xbad)));
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["Hi, {x}", "ab_", ""]);
    }

    #[test]
    fn letters_do_not_touch_the_edges_of_their_line() {
        let mut picture = small();
        write(&mut picture, "HHHHHHHHHH");
        let (left, top) = (7, 6);
        let row = |y: usize| &picture.pixels[(top + y) * 75 + left..][..60];
        assert!(row(0).iter().all(|&p| p == row(0)[5]));
        assert_ne!(row(1)[0], row(1)[5]);
    }

    #[test]
    fn long_lines_wrap_without_leaving_empty_ones() {
        let mut picture = small();
        write(&mut picture, "0123456789\nabcdefghijkl");
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["0123456789", "abcdefghij", "kl"]);
    }

    #[test]
    fn old_lines_scroll_away() {
        let mut picture = small();
        write(&mut picture, "one\ntwo 2\nthree\nfour\nfive");
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["three", "four", "five"]);
    }

    #[test]
    fn a_final_newline_does_not_scroll_until_there_is_more_to_say() {
        let mut picture = small();
        write(&mut picture, "one\ntwo\nthree\n");
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["one", "two", "three"]);
    }

    #[test]
    fn an_alert_colours_whole_lines_and_nothing_else() {
        let mut picture = small();
        let mut cells = [Cell::BLANK; 30];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str("log\n").unwrap();
        terminal.set_style(Style::Alert);
        terminal.write_str("bad\n").unwrap();
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["log", "bad", ""]);
        let layout = Layout::for_screen(75, 42);
        let background = |row: usize| picture.pixels[(layout.top + row * 10) * 75 + layout.left + 59];
        assert_ne!(background(0), background(1));
        assert_eq!(background(0), background(2));
    }

    #[test]
    fn it_makes_room_for_something_else_below() {
        // 10 columns and 9 rows.
        let mut picture = Picture::new(75, 102);
        let mut cells = [Cell::BLANK; 90];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str("1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11").unwrap();
        // A line that has not ended is one more.
        let free = terminal.make_room(3, 2);
        assert_eq!(free, 6 + 5 * 10);
        for y in free..102 {
            terminal.canvas().write_row(0, y, &[Color(0xabc); 75]);
        }
        // One more than there is room for: it scrolls, but only above.
        terminal.write_str("\nmore\nand more\nlast").unwrap();
        assert!(picture.pixels[free * 75..].iter().all(|&p| p == Color(0xabc)));
        assert_eq!([0, 1, 2, 3, 4].map(|row| picture.line(row)), ["10", "11", "more", "and more", "last"]);
    }

    #[test]
    fn making_room_keeps_what_there_is_if_it_is_less() {
        let mut picture = Picture::new(75, 102);
        let mut cells = [Cell::BLANK; 90];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str("1\n2\n").unwrap();
        assert_eq!(terminal.make_room(5, 1), 6 + 3 * 10);
        terminal.write_str("3").unwrap();
        // Never more than there are.
        assert_eq!(terminal.make_room(50, 50), 6 + 3 * 10);
        assert_eq!([0, 1, 2, 3].map(|row| picture.line(row)), ["1", "2", "3", ""]);
    }

    #[test]
    fn it_knows_how_long_the_alert_is() {
        let mut picture = small();
        let mut cells = [Cell::BLANK; 30];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str("log\n").unwrap();
        terminal.set_style(Style::Alert);
        assert_eq!(terminal.rows_in_style(), 0);
        terminal.write_str("bad\nworse").unwrap();
        assert_eq!(terminal.rows_in_style(), 2);
        terminal.write_str("\n").unwrap();
        assert_eq!(terminal.rows_in_style(), 2);
        terminal.write_str("much worse\n").unwrap();
        assert_eq!(terminal.rows_in_style(), 3);
    }

    #[test]
    fn scrolling_only_draws_what_changes() {
        let mut picture = Picture::new(1280, 800);
        let mut cells = vec![Cell::BLANK; 104 * 39];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str(&"same\n".repeat(38)).unwrap();
        let before = terminal.canvas.writes;
        terminal.write_str("same\nsame").unwrap();
        let cell = 12 * 20;
        // The new line, clearing it after moving it up, and the next one.
        assert_eq!(terminal.canvas.writes - before, 3 * 4 * cell);
    }

    #[test]
    fn a_small_buffer_uses_fewer_rows_and_a_tiny_screen_is_refused() {
        let mut picture = small();
        let mut cells = [Cell::BLANK; 25];
        Terminal::new(&mut picture, &mut cells).unwrap().write_str("one\ntwo\nthree").unwrap();
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["two", "three", ""]);
        assert!(Terminal::new(&mut Picture::new(5, 100), &mut cells).is_none());
        assert!(Terminal::new(&mut Picture::new(100, 9), &mut cells).is_none());
        assert!(Terminal::new(&mut small(), &mut []).is_none());
    }
}
