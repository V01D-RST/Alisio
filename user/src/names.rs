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

//! Names of what a program can use. They only mean something to that program: see docs/adr/0013.

use core::fmt;

/// Up to 16 letters, digits and hyphens.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct Name([u8; Name::SIZE]);

impl Name {
    pub const SIZE: usize = 16;

    /// For names in the code. A wrong one is a mistake there.
    pub const fn new(text: &str) -> Self {
        let text = text.as_bytes();
        assert!(!text.is_empty() && text.len() <= Self::SIZE, "it is too long, or nothing");
        let mut bytes = [0; Self::SIZE];
        let mut index = 0;
        while index < text.len() {
            assert!(is_allowed(text[index]), "it has something strange");
            bytes[index] = text[index];
            index += 1;
        }
        Self(bytes)
    }

    /// One that comes from another program, if it is right.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let bytes: [u8; Self::SIZE] = bytes.try_into().ok()?;
        let len = bytes.iter().position(|byte| *byte == 0).unwrap_or(Self::SIZE);
        let (text, rest) = bytes.split_at(len);
        let is_right = len > 0 && text.iter().all(|byte| is_allowed(*byte)) && rest.iter().all(|b| *b == 0);
        is_right.then_some(Self(bytes))
    }

    /// One that somebody types. Those of this system have no capital letters, and nobody has to know it.
    pub fn from_typed(text: &str) -> Option<Self> {
        let mut bytes = [0; Self::SIZE];
        bytes.get_mut(..text.len())?.copy_from_slice(text.as_bytes());
        bytes.make_ascii_lowercase();
        Self::read(&bytes)
    }

    /// The same with a number, below 100, to tell some that would be called the same. The end of a long one
    /// is lost.
    pub fn numbered(self, number: usize) -> Self {
        let digits = [b'-', b'0' + (number / 10 % 10) as u8, b'0' + (number % 10) as u8];
        let suffix = if number < 10 { &[digits[0], digits[2]][..] } else { &digits };
        let mut bytes = self.0;
        let len = self.as_str().len().min(Self::SIZE - suffix.len());
        bytes[len..].fill(0);
        bytes[len..len + suffix.len()].copy_from_slice(suffix);
        Self(bytes)
    }

    /// Whether it is that name, or one that [`Self::numbered`] gives for it.
    pub fn is_one_of(self, name: Self) -> bool {
        self == name || (2..100).any(|number| self == name.numbered(number))
    }

    pub fn bytes(&self) -> &[u8; Self::SIZE] {
        &self.0
    }

    pub fn as_str(&self) -> &str {
        let len = self.0.iter().position(|byte| *byte == 0).unwrap_or(Self::SIZE);
        str::from_utf8(&self.0[..len]).expect("all that is allowed is ASCII")
    }
}

const fn is_allowed(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-'
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn those_that_are_called_the_same_get_a_number() {
        let numbered = |name, number| Name::new(name).numbered(number).as_str().to_owned();
        assert_eq!(numbered("disk", 2), "disk-2");
        assert_eq!(numbered("disk", 31), "disk-31");
        assert_eq!(numbered("exactly-16-chars", 2), "exactly-16-cha-2");
        assert_eq!(numbered("exactly-16-chars", 31), "exactly-16-ch-31");
        assert_eq!(numbered("fourteen-chars", 7), "fourteen-chars-7");
        assert_eq!(Name::new("disk").numbered(2), Name::new("disk-2"));
    }

    #[test]
    fn a_name_is_the_same_after_going_to_another_program() {
        for text in ["log", "a", "disk-2", "exactly-16-chars"] {
            let name = Name::new(text);
            assert_eq!(name.as_str(), text);
            assert_eq!(Name::read(name.bytes()), Some(name));
        }
        assert_ne!(Name::new("log"), Name::new("logs"));
    }

    #[test]
    fn somebody_can_type_a_name() {
        for (text, name) in [("log", "log"), ("Disk-2", "disk-2"), ("EXACTLY-16-CHARS", "exactly-16-chars")] {
            assert_eq!(Name::from_typed(text), Some(Name::new(name)));
        }
        for text in ["", "ñandú", "a b", "a_b", "longer-than-16-ch"] {
            assert_eq!(Name::from_typed(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_strange_name_is_refused() {
        let with = |change: fn(&mut [u8; 16])| {
            let mut bytes = *Name::new("log").bytes();
            change(&mut bytes);
            Name::read(&bytes)
        };
        assert_eq!(with(|bytes| *bytes = [0; 16]), None, "nothing");
        assert_eq!(with(|bytes| bytes[1] = b'\n'), None, "it could look like another line");
        assert_eq!(with(|bytes| bytes[1] = 0xff), None, "it is not text");
        assert_eq!(with(|bytes| bytes[1] = 0), None, "it has a hole");
        assert_eq!(with(|bytes| bytes[15] = b'x'), None, "something is hidden after it");
        assert_eq!(Name::read(b"log"), None);
        assert_eq!(Name::read(&[b'a'; 17]), None);
    }
}
