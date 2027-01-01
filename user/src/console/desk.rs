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

//! What there is between somebody who types and the programs that read.

use alisio_text::terminal::{Canvas, Cell, Style, Terminal};

use super::LONGEST_PROMPT;
use super::line::{LONGEST, Line};
use super::typing::{Hands, Typed};
use crate::keyboard::{Change, Lights};
use crate::server::MAX_CONNECTIONS;

/// Something with which a line is given to whoever asked for it.
pub trait Reply {
    /// Returns whether somebody has got it.
    fn give(self, line: &[char]) -> bool;
}

const _: () = assert!(MAX_CONNECTIONS <= u128::BITS as usize, "one could be without its bit");

pub struct Desk<'a, C, R> {
    terminal: Terminal<'a, C>,
    papers: &'a mut Papers<R>,
    /// That of what was written last.
    style: Style,
    hands: Hands,
    /// The connections of the keyboards: a bit for each one.
    keyboards: u128,
    /// How many readers there have been.
    count: u64,
}

/// Most of what a [`Desk`] needs. It is too much for the stack of a program.
pub struct Memory<R> {
    /// Enough for 106 columns of letters of 27 points on a 4K screen turned sideways, with two copies.
    cells: [Cell; 2 * 16 * 1024],
    papers: Papers<R>,
}

struct Papers<R> {
    line: Line,
    ahead: Ahead,
    /// Position: the number of the connection.
    readers: [Option<Reader<R>>; MAX_CONNECTIONS],
}

impl<R> Memory<R> {
    /// All zeros, so that it takes no room in the file of the program.
    pub const EMPTY: Self = Self {
        cells: [Cell::UNUSED; _],
        papers: Papers { line: Line::EMPTY, ahead: Ahead::EMPTY, readers: [const { None }; _] },
    };
}

struct Reader<R> {
    /// How many had come before.
    turn: u64,
    prompt: [u8; LONGEST_PROMPT],
    len: usize,
    reply: R,
}

impl<R> Reader<R> {
    fn prompt(&self) -> &str {
        str::from_utf8(&self.prompt[..self.len]).expect("it was a text")
    }
}

impl<'a, C: Canvas, R: Reply> Desk<'a, C, R> {
    /// `None` if nothing fits on that canvas.
    pub fn new(canvas: C, memory: &'a mut Memory<R>) -> Option<Self> {
        let Memory { cells, papers } = memory;
        let terminal = Terminal::new(canvas, cells)?;
        let (style, hands) = (Style::Normal, Hands::default());
        Some(Self { terminal, papers, style, hands, keyboards: 0, count: 0 })
    }

    /// Something that a program says.
    pub fn write(&mut self, text: &str) {
        self.add(Style::Normal, text);
    }

    /// Something from the log of the system.
    pub fn write_log(&mut self, text: &str) {
        self.add(Style::Faint, text);
    }

    /// The program behind that connection wants a line. Returns whether it can have one: only if it is not
    /// waiting for another one.
    pub fn read(&mut self, connection: usize, text: &str, reply: R) -> bool {
        let place = &mut self.papers.readers[connection];
        if place.is_some() || text.len() > LONGEST_PROMPT {
            return false;
        }
        let mut prompt = [0; LONGEST_PROMPT];
        prompt[..text.len()].copy_from_slice(text.as_bytes());
        *place = Some(Reader { turn: self.count, prompt, len: text.len(), reply });
        self.count += 1;
        self.give_lines();
        true
    }

    /// The keyboard behind that connection has something to say. Gives the lights that it must have.
    pub fn press(&mut self, connection: usize, changes: impl IntoIterator<Item = Change>) -> Lights {
        self.keyboards |= 1 << connection;
        for change in changes {
            match self.hands.change(change) {
                Some(Typed::Enter) => {
                    // If there is no room, it is as if nobody had pressed it.
                    if self.papers.ahead.add(self.papers.line.characters()) {
                        self.papers.line = Line::EMPTY;
                        self.give_lines();
                    }
                }
                Some(typed) => self.papers.line.change(typed),
                None => (),
            }
        }
        self.hands.lights
    }

    /// Nobody is there any more.
    pub fn close(&mut self, connection: usize) {
        self.papers.readers[connection] = None;
        if self.keyboards & 1 << connection != 0 {
            // Nobody will say that its keys go up. Which ones are its own is not worth knowing: whoever holds
            // one of another keyboard at that moment has to press it again.
            self.hands.release_all();
            self.keyboards &= !(1 << connection);
        }
    }

    /// Shows all that has changed.
    pub fn show(&mut self) {
        if self.style == Style::Faint {
            self.terminal.start_line();
        }
        let first = self.first().and_then(|index| self.papers.readers[index].as_ref());
        let prompt = first.map_or("", Reader::prompt).chars().map(|character| (character, Style::Normal));
        self.terminal.set_draft(prompt.chain(self.papers.line.with_cursor()));
        self.terminal.flush();
    }

    /// Those lines that somebody has ended are for those that wait for one.
    fn give_lines(&mut self) {
        while let Some(line) = self.papers.ahead.first()
            && let Some(first) = self.first()
            && let Some(reader) = self.papers.readers[first].take()
        {
            let prompt = (reader.prompt, reader.len);
            // If it does not wait any more, it is for the next one.
            if !reader.reply.give(line) {
                continue;
            }
            let len = line.len();
            self.write(str::from_utf8(&prompt.0[..prompt.1]).expect("it was a text"));
            for index in 0..=len {
                // With the end of the line.
                let character = self.papers.ahead.characters[index];
                self.write(character.encode_utf8(&mut [0; 4]));
            }
            self.papers.ahead.remove_first();
        }
    }

    /// The one that has been waiting the longest.
    fn first(&self) -> Option<usize> {
        let turns = self.papers.readers.iter().enumerate();
        let turns = turns.filter_map(|(index, reader)| reader.as_ref().map(|reader| (reader.turn, index)));
        turns.min().map(|(_, index)| index)
    }

    /// What is of the log and what is not are never in the same line.
    fn add(&mut self, style: Style, text: &str) {
        if self.style != style {
            self.terminal.start_line();
            self.terminal.set_style(style);
            self.style = style;
        }
        self.terminal.add(text);
    }
}

/// The lines that somebody has ended before any program asked for them, each one with its end.
struct Ahead {
    characters: [char; LONGEST + 1],
    len: usize,
}

impl Ahead {
    const EMPTY: Self = Self { characters: ['\0'; LONGEST + 1], len: 0 };

    /// Returns whether it fits.
    fn add(&mut self, line: &[char]) -> bool {
        let rest = &mut self.characters[self.len..];
        if rest.len() <= line.len() {
            return false;
        }
        rest[..line.len()].copy_from_slice(line);
        rest[line.len()] = '\n';
        self.len += line.len() + 1;
        true
    }

    fn first(&self) -> Option<&[char]> {
        let all = &self.characters[..self.len];
        all.iter().position(|character| *character == '\n').map(|end| &all[..end])
    }

    fn remove_first(&mut self) {
        let gone = self.first().map_or(0, |line| line.len() + 1);
        self.characters.copy_within(gone..self.len, 0);
        self.len -= gone;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use alisio_text::terminal::{Color, Layout};

    use super::*;
    use crate::keyboard::Key;

    const WIDTH: usize = 246;
    const HEIGHT: usize = 100;

    /// Somebody can look at it.
    #[derive(Clone)]
    struct Picture(Rc<RefCell<Vec<Color>>>);

    impl Canvas for Picture {
        fn size(&self) -> (usize, usize) {
            (WIDTH, HEIGHT)
        }

        fn write_row(&mut self, x: usize, y: usize, pixels: &[Color]) {
            self.0.borrow_mut()[y * WIDTH + x..][..pixels.len()].copy_from_slice(pixels);
        }
    }

    impl Picture {
        /// The lines with something.
        fn read(&self) -> Vec<String> {
            let layout = Layout::for_screen(WIDTH, HEIGHT);
            let pixels = self.0.borrow();
            let at = &|column, row| layout.read(column, row, |x, y| pixels[y * WIDTH + x]);
            let line = |row| (0..layout.columns).map(move |column| at(column, row).expect("it is a letter"));
            let lines = (0..layout.rows).map(|row| line(row).collect::<String>().trim_end().to_owned());
            lines.filter(|line| !line.is_empty()).collect()
        }
    }

    /// Who got which line. Those with a `false` do not wait any more.
    type Given = Rc<RefCell<Vec<(usize, String)>>>;

    struct Program(usize, bool, Given);

    impl Reply for Program {
        fn give(self, line: &[char]) -> bool {
            if self.1 {
                self.2.borrow_mut().push((self.0, line.iter().collect()));
            }
            self.1
        }
    }

    const KEYBOARD: usize = 90;

    struct Room {
        desk: Desk<'static, Picture, Program>,
        picture: Picture,
        given: Given,
    }

    impl Room {
        fn new() -> Self {
            let picture = Picture(Rc::new(RefCell::new(vec![Color(0); WIDTH * HEIGHT])));
            let memory = Box::leak(Box::new(Memory::EMPTY));
            let desk = Desk::new(picture.clone(), memory).expect("something fits");
            Self { desk, picture, given: Given::default() }
        }

        fn read(&mut self, who: usize, prompt: &str) -> bool {
            self.desk.read(who, prompt, Program(who, true, self.given.clone()))
        }

        /// Letters, spaces, and `\n` for Enter.
        fn type_text(&mut self, text: &str) {
            let key = |character| match character {
                '\n' => Key::ENTER,
                ' ' => Key::SPACE,
                '<' => Key::BACKSPACE,
                letter => Key(Key::A.0 + letter as u8 - b'a'),
            };
            let changes = text.chars().flat_map(|c| [true, false].map(|is_down| (key(c), is_down)));
            self.desk.press(KEYBOARD, changes.map(|(key, is_down)| Change { key, is_down }));
        }

        fn given(&self) -> Vec<(usize, String)> {
            self.given.take()
        }

        fn seen(&mut self) -> Vec<String> {
            self.desk.show();
            self.picture.read()
        }
    }

    fn to(who: usize, line: &str) -> (usize, String) {
        (who, line.to_owned())
    }

    #[test]
    fn a_line_is_for_whoever_waits_for_it_and_can_be_seen() {
        let mut room = Room::new();
        room.desk.write("hola\n");
        assert!(room.read(5, "nombre: "));
        assert_eq!(room.seen(), ["hola", "nombre:"]);
        room.type_text("anas<");
        assert_eq!(room.seen(), ["hola", "nombre: ana"]);
        assert_eq!(room.given(), []);
        room.type_text("\n");
        assert_eq!(room.given(), [to(5, "ana")]);
        assert_eq!(room.seen(), ["hola", "nombre: ana"]);
        room.desk.write("hola, ana\n");
        room.type_text("x");
        assert_eq!(room.seen(), ["hola", "nombre: ana", "hola, ana", "x"]);
        assert!(room.read(5, ""));
        room.type_text("\n");
        assert_eq!(room.given(), [to(5, "x")]);
    }

    #[test]
    fn the_log_does_not_break_what_somebody_types() {
        let mut room = Room::new();
        room.desk.write("edad? ");
        room.type_text("tre");
        assert_eq!(room.seen(), ["edad? tre"]);
        room.desk.write_log("log: one\nlog: tw");
        assert_eq!(room.seen(), ["edad?", "log: one", "log: tw", "tre"]);
        room.type_text("s");
        room.desk.write_log("o\n");
        assert_eq!(room.seen(), ["edad?", "log: one", "log: tw", "o", "tres"]);
        assert!(room.read(1, "edad: "));
        assert_eq!(room.seen()[4], "edad: tres");
        room.type_text("\n");
        room.desk.write_log("log: three\n");
        assert_eq!(room.seen()[4..], ["edad: tres", "log: three"]);
    }

    #[test]
    fn the_log_is_less_bright_than_what_programs_say() {
        let brightest = |write: fn(&mut Desk<'static, _, _>, &str)| {
            let mut room = Room::new();
            write(&mut room.desk, "text\n");
            // Without the cursor.
            room.desk.terminal.flush();
            let brightness = |&Color(color): &Color| color.to_le_bytes().map(u32::from).iter().sum::<u32>();
            room.picture.0.borrow().iter().map(brightness).max()
        };
        assert!(brightest(Desk::write) > brightest(Desk::write_log));
    }

    #[test]
    fn lines_go_in_order_to_those_that_ask_in_order() {
        let mut room = Room::new();
        assert!(room.read(7, "seven "));
        assert!(room.read(2, "two "));
        assert!(!room.read(7, "again "), "it is waiting");
        assert_eq!(room.seen(), ["seven"]);
        room.type_text("a\nb\nc\nd");
        assert_eq!(room.given(), [to(7, "a"), to(2, "b")]);
        assert_eq!(room.seen(), ["seven a", "two b", "d"], "nobody has seen the other one");
        assert!(room.read(7, "seven "));
        assert_eq!(room.given(), [to(7, "c")]);
        assert_eq!(room.seen(), ["seven a", "two b", "seven c", "d"]);
        room.type_text("<x\ny\n");
        assert!(room.read(5, "") && room.read(6, ""));
        assert_eq!(room.given(), [to(5, "x"), to(6, "y")]);
        assert!(!room.read(3, &"p".repeat(LONGEST_PROMPT + 1)));
        assert!(room.read(3, &"p".repeat(LONGEST_PROMPT)));
    }

    #[test]
    fn whoever_does_not_wait_any_more_does_not_get_the_line() {
        let mut room = Room::new();
        assert!(room.read(1, "one "));
        assert!(room.desk.read(2, "two ", Program(2, false, room.given.clone())));
        assert!(room.read(3, "three "));
        room.desk.close(1);
        assert_eq!(room.seen(), ["two"]);
        room.type_text("a\n");
        assert_eq!(room.given(), [to(3, "a")]);
        assert_eq!(room.seen(), ["three a"]);
        // If there is nobody else, it waits.
        assert!(room.desk.read(2, "two ", Program(2, false, room.given.clone())));
        room.type_text("b\n");
        assert_eq!(room.given(), []);
        assert!(room.read(1, ""));
        assert_eq!(room.given(), [to(1, "b")]);
    }

    #[test]
    fn what_does_not_fit_is_not_lost_nor_ends() {
        let mut room = Room::new();
        let long = "a".repeat(LONGEST);
        room.type_text(&long);
        room.type_text("\nbc\n\n");
        assert!(room.read(1, ""));
        assert_eq!(room.given(), [to(1, &long)]);
        // The end of the second one did not fit, so that key did nothing.
        assert!(room.read(1, ""));
        assert_eq!(room.given(), []);
        room.type_text("\n");
        assert_eq!(room.given(), [to(1, "bc")]);
        // The same if only the end does not fit.
        room.type_text(&long[1..]);
        room.type_text("\nb\nc\n");
        assert!(room.read(1, "") && room.read(2, ""));
        assert_eq!(room.given(), [to(1, &long[1..])]);
        room.type_text("<\n");
        assert_eq!(room.given(), [to(2, "b")]);
    }

    #[test]
    fn the_keys_of_a_keyboard_that_is_gone_are_not_down() {
        let mut room = Room::new();
        assert!(room.read(1, ""));
        let press = |room: &mut Room, who, key| {
            room.desk.press(who, [Change { key, is_down: true }]);
        };
        press(&mut room, 80, Key::LEFT_SHIFT);
        room.desk.close(81);
        press(&mut room, 80, Key::A);
        room.desk.close(80);
        press(&mut room, 81, Key::A);
        press(&mut room, 81, Key::ENTER);
        assert_eq!(room.given(), [to(1, "Aa")]);
        let lights = room.desk.press(81, [Change { key: Key::CAPS_LOCK, is_down: true }]);
        assert_eq!(lights, Lights { caps: true, num: true });
        assert_eq!(room.desk.press(80, []), lights, "all of them have the same");
        // The one that takes its place can come before this knows that the other one is gone.
        press(&mut room, 81, Key::LEFT_SHIFT);
        room.desk.press(80, []);
        room.desk.close(81);
        assert!(room.read(1, ""));
        press(&mut room, 80, Key::A);
        press(&mut room, 80, Key::ENTER);
        assert_eq!(room.given(), [to(1, "A")], "only that of the capitals");
        // A program that has the same number now is not a keyboard.
        press(&mut room, 80, Key::LEFT_SHIFT);
        room.desk.close(81);
        assert!(room.read(1, ""));
        press(&mut room, 80, Key::A);
        press(&mut room, 80, Key::ENTER);
        assert_eq!(room.given(), [to(1, "a")]);
    }
}
