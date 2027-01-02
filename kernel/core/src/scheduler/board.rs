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

//! What each CPU lets the others know, so that they only take its lock if it is worth it.
//!
//! It can be out of date as soon as it is read. Whoever decides something with it must check it
//! again once it has the lock.

use core::marker::PhantomData;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::{Claim, Importance, MAX_CPUS, Part, Place, price};
use crate::locks::Locks;

/// In [`Announced::used`], if there is no thread.
const NOBODY: u64 = u64::MAX;

/// Each one in a part of the memory of its own: when a CPU changes it, those that read others do not
/// have to ask for it again. Intel CPUs bring two lines of 64 bytes at once.
#[repr(align(128))]
pub struct Apart<T>(pub T);

pub struct Board<W> {
    /// These have a bit for each CPU. They only change when one joins.
    joined: AtomicU64,
    efficient: AtomicU64,
    /// The other CPUs of the core of each one.
    siblings: [AtomicU64; MAX_CPUS],
    cores: [AtomicU32; MAX_CPUS],
    /// And these change all the time.
    now: Apart<Now>,
    /// Of those that wait in each CPU, the one that deserves it the most. Those that want to do something
    /// else have to look at all of them.
    waiting: [Apart<Announced>; MAX_CPUS],
    /// The thread that each CPU runs. What it has used is minus what the clock of `scarcity` says as many
    /// times as its price, so it is right for as long as it runs.
    running: [Apart<Announced>; MAX_CPUS],
    /// For how long there have been threads without a CPU. While there are, it is this value less than
    /// the clock, and it has [`RUNS`].
    scarcity: Apart<AtomicU64>,
    /// The most that a thread had used when it was given a CPU after waiting for it. Those that have
    /// used less than this are owed something, and those that have used more, owe.
    level: AtomicU64,
    locks: PhantomData<fn() -> W>,
}

/// A [`Claim`] without what the others of its share have used, which changes all the time. If it
/// changes while somebody reads it, the result can be some of each.
struct Announced {
    used: AtomicU64,
    own: AtomicU64,
    part: AtomicU32,
}

impl Announced {
    const fn nobody() -> Self {
        Self { used: AtomicU64::new(NOBODY), own: AtomicU64::new(0), part: AtomicU32::new(Part::NONE.0) }
    }

    fn read(&self) -> Option<Claim> {
        let used = self.used.load(Ordering::SeqCst);
        let (own, part) = (self.own.load(Ordering::Relaxed), self.part.load(Ordering::Relaxed));
        (used != NOBODY).then_some(Claim { used, own, part: Part(part) })
    }

    fn write(&self, claim: Claim, order: Ordering) {
        self.own.store(claim.own, Ordering::Relaxed);
        self.part.store(claim.part.0, Ordering::Relaxed);
        self.used.store(claim.used, order);
    }
}

struct Now {
    /// CPUs that run nothing.
    free: AtomicU64,
    /// Those that run something of the background.
    background: AtomicU64,
    /// Those that have an interrupt on its way, to look for something better to do.
    called: AtomicU64,
}

const RUNS: u64 = 1 << 63;

const fn bit(cpu: usize) -> u64 {
    1 << cpu
}

/// The numbers of the bits that are set.
fn each(mut bits: u64) -> impl Iterator<Item = usize> {
    core::iter::from_fn(move || {
        let next = (bits != 0).then(|| bits.trailing_zeros() as usize)?;
        bits &= bits - 1;
        Some(next)
    })
}

fn set(bits: &AtomicU64, cpu: usize, is_set: bool) {
    // Reading does not slow the others down, and writing does.
    if (bits.load(Ordering::Relaxed) & bit(cpu) != 0) == is_set {
        return;
    }
    if is_set {
        bits.fetch_or(bit(cpu), Ordering::SeqCst);
    } else {
        bits.fetch_and(!bit(cpu), Ordering::SeqCst);
    }
}

impl<W: Locks> Board<W> {
    pub const fn new(level: u64) -> Self {
        let (joined, efficient) = (AtomicU64::new(0), AtomicU64::new(0));
        let [free, background, called] = [const { AtomicU64::new(0) }; 3];
        Self {
            joined,
            efficient,
            siblings: [const { AtomicU64::new(0) }; MAX_CPUS],
            cores: [const { AtomicU32::new(0) }; MAX_CPUS],
            now: Apart(Now { free, background, called }),
            waiting: [const { Apart(Announced::nobody()) }; MAX_CPUS],
            running: [const { Apart(Announced::nobody()) }; MAX_CPUS],
            scarcity: Apart(AtomicU64::new(0)),
            level: AtomicU64::new(level),
            locks: PhantomData,
        }
    }

    /// Only one at a time can do this.
    pub fn join(&self, cpu: usize, place: Place) {
        for other in each(self.joined.load(Ordering::Acquire)) {
            if self.cores[other].load(Ordering::Relaxed) == place.core {
                self.siblings[other].fetch_or(bit(cpu), Ordering::Relaxed);
                self.siblings[cpu].fetch_or(bit(other), Ordering::Relaxed);
            }
        }
        self.cores[cpu].store(place.core, Ordering::Relaxed);
        set(&self.efficient, cpu, place.efficient);
        self.joined.fetch_or(bit(cpu), Ordering::Release);
    }

    /// Before `cpu` looks for threads that wait in others. Whoever makes one wait does it first, and
    /// then reads this, so one of the two sees the other.
    pub fn set_free(&self, cpu: usize, is_free: bool) {
        W::pause();
        set(&self.now.0.free, cpu, is_free);
    }

    /// What `cpu` is running from here on.
    pub fn set_importance(&self, cpu: usize, importance: Importance) {
        W::pause();
        set(&self.now.0.background, cpu, importance == Importance::Background);
    }

    /// Returns whether it is necessary: it is not if somebody has already called it.
    pub fn call(&self, cpu: usize) -> bool {
        W::pause();
        self.now.0.called.fetch_or(bit(cpu), Ordering::SeqCst) & bit(cpu) == 0
    }

    pub fn is_called(&self, cpu: usize) -> bool {
        W::pause();
        self.now.0.called.load(Ordering::Relaxed) & bit(cpu) != 0
    }

    /// `cpu` is looking for something better to do. Returns whether it had been called.
    pub fn answer(&self, cpu: usize) -> bool {
        W::pause();
        let was_called = self.now.0.called.load(Ordering::SeqCst) & bit(cpu) != 0;
        set(&self.now.0.called, cpu, false);
        was_called
    }

    /// The first one of those that wait in `cpu`. If there was nobody, whoever does this must then look for
    /// a free CPU: see [`Self::set_free`].
    pub fn announce(&self, cpu: usize, first: Option<Claim>) {
        W::pause();
        let waiting = &self.waiting[cpu].0;
        let before = waiting.read();
        match first {
            _ if first == before => (),
            None => waiting.used.store(NOBODY, Ordering::Release),
            // Only this one has to be seen by a CPU that becomes free now.
            Some(first) if before.is_none() => waiting.write(first, Ordering::SeqCst),
            Some(first) => waiting.write(first, Ordering::Release),
        }
    }

    /// As it was when it was announced: see [`Shares::complete`](super::share::Shares::complete).
    pub fn announced(&self, cpu: usize) -> Option<Claim> {
        W::pause();
        self.waiting[cpu].0.read()
    }

    /// How long there have been threads without a CPU, in total.
    pub fn scarcity(&self, now: u64) -> u64 {
        W::pause();
        let scarcity = self.scarcity.0.load(Ordering::Relaxed);
        if scarcity & RUNS != 0 { now.saturating_sub(scarcity & !RUNS) } else { scarcity }
    }

    /// Only one at a time can do this.
    pub fn set_scarce(&self, is_scarce: bool, now: u64) {
        let until_now = self.scarcity(now);
        let scarcity = if is_scarce { now.saturating_sub(until_now) | RUNS } else { until_now };
        self.scarcity.0.store(scarcity, Ordering::Relaxed);
    }

    pub fn level(&self) -> u64 {
        W::pause();
        self.level.load(Ordering::Relaxed)
    }

    pub fn raise_level(&self, level: u64) {
        W::pause();
        self.level.fetch_max(level, Ordering::Relaxed);
    }

    /// `scarcity` is the reading for which that is what it deserves.
    pub fn set_claim(&self, cpu: usize, claim: Claim, importance: Importance, scarcity: u64, patience: u64) {
        W::pause();
        let paid = scarcity.wrapping_mul(price(importance));
        let new = [claim.used, claim.own].map(|used| used.wrapping_sub(paid));
        let Announced { used, own, part } = &self.running[cpu].0;
        // A little less or more does not matter, and writing slows the others down.
        let is_similar = |place: &AtomicU64, new: u64| {
            place.load(Ordering::Relaxed).wrapping_sub(new).cast_signed().unsigned_abs() <= patience / 4
        };
        for (place, new) in [used, own].into_iter().zip(new) {
            if !is_similar(place, new) {
                place.store(new, Ordering::Relaxed);
            }
        }
        if part.load(Ordering::Relaxed) != claim.part.0 {
            part.store(claim.part.0, Ordering::Relaxed);
        }
    }

    /// The threads that are running, and where. It leaves out the CPUs that have been called. If they
    /// change meanwhile, the result can be anything, so it must be checked.
    pub fn claims(&self, now: u64) -> impl Iterator<Item = (Claim, usize)> {
        let scarcity = self.scarcity(now);
        let Now { background, called, .. } = &self.now.0;
        let background = background.load(Ordering::Relaxed);
        each(self.busy() & !called.load(Ordering::Relaxed)).map(move |cpu| {
            let paid = scarcity.wrapping_mul(price(importance_in(background, cpu)));
            let Announced { used, own, part } = &self.running[cpu].0;
            let [used, own] = [used, own].map(|used| used.load(Ordering::Relaxed).wrapping_add(paid));
            (Claim { used, own, part: Part(part.load(Ordering::Relaxed)) }, cpu)
        })
    }

    /// How many CPUs have joined.
    pub fn count(&self) -> u32 {
        self.joined.load(Ordering::Relaxed).count_ones()
    }

    #[cfg(test)]
    pub fn is_free(&self, cpu: usize) -> bool {
        self.free() & bit(cpu) != 0
    }

    fn free(&self) -> u64 {
        W::pause();
        self.now.0.free.load(Ordering::SeqCst)
    }

    fn busy(&self) -> u64 {
        self.joined.load(Ordering::Relaxed) & !self.free()
    }

    /// How bad `cpu` is for a thread, compared with others. Half a fast core is worse than a
    /// whole slow one, and it also slows down whoever has the other half.
    fn cost(&self, cpu: usize, importance: Importance, busy: u64) -> u32 {
        let is_efficient = self.efficient.load(Ordering::Relaxed) & bit(cpu) != 0;
        let prefers_efficient = importance == Importance::Background;
        let is_shared = self.siblings[cpu].load(Ordering::Relaxed) & busy != 0;
        if is_shared { 2 } else { u32::from(is_efficient != prefers_efficient) }
    }

    /// The best of the free CPUs for a thread that was in `last`, which may still remember some of its
    /// data.
    pub fn best_free(&self, importance: Importance, last: usize) -> Option<usize> {
        let free = self.free();
        let busy = self.joined.load(Ordering::Relaxed) & !free;
        each(free).min_by_key(|cpu| (self.cost(*cpu, importance, busy), *cpu != last))
    }

    /// A free CPU that is better than the one where a thread is running.
    pub fn better_than(&self, cpu: usize, importance: Importance) -> Option<usize> {
        let busy = self.busy();
        let free = self.joined.load(Ordering::Relaxed) & !busy;
        let (cost, best) = each(free).map(|free| (self.cost(free, importance, busy), free)).min()?;
        (cost < self.cost(cpu, importance, busy)).then_some(best)
    }

    /// A CPU whose thread would be better in `cpu`, and the other way round.
    pub fn who_would_exchange(&self, cpu: usize, importance: Importance) -> Option<usize> {
        let busy = self.busy();
        let Now { background, called, .. } = &self.now.0;
        let background = background.load(Ordering::Relaxed);
        let gains =
            |importance, from, to| self.cost(to, importance, busy) < self.cost(from, importance, busy);
        each(busy & !bit(cpu) & !called.load(Ordering::Relaxed)).find(|other| {
            gains(importance_in(background, *other), *other, cpu) && gains(importance, cpu, *other)
        })
    }

    /// The CPU whose thread would gain the most by moving to `free`.
    pub fn who_would_be_better_in(&self, free: usize) -> Option<usize> {
        let busy = self.busy() & !bit(free);
        let Now { background, called, .. } = &self.now.0;
        let background = background.load(Ordering::Relaxed);
        let gains = each(busy & !called.load(Ordering::Relaxed)).filter_map(|cpu| {
            let importance = importance_in(background, cpu);
            Some((self.cost(cpu, importance, busy).checked_sub(self.cost(free, importance, busy))?, cpu))
        });
        gains.max().filter(|(gain, _)| *gain > 0).map(|(_, cpu)| cpu)
    }
}

fn importance_in(background: u64, cpu: usize) -> Importance {
    if background & bit(cpu) != 0 { Importance::Background } else { Importance::Normal }
}
