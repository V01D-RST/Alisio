//! What runs in this system: see [`crate::manager`].

use alisio_abi::program::built_in;

use crate::birth::LOG_SERVICE;
use crate::console::{CONSOLE, KEYBOARD};
use crate::devices::Which;
use crate::manager::table::{Entry, Kind};
use crate::names::Name;
use crate::programs::Limits;

/// Answers `measure`, so that it can measure how long that takes.
pub const PARTNER: Name = Name::new("partner");

/// The limits are more than what each one needs, and much less than what there is.
pub const TABLE: &[Entry] = &[
    Entry {
        name: LOG_SERVICE,
        program: "log",
        number: 0,
        kind: Kind::Service,
        uses: &[],
        writes_log: true,
        drives: None,
        limits: Limits { memory: 4 << 20, threads: 4 },
    },
    Entry {
        name: CONSOLE,
        program: "console",
        number: 0,
        kind: Kind::Service,
        uses: &[LOG_SERVICE],
        writes_log: false,
        drives: Some(Which::Model { vendor: built_in::VENDOR, model: built_in::SCREEN }),
        limits: Limits { memory: 4 << 20, threads: 4 },
    },
    Entry {
        name: KEYBOARD,
        program: "keyboard",
        number: 0,
        kind: Kind::Service,
        uses: &[LOG_SERVICE, CONSOLE],
        writes_log: false,
        drives: Some(Which::Model { vendor: built_in::VENDOR, model: built_in::KEYBOARD }),
        limits: Limits { memory: 4 << 20, threads: 4 },
    },
    // STUB: the last two are there in each boot until there is a way to ask for them. Nothing depends on them.
    Entry {
        name: PARTNER,
        program: "measure",
        number: 0,
        kind: Kind::Service,
        uses: &[LOG_SERVICE],
        writes_log: false,
        drives: None,
        limits: Limits { memory: 4 << 20, threads: 4 },
    },
    Entry {
        name: Name::new("measure"),
        program: "measure",
        number: 1,
        kind: Kind::Once,
        uses: &[LOG_SERVICE, PARTNER],
        writes_log: false,
        drives: None,
        limits: Limits { memory: 64 << 20, threads: 200 },
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::table::check;

    #[test]
    fn nobody_depends_on_itself_and_there_are_no_other_mistakes() {
        assert_eq!(check(TABLE), Ok(()));
    }
}
