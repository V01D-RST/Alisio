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

//! Text on a pixel screen: a grid of characters that wraps and scrolls.

use core::fmt;
use core::mem;
use core::ops::Range;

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
    /// For what is less important than the rest.
    Faint,
    /// Where the next letter goes.
    Cursor,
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
            Self::Faint => Color(0x8b_96a2),
            Self::Cursor => Self::Normal.background(),
        }
    }

    const fn background(self) -> Color {
        match self {
            Self::Normal | Self::Faint => Color(0x10_1418),
            Self::Alert => Color(0x9a_1c1c),
            Self::Cursor => Self::Normal.foreground(),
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
    /// What there should be on the screen.
    cells: &'a mut [Cell],
    /// What there is, so that it never has to be read back: that is very slow.
    shown: &'a mut [Cell],
    /// The rows where they can be different.
    changed: Range<usize>,
    column: usize,
    row: usize,
    style: Style,
    /// Column and row where the draft starts, if there is one.
    draft: Option<(usize, usize)>,
    is_hidden: bool,
}

impl<'a, C: Canvas> Terminal<'a, C> {
    /// Clears the screen. `cells` limits how many rows are used, two of them for each character; `None` if
    /// not even one row fits.
    pub fn new(canvas: C, cells: &'a mut [Cell]) -> Option<Self> {
        let (width, height) = canvas.size();
        let mut layout = Layout::for_screen(width, height);
        layout.rows = layout.rows.min((cells.len() / 2).checked_div(layout.columns)?);
        if layout.rows == 0 {
            return None;
        }
        cells.fill(Cell::BLANK);
        let (cells, shown) = cells.split_at_mut(cells.len() / 2);
        let (style, draft) = (Style::Normal, None);
        let (column, row, changed, is_hidden) = (0, 0, 0..0, true);
        let mut new = Self { canvas, layout, cells, shown, changed, column, row, style, draft, is_hidden };
        new.show();
        Some(new)
    }

    /// From here on, somebody else draws on the screen. What is written here can be seen after
    /// [`Self::show`].
    pub fn hide(&mut self) {
        self.is_hidden = true;
    }

    /// Draws all that there should be, whatever there is now.
    pub fn show(&mut self) {
        if self.is_hidden {
            let (width, height) = self.canvas.size();
            let background = [Style::Normal.background(); 64];
            for y in 0..height {
                for x in (0..width).step_by(background.len()) {
                    self.canvas.write_row(x, y, &background[..background.len().min(width - x)]);
                }
            }
            self.shown.fill(Cell::BLANK);
            self.is_hidden = false;
        }
        // Even if it was not hidden, somebody could have been stopped while drawing.
        self.changed = 0..self.layout.rows;
        self.flush();
    }

    /// Draws what has changed.
    pub fn flush(&mut self) {
        if self.is_hidden {
            return;
        }
        for row in mem::take(&mut self.changed) {
            for column in 0..self.layout.columns {
                let index = row * self.layout.columns + column;
                let cell = self.cells[index];
                if self.shown[index] != cell {
                    self.draw(column, row, cell);
                    self.shown[index] = cell;
                }
            }
        }
    }

    fn has_changed(&mut self, rows: Range<usize>) {
        self.changed = match &self.changed {
            none if none.is_empty() => rows,
            some => some.start.min(rows.start)..some.end.max(rows.end),
        };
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
        self.move_up(used - kept);
        self.flush();
        self.layout.rows = self.layout.rows.min(kept + more);
        self.layout.origin(0, self.layout.rows).1
    }

    /// The first rows go away, and as many that are empty come below.
    fn move_up(&mut self, count: usize) {
        let (gone, all) = (count * self.layout.columns, self.layout.rows * self.layout.columns);
        self.cells.copy_within(gone..all, 0);
        self.cells[all - gone..all].fill(Cell::BLANK);
        self.has_changed(0..self.layout.rows);
        self.row -= count;
        self.draft = self.draft.map(|(column, row)| match row.checked_sub(count) {
            Some(row) => (column, row),
            // It does not fit, and this is as if it started there.
            None => (0, 0),
        });
    }

    /// To draw where there is no text.
    pub fn canvas(&mut self) -> &mut C {
        &mut self.canvas
    }

    fn used_rows(&self) -> usize {
        self.row + usize::from(self.column > 0)
    }

    /// Writes, without showing it until [`Self::flush`]. A draft goes away.
    pub fn add(&mut self, text: &str) {
        self.remove_draft();
        for character in text.chars() {
            match character {
                '\n' => self.end_line(),
                _ => self.put(character, self.style),
            }
        }
    }

    /// Leaves the line that there is, if it has something.
    pub fn start_line(&mut self) {
        self.remove_draft();
        if self.column > 0 {
            self.end_line();
        }
    }

    /// Puts something after all the rest, in the place of the last draft, until something else is written:
    /// what somebody is typing.
    pub fn set_draft(&mut self, text: impl IntoIterator<Item = (char, Style)>) {
        self.remove_draft();
        self.draft = Some((self.column, self.row));
        text.into_iter().for_each(|(character, style)| self.put(character, style));
    }

    fn remove_draft(&mut self) {
        let Some((column, row)) = self.draft.take() else { return };
        let index = |column, row| row * self.layout.columns + column;
        self.cells[index(column, row)..index(self.column, self.row)].fill(Cell::BLANK);
        self.has_changed(row..self.used_rows());
        (self.column, self.row) = (column, row);
    }

    fn put(&mut self, character: char, style: Style) {
        // Wrapping waits for the next character, so that a full line followed by a newline
        // does not leave an empty one. So does scrolling, to waste no row on a cursor.
        if self.column == self.layout.columns {
            self.end_line();
        }
        if self.row == self.layout.rows {
            self.move_up(1);
        }
        self.cells[self.row * self.layout.columns + self.column] = Cell { character, style };
        self.has_changed(self.row..self.row + 1);
        self.column += 1;
    }

    fn end_line(&mut self) {
        while self.column < self.layout.columns {
            self.put(' ', self.style); // gives the whole line the current background
        }
        self.column = 0;
        self.row += 1;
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
        self.add(text);
        self.flush();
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
        let mut cells = [Cell::UNUSED; 60];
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
        let mut cells = [Cell::UNUSED; 60];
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
        let mut cells = [Cell::UNUSED; 180];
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
        let mut cells = [Cell::UNUSED; 180];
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
        let mut cells = [Cell::UNUSED; 60];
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
    fn a_long_text_is_drawn_once() {
        let mut picture = Picture::new(1280, 800);
        let mut cells = vec![Cell::UNUSED; 2 * 104 * 39];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        let before = terminal.canvas.writes;
        terminal.write_str(&"0123456789\nabcdefghij\n".repeat(1000)).unwrap();
        // Only those that are left: ten letters in each of the 39 rows.
        assert_eq!(terminal.canvas.writes - before, 39 * 10 * 12 * 20);
        assert_eq!([0, 38].map(|row| picture.line(row)), ["abcdefghij", "abcdefghij"]);
    }

    #[test]
    fn nothing_is_drawn_while_it_is_hidden() {
        let mut picture = small();
        let mut cells = [Cell::UNUSED; 60];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str("one\ntwo\n").unwrap();
        terminal.hide();
        // Somebody else draws everywhere, also in the margins.
        terminal.canvas.pixels.fill(Color(0xabc));
        terminal.write_str("three\nfour\n").unwrap();
        terminal.make_room(1, 1);
        assert!(terminal.canvas.pixels.iter().all(|pixel| *pixel == Color(0xabc)));
        terminal.write_str("five\n").unwrap();
        terminal.show();
        assert!(!terminal.canvas.pixels.contains(&Color(0xabc)));
        terminal.write_str("six\n").unwrap();
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["five", "six", ""]);
    }

    #[test]
    fn what_was_already_there_is_drawn_again_when_it_is_shown() {
        let mut picture = small();
        let mut cells = [Cell::UNUSED; 60];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str("one\ntwo").unwrap();
        terminal.hide();
        terminal.canvas.pixels.fill(Color(0xabc));
        terminal.show();
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["one", "two", ""]);
    }

    /// Text with the cursor where there is a `|`, which is not a part of it.
    fn draft(text: &str) -> Vec<(char, Style)> {
        let cursor = text.find('|');
        let text = text.replace('|', "");
        let style = |at| if Some(at) == cursor { Style::Cursor } else { Style::Normal };
        text.char_indices().map(|(at, character)| (character, style(at))).collect()
    }

    #[test]
    fn a_draft_can_change_and_what_is_before_stays() {
        let mut picture = small();
        let mut cells = [Cell::UNUSED; 60];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str("log\n> ").unwrap();
        for (text, expected) in [("on|e", "> one"), ("tw|", "> tw"), ("|", ">"), ("x|", "> x")] {
            terminal.set_draft(draft(text));
            terminal.flush();
            assert_eq!([0, 1, 2].map(|row| terminal.canvas.line(row)), ["log", expected, ""]);
        }
        // What is written takes its place.
        terminal.write_str("two\n").unwrap();
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["log", "> two", ""]);
    }

    #[test]
    fn a_draft_scrolls_with_the_rest() {
        let mut picture = small();
        let mut cells = [Cell::UNUSED; 60];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str("log\none\n> ").unwrap();
        terminal.set_draft(draft("0123456789"));
        terminal.flush();
        assert_eq!([0, 1, 2].map(|row| terminal.canvas.line(row)), ["one", "> 01234567", "89"]);
        // It is shorter, and what went up does not come back.
        terminal.set_draft(draft("ab"));
        terminal.flush();
        assert_eq!([0, 1, 2].map(|row| terminal.canvas.line(row)), ["one", "> ab", ""]);
        // It does not fit: the end is what can be seen, and it can still change.
        terminal.set_draft(draft("0123456789abcdefghijABCDEFGHIJ!"));
        terminal.flush();
        assert_eq!([0, 1, 2].map(|row| terminal.canvas.line(row)), ["89abcdefgh", "ijABCDEFGH", "IJ!"]);
        terminal.set_draft(draft("cd"));
        terminal.add("end");
        terminal.flush();
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["end", "", ""]);
    }

    #[test]
    fn the_cursor_has_the_colours_of_its_letter_the_other_way_round() {
        let mut picture = small();
        let mut cells = [Cell::UNUSED; 60];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.set_draft(draft("HH|H"));
        terminal.flush();
        // On a leg of each letter, and between it and the next one.
        let at = |x: usize| picture.pixels[(6 + 1) * 75 + 7 + x];
        assert_eq!((at(6), at(6 + 5)), (at(12 + 5), at(12)));
        assert_eq!((at(0), at(5)), (at(6), at(6 + 5)));
        assert_ne!(at(0), at(5));
        assert_eq!(picture.line(0), "HHH");
    }

    #[test]
    fn a_new_line_starts_only_if_there_is_something_in_this_one() {
        let mut picture = small();
        let mut cells = [Cell::UNUSED; 60];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.start_line();
        terminal.add("a");
        terminal.start_line();
        terminal.start_line();
        terminal.add("b");
        // What is not for ever does not count.
        terminal.start_line();
        terminal.set_draft(draft("c|"));
        terminal.start_line();
        terminal.add("d");
        terminal.flush();
        assert_eq!([0, 1, 2].map(|row| terminal.canvas.line(row)), ["a", "b", "d"]);
        terminal.set_draft(draft("e|"));
        terminal.start_line();
        terminal.add("f");
        terminal.flush();
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["b", "d", "f"]);
    }

    #[test]
    fn scrolling_only_draws_what_changes() {
        let mut picture = Picture::new(1280, 800);
        let mut cells = vec![Cell::UNUSED; 2 * 104 * 39];
        let mut terminal = Terminal::new(&mut picture, &mut cells).unwrap();
        terminal.write_str(&"same\n".repeat(38)).unwrap();
        let before = terminal.canvas.writes;
        terminal.write_str("same\nsame").unwrap();
        // The last line. The others are the same after moving up.
        assert_eq!(terminal.canvas.writes - before, 4 * 12 * 20);
    }

    #[test]
    fn a_small_buffer_uses_fewer_rows_and_a_tiny_screen_is_refused() {
        let mut picture = small();
        let mut cells = [Cell::UNUSED; 50];
        Terminal::new(&mut picture, &mut cells).unwrap().write_str("one\ntwo\nthree").unwrap();
        assert_eq!([0, 1, 2].map(|row| picture.line(row)), ["two", "three", ""]);
        assert!(Terminal::new(&mut Picture::new(5, 100), &mut cells).is_none());
        assert!(Terminal::new(&mut Picture::new(100, 9), &mut cells).is_none());
        assert!(Terminal::new(&mut small(), &mut []).is_none());
    }
}
