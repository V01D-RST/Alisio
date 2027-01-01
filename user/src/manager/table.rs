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

//! What runs in a system, and who uses whom.

use crate::birth::Given;
use crate::devices::Which;
use crate::names::Name;
use crate::programs::Limits;
use crate::server::{MAX_DOORS, MAX_INTRODUCED_BY_ALL};

/// The most that a table can have.
pub const MAX_ENTRIES: usize = 20;
// All the others could use the same service, whatever they introduce to it.
const _: () = assert!(MAX_ENTRIES - 1 + MAX_INTRODUCED_BY_ALL <= MAX_DOORS);

/// One of the programs of the system.
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    /// How it is called by those that use it, and in the log.
    pub name: Name,
    /// That of its file in the archive.
    pub program: &'static str,
    /// What it starts with.
    pub number: u64,
    pub kind: Kind,
    /// The services that it can use. For any other, it does not even know that they exist.
    pub uses: &'static [Name],
    /// Whether it gets what is needed to write in the log of the kernel, to read it, and to know that `init` has
    /// written there.
    pub writes_log: bool,
    /// Whether it can start others, with a part of what it has: see [`children`](crate::children).
    pub starts_programs: bool,
    /// Whether it can ask what is running, end it, and restart the computer: see [`super::requests`].
    pub asks_init: bool,
    /// Whether it finds devices behind the one that it drives. It tells `init`, which looks for who drives them
    /// in this table (docs/adr/0018).
    pub finds_devices: bool,
    /// The devices that it drives: there is one program for each, and none if there are not any. If several
    /// know the same device, it is for the first one in the table. See [`super::drivers`].
    pub drives: Option<Which>,
    pub limits: Limits,
}

impl Entry {
    /// One that others can use, and that only can use those services. Its limits are more than what most need,
    /// and much less than what there is.
    pub const fn service(name: Name, program: &'static str, uses: &'static [Name]) -> Self {
        Self {
            name,
            program,
            number: 0,
            kind: Kind::Service,
            uses,
            writes_log: false,
            starts_programs: false,
            asks_init: false,
            finds_devices: false,
            drives: None,
            limits: Limits { memory: 4 << 20, threads: 4 },
        }
    }

    /// How many things it gets, besides what every program has. A device or the archive may be missing.
    fn given(&self) -> usize {
        let has_init = self.asks_init || self.finds_devices;
        let others = [self.starts_programs, has_init, self.drives.is_some()];
        let for_log = if self.writes_log { 2 } else { 0 };
        self.uses.len() + for_log + others.into_iter().filter(|is_given| *is_given).count()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Others use it, so it must always be there. If it ends without being asked to, it has failed.
    Service,
    /// Somebody uses the computer through it. If it fails, it starts again, and if it ends by itself, it is
    /// because there is nobody.
    Session,
    /// It does its work and ends.
    Once,
}

/// Mistakes in a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableError {
    TooLong,
    Repeated(Name),
    /// The first one uses something that is not a service of the table.
    Unknown(Name, Name),
    /// It uses more than can be given to it, or the same twice.
    TooManyUses(Name),
    /// It uses itself, maybe through others. That way, nobody could end in order.
    Circular(Name),
}

/// Looks for mistakes.
pub fn check(table: &[Entry]) -> Result<(), TableError> {
    if table.len() > MAX_ENTRIES {
        return Err(TableError::TooLong);
    }
    for (index, entry) in table.iter().enumerate() {
        if table[..index].iter().any(|other| other.name == entry.name) {
            return Err(TableError::Repeated(entry.name));
        }
        let is_repeated = |index: usize| entry.uses[..index].contains(&entry.uses[index]);
        if entry.given() > Given::MAX || (0..entry.uses.len()).any(is_repeated) {
            return Err(TableError::TooManyUses(entry.name));
        }
        let is_service = |name: &Name| table.iter().any(|e| e.name == *name && e.kind == Kind::Service);
        if let Some(unknown) = entry.uses.iter().find(|name| !is_service(name)) {
            return Err(TableError::Unknown(entry.name, *unknown));
        }
    }
    // As when the system ends: each time, those that nobody needs any more.
    let mut is_over = [false; MAX_ENTRIES];
    while let Some(going) = (0..table.len()).find(|index| !is_over[*index]) {
        let next = (0..table.len()).find(|index| !is_over[*index] && !is_needed(table, *index, &is_over));
        is_over[next.ok_or(TableError::Circular(table[going].name))?] = true;
    }
    Ok(())
}

/// Whether somebody that is not over uses the one with that index.
pub fn is_needed(table: &[Entry], index: usize, is_over: &[bool; MAX_ENTRIES]) -> bool {
    let name = table[index].name;
    table.iter().zip(is_over).any(|(other, is_over)| !is_over && other.uses.contains(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Name = Name::new("a");
    const B: Name = Name::new("b");
    const C: Name = Name::new("c");

    const fn service(name: Name, uses: &'static [Name]) -> Entry {
        Entry::service(name, "x", uses)
    }

    const fn once(name: Name, uses: &'static [Name]) -> Entry {
        Entry { kind: Kind::Once, ..service(name, uses) }
    }

    #[test]
    fn a_table_can_be_in_any_order() {
        assert_eq!(check(&[]), Ok(()));
        assert_eq!(check(&[service(A, &[]), service(B, &[A]), once(C, &[A, B])]), Ok(()));
        assert_eq!(check(&[once(C, &[A, B]), service(B, &[A]), service(A, &[])]), Ok(()));
    }

    #[test]
    fn nobody_can_need_itself_even_through_others() {
        assert_eq!(check(&[service(A, &[A])]), Err(TableError::Circular(A)));
        assert_eq!(check(&[service(A, &[B]), service(B, &[A])]), Err(TableError::Circular(A)));
        let long = [once(Name::new("x"), &[A]), service(A, &[B]), service(B, &[C]), service(C, &[A])];
        assert_eq!(check(&long), Err(TableError::Circular(A)));
    }

    #[test]
    fn mistakes_in_a_table_are_found() {
        assert_eq!(check(&[service(A, &[]), once(A, &[])]), Err(TableError::Repeated(A)));
        assert_eq!(check(&[service(A, &[B])]), Err(TableError::Unknown(A, B)));
        for kind in [Kind::Once, Kind::Session] {
            let other = Entry { kind, ..service(B, &[]) };
            assert_eq!(check(&[service(A, &[B]), other]), Err(TableError::Unknown(A, B)), "it ends");
        }
        assert_eq!(check(&[service(A, &[B, B]), service(B, &[])]), Err(TableError::TooManyUses(A)));
        assert_eq!(check(&[service(A, &[]); MAX_ENTRIES + 1]), Err(TableError::TooLong));
    }

    #[test]
    fn nobody_gets_more_than_what_fits_in_a_message() {
        const USED: [Name; Given::MAX + 1] = {
            let mut names = [A; Given::MAX + 1];
            let mut index = 0;
            while index < names.len() {
                names[index] = Name::new("abcdefghijklmnopq".split_at(index).1.split_at(1).0);
                index += 1;
            }
            names
        };
        const X: Name = Name::new("x");
        const ALL: &[Name] = &USED;
        const THOSE_THAT_FIT: &[Name] = USED.split_at(Given::MAX).0;
        let services = ALL.iter().map(|name| service(*name, &[]));
        let with = |entry: Entry| check(&services.clone().chain([entry]).collect::<Vec<_>>());
        assert_eq!(with(once(X, THOSE_THAT_FIT)), Ok(()));
        assert_eq!(with(once(X, ALL)), Err(TableError::TooManyUses(X)));
        let full = once(X, THOSE_THAT_FIT);
        for entry in [
            Entry { writes_log: true, ..full },
            Entry { starts_programs: true, ..full },
            Entry { asks_init: true, ..full },
            Entry { drives: Some(Which::Class(0)), ..full },
        ] {
            assert_eq!(with(entry), Err(TableError::TooManyUses(X)));
        }
        let all_but_one = once(X, USED.split_at(Given::MAX - 1).0);
        assert_eq!(with(Entry { starts_programs: true, ..all_but_one }), Ok(()));
        assert_eq!(with(Entry { writes_log: true, ..all_but_one }), Err(TableError::TooManyUses(X)));
    }

    #[test]
    fn a_service_is_needed_until_all_those_that_use_it_are_over() {
        let table = [service(A, &[]), service(B, &[A]), once(C, &[A, B])];
        let mut is_over = [false; MAX_ENTRIES];
        let needed = |is_over: &[bool; MAX_ENTRIES]| [0, 1, 2].map(|index| is_needed(&table, index, is_over));
        assert_eq!(needed(&is_over), [true, true, false]);
        is_over[2] = true;
        assert_eq!(needed(&is_over), [true, false, false]);
        is_over[1] = true;
        assert_eq!(needed(&is_over), [false; 3]);
    }
}
