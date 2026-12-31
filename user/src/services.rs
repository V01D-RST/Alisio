//! What runs in this system: see [`crate::manager`].

use alisio_abi::program::built_in;

use crate::birth::LOG_SERVICE;
use crate::console::{CONSOLE, KEYBOARD};
use crate::devices::Which;
use crate::manager::table::{Entry, Kind};
use crate::names::Name;
use crate::programs::Limits;

/// Where somebody asks for what they want.
pub const SHELL: Name = Name::new("shell");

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
    Entry {
        kind: Kind::Session,
        starts_programs: true,
        asks_init: true,
        // What it starts counts too.
        limits: Limits { memory: 128 << 20, threads: 250 },
        ..Entry::service(SHELL, "shell", &[LOG_SERVICE, CONSOLE])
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
