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

//! What somebody can ask for by typing it, and what is said about it (docs/adr/0017).
//!
//! The words are in [`spanish`], and there will be others in another language. The program is `bin/shell.rs`.

use core::fmt;

use crate::names::Name;
use crate::text::Text;

pub mod spanish;

/// What can be asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Which orders there are.
    Help,
    /// What is running.
    Programs,
    /// End a program.
    End(Name),
    /// How much memory there is.
    Memory,
    /// What there is in the computer, and who drives it.
    Devices,
    /// How fast the system is.
    Measure,
    Restart,
}

/// An order without what goes after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Help,
    Programs,
    End,
    Memory,
    Devices,
    Measure,
    Restart,
}

impl Verb {
    pub const ALL: [Self; 7] =
        [Self::Help, Self::Programs, Self::End, Self::Memory, Self::Devices, Self::Measure, Self::Restart];
}

/// Why a line is not an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mistake<'a> {
    Unknown(&'a str),
    /// It needs the name of a program.
    NoName(Verb),
    /// No program can be called like that.
    BadName(&'a str),
    /// It has nothing to do with all those words.
    TooManyWords(Verb),
}

/// Reads a line that somebody has typed. `None` if there is nothing in it.
pub fn parse(line: &str) -> Option<Result<Order, Mistake<'_>>> {
    let mut words = line.split_whitespace();
    let word = words.next()?;
    let (next, is_last) = (words.next(), words.next().is_none());
    // No order has other letters than those of the English alphabet.
    let verb = Verb::ALL.into_iter().find(|verb| spanish::word(*verb).eq_ignore_ascii_case(word));
    Some(match (verb, next) {
        (None, _) => Err(Mistake::Unknown(word)),
        (Some(verb @ Verb::End), None) => Err(Mistake::NoName(verb)),
        (Some(Verb::End), Some(name)) if is_last => {
            Name::from_typed(name).map(Order::End).ok_or(Mistake::BadName(name))
        }
        (Some(verb), Some(_)) => Err(Mistake::TooManyWords(verb)),
        (Some(Verb::Help), None) => Ok(Order::Help),
        (Some(Verb::Programs), None) => Ok(Order::Programs),
        (Some(Verb::Memory), None) => Ok(Order::Memory),
        (Some(Verb::Devices), None) => Ok(Order::Devices),
        (Some(Verb::Measure), None) => Ok(Order::Measure),
        (Some(Verb::Restart), None) => Ok(Order::Restart),
    })
}

/// An amount of memory, with a comma before the tenths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size(pub u64);

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        const KIB: u64 = 1 << 10;
        const MIB: u64 = 1 << 20;
        const GIB: u64 = 1 << 30;
        // What is almost the next unit is written as such.
        let (unit, name) = match self.0 {
            ..MIB => (KIB, "KiB"),
            size if tenths(size, MIB) < 10 * 1024 => (MIB, "MiB"),
            _ => (GIB, "GiB"),
        };
        let text = match tenths(self.0, unit) {
            tenths if tenths % 10 == 0 || unit == KIB => {
                Text::<32>::of(format_args!("{} {name}", tenths.div_ceil(10)))
            }
            tenths => Text::of(format_args!("{},{} {name}", tenths / 10, tenths % 10)),
        };
        f.pad(text.as_str())
    }
}

/// The nearest number of them.
fn tenths(size: u64, unit: u64) -> u64 {
    (u128::from(size) * 10 + u128::from(unit) / 2).div_euclid(unit.into()) as u64
}

/// The beginning of what somebody has typed, in case it is very long.
#[derive(Clone, Copy, Debug)]
struct Quoted<'a>(&'a str);

impl fmt::Display for Quoted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        const MOST: usize = 40;
        match self.0.char_indices().nth(MOST) {
            None => write!(f, "«{}»", self.0),
            Some((end, _)) => write!(f, "«{}…»", &self.0[..end]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_are_understood() {
        for (line, order) in [
            ("ayuda", Order::Help),
            ("  Programas ", Order::Programs),
            ("TERMINAR Log", Order::End(Name::new("log"))),
            ("terminar  disk-2", Order::End(Name::new("disk-2"))),
            ("memoria", Order::Memory),
            ("dispositivos", Order::Devices),
            ("medir", Order::Measure),
            ("reiniciar", Order::Restart),
        ] {
            assert_eq!(parse(line), Some(Ok(order)), "{line:?}");
        }
        assert_eq!((parse(""), parse("   ")), (None, None));
    }

    #[test]
    fn what_is_not_an_order_is_explained() {
        for (line, mistake) in [
            ("borrar todo", Mistake::Unknown("borrar")),
            ("memori", Mistake::Unknown("memori")),
            ("memoriaa", Mistake::Unknown("memoriaa")),
            ("terminar", Mistake::NoName(Verb::End)),
            ("terminar ñandú", Mistake::BadName("ñandú")),
            ("terminar log console", Mistake::TooManyWords(Verb::End)),
            // Nobody wants to restart by mistake.
            ("reiniciar log", Mistake::TooManyWords(Verb::Restart)),
        ] {
            assert_eq!(parse(line), Some(Err(mistake)), "{line:?}");
        }
    }

    #[test]
    fn an_amount_of_memory_is_easy_to_read() {
        const MIB: u64 = 1 << 20;
        for (size, text) in [
            (0, "0 KiB"),
            (1, "0 KiB"),
            (4096, "4 KiB"),
            (300 << 10, "300 KiB"),
            (MIB - 1, "1024 KiB"),
            (MIB, "1 MiB"),
            (MIB + 100 * 1024, "1,1 MiB"),
            (502 * MIB, "502 MiB"),
            (1023 * MIB + MIB / 2, "1023,5 MiB"),
            (1024 * MIB - 1, "1 GiB"),
            (24 << 30, "24 GiB"),
            (24_100 * MIB, "23,5 GiB"),
            (u64::MAX, "17179869184 GiB"),
        ] {
            assert_eq!(Size(size).to_string(), text);
        }
        assert_eq!(format!("[{:>8}]", Size(4096)), "[   4 KiB]");
    }

    #[test]
    fn a_very_long_word_does_not_fill_the_screen() {
        assert_eq!(Quoted("ñandú").to_string(), "«ñandú»");
        assert_eq!(Quoted(&"ñ".repeat(40)).to_string(), format!("«{}»", "ñ".repeat(40)));
        assert_eq!(Quoted(&"ñ".repeat(1000)).to_string(), format!("«{}…»", "ñ".repeat(40)));
    }
}
