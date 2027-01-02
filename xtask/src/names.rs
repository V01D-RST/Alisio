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

//! Puts the name of each function instead of its address, in what the kernel says.
//!
//! The names come from the symbol table of its file: System V ABI, "Object Files" (ELF-64), chapters "Sections"
//! and "Symbol Table". Rust writes them as "rustc book, Symbol Mangling, v0" says.

/// Functions by their address, with their size.
struct Names<'a>(Vec<(u64, u64, &'a str)>);

fn number<const N: usize>(file: &[u8], at: usize) -> Option<u64> {
    let mut bytes = [0; 8];
    bytes[..N].copy_from_slice(file.get(at..at.checked_add(N)?)?);
    Some(u64::from_le_bytes(bytes))
}

/// The contents of a section, and the number of the one that goes with it. `at` is where its header is.
fn section(file: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let [start, size] = [24, 32].map(|offset| number::<8>(file, at + offset));
    let start = start? as usize;
    Some((file.get(start..start.checked_add(size? as usize)?)?, number::<4>(file, at + 40)? as usize))
}

impl<'a> Names<'a> {
    /// `None` if the file does not have any.
    fn of(file: &'a [u8]) -> Option<Self> {
        const HEADER: usize = 64;
        const SYMBOLS: u64 = 2;
        const SYMBOL: usize = 24;
        const FUNCTION: u8 = 2;
        let headers = number::<8>(file, 40)? as usize;
        let at = |index: usize| headers.checked_add(index * HEADER).filter(|at| *at < file.len());
        let mut all = (0..number::<2>(file, 60)? as usize).filter_map(at);
        let (symbols, strings) = section(file, all.find(|at| number::<4>(file, at + 4) == Some(SYMBOLS))?)?;
        let (strings, _) = section(file, at(strings)?)?;
        let read = |symbol: &[u8; SYMBOL]| {
            let name = strings.get(number::<4>(symbol, 0)? as usize..)?.split(|byte| *byte == 0).next()?;
            let [address, size] = [number::<8>(symbol, 8)?, number::<8>(symbol, 16)?];
            (symbol[4] & 0xf == FUNCTION).then_some((address, size, str::from_utf8(name).ok()?))
        };
        let mut names: Vec<_> = symbols.as_chunks::<SYMBOL>().0.iter().filter_map(read).collect();
        names.sort_unstable();
        Some(Self(names))
    }

    /// Which one has that address, and how far from its start.
    fn at(&self, address: u64) -> Option<(&'a str, u64)> {
        let after = self.0.partition_point(|(start, ..)| *start <= address);
        let (start, size, name) = self.0[..after].last()?;
        (address - start < *size).then_some((*name, address - start))
    }
}

/// The words of a mangled name, which are those of its path and then those of its types.
fn shorten(name: &str) -> String {
    const MOST: usize = 6;
    let Some(mut left) = name.strip_prefix("_R") else { return name.into() };
    let mut words = Vec::new();
    while let Some(first) = left.chars().next()
        && words.len() < MOST
    {
        let after = |mark: char| left.split_once(mark).map_or("", |(_, rest)| rest);
        match first {
            // Something that tells it from others with the same name, or that has already come.
            's' | 'B' => left = after('_'),
            '1'..='9' => {
                let digits = left.find(|c: char| !c.is_ascii_digit()).unwrap_or(left.len());
                let (len, rest) = left.split_at(digits);
                let rest = rest.strip_prefix('_').unwrap_or(rest);
                let Some((word, rest)) = len.parse().ok().and_then(|len| rest.split_at_checked(len)) else {
                    break;
                };
                words.push(word);
                left = rest;
            }
            _ => left = left.get(first.len_utf8()..).unwrap_or(""),
        }
    }
    words.join("::")
}

/// Puts a name in the place of each address of the kernel in `text`, if `kernel` has names.
pub fn put(text: &str, kernel: &[u8]) -> String {
    const DIGITS: usize = 16;
    let Some(names) = Names::of(kernel) else { return text.into() };
    let with_name = |word: &str| {
        let hex = word.trim_start_matches("RIP=");
        let address = (hex.len() == DIGITS).then(|| u64::from_str_radix(hex, 16).ok()).flatten()?;
        let (name, offset) = names.at(address)?;
        Some(format!("{}{}+{offset:#x}", &word[..word.len() - DIGITS], shorten(name)))
    };
    let put_in = |line: &str| {
        let words = line.split(' ').map(|word| with_name(word).unwrap_or_else(|| word.into()));
        words.collect::<Vec<_>>().join(" ")
    };
    text.lines().map(|line| put_in(line) + "\n").collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[inline(never)]
    fn something_with_a_name() {}

    #[test]
    fn the_names_of_this_program_are_found() {
        let file = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let names = Names::of(&file).unwrap();
        let is_it = |name: &&str| name.contains("something_with_a_name");
        let (address, size, _) = *names.0.iter().find(|(.., name)| is_it(name)).unwrap();
        something_with_a_name();
        assert_eq!(names.at(address).unwrap().1, 0);
        let (name, offset) = names.at(address + size - 1).unwrap();
        assert!(shorten(name).ends_with("something_with_a_name") && offset == size - 1, "{name}");

        let text = put(&format!("  at {address:016x} 0123\nand nothing else"), &file);
        assert!(text.ends_with("something_with_a_name+0x0 0123\nand nothing else\n"), "{text}");
    }

    #[test]
    fn a_name_is_only_its_words() {
        let name = "_RNvNtCs7zu9XJ1Cgak_6kernel5waits5block";
        assert_eq!(shorten(name), "kernel::waits::block");
        assert_eq!(shorten("_RNvMs10_NtCscvlljd2sath_5alloc4nodeINtB6_16BalancingContext"), {
            "alloc::node::BalancingContext"
        });
        assert_eq!(shorten("_start"), "_start");
    }

    #[test]
    fn a_file_without_names_changes_nothing() {
        for file in [&b""[..], &[0; 64], &[0xff; 200]] {
            assert_eq!(put("ffffffff80000000", file), "ffffffff80000000");
        }
    }
}
