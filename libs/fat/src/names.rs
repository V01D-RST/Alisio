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

//! The short names, which are the ones that every file has (FAT32, "FAT Directory Structure").

use core::fmt;

/// One like `LOG001.TXT`, as a directory has it: the two parts have their own place, with spaces after them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Name(pub(crate) [u8; Self::LEN]);

impl Name {
    pub(crate) const LEN: usize = 11;
    const BASE: usize = 8;

    /// From one or two parts with only capital letters, numbers, `-` and `_`. There are more that are right, but
    /// nobody here uses them.
    pub fn new(base: &str, extension: &str) -> Option<Self> {
        let is_right = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || b"-_".contains(&byte);
        let mut name = [b' '; Self::LEN];
        name[..Self::BASE].get_mut(..base.len())?.copy_from_slice(base.as_bytes());
        name[Self::BASE..].get_mut(..extension.len())?.copy_from_slice(extension.as_bytes());
        (!base.is_empty() && base.bytes().chain(extension.bytes()).all(is_right)).then_some(Self(name))
    }

    /// Without the spaces.
    pub fn parts(&self) -> [&[u8]; 2] {
        let (base, extension) = self.0.split_at(Self::BASE);
        [base, extension].map(|part| part.trim_ascii_end())
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [base, extension] = self.parts().map(<[u8]>::escape_ascii);
        if self.parts()[1].is_empty() { write!(f, "{base}") } else { write!(f, "{base}.{extension}") }
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
