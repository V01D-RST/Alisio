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

//! Those that wait for the same thing, in the order in which they came. They are in a list that goes
//! through what each one waits for, so any of them can leave at once, and it needs no memory.

use alloc::sync::Arc;

use super::{Entry, Wait, Word, World};
use crate::locks::Key;

pub struct Line<W: World> {
    first: Option<Spot<W>>,
    last: Option<Spot<W>>,
}

/// One of the things of a wait.
pub struct Spot<W: World> {
    pub(super) wait: Arc<Wait<W>>,
    pub index: usize,
}

impl<W: World> Clone for Spot<W> {
    fn clone(&self) -> Self {
        Self { wait: self.wait.clone(), index: self.index }
    }
}

impl<W: World> Spot<W> {
    pub fn entry(&self) -> &Entry<W> {
        &self.wait.entries[self.index]
    }
}

/// Where an entry is in its line. Only whoever has the lock of the line can use it, and nobody can if
/// it is in none.
pub struct Links<W: World> {
    previous: Option<Spot<W>>,
    pub next: Option<Spot<W>>,
    /// Which one it waits for now, if it is a word.
    pub word: Option<Word>,
}

impl<W: World> Links<W> {
    pub const fn new() -> Self {
        Self { previous: None, next: None, word: None }
    }
}

impl<W: World> Line<W> {
    pub const fn new() -> Self {
        Self { first: None, last: None }
    }

    pub fn first(&self) -> Option<&Spot<W>> {
        self.first.as_ref()
    }

    /// Adds one at the end.
    pub fn add(&mut self, key: &mut Key, spot: Spot<W>) -> &mut Self {
        let last = self.last.replace(spot.clone());
        *spot.entry().links.give(key) = Links { previous: last.clone(), next: None, word: None };
        match &last {
            Some(last) => last.entry().links.get_mut(key).next = Some(spot),
            None => self.first = Some(spot),
        }
        self
    }

    /// It must be in this one.
    pub fn remove(&mut self, key: &mut Key, spot: &Spot<W>) {
        let links = &spot.entry().links;
        let Links { previous, next, .. } = core::mem::replace(links.get_mut(key), Links::new());
        match &previous {
            Some(previous) => previous.entry().links.get_mut(key).next = next.clone(),
            None => self.first = next.clone(),
        }
        match next {
            Some(next) => next.entry().links.get_mut(key).previous = previous,
            None => self.last = previous,
        }
        links.free(key);
    }
}
