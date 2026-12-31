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

pub const TABLE: &[Entry] = &[
    Entry { writes_log: true, ..Entry::service(LOG_SERVICE, "log", &[]) },
    Entry {
        drives: Some(Which::Model { vendor: built_in::VENDOR, model: built_in::SCREEN }),
        ..Entry::service(CONSOLE, "console", &[LOG_SERVICE])
    },
    Entry {
        drives: Some(Which::Model { vendor: built_in::VENDOR, model: built_in::KEYBOARD }),
        ..Entry::service(KEYBOARD, "keyboard", &[LOG_SERVICE, CONSOLE])
    },
    // STUB: the last two are there in each boot until there is a way to ask for them. Nothing depends on them.
    Entry::service(PARTNER, "measure", &[LOG_SERVICE]),
    Entry {
        number: 1,
        kind: Kind::Once,
        limits: Limits { memory: 64 << 20, threads: 200 },
        ..Entry::service(Name::new("measure"), "measure", &[LOG_SERVICE, PARTNER])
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
