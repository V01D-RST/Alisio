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

//! The line that somebody is typing.

use alisio_text::terminal::Style;

use super::typing::Typed;

/// The longest line, in characters. More would not fit in a message, whatever they are.
pub const LONGEST: usize = 1000;

#[derive(Clone, Copy, Debug)]
pub struct Line {
    characters: [char; LONGEST],
    len: usize,
    /// Where the next one goes.
    cursor: usize,
}

impl Line {
    pub const EMPTY: Self = Self { characters: ['\0'; LONGEST], len: 0, cursor: 0 };

    pub fn characters(&self) -> &[char] {
        &self.characters[..self.len]
    }

    /// Does what a key does, except to end the line.
    pub fn change(&mut self, typed: Typed) {
        match typed {
            Typed::Character(character) => self.insert(character),
            Typed::Both(first, second) => [first, second].into_iter().for_each(|c| self.insert(c)),
            Typed::Enter => (),
            Typed::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.remove();
            }
            Typed::Delete if self.cursor < self.len => self.remove(),
            Typed::Backspace | Typed::Delete => (),
            Typed::Left => self.cursor = self.cursor.saturating_sub(1),
            Typed::Right => self.cursor = self.len.min(self.cursor + 1),
            Typed::Home => self.cursor = 0,
            Typed::End => self.cursor = self.len,
        }
    }

    /// If there is no room, it is as if nobody had typed it.
    fn insert(&mut self, character: char) {
        if self.len < LONGEST {
            self.characters.copy_within(self.cursor..self.len, self.cursor + 1);
            self.characters[self.cursor] = character;
            self.len += 1;
            self.cursor += 1;
        }
    }

    /// The one that is at the cursor.
    fn remove(&mut self) {
        self.characters.copy_within(self.cursor + 1..self.len, self.cursor);
        self.len -= 1;
    }

    /// As it can be seen while somebody types it.
    pub fn with_cursor(&self) -> impl Iterator<Item = (char, Style)> {
        let end = (self.cursor == self.len).then_some(' ');
        let all = self.characters().iter().copied().chain(end).enumerate();
        all.map(|(index, c)| (c, if index == self.cursor { Style::Cursor } else { Style::Normal }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Typed::*;

    /// The text, with a `|` before the cursor.
    fn after(typed: &[Typed]) -> String {
        let mut line = Line::EMPTY;
        typed.iter().for_each(|typed| line.change(*typed));
        let (before, after) = line.characters().split_at(line.cursor);
        format!("{}|{}", before.iter().collect::<String>(), after.iter().collect::<String>())
    }

    #[test]
    fn it_can_be_changed_anywhere() {
        let [a, b, c, n] = ['a', 'b', 'c', 'ñ'].map(Character);
        for (typed, expected) in [
            (&[a, n, b][..], "añb|"),
            (&[a, b, Left, n], "añ|b"),
            (&[a, b, Left, Left, Left, n], "ñ|ab"),
            (&[a, b, Home, n, End, c], "ñabc|"),
            (&[a, b, Right, Right, n], "abñ|"),
            (&[a, b, c, Home, Right, Right, n], "abñ|c"),
            (&[a, b, c, Left, Backspace], "a|c"),
            (&[a, b, c, Home, Delete], "|bc"),
            (&[a, b, Backspace, Backspace, Backspace, c], "c|"),
            (&[a, b, Delete, c], "abc|"),
            (&[a, b, Home, Backspace], "|ab"),
            (&[a, Both('´', 'x'), Left], "a´|x"),
            (&[a, Enter, b], "ab|"),
        ] {
            assert_eq!(after(typed), expected, "{typed:?}");
        }
    }

    #[test]
    fn there_is_a_limit_and_nothing_breaks_there() {
        let mut typed = vec![Character('a'); LONGEST - 1];
        typed.extend([Both('b', 'c'), Character('d')]);
        assert_eq!(after(&typed), format!("{}b|", "a".repeat(LONGEST - 1)));
        typed.extend([Home, Character('d'), Delete, Character('d')]);
        assert_eq!(after(&typed), format!("d|{}b", "a".repeat(LONGEST - 2)));
        typed.extend([End, Backspace, Character('ñ')]);
        assert_eq!(after(&typed), format!("d{}ñ|", "a".repeat(LONGEST - 2)));
    }

    #[test]
    fn the_cursor_is_over_the_next_letter_or_after_all_of_them() {
        let shown = |typed: &[Typed]| {
            let mut line = Line::EMPTY;
            typed.iter().for_each(|typed| line.change(*typed));
            line.with_cursor().map(|(c, style)| (c, style == Style::Cursor)).collect::<Vec<_>>()
        };
        let [a, b] = ['a', 'b'].map(Character);
        assert_eq!(shown(&[]), [(' ', true)]);
        assert_eq!(shown(&[a, b]), [('a', false), ('b', false), (' ', true)]);
        assert_eq!(shown(&[a, b, Left]), [('a', false), ('b', true)]);
    }
}
