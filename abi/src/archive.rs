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

//! The file `\ALISIO\PROGRAMS.BIN`: what the first program can start before it can read any drive.
//! `xtask` writes it, the loader and the kernel only carry it, and the first program reads it.
//!
//! It is [`MAGIC`] and then, for each program, its [`header`] and its contents.

pub const MAGIC: [u8; 8] = *b"ALISIOPK";

const LEN_SIZE: usize = 8;
const NAME_SIZE: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveError {
    /// It is something else, or a part of it is missing.
    Damaged,
    /// There is no program with that name.
    Missing,
}

/// What goes before the contents of a program: their length and its name, with zeros after it. The
/// name must fit.
pub fn header(name: &str, len: usize) -> [u8; LEN_SIZE + NAME_SIZE] {
    let mut header = [0; LEN_SIZE + NAME_SIZE];
    header[..LEN_SIZE].copy_from_slice(&(len as u64).to_le_bytes());
    header[LEN_SIZE..][..name.len()].copy_from_slice(name.as_bytes());
    header
}

/// The contents of the program with that name.
pub fn find<'a>(archive: &'a [u8], name: &str) -> Result<&'a [u8], ArchiveError> {
    let mut rest = archive.strip_prefix(&MAGIC).ok_or(ArchiveError::Damaged)?;
    while !rest.is_empty() {
        let (len, after) = rest.split_first_chunk::<LEN_SIZE>().ok_or(ArchiveError::Damaged)?;
        let (this, after) = after.split_first_chunk::<NAME_SIZE>().ok_or(ArchiveError::Damaged)?;
        let len = usize::try_from(u64::from_le_bytes(*len)).map_err(|_| ArchiveError::Damaged)?;
        let (contents, after) = after.split_at_checked(len).ok_or(ArchiveError::Damaged)?;
        let end = this.iter().position(|byte| *byte == 0).unwrap_or(NAME_SIZE);
        if &this[..end] == name.as_bytes() {
            return Ok(contents);
        }
        rest = after;
    }
    Err(ArchiveError::Missing)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut all = MAGIC.to_vec();
        for (name, contents) in files {
            all.extend(header(name, contents.len()));
            all.extend(*contents);
        }
        all
    }

    #[test]
    fn each_program_is_found_by_its_whole_name() {
        let longest = "a-name-of-24-characters.";
        let all = archive(&[("one", b"first"), ("empty", b""), (longest, b"last"), ("one", b"again")]);
        assert_eq!(find(&all, "one"), Ok(&b"first"[..]));
        assert_eq!(find(&all, "empty"), Ok(&b""[..]));
        assert_eq!(find(&all, longest), Ok(&b"last"[..]));
        for name in ["on", "one\0", "ones", "", "ONE", "a-name-of-24-characters.."] {
            assert_eq!(find(&all, name), Err(ArchiveError::Missing), "{name:?}");
        }
        assert_eq!(find(&MAGIC, "one"), Err(ArchiveError::Missing));
    }

    #[test]
    fn a_damaged_archive_is_never_read_beyond_its_end() {
        let all = archive(&[("one", b"first"), ("two", b"second")]);
        let first_ends = 8 + 32 + 5;
        for len in 0..all.len() {
            let found = [find(&all[..len], "one"), find(&all[..len], "two")];
            let one = if len < first_ends { Err(ArchiveError::Damaged) } else { Ok(&b"first"[..]) };
            let two = if len == first_ends { ArchiveError::Missing } else { ArchiveError::Damaged };
            // Without any program, there is nothing wrong.
            let expected = if len == 8 { [Err(ArchiveError::Missing); 2] } else { [one, Err(two)] };
            assert_eq!(found, expected, "{len} bytes");
        }
        let mut wrong = all.clone();
        wrong[0] ^= 1;
        assert_eq!(find(&wrong, "one"), Err(ArchiveError::Damaged));
        for len in [6, u64::MAX, u64::MAX - 40, 1 << 63] {
            let mut wrong = archive(&[("one", b"first")]);
            wrong[8..16].copy_from_slice(&len.to_le_bytes());
            assert_eq!(find(&wrong, "one"), Err(ArchiveError::Damaged), "{len:#x}");
        }
    }
}
