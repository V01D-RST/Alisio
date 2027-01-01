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

//! A computer without hardware: the time passes as fast as the events can be handled.

extern crate std;
use super::Importance::{Background, Normal};
use super::*;
use crate::interleavings;
use std::collections::BTreeSet;
use std::marker::PhantomData;
use std::{format, vec, vec::Vec};

mod concurrent;

const MS: u64 = 1_000_000;

/// A kernel that keeps a `T` about each thread.
struct Fake<T>(PhantomData<T>);

impl<T: 'static> Locks for Fake<T> {
    type Lock<U: Send> = interleavings::Lock<U>;

    fn pause() {
        interleavings::pause();
    }
}

impl<T: Send + Sync + 'static> World for Fake<T> {
    type Thread = T;
    type Cpu = ();
}

/// With all the CPUs, but none of them has joined.
fn scheduler<T: Send + Sync + 'static>(cpus: usize) -> Scheduler<Fake<T>> {
    Scheduler::new(MS, cpus).unwrap()
}

/// xorshift64, enough to mix things up.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// What a thread does each time that it finishes the work it had.
#[derive(Clone, Copy, Debug)]
enum Habit {
    /// It always has more.
    Hog,
    /// Work, and then sleep, for these times.
    Sleeper(u64, u64),
    /// The same, for random times below these.
    Restless(u64, u64),
    /// Work this long, and end.
    Job(u64),
    /// The same, but another one like it takes over.
    Relay(u64),
    /// Work this long, wake up that thread, and a moment later, wait until it does the same.
    Turns(u64, usize),
}

struct Thread {
    id: ThreadId,
    share: ShareId,
    habit: Habit,
    left: u64,
    /// Time that it has really been running.
    got: u64,
    ready_since: Option<u64>,
    longest_wait: u64,
    alive: bool,
    /// How many times it has been seen in another CPU.
    moves: u32,
    cpu: usize,
    /// Of [`Habit::Turns`], once it has woken up the other one.
    is_leaving: bool,
}

struct Machine {
    scheduler: Scheduler<Fake<usize>>,
    places: Vec<Place>,
    now: u64,
    random: Random,
    threads: Vec<Thread>,
    /// What each CPU is really doing. It only changes when the CPU itself asks.
    doing: Vec<Option<usize>>,
    /// Interrupts on their way to each CPU: when they arrive.
    calls: Vec<Option<u64>>,
    /// How many of them were for another CPU.
    interrupts: usize,
    /// How late interrupts can be, as when this is a virtual machine and its host is busy.
    most_late: u64,
    /// The next one of each CPU.
    late: Vec<u64>,
    /// The CPU that does everything now.
    this: usize,
}

/// The clocks of two CPUs are not exactly the same, and each one reads its own before it has the lock.
const fn ahead(cpu: usize) -> u64 {
    [7000, 0, 10_000, 3000][cpu % 4]
}

impl Machine {
    fn new(places: &[Place]) -> Self {
        let scheduler = scheduler(places.len());
        for (cpu, place) in places.iter().enumerate() {
            scheduler.join(cpu, *place, (), 0, &mut |_| ());
        }
        Self {
            scheduler,
            places: places.to_vec(),
            now: 0,
            random: Random(0x1234_5678_9abc_def1),
            threads: vec![],
            doing: vec![None; places.len()],
            calls: vec![None; places.len()],
            interrupts: 0,
            most_late: 0,
            late: vec![0; places.len()],
            this: 0,
        }
    }

    fn add(&mut self, importance: Importance, habit: Habit) -> usize {
        self.add_in(ShareId::NONE, importance, habit)
    }

    /// So many threads that never stop, in a new group.
    fn group(&mut self, importance: Importance, count: usize) -> (ShareId, Vec<usize>) {
        let share = self.scheduler.add_share().unwrap();
        (share, (0..count).map(|_| self.add_in(share, importance, Habit::Hog)).collect())
    }

    fn add_in(&mut self, share: ShareId, importance: Importance, habit: Habit) -> usize {
        let number = self.threads.len();
        let id = self.scheduler.add(importance, share, number, 0).unwrap();
        let mut thread = Thread {
            id,
            share,
            habit,
            left: 0,
            got: 0,
            ready_since: None,
            longest_wait: 0,
            alive: true,
            moves: 0,
            cpu: 0,
            is_leaving: false,
        };
        thread.left = self.more_work(habit);
        self.threads.push(thread);
        self.wake(number);
        number
    }

    fn more_work(&mut self, habit: Habit) -> u64 {
        match habit {
            Habit::Hog => u64::MAX,
            Habit::Sleeper(work, _) | Habit::Job(work) | Habit::Relay(work) | Habit::Turns(work, _) => work,
            Habit::Restless(work, _) => 1 + self.random.below(work),
        }
    }

    fn wake(&mut self, number: usize) {
        let Some(Thread { id, .. }) = self.threads.get(number) else { return };
        let id = *id;
        let this = self.this;
        self.with(|scheduler, now, call| scheduler.wake(id, this, now, call));
    }

    fn set_importance(&mut self, number: usize, importance: Importance) {
        let id = self.threads[number].id;
        self.with(|scheduler, now, call| scheduler.set_importance(id, importance, now, call));
    }

    /// Runs something that may interrupt CPUs, which takes a while.
    fn with<R>(&mut self, f: impl FnOnce(&Scheduler<Fake<usize>>, u64, &mut dyn FnMut(usize)) -> R) -> R {
        let (calls, random, now) = (&mut self.calls, &mut self.random, self.now);
        let mut call = |cpu: usize| {
            self.interrupts += usize::from(cpu != self.this);
            let arrival = now + 1000 + random.below(20_000);
            calls[cpu] = Some(calls[cpu].map_or(arrival, |earlier| earlier.min(arrival)));
        };
        let result = f(&self.scheduler, now + ahead(self.this), &mut call);
        self.note_who_waits();
        result
    }

    fn decided(&mut self, cpu: usize) -> Option<usize> {
        let id = self.scheduler.look(cpu).running()?;
        Some(self.scheduler.with(id, |number| *number).expect("it exists"))
    }

    /// The CPU does what was decided for it.
    fn obey(&mut self, cpu: usize) {
        self.doing[cpu] = self.decided(cpu);
        self.late[cpu] = if self.most_late == 0 { 0 } else { self.random.below(self.most_late) };
        if let Some(thread) = self.doing[cpu] {
            let thread = &mut self.threads[thread];
            thread.moves += u32::from(core::mem::replace(&mut thread.cpu, cpu) != cpu);
        }
        let doing: Vec<_> = self.doing.iter().flatten().collect();
        assert_eq!(doing.iter().collect::<BTreeSet<_>>().len(), doing.len(), "in two CPUs: {doing:?}");
    }

    /// Threads that could run but have no CPU, checked after every decision. There can be one
    /// while a CPU is free only if another CPU has been called, to exchange their threads.
    fn note_who_waits(&mut self) {
        let cpus = self.places.len();
        let decided: Vec<_> = (0..cpus).map(|cpu| self.decided(cpu)).collect();
        let mut somebody_waits = false;
        let active = self.threads.iter_mut().enumerate().filter(|(_, t)| t.alive || t.ready_since.is_some());
        for (number, thread) in active {
            let waits = thread.alive && self.scheduler.is_ready(thread.id);
            assert!(!(waits && decided.contains(&Some(number))), "both waiting and running");
            somebody_waits |= waits;
            match (waits, thread.ready_since) {
                (true, None) => thread.ready_since = Some(self.now),
                (false, Some(since)) => {
                    thread.longest_wait = thread.longest_wait.max(self.now - since);
                    thread.ready_since = None;
                }
                _ => (),
            }
        }
        let idle = decided.iter().filter(|thread| thread.is_none()).count();
        let is_changing = self.calls.iter().any(Option::is_some);
        assert!(!somebody_waits || idle == 0 || is_changing, "{idle} CPUs do nothing while threads wait");
    }

    fn run_for(&mut self, time: u64) {
        let end = self.now + time;
        let mut at_once = 0;
        while self.now < end {
            let next_event = |cpu: usize| {
                let work_ends = self.doing[cpu].map(|t| self.now.saturating_add(self.threads[t].left));
                let interrupts =
                    [self.calls[cpu], self.scheduler.look(cpu).alarm()].into_iter().flatten().min();
                interrupts.map(|time| time + self.late[cpu]).into_iter().chain(work_ends).min()
            };
            let events = (0..self.places.len()).filter_map(|cpu| Some((next_event(cpu)?, cpu)));
            let (time, cpu) = events.min().unwrap_or((end, 0));
            let time = time.max(self.now);
            let passed = time.min(end) - self.now;
            for thread in self.doing.iter().flatten() {
                let thread = &mut self.threads[*thread];
                thread.got += passed;
                thread.left -= passed;
            }
            self.now += passed;
            at_once = if passed == 0 { at_once + 1 } else { 0 };
            assert!(at_once < 10_000, "the CPUs always have something to do before time goes on");
            if time >= end {
                break;
            }
            self.this = cpu;
            match self.doing[cpu] {
                Some(number) if self.threads[number].left == 0 => self.finish_work(cpu, number),
                _ => {
                    self.calls[cpu] = None;
                    self.with(|scheduler, now, call| drop(scheduler.update(cpu, now, call)));
                }
            }
            self.obey(cpu);
        }
        concurrent::check(&self.scheduler);
    }

    fn finish_work(&mut self, cpu: usize, number: usize) {
        let habit = self.threads[number].habit;
        // An interrupt could have arrived first, and this thread could have lost its CPU.
        if self.decided(cpu) != Some(number) {
            self.threads[number].left = 1;
            return self.with(|scheduler, now, call| drop(scheduler.update(cpu, now, call)));
        }
        self.threads[number].left = self.more_work(habit);
        let sleep = match habit {
            Habit::Sleeper(_, sleep) => sleep,
            Habit::Restless(_, sleep) => 1 + self.random.below(sleep),
            Habit::Job(_) | Habit::Relay(_) => {
                self.threads[number].alive = false;
                if matches!(habit, Habit::Relay(_)) {
                    self.add_in(self.threads[number].share, Normal, habit);
                }
                assert_eq!(self.with(|scheduler, now, call| scheduler.exit(cpu, now, call).0), number);
                return;
            }
            Habit::Turns(work, other) => {
                if self.threads[number].is_leaving {
                    self.threads[number].is_leaving = false;
                    self.with(|scheduler, now, call| drop(scheduler.block(cpu, None, now, call)));
                } else {
                    (self.threads[number].is_leaving, self.threads[number].left) = (true, work);
                    self.wake(other);
                }
                return;
            }
            Habit::Hog => unreachable!(),
        };
        self.with(|scheduler, now, call| drop(scheduler.block(cpu, Some(now + sleep), now, call)));
        assert_ne!(self.decided(cpu), Some(number));
    }

    fn got(&self, threads: &[usize]) -> Vec<u64> {
        threads.iter().map(|t| self.threads[*t].got).collect()
    }

    /// Kind of CPU where a thread is: `P` fast, `E` slow, lowercase if it shares the core.
    fn whereabouts(&self, thread: usize) -> char {
        let cpu = self.doing.iter().position(|t| *t == Some(thread)).expect("it is running");
        let place = self.places[cpu];
        let shares =
            |(other, p): (usize, &Place)| other != cpu && p.core == place.core && self.doing[other].is_some();
        let shared = self.places.iter().enumerate().any(shares);
        match (place.efficient, shared) {
            (false, false) => 'P',
            (false, true) => 'p',
            (true, false) => 'E',
            (true, true) => 'e',
        }
    }
}

/// Four equal cores that are two CPUs each. Their order is that of the laptop's firmware.
fn hp() -> Vec<Place> {
    (0..8).map(|cpu| Place { core: cpu % 4, efficient: false }).collect()
}

/// Four fast cores that are two CPUs each, and eight slow ones.
fn lenovo() -> Vec<Place> {
    let fast = (0..8).map(|cpu| Place { core: cpu / 2, efficient: false });
    fast.chain((8..16).map(|cpu| Place { core: cpu, efficient: true })).collect()
}

/// Cores without anything special.
fn equal(cpus: u32) -> Vec<Place> {
    (0..cpus).map(|core| Place { core, efficient: false }).collect()
}

fn spread(got: &[u64]) -> u64 {
    got.iter().max().unwrap() - got.iter().min().unwrap()
}

#[test]
fn threads_that_never_stop_share_the_cpus_fairly() {
    for (cpus, threads) in
        [(1, 1u32), (1, 2), (1, 7), (2, 3), (3, 4), (4, 5), (4, 6), (4, 7), (8, 20), (16, 17)]
    {
        let mut machine = Machine::new(&equal(cpus));
        let hogs: Vec<_> = (0..threads).map(|_| machine.add(Normal, Habit::Hog)).collect();
        machine.run_for(6_000 * MS);
        let got = machine.got(&hogs);
        assert!(spread(&got) <= 10 * MS, "{threads} threads in {cpus} CPUs: {got:?}");
        // Changing takes no time here, except for the interrupts at the beginning.
        assert!(got.iter().sum::<u64>() > (6_000 * u64::from(cpus) - 1) * MS);
        let longest = machine.threads.iter().map(|t| t.longest_wait).max().unwrap();
        let turns = u64::from(threads.div_ceil(cpus));
        assert!(longest <= turns * 4 * MS + 100_000, "{threads} in {cpus}: waited {} us", longest / 1000);
    }
}

#[test]
fn the_three_laptops_share_fairly_too() {
    for places in [hp(), lenovo()] {
        let mut machine = Machine::new(&places);
        let hogs: Vec<_> = (0..places.len() + 5).map(|_| machine.add(Normal, Habit::Hog)).collect();
        machine.run_for(6_000 * MS);
        let got = machine.got(&hogs);
        assert!(spread(&got) <= 10 * MS, "{got:?}");
        assert!(got.iter().sum::<u64>() > (6_000 * places.len() as u64 - 1) * MS);
    }
}

/// The checks inside the machine matter as much as those at the end.
#[test]
fn nobody_is_forgotten_whatever_the_threads_do() {
    for (seed, places) in [(1, equal(1)), (2, equal(2)), (3, equal(5)), (4, hp()), (5, lenovo())] {
        let mut machine = Machine::new(&places);
        machine.random = Random(seed);
        let hogs: Vec<_> = (0..places.len()).map(|_| machine.add(Normal, Habit::Hog)).collect();
        let shares = [0; 3].map(|_| machine.scheduler.add_share().unwrap());
        for number in 0..places.len() * 2 {
            let share = [ShareId::NONE, shares[0]][number % 2];
            machine.add_in(share, Normal, Habit::Restless(2 * MS, 8 * MS));
            machine.add_in(shares[number % 3], Background, Habit::Restless(5 * MS, 5 * MS));
        }
        for _ in 0..200 {
            let work = machine.random.below(20 * MS);
            let importance = if work.is_multiple_of(4) { Background } else { Normal };
            let share = [ShareId::NONE, shares[1], shares[2]][machine.random.below(3) as usize];
            machine.add_in(share, importance, Habit::Job(1 + work));
            let any = machine.random.below(machine.threads.len() as u64) as usize;
            if any >= hogs.len() {
                machine.set_importance(any, if work.is_multiple_of(3) { Background } else { Normal });
            }
            let pause = machine.random.below(40 * MS);
            machine.run_for(pause);
        }
        // Those in the background only get a small share of what is left, and those of a group have the
        // same as one of them alone.
        machine.run_for(if places.len() < 3 { 6_000 * MS } else { 1_000 * MS });
        let unfinished = machine.threads.iter().filter(|t| t.alive && matches!(t.habit, Habit::Job(_)));
        assert_eq!(unfinished.count(), 0);
        // In the background, all the threads of a group take turns for a small share of one CPU.
        let limit = [4_000, 2_000, 500][places.len().min(3) - 1] * MS;
        for (number, thread) in machine.threads.iter().enumerate() {
            let waits = thread.ready_since.map_or(0, |since| machine.now - since).max(thread.longest_wait);
            assert!(waits < limit, "seed {seed}: thread {number} waited {} ms", waits / MS);
        }
        let got = machine.got(&hogs);
        assert!(spread(&got) <= 30 * MS, "seed {seed}: {got:?}");
    }
}

#[test]
fn normal_threads_prefer_fast_cores_and_then_whole_ones() {
    let mut machine = Machine::new(&lenovo());
    let mut seen = std::string::String::new();
    for _ in 0..16 {
        let thread = machine.add(Normal, Habit::Hog);
        machine.run_for(MS);
        seen.push(machine.whereabouts(thread));
    }
    assert_eq!(seen, "PPPPEEEEEEEEpppp");

    let mut machine = Machine::new(&hp());
    let hogs: Vec<_> = (0..4).map(|_| machine.add(Normal, Habit::Hog)).collect();
    machine.run_for(MS);
    assert!(hogs.iter().all(|hog| machine.whereabouts(*hog) == 'P'));
}

#[test]
fn background_threads_prefer_efficient_cores() {
    let mut machine = Machine::new(&lenovo());
    let mut seen = std::string::String::new();
    for _ in 0..16 {
        let thread = machine.add(Background, Habit::Hog);
        machine.run_for(MS);
        seen.push(machine.whereabouts(thread));
    }
    assert_eq!(seen, "EEEEEEEEPPPPpppp");
}

/// Otherwise, a thread that started when the computer was busy would be slow for good.
#[test]
fn a_thread_moves_when_a_better_core_is_left_free() {
    for (places, before) in [(lenovo(), 'E'), (hp(), 'p')] {
        let mut machine = Machine::new(&places);
        for _ in 0..4 {
            machine.add(Normal, Habit::Job(50 * MS));
        }
        machine.run_for(MS);
        let hog = machine.add(Normal, Habit::Hog);
        machine.run_for(40 * MS);
        assert_eq!(machine.whereabouts(hog), before);
        machine.run_for(20 * MS);
        assert_eq!(machine.whereabouts(hog), 'P');
        // Only until the other CPU came for it.
        assert!(machine.threads[hog].longest_wait <= 21_000);
    }
    // But a background one stays where it uses less energy.
    let mut machine = Machine::new(&lenovo());
    machine.add(Normal, Habit::Job(50 * MS));
    let quiet = machine.add(Background, Habit::Hog);
    machine.run_for(100 * MS);
    assert_eq!(machine.whereabouts(quiet), 'E');
}

/// After a while with more threads than CPUs, any of them can be anywhere.
#[test]
fn two_threads_exchange_their_cores_if_both_gain() {
    let mut places = lenovo();
    places.truncate(9);
    places.drain(..7); // one CPU of each kind
    for work in 1..30 {
        let mut machine = Machine::new(&places);
        let quiet = machine.add(Background, Habit::Hog);
        machine.add(Background, Habit::Job(work * MS));
        machine.run_for(MS / 2);
        let hog = machine.add(Normal, Habit::Hog);
        machine.add(Normal, Habit::Job(work * MS / 3));
        machine.run_for(500 * MS);
        assert_eq!((machine.whereabouts(hog), machine.whereabouts(quiet)), ('P', 'E'), "{work}");
        let before = machine.got(&[hog, quiet]);
        machine.run_for(100 * MS);
        assert!(spread(&before) + 1000 >= spread(&machine.got(&[hog, quiet])), "they keep moving");
    }
}

/// A core that is free for a moment is not worth moving for.
#[test]
fn threads_do_not_move_for_a_short_pause() {
    let mut machine = Machine::new(&lenovo());
    let busy: Vec<_> = (0..4).map(|_| machine.add(Normal, Habit::Sleeper(3 * MS, MS / 5))).collect();
    machine.run_for(MS / 10);
    let hog = machine.add(Normal, Habit::Hog);
    for _ in 0..200 {
        machine.run_for(MS);
        assert_eq!(machine.whereabouts(hog), 'E');
    }
    assert!(machine.got(&busy).iter().all(|got| *got > 180 * MS));
}

/// But one that is free most of the time is, even if something keeps waking up there.
#[test]
fn a_thread_that_does_little_does_not_keep_a_fast_core() {
    let mut machine = Machine::new(&lenovo());
    let light = machine.add(Normal, Habit::Sleeper(MS / 10, 9 * MS / 10));
    let hogs = [0; 4].map(|_| machine.add(Normal, Habit::Hog));
    machine.run_for(MS / 10);
    assert_eq!(machine.whereabouts(hogs[3]), 'E');
    machine.run_for(10 * MS);
    for _ in 0..200 {
        machine.run_for(MS);
        assert!(hogs.iter().all(|hog| machine.whereabouts(*hog) == 'P'));
    }
    assert!(machine.got(&[light])[0] > 18 * MS);
}

#[test]
fn background_threads_only_get_a_small_share_when_cpus_are_scarce() {
    let mut machine = Machine::new(&equal(2));
    let quiet = [machine.add(Background, Habit::Hog), machine.add(Background, Habit::Hog)];
    machine.add(Normal, Habit::Job(10 * MS));
    machine.run_for(1000 * MS);
    assert!(machine.got(&quiet).iter().sum::<u64>() > 1989 * MS, "nobody else wanted them");

    let hogs = [0; 3].map(|_| machine.add(Normal, Habit::Hog));
    let before = machine.got(&quiet);
    machine.run_for(10_000 * MS);
    let got = machine.got(&hogs);
    assert!(spread(&got) <= 10 * MS, "{got:?}");
    for (quiet, before) in machine.got(&quiet).iter().zip(before) {
        // Fairly, 1/16 of what a normal one gets.
        let ratio = got[0] / (quiet - before);
        assert!((13..=19).contains(&ratio), "1/{ratio}");
    }
}

/// Somebody important waits for what it does, so it must be as if that one did it.
/// When the turn of one that has used too much ends, somebody else could always be there only for a moment.
#[test]
fn background_threads_do_not_get_ahead_because_of_short_ones() {
    let mut machine = Machine::new(&equal(4));
    machine.most_late = 20 * MS;
    let hogs = [(); 7].map(|()| machine.add(Normal, Habit::Hog));
    let quiet = [(); 2].map(|()| machine.add(Background, Habit::Hog));
    for sleep in [10 * MS, 5 * MS, MS, MS] {
        machine.add(Normal, Habit::Sleeper(20_000, sleep));
    }
    machine.run_for(60_000 * MS);
    let waits = [&hogs[..], &quiet].map(|threads| {
        threads.iter().map(|thread| machine.threads[*thread].longest_wait / MS).max().unwrap()
    });
    assert!(waits[0] <= 200 && waits[1] <= 1500, "{waits:?} ms");
}

#[test]
fn a_thread_can_become_important_at_any_moment() {
    let mut machine = Machine::new(&equal(2));
    let hogs = [0; 4].map(|_| machine.add(Normal, Habit::Hog));
    let quiet = machine.add(Background, Habit::Hog);
    machine.run_for(1000 * MS);
    for round in 0..20 {
        // Sometimes it is waiting and sometimes it is running.
        machine.run_for(37 * MS);
        machine.threads[quiet].longest_wait = 0;
        machine.threads[quiet].ready_since = machine.threads[quiet].ready_since.map(|_| machine.now);
        let before = machine.got(&[quiet])[0];
        machine.set_importance(quiet, Normal);
        machine.run_for(100 * MS);
        let (got, wait) = (machine.got(&[quiet])[0] - before, machine.threads[quiet].longest_wait);
        assert!((35 * MS..=45 * MS).contains(&got), "round {round}: {} ms", got / MS);
        // It can be the first of the five to have its turn, and the last one the next time.
        assert!(wait <= 12 * MS, "round {round}: it waited {} ms", wait / MS);

        let before = machine.got(&[quiet])[0];
        machine.set_importance(quiet, Background);
        machine.run_for(400 * MS);
        let got = machine.got(&[quiet])[0] - before;
        assert!((5 * MS..=30 * MS).contains(&got), "round {round}: {} ms", got / MS);
    }
    let got = machine.got(&hogs);
    assert!(spread(&got) <= 10 * MS, "{got:?}");
}

#[test]
fn a_thread_that_becomes_important_goes_to_a_better_core() {
    let mut machine = Machine::new(&lenovo());
    let quiet = machine.add(Background, Habit::Hog);
    machine.run_for(20 * MS);
    assert_eq!(machine.whereabouts(quiet), 'E');
    machine.set_importance(quiet, Normal);
    machine.run_for(MS);
    assert_eq!(machine.whereabouts(quiet), 'P');
    machine.set_importance(quiet, Background);
    machine.run_for(MS);
    assert_eq!(machine.whereabouts(quiet), 'E');
}

/// A new thread must not pay for the time when the others had enough, nor charge for it.
#[test]
fn time_that_nobody_else_wanted_is_free() {
    let mut machine = Machine::new(&equal(2));
    // Before that, they were scarce for a while.
    let jobs = [0; 3].map(|_| machine.add(Normal, Habit::Job(20 * MS)));
    machine.run_for(50 * MS);
    assert!(jobs.iter().all(|job| !machine.threads[*job].alive));
    let old = [machine.add(Normal, Habit::Hog), machine.add(Normal, Habit::Hog)];
    machine.run_for(10_000 * MS);
    let before = machine.got(&old);
    let new = machine.add(Normal, Habit::Hog);
    machine.run_for(90 * MS);
    let got = [machine.got(&old)[0] - before[0], machine.got(&old)[1] - before[1], machine.got(&[new])[0]];
    assert!(got.iter().all(|got| got.abs_diff(60 * MS) <= 6 * MS), "{got:?}");
}

/// More CPU than one is of no use to a thread, so it cannot save it for later.
#[test]
fn a_thread_cannot_save_up_what_it_could_not_use() {
    let mut machine = Machine::new(&equal(2));
    let hog = machine.add(Normal, Habit::Hog);
    for _ in 0..3 {
        machine.add(Background, Habit::Hog);
    }
    machine.run_for(10_000 * MS);
    assert!(machine.got(&[hog])[0] > 9_900 * MS);
    let new = [machine.add(Normal, Habit::Hog), machine.add(Normal, Habit::Hog)];
    let before = machine.got(&[hog])[0];
    machine.run_for(300 * MS);
    let got = [machine.got(&[hog])[0] - before, machine.got(&new)[0], machine.got(&new)[1]];
    assert!(spread(&got) <= 10 * MS, "{got:?}");
}

#[test]
fn threads_that_sleep_a_lot_run_as_soon_as_they_wake_up() {
    // Those that wake up at once, perhaps where they all were the last time.
    for count in 1..=4 {
        let mut machine = Machine::new(&equal(4));
        for _ in 0..12 {
            machine.add(Normal, Habit::Hog);
        }
        let sleepers: Vec<_> =
            (0..count).map(|_| machine.add(Normal, Habit::Sleeper(MS / 2, 20 * MS))).collect();
        machine.run_for(1000 * MS); // the hogs are in the middle of their turns by now
        machine.threads.iter_mut().for_each(|thread| thread.longest_wait = 0);
        machine.run_for(5_000 * MS);
        for sleeper in sleepers {
            let Thread { longest_wait, got, .. } = machine.threads[sleeper];
            assert!(longest_wait <= MS / 10, "{count}: it waited {} us", longest_wait / 1000);
            assert!(got > 125 * MS);
        }
    }
}

/// Sleeping for a moment must not be a way to get more than the others.
#[test]
fn short_pauses_are_not_rewarded() {
    let mut machine = Machine::new(&equal(1));
    let honest = machine.add(Normal, Habit::Hog);
    let clever = machine.add(Normal, Habit::Sleeper(29 * MS / 10, 1000));
    machine.run_for(10_000 * MS);
    let got = machine.got(&[honest, clever]);
    assert!(got[0] > 4_500 * MS && got[1] <= got[0] * 105 / 100, "{got:?}");
}

/// Nor ending, and leaving the rest of the work to a new thread, as many tools do.
#[test]
fn many_short_threads_do_not_stop_a_long_one() {
    for work in [MS / 10, MS, 10 * MS] {
        let mut machine = Machine::new(&equal(1));
        machine.add(Normal, Habit::Relay(work));
        let hog = machine.add(Normal, Habit::Hog);
        machine.run_for(3_000 * MS);
        let got = machine.got(&[hog])[0] / MS;
        assert!((1_300..2_950).contains(&got), "with threads of {} us, {got} ms", work / 1000);
    }
}

/// A new thread owes a turn, but only one. This is what a program that starts others feels.
#[test]
fn a_new_thread_starts_soon() {
    let mut machine = Machine::new(&equal(4));
    for _ in 0..7 {
        machine.add(Normal, Habit::Hog);
    }
    for _ in 0..2 {
        machine.add(Background, Habit::Hog);
    }
    for _ in 0..100 {
        let job = machine.add(Normal, Habit::Job(MS));
        let start = machine.now;
        while machine.threads[job].alive {
            machine.run_for(MS);
            assert!(machine.now - start < 30 * MS, "it does not end");
        }
        machine.run_for(5 * MS);
    }
}

#[test]
fn a_thread_comes_back_to_the_same_cpu_if_it_can() {
    let mut machine = Machine::new(&hp());
    let sleepers = [0; 3].map(|_| machine.add(Normal, Habit::Restless(MS, 3 * MS)));
    machine.run_for(MS / 10);
    let ids = sleepers.map(|sleeper| machine.threads[sleeper].id);
    let cpus = |machine: &Machine| ids.map(|id| machine.scheduler.find(id).unwrap().number);
    let first = cpus(&machine);
    for _ in 0..500 {
        machine.run_for(MS);
        assert_eq!(cpus(&machine), first);
    }
}

/// The one that has just been woken up does not need another CPU: it is going to have that one at once.
#[test]
fn two_threads_that_take_turns_stay_together() {
    for (hogs, quiet) in [(1, 0), (3, 0), (1, 2), (3, 5)] {
        let mut machine = Machine::new(&equal(2));
        for _ in 0..hogs {
            machine.add(Normal, Habit::Hog);
        }
        for _ in 0..quiet {
            machine.add(Background, Habit::Hog);
        }
        let first = machine.threads.len();
        // The second one cannot be woken up before it exists.
        let pair = [first + 1, first].map(|other| machine.add(Normal, Habit::Turns(1000, other)));
        machine.run_for(300 * MS);
        for thread in pair.map(|number| &machine.threads[number]) {
            assert!(thread.got > 100 * MS, "{hogs}, {quiet}: {} ms", thread.got / MS);
            // Sometimes they have to, to be fair with the others.
            assert!(thread.moves <= 100, "{hogs}, {quiet}: {} moves", thread.moves);
        }
    }
}

/// They do not need each other's CPUs, so they must not interrupt them.
#[test]
fn as_many_pairs_as_cpus_do_not_need_interrupts() {
    for (cpus, pairs) in [(1, 1), (2, 2), (4, 4), (16, 16), (4, 6)] {
        let mut machine = Machine::new(&equal(cpus));
        for _ in 0..pairs {
            let next = machine.threads.len();
            let _ = [next + 1, next].map(|other| machine.add(Normal, Habit::Turns(1000, other)));
        }
        machine.run_for(5 * MS);
        machine.interrupts = 0;
        machine.run_for(10 * MS);
        assert!(machine.interrupts <= 10, "{pairs} in {cpus}: {} interrupts", machine.interrupts);
    }
}

/// Two that sleep a lot wake up where they were, one after the other. The CPU of the second one runs the
/// first one, but the other CPU runs something that deserves it less.
#[test]
fn a_thread_that_wakes_up_goes_where_it_is_worth_more() {
    let scheduler = scheduler(2);
    let join = |cpu| drop(scheduler.join(cpu, equal(2)[cpu], (), 0, &mut |_| ()));
    let wake_up_at = [58 * MS, 58 * MS + 1];
    join(0);
    let sleepers = wake_up_at.map(|until| {
        let sleeper = scheduler.add(Normal, ShareId::NONE, (), 0).unwrap();
        scheduler.wake(sleeper, 0, 0, &mut |_| ());
        scheduler.block(0, Some(until), 0, &mut |_| ());
        sleeper
    });
    join(1);
    for cpu in [0, 1, 0] {
        let hog = scheduler.add(Normal, ShareId::NONE, (), cpu).unwrap();
        scheduler.wake(hog, cpu, 0, &mut |_| ());
    }
    for turn in 1..20 {
        for cpu in 0..2 {
            scheduler.update(cpu, turn * 3 * MS, &mut |_| ());
        }
    }
    let mut called = vec![];
    for now in wake_up_at {
        scheduler.update(0, now, &mut |cpu| called.push(cpu));
    }
    assert_eq!(called, [1]);
    scheduler.update(1, wake_up_at[1], &mut |_| ());
    assert_eq!([0, 1].map(|cpu| running(&scheduler, cpu)), sleepers.map(Some));
}

/// Whoever made it important is waiting for it.
#[test]
fn a_waiting_thread_that_becomes_important_runs_at_once() {
    let scheduler = scheduler(1);
    scheduler.join(0, equal(1)[0], (), 0, &mut |_| ());
    let [hog, quiet] = [0; 2].map(|_| scheduler.add(Background, ShareId::NONE, (), 0).unwrap());
    for id in [hog, quiet] {
        scheduler.wake(id, 0, 0, &mut |_| ());
    }
    assert_eq!((running(&scheduler, 0), scheduler.is_ready(quiet)), (Some(hog), true));
    let mut called = vec![];
    scheduler.set_importance(quiet, Normal, MS, &mut |cpu| called.push(cpu));
    assert_eq!(called, [0]);
    scheduler.update(0, MS + 1000, &mut |_| ());
    assert_eq!(running(&scheduler, 0), Some(quiet));
}

/// How much of a CPU each one has had, in hundredths.
fn hundredths(machine: &mut Machine, groups: &[&[usize]], time: u64) -> Vec<u64> {
    let total = |machine: &Machine| groups.iter().map(|g| machine.got(g).iter().sum::<u64>()).collect();
    let before: Vec<u64> = total(machine);
    machine.run_for(time);
    let after: Vec<u64> = total(machine);
    after.iter().zip(before).map(|(after, before)| (after - before) * 100 / time).collect()
}

/// They compete as one thread for each CPU, however many they are.
#[test]
fn a_group_does_not_get_more_for_having_more_threads() {
    // The CPUs, the threads of each group, and what each one must get.
    let cases: [(u32, &[usize], &[u64]); 8] = [
        (1, &[100, 1], &[50, 50]),
        (1, &[40, 4, 10], &[33, 33, 33]),
        (2, &[100, 1], &[133, 67]),
        (4, &[300, 1], &[320, 80]),
        (4, &[200, 8], &[200, 200]),
        (4, &[100, 2, 1], &[229, 114, 57]),
        // With fewer threads than CPUs, it is as if there were no groups.
        (4, &[3, 2], &[240, 160]),
        (8, &[7, 7, 7], &[267, 267, 267]),
    ];
    for (cpus, groups, expected) in cases {
        for is_first_alone in [false, true] {
            let mut machine = Machine::new(&equal(cpus));
            let mut threads: Vec<_> =
                groups.iter().skip(1).map(|count| machine.group(Normal, *count).1).collect();
            // It is the same for threads that are in no group, if there are few.
            if is_first_alone && groups[1..].iter().all(|count| *count <= cpus as usize) {
                machine = Machine::new(&equal(cpus));
                threads = groups[1..]
                    .iter()
                    .map(|count| (0..*count).map(|_| machine.add(Normal, Habit::Hog)).collect())
                    .collect();
            }
            machine.run_for(100 * MS);
            // This one comes later, all at once.
            threads.insert(0, machine.group(Normal, groups[0]).1);
            machine.run_for(300 * MS);
            let threads: Vec<&[usize]> = threads.iter().map(|group| &group[..]).collect();
            let got = hundredths(&mut machine, &threads, 3_000 * MS);
            let is_right = got.iter().zip(expected).all(|(got, right)| got.abs_diff(*right) <= 3);
            assert!(is_right, "{groups:?} in {cpus} CPUs: {got:?}, and not {expected:?}");
        }
    }
}

#[test]
fn the_threads_of_a_group_share_what_it_gets() {
    for (places, count) in [(equal(1), 10), (equal(4), 30), (hp(), 40), (lenovo(), 50)] {
        let mut machine = Machine::new(&places);
        let (_, many) = machine.group(Normal, count);
        machine.group(Normal, 3);
        machine.run_for(6_000 * MS);
        let got = machine.got(&many);
        assert!(spread(&got) <= 15 * MS, "{count} in {}: {got:?}", places.len());
    }
}

/// Each one ends before it has paid for its time, but the group pays.
#[test]
fn many_short_threads_in_a_row_do_not_give_a_group_more() {
    for (cpus, work) in [(1, MS / 10), (1, MS), (4, MS / 10), (4, MS), (4, 5 * MS)] {
        let mut machine = Machine::new(&equal(cpus));
        let share = machine.scheduler.add_share().unwrap();
        for _ in 0..5 * cpus {
            machine.add_in(share, Normal, Habit::Relay(work));
        }
        let (_, alone) = machine.group(Normal, 1);
        machine.run_for(300 * MS);
        let got = hundredths(&mut machine, &[&alone], 2_000 * MS)[0];
        let fair = 100 * u64::from(cpus) / (u64::from(cpus) + 1);
        assert!(got.abs_diff(fair) <= 5, "with threads of {} us in {cpus}: {got} of {fair}", work / 1000);
    }
}

/// Neither in its own group nor in another one.
#[test]
fn threads_that_sleep_a_lot_do_not_notice_a_big_group() {
    let mut machine = Machine::new(&equal(4));
    let (busy, _) = machine.group(Normal, 100);
    let (other, _) = machine.group(Normal, 0);
    let sleepers = [busy, other, ShareId::NONE]
        .map(|share| machine.add_in(share, Normal, Habit::Sleeper(MS / 2, 20 * MS)));
    machine.run_for(1_000 * MS);
    machine.threads.iter_mut().for_each(|thread| thread.longest_wait = 0);
    machine.run_for(5_000 * MS);
    for sleeper in sleepers {
        let Thread { longest_wait, got, .. } = machine.threads[sleeper];
        assert!(longest_wait <= 2 * MS, "{sleeper}: it waited {} us", longest_wait / 1000);
        assert!(got > 125 * MS);
    }
}

/// What a group does in the background is not a reason for the rest of it to wait.
#[test]
fn the_background_of_a_group_counts_apart() {
    let mut machine = Machine::new(&equal(2));
    let (share, quiet) = machine.group(Background, 50);
    let normal = [0; 2].map(|_| machine.add_in(share, Normal, Habit::Hog));
    let (_, other) = machine.group(Normal, 2);
    let (_, other_quiet) = machine.group(Background, 2);
    machine.run_for(2_000 * MS);
    let got = hundredths(&mut machine, &[&normal, &other, &quiet, &other_quiet], 20_000 * MS);
    assert!(got[0].abs_diff(got[1]) <= 3, "{got:?}");
    assert!(got[2].abs_diff(got[3]) <= 2, "{got:?}");
    let ratio = got[0] / got[2];
    assert!((12..=20).contains(&ratio), "{got:?}");
}

/// Those that become important join the rest of their group, and leave it later.
#[test]
fn the_threads_of_a_group_can_change_their_importance() {
    let mut machine = Machine::new(&equal(2));
    let (_, many) = machine.group(Background, 20);
    let (_, alone) = machine.group(Normal, 1);
    machine.run_for(100 * MS);
    for round in 0..20 {
        for (index, thread) in many.iter().enumerate() {
            machine.set_importance(*thread, if (index + round) % 4 == 0 { Background } else { Normal });
            machine.run_for(machine.now % 3 * MS / 3);
        }
        let got = hundredths(&mut machine, &[&alone], 200 * MS)[0];
        assert!((60..=75).contains(&got), "round {round}: {got}");
    }
    many.iter().for_each(|thread| machine.set_importance(*thread, Background));
    machine.run_for(100 * MS);
    let got = hundredths(&mut machine, &[&alone], 1_000 * MS)[0];
    assert!(got > 97, "{got}");
}

/// A group that did nothing for long is not owed for it, nor pays for the time that nobody wanted.
#[test]
fn a_group_cannot_save_up_what_it_did_not_use() {
    let mut machine = Machine::new(&equal(2));
    let (_, old) = machine.group(Normal, 2);
    let (late, _) = machine.group(Normal, 0);
    machine.run_for(10_000 * MS);
    let new: Vec<_> = (0..20).map(|_| machine.add_in(late, Normal, Habit::Hog)).collect();
    let got = hundredths(&mut machine, &[&old, &new], 300 * MS);
    assert!(got[0].abs_diff(got[1]) <= 8, "{got:?}");
}

#[test]
fn a_group_leaves_its_place_to_another_one() {
    let scheduler = scheduler::<()>(1);
    scheduler.join(0, equal(1)[0], (), 0, &mut |_| ());
    let first = scheduler.add_share().unwrap();
    let free = scheduler.shares.free();
    let thread = scheduler.add(Normal, first, (), 0).unwrap();
    scheduler.remove_share(first);
    assert_eq!(scheduler.shares.free(), free, "it still has a thread");
    scheduler.wake(thread, 0, 0, &mut |_| ());
    scheduler.exit(0, 50 * MS, &mut |_| ());
    assert_eq!(scheduler.shares.free(), free + 1);
    // More than there is room for at first, twice.
    for _ in 0..2 {
        let shares: Vec<_> = (0..300).map(|_| scheduler.add_share().unwrap()).collect();
        assert_eq!(shares.iter().map(|share| format!("{share:?}")).collect::<BTreeSet<_>>().len(), 300);
        shares.into_iter().for_each(|share| scheduler.remove_share(share));
    }
}

/// Whatever comes and goes, and from any place.
#[test]
fn a_queue_always_gives_the_lowest_one() {
    let threads: Threads<()> = Threads(Growing::new());
    threads.0.grow(|| Slot { cpu: AtomicU32::new(0), thread: Shared::new(super::Thread::new()) }).unwrap();
    let mut key = Key::new();
    let count = threads.0.next().start as u32;
    (0..count).for_each(|thread| _ = threads.slot(thread).thread.give(&mut key));
    for seed in 1..=200 {
        let mut random = Random(seed);
        let (mut queue, mut expected) = (Queue::default(), BTreeSet::new());
        let mut orders = vec![None; count as usize];
        // Some times with many equal ones, and in the order in which they come.
        let limit = [2, 50, u64::MAX][seed as usize % 3];
        for step in 0..1000 {
            let thread = random.below(count.into()) as u32;
            let leaving = if random.below(3) == 0 { queue.first().map(|(_, first)| first) } else { None };
            let thread = leaving.unwrap_or(thread);
            match orders[thread as usize].take() {
                Some(order) => {
                    queue.remove(&threads, &mut key, thread);
                    assert!(expected.remove(&(order, thread)));
                }
                None => {
                    let order = if seed % 5 == 0 { step } else { random.below(limit) };
                    queue.add(&threads, &mut key, thread, order);
                    orders[thread as usize] = Some(order);
                    expected.insert((order, thread));
                }
            }
            let found = queue.check(&threads, &mut key);
            assert_eq!(found.into_iter().collect::<BTreeSet<_>>(), expected);
            assert_eq!(queue.first().map(|(order, _)| order), expected.first().map(|(order, _)| *order));
        }
    }
}

/// What a CPU must be doing.
fn running<T: Send + Sync + 'static>(scheduler: &Scheduler<Fake<T>>, cpu: usize) -> Option<ThreadId> {
    scheduler.look(cpu).running()
}

/// Whether the thread of the first CPU does, instead of going on.
fn blocks<T: Send + Sync + 'static>(scheduler: &Scheduler<Fake<T>>, until: Option<u64>, now: u64) -> bool {
    let before = running(scheduler, 0);
    scheduler.block(0, until, now, &mut |_| ()).running() != before
}

/// The clock of the first CPU is behind that of the one that gives it something to do.
#[test]
fn a_thread_can_end_before_it_started() {
    let scheduler = scheduler(2);
    for (cpu, place) in equal(2).into_iter().enumerate() {
        scheduler.join(cpu, place, (), 0, &mut |_| ());
    }
    let id = scheduler.add(Normal, ShareId::NONE, (), 0).unwrap();
    for round in 1..10 {
        let mut called = vec![];
        scheduler.wake(id, 1, round * 10_000, &mut |cpu| called.push(cpu));
        assert_eq!((called, running(&scheduler, 0)), (vec![0], Some(id)));
        scheduler.update(0, round * 10_000 - 7000, &mut |_| ());
        assert!(blocks(&scheduler, None, round * 10_000 - 5000));
    }
}

/// Being interrupted once does not protect a CPU from the next time.
#[test]
fn a_cpu_can_be_called_again() {
    let scheduler = scheduler(1);
    let hog = scheduler.add(Normal, ShareId::NONE, (), 0).unwrap();
    scheduler.join(0, equal(1)[0], (), 0, &mut |_| ());
    scheduler.wake(hog, 0, 0, &mut |_| ());
    let other = scheduler.add(Normal, ShareId::NONE, (), 0).unwrap();
    scheduler.wake(other, 0, 0, &mut |_| ());
    let mut now = 0;
    for round in 0..10 {
        while running(&scheduler, 0) != Some(other) {
            now += 3 * MS;
            scheduler.update(0, now, &mut |_| ());
        }
        assert!(blocks(&scheduler, None, now));
        now += 20 * MS;
        scheduler.update(0, now, &mut |_| ());
        // Somebody else needs the CPU for a while, so that there is something to owe.
        let mut called = 0;
        scheduler.wake(other, 0, now, &mut |_| called += 1);
        assert_eq!(called, 1, "round {round}");
        now += MS / 100;
        scheduler.update(0, now, &mut |_| ());
        assert_eq!(running(&scheduler, 0), Some(other), "round {round}");
    }
}

/// The thread that wakes another one up does not know whether that one is asleep yet.
#[test]
fn a_wake_up_that_comes_too_early_is_not_lost() {
    let mut called = vec![];
    let scheduler = scheduler(1);
    scheduler.join(0, equal(1)[0], (), 0, &mut |_| ());
    let id = scheduler.add(Normal, ShareId::NONE, 'a', 0).unwrap();
    assert_eq!(running(&scheduler, 0), None);
    scheduler.wake(id, 0, 0, &mut |cpu| called.push(cpu));
    assert_eq!((running(&scheduler, 0), &called[..]), (Some(id), &[0][..]));
    scheduler.wake(id, 0, 1, &mut |_| panic!("it is awake"));
    scheduler.wake(id, 0, 2, &mut |_| panic!("it is awake"));
    assert!(!blocks(&scheduler, None, 3), "it was told to go on");
    assert_eq!(running(&scheduler, 0), Some(id));
    assert!(blocks(&scheduler, None, 4), "but only once");
    assert_eq!(running(&scheduler, 0), None);
    scheduler.wake(id, 0, 5, &mut |_| ());
    assert_eq!(running(&scheduler, 0), Some(id));
}

#[test]
fn sleeping_ends_on_time_or_when_somebody_says_so() {
    let scheduler = scheduler(1);
    scheduler.join(0, equal(1)[0], (), 0, &mut |_| ());
    let id = scheduler.add(Normal, ShareId::NONE, 'a', 0).unwrap();
    scheduler.wake(id, 0, 0, &mut |_| ());
    assert!(!blocks(&scheduler, Some(100), 100), "it is already time");
    assert!(blocks(&scheduler, Some(200), 100));
    assert_eq!((running(&scheduler, 0), scheduler.look(0).alarm()), (None, Some(200)));
    scheduler.update(0, 199, &mut |_| ());
    assert_eq!((running(&scheduler, 0), scheduler.look(0).alarm()), (None, Some(200)));
    scheduler.update(0, 200, &mut |_| ());
    assert_eq!(running(&scheduler, 0), Some(id));

    assert!(blocks(&scheduler, Some(MS), 300));
    scheduler.wake(id, 0, 400, &mut |_| ());
    assert_eq!(running(&scheduler, 0), Some(id));
    // The time that it was going to sleep until has been forgotten.
    assert!(blocks(&scheduler, None, 500));
    assert_eq!(scheduler.look(0).alarm(), None);
    scheduler.update(0, 2 * MS, &mut |_| ());
    assert_eq!(running(&scheduler, 0), None);
}

#[test]
fn a_thread_that_ended_is_not_mistaken_for_a_new_one() {
    let scheduler = scheduler(1);
    scheduler.join(0, equal(1)[0], (), 0, &mut |_| ());
    let old = scheduler.add(Normal, ShareId::NONE, 'a', 0).unwrap();
    scheduler.wake(old, 0, 0, &mut |_| ());
    assert_eq!(scheduler.exit(0, 1, &mut |_| ()).0, 'a');
    assert_eq!((running(&scheduler, 0), scheduler.with(old, |data| *data)), (None, None));
    let new = scheduler.add(Normal, ShareId::NONE, 'b', 0).unwrap();
    assert_ne!(old, new);
    scheduler.wake(old, 0, 2, &mut |_| panic!("it does not exist"));
    assert_eq!((running(&scheduler, 0), scheduler.with(old, |data| *data)), (None, None));
    assert_eq!(scheduler.with(new, |data| *data), Some('b'));
    assert!(!scheduler.is_ready(new) && !scheduler.is_ready(old));
}

/// CPUs join while the system starts, and some numbers may be missing.
#[test]
fn only_the_cpus_that_have_joined_are_used() {
    let scheduler = scheduler(10);
    let ids = [0; 3].map(|_| scheduler.add(Normal, ShareId::NONE, (), 0).unwrap());
    for id in ids {
        scheduler.wake(id, 0, 0, &mut |_| panic!("there is nobody"));
    }
    assert!(ids.iter().all(|id| scheduler.is_ready(*id)));
    scheduler.join(3, equal(4)[3], (), 10, &mut |_| ());
    assert!(running(&scheduler, 3).is_some());
    scheduler.join(1, equal(4)[1], (), 20, &mut |_| ());
    assert!(running(&scheduler, 1).is_some());
    assert_eq!((running(&scheduler, 0), running(&scheduler, 2), running(&scheduler, 9)), (None, None, None));
    assert_eq!(ids.iter().filter(|id| scheduler.is_ready(**id)).count(), 1);
}
