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

//! Groups of programs, which have limits and end together (docs/adr/0012).
//!
//! All the processes are in one, and groups can be inside others. What they use is in their
//! [`accounts`].

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use core::ops::Bound;
use core::sync::atomic::{AtomicU64, Ordering};

use alisio_abi::program::{Error, MAX_DEPTH, Status};
use alisio_kcore::scheduler::{ShareId, ThreadId};

use crate::accounts::{self, AccountId};
use crate::lock::Lock;
use crate::process::{Ending, Process};
use crate::waits::Event;
use crate::{threads, waits};

/// It goes on, even if it is closed, while somebody needs it: a process or a group inside, or whoever
/// wants to know something about it.
pub struct Group {
    id: u64,
    pub account: AccountId,
    /// Of the CPUs. Only the groups just below the first one have their own, and all that is inside shares
    /// it.
    pub share: ShareId,
    parent: Option<Arc<Group>>,
    /// How many contain it.
    depth: usize,
    members: Lock<Members>,
    /// Active once it is closed and there is nothing in it.
    pub over: Arc<Event>,
}

#[derive(Default)]
struct Members {
    /// Those that have not ended, by their numbers.
    processes: BTreeMap<u64, Weak<Process>>,
    /// Those that are not over.
    groups: BTreeMap<u64, Weak<Group>>,
    is_closed: bool,
    is_over: bool,
    /// A thread of the kernel that waits until it is over.
    waiter: Option<ThreadId>,
}

impl Group {
    /// Inside `parent`, whose account must be the current one, or by itself. Nobody closes it if this is
    /// all that there is: see [`OpenGroup`].
    fn new(parent: Option<&Arc<Group>>) -> Result<Arc<Self>, Error> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let depth = parent.map_or(0, |parent| parent.depth + 1);
        if depth > MAX_DEPTH {
            return Err(Error::FULL);
        }
        let account = accounts::open(parent.map_or(AccountId::KERNEL, |parent| parent.account))?;
        let share = match parent {
            None => ShareId::NONE,
            Some(parent) if parent.depth > 0 => parent.share,
            Some(_) => threads::add_share().map_err(|_| {
                accounts::close(account);
                Error::OUT_OF_MEMORY
            })?,
        };
        let group = Arc::new(Self {
            id: LAST.fetch_add(1, Ordering::Relaxed) + 1,
            account,
            share,
            parent: parent.cloned(),
            depth,
            members: Lock::new(Members::default()),
            over: Arc::new(Event::new(false)),
        });
        if let Some(parent) = parent {
            parent.add(|members| _ = members.groups.insert(group.id, Arc::downgrade(&group)))?;
        }
        Ok(group)
    }

    fn add(&self, job: impl FnOnce(&mut Members)) -> Result<(), Error> {
        let mut members = self.members.lock();
        if members.is_closed {
            return Err(Error::ENDED);
        }
        job(&mut members);
        Ok(())
    }

    /// Its account must be the current one.
    pub fn add_process(&self, process: &Arc<Process>) -> Result<(), Error> {
        self.add(|members| _ = members.processes.insert(process.id, Arc::downgrade(process)))
    }

    /// It has ended, or it never was there.
    pub fn remove_process(&self, id: u64) {
        self.change(|members| _ = members.processes.remove(&id));
    }

    /// Takes something out. Without anything else, a closed group is over, and leaves the one that
    /// contains it.
    fn change(&self, job: impl FnOnce(&mut Members)) {
        let mut group = self;
        let mut is_over = group.ends_with(job);
        while is_over {
            let Some(parent) = &group.parent else { return };
            is_over = parent.ends_with(|members| _ = members.groups.remove(&group.id));
            group = parent;
        }
    }

    /// Whether it is over since that.
    fn ends_with(&self, job: impl FnOnce(&mut Members)) -> bool {
        let mut members = self.members.lock();
        job(&mut members);
        let is_empty = members.processes.is_empty() && members.groups.is_empty();
        if !members.is_closed || !is_empty || members.is_over {
            return false;
        }
        members.is_over = true;
        // Even without anything, the lists keep some memory.
        (members.processes, members.groups) = Default::default();
        let waiter = members.waiter.take();
        drop(members);
        waits::with(|waits| waits.signal(&self.over));
        waiter.into_iter().for_each(threads::wake);
        true
    }

    /// Ends all that there is inside, and nothing more can start there. It does not wait for its threads.
    pub fn close(&self) {
        self.members.lock().is_closed = true;
        accounts::keep_blocks(self.account, false);
        // Each one leaves when it can, and nobody else comes. The next one is always after the last.
        let mut last = 0;
        while let Some((id, process)) = self.next(last, |members| &members.processes) {
            process.into_iter().for_each(|process| process.end(Ending::Killed));
            last = id;
        }
        let mut last = 0;
        while let Some((id, group)) = self.next(last, |members| &members.groups) {
            group.into_iter().for_each(|group| group.close());
            last = id;
        }
        self.change(|_| ());
    }

    fn next<T>(
        &self,
        last: u64,
        list: impl FnOnce(&Members) -> &BTreeMap<u64, Weak<T>>,
    ) -> Option<(u64, Option<Arc<T>>)> {
        let members = self.members.lock();
        let next = list(&members).range((Bound::Excluded(last), Bound::Unbounded)).next();
        next.map(|(id, member)| (*id, member.upgrade()))
    }

    /// Whether it was decided. There may still be something in it.
    pub fn is_closed(&self) -> bool {
        self.members.lock().is_closed
    }

    pub fn status(&self) -> Status {
        if self.members.lock().is_over { Status::ENDED } else { Status::NOT_ENDED }
    }

    /// Waits until it is over. Only one thread of the kernel can do this.
    pub fn wait(&self) {
        loop {
            let mut members = self.members.lock();
            if members.is_over {
                return;
            }
            members.waiter = Some(threads::current());
            drop(members);
            threads::park(None);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        accounts::close(self.account);
        if self.depth == 1 {
            threads::remove_share(self.share);
        }
    }
}

/// What a handle leads to. When nobody has it, the group is closed.
pub struct OpenGroup(pub Arc<Group>);

impl OpenGroup {
    /// See [`Group::new`].
    pub fn new(parent: Option<&Arc<Group>>) -> Result<Self, Error> {
        Group::new(parent).map(Self)
    }
}

impl Drop for OpenGroup {
    fn drop(&mut self) {
        self.0.close();
    }
}
