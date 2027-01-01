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

//! Whoever waits for a thread lends it its importance: with the answer to a call, or with a word that
//! has an owner. If it was not important, it lends it in turn to whom it waits for, and so on.
//!
//! A thread that is important by itself is so whoever waits for it, so nothing goes on from there.
//! That is why most loans only are a note in what is being waited for, with its lock. The rest go
//! through a single lock for all, which comes after that one. It is needed as soon as a thread that
//! works in the background is on one side or the other.

use alloc::sync::Arc;

use super::{Waiter, World};
use crate::locks::{Exclusive, Key, Shared};
use crate::scheduler::Importance;

/// What a reply or a word knows about loans.
pub struct Debt<W: World> {
    /// How many of those that wait are important by themselves.
    important: usize,
    /// The same, for those that come from one thread to another. It only is right after somebody in
    /// the background has had something to do with this, and then until the end.
    tab: Arc<Shared<Tab<W>>>,
    is_followed: bool,
}

/// With the lock of all the loans.
pub struct Tab<W: World> {
    /// Who makes the others wait, if it is in the background.
    owner: Option<Arc<Waiter<W>>>,
    /// Those that are important by themselves count as one.
    lenders: usize,
}

/// What a thread in the background owes, with the same lock.
pub struct Credit<W: World> {
    /// While it exists.
    id: Option<W::Thread>,
    /// How many of the things that others wait for make it important.
    lenders: usize,
    /// Where it lends that.
    loan: Option<Arc<Shared<Tab<W>>>>,
}

impl<W: World> Credit<W> {
    pub const fn new() -> Self {
        Self { id: None, lenders: 0, loan: None }
    }
}

impl<W: World> Debt<W> {
    pub fn new() -> Self {
        let tab = Arc::new(Shared::new(Tab { owner: None, lenders: 0 }));
        Self { important: 0, tab, is_followed: false }
    }

    /// One more waits for this.
    pub fn lend(&mut self, lender: &Waiter<W>, loans: &mut Loans<W>) {
        match lender.own {
            Importance::Normal => {
                self.important += 1;
                if self.is_followed && self.important == 1 {
                    loans.with(|loans| loans.change(&self.tab, true));
                }
            }
            Importance::Background => {
                self.follow(loans);
                loans.with(|loans| {
                    let credit = of(&lender.credit, loans.key);
                    credit.loan = Some(self.tab.clone());
                    if credit.lenders > 0 {
                        loans.change(&self.tab, true);
                    }
                });
            }
        }
    }

    /// The opposite.
    pub fn end_loan(&mut self, lender: &Waiter<W>, loans: &mut Loans<W>) {
        match lender.own {
            Importance::Normal => {
                self.important -= 1;
                if self.is_followed && self.important == 0 {
                    loans.with(|loans| loans.change(&self.tab, false));
                }
            }
            Importance::Background => loans.with(|loans| {
                let credit = of(&lender.credit, loans.key);
                credit.loan = None;
                if credit.lenders > 0 {
                    loans.change(&self.tab, false);
                }
            }),
        }
    }

    /// Who makes the others wait from now on.
    pub fn set_owner(&mut self, owner: Option<&Arc<Waiter<W>>>, loans: &mut Loans<W>) {
        let owner = owner.filter(|owner| owner.own == Importance::Background);
        if owner.is_some() {
            self.follow(loans);
        }
        if self.is_followed {
            loans.with(|loans| {
                let tab = of(&self.tab, loans.key);
                let old = core::mem::replace(&mut tab.owner, owner.cloned());
                if tab.lenders > 0 {
                    // In this order, so that who is in both does not change twice.
                    owner.into_iter().for_each(|owner| loans.change_thread(owner, true));
                    old.iter().for_each(|old| loans.change_thread(old, false));
                }
            });
        }
    }

    /// From here on, the tab is right. Until now, nobody in the background was in this.
    fn follow(&mut self, loans: &mut Loans<W>) {
        if !core::mem::replace(&mut self.is_followed, true) {
            loans.with(|loans| of(&self.tab, loans.key).lenders = self.important.min(1));
        }
    }
}

/// What changes the loans needs this.
pub struct Loans<'a, W: World> {
    pub lock: &'a W::Lock<Key>,
    pub world: &'a mut W,
}

impl<W: World> Loans<'_, W> {
    fn with(&mut self, job: impl FnOnce(&mut Locked<W>)) {
        job(&mut Locked { key: &mut self.lock.lock(), world: self.world });
    }

    /// Somebody could have lent it something before it existed.
    pub fn start(&mut self, waiter: &Waiter<W>, id: W::Thread) {
        self.with(|loans| {
            let credit = of(&waiter.credit, loans.key);
            credit.id = Some(id);
            if credit.lenders > 0 {
                loans.world.set_importance(id, Importance::Normal);
            }
        });
    }

    pub fn end(&mut self, waiter: &Waiter<W>) {
        self.with(|loans| of(&waiter.credit, loans.key).id = None);
    }
}

struct Locked<'a, W: World> {
    key: &'a mut Key,
    world: &'a mut W,
}

impl<W: World> Locked<'_, W> {
    /// One more lends its importance there, or one less. If that changes the importance of a thread,
    /// the same happens where that one lends it.
    fn change(&mut self, tab: &Arc<Shared<Tab<W>>>, is_more: bool) {
        let mut next = Some(tab.clone());
        while let Some(tab) = next {
            let Tab { owner, lenders } = of(&tab, self.key);
            let owner = owner.clone();
            next = if count(lenders, is_more) {
                owner.and_then(|owner| self.tell(&owner, is_more))
            } else {
                None
            };
        }
    }

    /// The same, from one of the things that others wait for.
    fn change_thread(&mut self, owner: &Waiter<W>, is_more: bool) {
        if let Some(tab) = self.tell(owner, is_more) {
            self.change(&tab, is_more);
        }
    }

    /// Returns where the change goes on.
    fn tell(&mut self, owner: &Waiter<W>, is_more: bool) -> Option<Arc<Shared<Tab<W>>>> {
        let credit = of(&owner.credit, self.key);
        if !count(&mut credit.lenders, is_more) {
            return None;
        }
        if let Some(id) = credit.id {
            let importance = if is_more { Importance::Normal } else { Importance::Background };
            self.world.set_importance(id, importance);
        }
        credit.loan.clone()
    }
}

/// Whether there are some and there were none, or the other way round.
fn count(lenders: &mut usize, is_more: bool) -> bool {
    let before = *lenders;
    *lenders = if is_more { before + 1 } else { before - 1 };
    before == 0 || *lenders == 0
}

/// All of this is of the same key, from the first time that it is used.
fn of<'a, T>(shared: &'a Shared<T>, key: &'a mut Key) -> &'a mut T {
    if shared.is_free() { shared.give(key) } else { shared.get_mut(key) }
}
