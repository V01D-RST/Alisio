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

//! How many have each page. Copies of a space share their pages until somebody writes there.

use core::sync::atomic::{AtomicU32, Ordering};

use alisio_abi::boot::PAGE_SIZE;

/// For each page from address 0, how many have it besides the first one. So nothing has to be done
/// for the pages that nobody shares, which are nearly all.
///
/// There is no lock: whoever has a page can give it to others, and whoever is the only one knows that
/// nobody else can. It never gets close to the limit, because each one remembers the address of the
/// page.
pub struct PageUsers<'a>(pub &'a [AtomicU32]);

impl PageUsers<'_> {
    fn others(&self, page: u64) -> &AtomicU32 {
        &self.0[(page / PAGE_SIZE) as usize]
    }

    /// One more has the page. Whoever calls this already did.
    pub fn add(&self, page: u64) {
        self.others(page).fetch_add(1, Ordering::Relaxed);
    }

    /// Whoever calls this does not use the page any more. Whether it was the last one, so it has to
    /// free it.
    pub fn leave(&self, page: u64) -> bool {
        // Whoever stays, or frees it, comes after everything that the others did there.
        let one_less = |others: u32| others.checked_sub(1);
        self.others(page).try_update(Ordering::AcqRel, Ordering::Acquire, one_less).is_err()
    }

    /// Whether nobody else has the page, for somebody that has it. It stays so until this one gives it
    /// to others.
    pub fn is_only_one(&self, page: u64) -> bool {
        self.others(page).load(Ordering::Acquire) == 0
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn only_the_last_one_has_to_free_a_page() {
        let counts = [const { AtomicU32::new(0) }; 4];
        let users = PageUsers(&counts);
        let page = 2 * PAGE_SIZE;
        assert!(users.is_only_one(page));
        users.add(page);
        users.add(page);
        assert!(!users.is_only_one(page));
        assert!(users.is_only_one(page + PAGE_SIZE) && users.is_only_one(page - PAGE_SIZE));
        assert!(!users.leave(page));
        assert!(!users.is_only_one(page));
        assert!(!users.leave(page));
        assert!(users.is_only_one(page));
        assert!(users.leave(page));
        // As new for the next one who gets it.
        assert!(users.is_only_one(page));
        assert!(users.leave(page));
    }

    /// Exactly one of them, however they come.
    #[test]
    fn several_can_leave_at_once() {
        const THREADS: u32 = 4;
        let counts = [const { AtomicU32::new(0) }; 512];
        let users = PageUsers(&counts);
        let pages = || (0..counts.len() as u64).map(|number| number * PAGE_SIZE);
        pages().for_each(|page| (1..THREADS).for_each(|_| users.add(page)));
        let freed: usize = std::thread::scope(|scope| {
            let leave = || pages().filter(|page| users.leave(*page)).count();
            let threads = [(); THREADS as usize].map(|()| scope.spawn(leave));
            threads.map(|thread| thread.join().unwrap()).iter().sum()
        });
        assert_eq!(freed, counts.len());
        assert!(pages().all(|page| users.is_only_one(page)));
    }
}
