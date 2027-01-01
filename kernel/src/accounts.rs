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

//! Who pays for what is used (docs/adr/0012). What the kernel reserves goes to the account of the program
//! that the thread runs, unless it is doing something for another one: see [`under`]. What it keeps after
//! a program has gone is its own.

use core::sync::atomic::Ordering;

use alisio_abi::program::Error;
use alisio_heap::Heap;
pub use alisio_kcore::accounts::{AccountId, OverLimit, Resource};

use crate::cpus;
use crate::lock::{self, Lock};
use crate::memory::KernelPages;
use crate::waits::Threads;

type Accounts = alisio_kcore::accounts::Accounts<Threads, Lock<Heap<KernelPages>>>;

static ACCOUNTS: Accounts = Accounts::new();

/// The one of this thread.
pub fn current() -> AccountId {
    lock::without_interrupts(|| AccountId::from_number(cpus::current().account.load(Ordering::Relaxed)))
}

/// Runs something for which another one pays. There must be something in that account until it ends.
pub fn under<R>(account: AccountId, job: impl FnOnce() -> R) -> R {
    let change = |account: AccountId| {
        let previous =
            lock::without_interrupts(|| cpus::current().account.swap(account.number(), Ordering::Relaxed));
        AccountId::from_number(previous)
    };
    let previous = change(account);
    let result = job();
    change(previous);
    result
}

/// A new one, below another one.
pub fn open(parent: AccountId) -> Result<AccountId, Error> {
    /// Only one CPU at a time can do it.
    static OPENING: Lock<()> = Lock::new(());
    let result = under(AccountId::KERNEL, || {
        let _opening = OPENING.lock();
        ACCOUNTS.open(parent, |id| Lock::new(Heap::new(KernelPages::of(id))))
    });
    let account = result.ok().flatten().ok_or(Error::OUT_OF_MEMORY)?;
    keep_blocks(account, true);
    Ok(account)
}

/// Nobody will need it any more. It goes on until all that was charged to it is given back.
pub fn close(account: AccountId) {
    ACCOUNTS.close(account);
}

/// Whether its heap keeps some memory for what comes later.
pub fn keep_blocks(account: AccountId, keeps: bool) {
    if let Some(heap) = heap_of(account) {
        heap.lock().keep_blocks(keeps);
    }
}

/// `None` for the kernel's own.
pub fn heap_of(account: AccountId) -> Option<&'static Lock<Heap<KernelPages>>> {
    ACCOUNTS.extra(account)
}

pub fn try_charge(account: AccountId, resource: Resource, amount: u64) -> Result<(), OverLimit> {
    ACCOUNTS.try_charge(account, resource, amount)
}

/// Even if it is over the limit.
pub fn charge(account: AccountId, resource: Resource, amount: u64) {
    ACCOUNTS.charge(account, resource, amount);
}

pub fn give_back(account: AccountId, resource: Resource, amount: u64) {
    ACCOUNTS.give_back(account, resource, amount);
}

/// Only for what is charged from here on.
pub fn set_limit(account: AccountId, resource: Resource, limit: u64) {
    ACCOUNTS.set_limit(account, resource, limit);
}

/// What it uses, with all those below it, and its limit.
pub fn look(account: AccountId, resource: Resource) -> (u64, u64) {
    ACCOUNTS.look(account, resource)
}

/// How many there are.
#[cfg(feature = "qemu")]
pub fn count() -> usize {
    ACCOUNTS.count()
}

/// The memory of the table where they are, which never gets smaller.
#[cfg(feature = "qemu")]
pub fn size_of_table() -> usize {
    ACCOUNTS.size()
}
