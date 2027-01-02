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

//! What each group of programs uses, and how much it can use (docs/adr/0012).
//!
//! Each group has an account. Whatever one uses counts for all those above it too. Nobody has to wait
//! here for anybody else, so this can be used from anywhere, whatever is locked.

use alloc::collections::TryReserveError;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicU16, AtomicU64, Ordering};

use alisio_abi::boot::PAGE_SIZE;

use crate::growing::Growing;
use crate::locks::Locks;

/// Which account. A number can be used again, but only once nothing is charged to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountId(u16);

impl AccountId {
    /// That of the kernel itself. It has no limits, and nobody keeps track of what it uses.
    pub const KERNEL: Self = Self(0);

    pub const fn number(self) -> u16 {
        self.0
    }

    /// Only of one that came from [`Self::number`].
    pub const fn from_number(number: u16) -> Self {
        Self(number)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    /// Of memory: what programs have, and what the kernel uses for them.
    Pages,
    Threads,
}

/// The most that there can be, except for the kernel's: what there is after the list has grown 10 times.
/// Once more, and the numbers would be too large.
pub const MAX_ACCOUNTS: usize = 65_472;

/// It would be more than the limit of the account, or of one above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverLimit;

/// An account that does not have a limit has this one.
pub const NO_LIMIT: u64 = u64::MAX;

/// In what an account has of [`Resource::Pages`], as long as its group exists.
const OPEN: u64 = 1 << 63;

struct Meter {
    used: AtomicU64,
    limit: AtomicU64,
}

impl Meter {
    const fn new() -> Self {
        Self { used: AtomicU64::new(0), limit: AtomicU64::new(NO_LIMIT) }
    }
}

struct Account<T> {
    pages: Meter,
    threads: Meter,
    parent: AtomicU16,
    /// Whatever the kernel needs for each one. It goes on for the next that has this number.
    extra: T,
}

impl<T> Account<T> {
    fn meter(&self, resource: Resource) -> &Meter {
        match resource {
            Resource::Pages => &self.pages,
            Resource::Threads => &self.threads,
        }
    }
}

/// Which account each block of pages is charged to, so that it can be given back wherever that happens.
/// Only the first page of each block has it, and only whoever has the block changes it.
pub struct PageOwners<'a>(pub &'a [AtomicU16]);

impl PageOwners<'_> {
    pub fn set(&self, block: u64, owner: AccountId) {
        self.0[(block / PAGE_SIZE) as usize].store(owner.0, Ordering::Relaxed);
    }

    pub fn of(&self, block: u64) -> AccountId {
        AccountId(self.0[(block / PAGE_SIZE) as usize].load(Ordering::Relaxed))
    }
}

pub struct Accounts<W, T> {
    /// The first one is the number 1.
    list: Growing<Account<T>>,
    /// A bit for each one, set if nobody has it.
    free: [AtomicU64; MAX_ACCOUNTS.div_ceil(64)],
    locks: PhantomData<fn() -> W>,
}

impl<W: Locks, T> Accounts<W, T> {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self {
            list: Growing::new(),
            free: [const { AtomicU64::new(0) }; MAX_ACCOUNTS.div_ceil(64)],
            locks: PhantomData,
        }
    }

    /// `None` for that of the kernel.
    fn account(&self, id: AccountId) -> Option<&Account<T>> {
        let position = usize::from(id.0).checked_sub(1)?;
        Some(self.list.get(position).expect("nobody can have the number of one that does not exist"))
    }

    /// What `make` made for this one.
    pub fn extra(&self, id: AccountId) -> Option<&T> {
        self.account(id).map(|account| &account.extra)
    }

    /// This one, and all those above it. The next one is known before this one can stop being an account.
    fn chain(&self, id: AccountId) -> impl Iterator<Item = (AccountId, &Account<T>)> {
        let mut next = id;
        core::iter::from_fn(move || {
            let id = next;
            let account = self.account(id)?;
            next = AccountId(account.parent.load(Ordering::Relaxed));
            Some((id, account))
        })
    }

    /// A new one, without limits, below `parent`, which must be open. `None` if there are too many. Only
    /// one CPU at a time can do this.
    pub fn open(
        &self,
        parent: AccountId,
        make: impl Fn(AccountId) -> T,
    ) -> Result<Option<AccountId>, TryReserveError> {
        let id = match self.take_free() {
            Some(id) => id,
            None => {
                let new = self.list.next();
                if new.end > MAX_ACCOUNTS {
                    return Ok(None);
                }
                let mut numbers = new.clone().map(|position| AccountId(position as u16 + 1));
                self.list.grow(|| Account {
                    pages: Meter::new(),
                    threads: Meter::new(),
                    parent: AtomicU16::new(0),
                    extra: make(numbers.next().expect("there is one for each")),
                })?;
                new.for_each(|position| self.set_free(position));
                self.take_free().expect("there are more now")
            }
        };
        let account = self.account(id).expect("it is not that of the kernel");
        account.parent.store(parent.0, Ordering::Relaxed);
        account.pages.limit.store(NO_LIMIT, Ordering::Relaxed);
        account.threads.limit.store(NO_LIMIT, Ordering::Relaxed);
        let before = account.pages.used.swap(OPEN, Ordering::Relaxed);
        assert_eq!((before, account.threads.used.load(Ordering::Relaxed)), (0, 0), "it was not free");
        Ok(Some(id))
    }

    fn take_free(&self) -> Option<AccountId> {
        self.free.iter().enumerate().find_map(|(word, bits)| {
            W::pause();
            let free = bits.load(Ordering::Relaxed);
            let bit = (free != 0).then(|| free.trailing_zeros())?;
            // Nobody else takes them. This comes after whatever was done with it before.
            bits.fetch_and(!(1 << bit), Ordering::Acquire);
            Some(AccountId((word as u32 * 64 + bit) as u16 + 1))
        })
    }

    fn set_free(&self, position: usize) {
        W::pause();
        self.free[position / 64].fetch_or(1 << (position % 64), Ordering::Release);
    }

    /// How many there are, for the tests of the kernel. Nobody can be opening one.
    pub fn count(&self) -> usize {
        let free = self.free.iter().map(|bits| bits.load(Ordering::Relaxed).count_ones() as usize);
        self.list.next().start - free.sum::<usize>()
    }

    /// See [`Growing::size`].
    pub fn size(&self) -> usize {
        self.list.size()
    }

    /// Its group does not exist any more, so only those who still have something of it can charge anything
    /// else to it. It goes on until all that it has is given back.
    pub fn close(&self, id: AccountId) {
        if let Some(account) = self.account(id) {
            self.take_away(id, account, Resource::Pages, OPEN);
        }
    }

    /// Whoever leaves it without anything lets another group have it.
    fn take_away(&self, id: AccountId, account: &Account<T>, resource: Resource, amount: u64) {
        W::pause();
        let before = account.meter(resource).used.fetch_sub(amount, Ordering::AcqRel);
        assert!(before >= amount, "more than it had");
        // Whoever has threads also has pages for them.
        if resource == Resource::Pages && before == amount && amount > 0 {
            self.set_free(usize::from(id.0) - 1);
        }
    }

    /// Charges it to the account, if nobody has too much with it. It can also fail because of what
    /// another one asks for at the same time, even if that one fails too.
    pub fn try_charge(&self, id: AccountId, resource: Resource, amount: u64) -> Result<(), OverLimit> {
        for (done, (_, account)) in self.chain(id).enumerate() {
            let Meter { used, limit } = account.meter(resource);
            let add = |used: u64| {
                let total = (used & !OPEN).checked_add(amount)?;
                (total <= limit.load(Ordering::Relaxed) && total < OPEN).then(|| used + amount)
            };
            W::pause();
            if used.try_update(Ordering::Relaxed, Ordering::Relaxed, add).is_err() {
                let charged = self.chain(id).take(done);
                charged.for_each(|(id, account)| self.take_away(id, account, resource, amount));
                return Err(OverLimit);
            }
        }
        Ok(())
    }

    /// Charges it to the account, even if that is over the limit.
    pub fn charge(&self, id: AccountId, resource: Resource, amount: u64) {
        for (_, account) in self.chain(id) {
            W::pause();
            account.meter(resource).used.fetch_add(amount, Ordering::Relaxed);
        }
    }

    /// The opposite of [`Self::charge`].
    pub fn give_back(&self, id: AccountId, resource: Resource, amount: u64) {
        self.chain(id).for_each(|(id, account)| self.take_away(id, account, resource, amount));
    }

    /// Only for what is charged from here on: nobody loses what they have.
    pub fn set_limit(&self, id: AccountId, resource: Resource, limit: u64) {
        if let Some(account) = self.account(id) {
            account.meter(resource).limit.store(limit, Ordering::Relaxed);
        }
    }

    /// What it uses, with all those below it, and its limit.
    pub fn look(&self, id: AccountId, resource: Resource) -> (u64, u64) {
        self.account(id).map_or((0, NO_LIMIT), |account| {
            let Meter { used, limit } = account.meter(resource);
            (used.load(Ordering::Relaxed) & !OPEN, limit.load(Ordering::Relaxed))
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::Resource::{Pages, Threads};
    use super::*;
    use crate::interleavings::{self, Grain, Job, outcomes};
    use std::boxed::Box;
    use std::collections::BTreeSet;
    use std::format;
    use std::string::String;
    use std::vec::Vec;

    struct Fake;

    impl Locks for Fake {
        type Lock<T: Send> = interleavings::Lock<T>;

        fn pause() {
            interleavings::pause();
        }
    }

    type Books = Accounts<Fake, u16>;

    const KERNEL: AccountId = AccountId::KERNEL;

    fn open(books: &Books, parent: AccountId) -> AccountId {
        books.open(parent, AccountId::number).unwrap().expect("there are not so many")
    }

    fn used(books: &Books, id: AccountId) -> (u64, u64) {
        (books.look(id, Pages).0, books.look(id, Threads).0)
    }

    #[test]
    fn what_one_uses_counts_for_all_those_above() {
        let books = Books::new();
        let parent = open(&books, KERNEL);
        let [one, other] = [(); 2].map(|()| open(&books, parent));
        let other_family = open(&books, KERNEL);
        books.charge(one, Pages, 5);
        books.charge(other, Pages, 2);
        books.charge(parent, Pages, 1);
        books.charge(one, Threads, 3);
        assert_eq!(
            [parent, one, other, other_family].map(|id| used(&books, id)),
            [(8, 3), (5, 3), (2, 0), (0, 0)]
        );
        books.give_back(one, Pages, 4);
        books.give_back(one, Threads, 3);
        assert_eq!([parent, one].map(|id| used(&books, id)), [(4, 0), (1, 0)]);
    }

    #[test]
    fn the_kernel_has_no_limits_nor_account() {
        let books = Books::new();
        assert_eq!(books.try_charge(KERNEL, Pages, u64::MAX), Ok(()));
        books.charge(KERNEL, Pages, 5);
        books.give_back(KERNEL, Pages, 7);
        assert!(books.extra(KERNEL).is_none());
    }

    #[test]
    fn a_limit_is_for_all_those_below_together() {
        let books = Books::new();
        let parent = open(&books, KERNEL);
        let [one, other] = [(); 2].map(|()| open(&books, parent));
        books.set_limit(parent, Pages, 10);
        books.set_limit(one, Pages, 6);
        assert_eq!(books.look(one, Pages), (0, 6));
        assert_eq!(books.look(other, Pages), (0, NO_LIMIT));
        assert_eq!(books.try_charge(one, Pages, 6), Ok(()));
        assert_eq!(books.try_charge(one, Pages, 1), Err(OverLimit));
        assert_eq!(books.try_charge(other, Pages, 5), Err(OverLimit));
        // Nothing stays of what could not be.
        assert_eq!([parent, one, other].map(|id| used(&books, id).0), [6, 6, 0]);
        assert_eq!(books.try_charge(other, Pages, 4), Ok(()));
        assert_eq!(books.try_charge(other, Pages, u64::MAX), Err(OverLimit));
        // Nothing to do with the other one.
        assert_eq!(books.try_charge(one, Threads, 100), Ok(()));
        books.give_back(one, Pages, 1);
        assert_eq!(books.try_charge(other, Pages, 1), Ok(()));
        assert_eq!(books.try_charge(other, Pages, 0), Ok(()));
    }

    #[test]
    fn a_lower_limit_takes_nothing_away() {
        let books = Books::new();
        let group = open(&books, KERNEL);
        books.charge(group, Pages, 8);
        books.set_limit(group, Pages, 3);
        assert_eq!(books.look(group, Pages), (8, 3));
        assert_eq!(books.try_charge(group, Pages, 1), Err(OverLimit));
        books.charge(group, Pages, 1);
        books.give_back(group, Pages, 7);
        assert_eq!(books.try_charge(group, Pages, 1), Ok(()));
        assert_eq!(books.try_charge(group, Pages, 1), Err(OverLimit));
    }

    /// Even if it is closed, what others still have of it counts for those above.
    #[test]
    fn an_account_goes_on_until_all_is_given_back() {
        let books = Books::new();
        let parent = open(&books, KERNEL);
        let child = open(&books, parent);
        books.set_limit(child, Pages, 9);
        books.set_limit(child, Threads, 9);
        books.charge(child, Pages, 3);
        books.close(child);
        let another = open(&books, parent);
        assert_ne!(another, child);
        assert_eq!((used(&books, parent), used(&books, child)), ((3, 0), (3, 0)));
        books.give_back(child, Pages, 3);
        assert_eq!(used(&books, parent), (0, 0));
        // The next one is a new one, whatever number it has.
        let third = open(&books, KERNEL);
        assert_eq!(third, child);
        assert_eq!([Pages, Threads].map(|what| books.look(third, what)), [(0, NO_LIMIT); 2]);
        books.charge(third, Pages, 1);
        assert_eq!(used(&books, parent), (0, 0));
        books.close(another);
        assert_eq!(open(&books, KERNEL), another);
    }

    #[test]
    fn each_page_remembers_its_owner() {
        let numbers = [const { AtomicU16::new(0) }; 3];
        let owners = PageOwners(&numbers);
        owners.set(PAGE_SIZE, AccountId(7));
        assert_eq!([0, 1, 2].map(|page| owners.of(page * PAGE_SIZE).number()), [0, 7, 0]);
        owners.set(PAGE_SIZE, KERNEL);
        assert_eq!(owners.of(PAGE_SIZE), KERNEL);
    }

    #[test]
    fn there_can_be_many() {
        let books = Books::new();
        let all: Vec<_> = (0..1000).map(|_| open(&books, KERNEL)).collect();
        let numbers: BTreeSet<_> = all.iter().map(|id| id.number()).collect();
        assert_eq!((numbers.len(), numbers.contains(&0)), (1000, false));
        assert!(all.iter().all(|id| books.extra(*id) == Some(&id.number())));
        assert_eq!(books.count(), 1000);
        all.iter().for_each(|id| books.close(*id));
        assert_eq!(books.count(), 0);
        let again: BTreeSet<_> = (0..1000).map(|_| open(&books, KERNEL).number()).collect();
        assert_eq!(numbers, again);
    }

    #[test]
    fn there_cannot_be_more_than_that() {
        let books = Books::new();
        (0..MAX_ACCOUNTS).for_each(|_| _ = open(&books, KERNEL));
        assert_eq!(books.open(KERNEL, AccountId::number).unwrap(), None);
        books.close(AccountId::from_number(12_345));
        assert_eq!(open(&books, KERNEL).number(), 12_345);
    }

    /// Two that ask at once, for less than the limit each, but not together.
    #[test]
    fn nobody_can_go_over_the_limit_by_being_fast() {
        let setup = || {
            let books = Books::new();
            let parent = open(&books, KERNEL);
            books.set_limit(parent, Pages, 5);
            let children = [(); 2].map(|()| open(&books, parent));
            (books, parent, children)
        };
        type State = (Books, AccountId, [AccountId; 2]);
        let ask = |which: usize| -> Job<'static, State> {
            Box::new(move |(books, parent, children)| {
                let result = books.try_charge(children[which], Pages, 3);
                assert!(used(books, *parent).0 <= 5);
                format!("{}", result.is_ok())
            })
        };
        let finally = |(books, parent, children): &State, said: &[String]| {
            let all = [*parent, children[0], children[1]].map(|id| used(books, id).0);
            format!("{said:?} {all:?}")
        };
        let found = outcomes(Grain::Everything, 3, setup, &[ask(0), ask(1)], finally);
        let found: Vec<_> = found.keys().collect();
        assert_eq!(found, [r#"["false", "true"] [3, 0, 3]"#, r#"["true", "false"] [3, 3, 0]"#]);
    }

    /// It is for others only once, and all that it had is still taken away from those above, even if
    /// somebody else gets its number meanwhile.
    #[test]
    fn the_last_ones_to_leave_an_account_can_be_several() {
        type State = (Books, [AccountId; 3]);
        let setup = || {
            let books = Books::new();
            let parent = open(&books, KERNEL);
            let [child, another] = [(); 2].map(|()| open(&books, parent));
            books.charge(child, Pages, 3);
            (books, [parent, child, another])
        };
        let close: Job<State> = Box::new(|(books, [_, child, _])| {
            books.close(*child);
            String::new()
        });
        let give_back = |amount: u64| -> Job<'static, State> {
            Box::new(move |(books, [_, child, _])| {
                books.give_back(*child, Pages, amount);
                String::new()
            })
        };
        let open_two: Job<State> = Box::new(|(books, [_, child, another])| {
            let new = [(); 2].map(|()| open(books, *another));
            new.iter().for_each(|id| books.charge(*id, Pages, 1));
            assert_ne!(new[0], new[1]);
            format!("{}", new.contains(child))
        });
        let finally = |(books, [parent, _, another]): &State, said: &[String]| {
            let numbers: BTreeSet<_> = (0..70).map(|_| open(books, KERNEL).number()).collect();
            assert_eq!(numbers.len(), 70, "two have the same");
            format!("{} {} {}", said[3], used(books, *parent).0, used(books, *another).0)
        };
        let jobs = [close, give_back(1), give_back(2), open_two];
        let found = outcomes(Grain::Everything, 3, setup, &jobs, finally);
        assert_eq!(found.into_keys().collect::<Vec<_>>(), ["false 2 2", "true 2 2"]);
    }
}
