//! A computer without hardware: the time passes as fast as the events can be handled.

extern crate std;
use super::Importance::{Background, Normal};
use super::*;
use std::collections::BTreeSet;
use std::{vec, vec::Vec};

const MS: u64 = 1_000_000;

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
}

struct Thread {
    id: ThreadId,
    habit: Habit,
    left: u64,
    /// Time that it has really been running.
    got: u64,
    ready_since: Option<u64>,
    longest_wait: u64,
    alive: bool,
}

struct Machine {
    scheduler: Scheduler<usize>,
    places: Vec<Place>,
    now: u64,
    random: Random,
    threads: Vec<Thread>,
    /// What each CPU is really doing. It only changes when the CPU itself asks.
    doing: Vec<Option<usize>>,
    /// Interrupts on their way to each CPU: when they arrive.
    calls: Vec<Option<u64>>,
}

impl Machine {
    fn new(places: &[Place]) -> Self {
        let mut scheduler = Scheduler::new(MS);
        for (cpu, place) in places.iter().enumerate() {
            scheduler.join(cpu, *place, 0).unwrap();
        }
        Self {
            scheduler,
            places: places.to_vec(),
            now: 0,
            random: Random(0x1234_5678_9abc_def1),
            threads: vec![],
            doing: vec![None; places.len()],
            calls: vec![None; places.len()],
        }
    }

    fn add(&mut self, importance: Importance, habit: Habit) -> usize {
        let number = self.threads.len();
        let id = self.scheduler.add(importance, number).unwrap();
        let mut thread =
            Thread { id, habit, left: 0, got: 0, ready_since: None, longest_wait: 0, alive: true };
        thread.left = self.more_work(habit);
        self.threads.push(thread);
        self.wake(number);
        number
    }

    fn more_work(&mut self, habit: Habit) -> u64 {
        match habit {
            Habit::Hog => u64::MAX,
            Habit::Sleeper(work, _) | Habit::Job(work) | Habit::Relay(work) => work,
            Habit::Restless(work, _) => 1 + self.random.below(work),
        }
    }

    fn wake(&mut self, number: usize) {
        let id = self.threads[number].id;
        self.with(|scheduler, now, call| scheduler.wake(id, now, call));
    }

    fn set_importance(&mut self, number: usize, importance: Importance) {
        let id = self.threads[number].id;
        self.with(|scheduler, now, call| scheduler.set_importance(id, importance, now, call));
    }

    /// Runs something that may interrupt CPUs, which takes a while.
    fn with<R>(&mut self, f: impl FnOnce(&mut Scheduler<usize>, u64, &mut dyn FnMut(usize)) -> R) -> R {
        let (calls, random, now) = (&mut self.calls, &mut self.random, self.now);
        let mut call = |cpu: usize| {
            let arrival = now + 1000 + random.below(20_000);
            calls[cpu] = Some(calls[cpu].map_or(arrival, |earlier| earlier.min(arrival)));
        };
        let result = f(&mut self.scheduler, now, &mut call);
        self.note_who_waits();
        result
    }

    fn decided(&mut self, cpu: usize) -> Option<usize> {
        let id = self.scheduler.running(cpu)?;
        Some(*self.scheduler.get_mut(id).expect("it exists"))
    }

    /// The CPU does what was decided for it.
    fn obey(&mut self, cpu: usize) {
        self.doing[cpu] = self.decided(cpu);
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
        while self.now < end {
            let next_event = |cpu: usize| {
                let work_ends = self.doing[cpu].map(|t| self.now.saturating_add(self.threads[t].left));
                [self.calls[cpu], self.scheduler.alarm(cpu), work_ends].into_iter().flatten().min()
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
            if time >= end {
                break;
            }
            match self.doing[cpu] {
                Some(number) if self.threads[number].left == 0 => self.finish_work(cpu, number),
                _ => {
                    self.calls[cpu] = None;
                    self.with(|scheduler, now, call| scheduler.update(cpu, now, call));
                }
            }
            self.obey(cpu);
        }
    }

    fn finish_work(&mut self, cpu: usize, number: usize) {
        let habit = self.threads[number].habit;
        // An interrupt could have arrived first, and this thread could have lost its CPU.
        if self.decided(cpu) != Some(number) {
            self.threads[number].left = 1;
            return self.with(|scheduler, now, call| scheduler.update(cpu, now, call));
        }
        self.threads[number].left = self.more_work(habit);
        let sleep = match habit {
            Habit::Sleeper(_, sleep) => sleep,
            Habit::Restless(_, sleep) => 1 + self.random.below(sleep),
            Habit::Job(_) | Habit::Relay(_) => {
                self.threads[number].alive = false;
                if matches!(habit, Habit::Relay(_)) {
                    self.add(Normal, habit);
                }
                assert_eq!(self.with(|scheduler, now, _| scheduler.exit(cpu, now)), number);
                return;
            }
            Habit::Hog => unreachable!(),
        };
        assert!(self.with(|scheduler, now, _| scheduler.block(cpu, Some(now + sleep), now)));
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
        assert!(longest <= turns * 4 * MS, "{threads} in {cpus}: waited {} us", longest / 1000);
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
        for _ in 0..places.len() * 2 {
            machine.add(Normal, Habit::Restless(2 * MS, 8 * MS));
            machine.add(Background, Habit::Restless(5 * MS, 5 * MS));
        }
        for _ in 0..200 {
            let work = machine.random.below(20 * MS);
            let importance = if work.is_multiple_of(4) { Background } else { Normal };
            machine.add(importance, Habit::Job(1 + work));
            let any = machine.random.below(machine.threads.len() as u64) as usize;
            if any >= hogs.len() {
                machine.set_importance(any, if work.is_multiple_of(3) { Background } else { Normal });
            }
            let pause = machine.random.below(40 * MS);
            machine.run_for(pause);
        }
        // Those in the background only get a small share of what is left.
        machine.run_for(if places.len() < 3 { 3_000 * MS } else { 1_000 * MS });
        let unfinished = machine.threads.iter().filter(|t| t.alive && matches!(t.habit, Habit::Job(_)));
        assert_eq!(unfinished.count(), 0);
        for (number, thread) in machine.threads.iter().enumerate() {
            let waits = thread.ready_since.map_or(0, |since| machine.now - since).max(thread.longest_wait);
            assert!(waits < 1000 * MS, "seed {seed}: thread {number} waited {} ms", waits / MS);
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
        assert!(machine.threads[hog].longest_wait == 0);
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
        assert!(wait <= 10 * MS, "round {round}: it waited {} ms", wait / MS);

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
fn a_thread_that_sleeps_a_lot_runs_as_soon_as_it_wakes_up() {
    let mut machine = Machine::new(&equal(4));
    for _ in 0..12 {
        machine.add(Normal, Habit::Hog);
    }
    let sleeper = machine.add(Normal, Habit::Sleeper(MS / 10, 20 * MS));
    machine.run_for(1000 * MS); // the hogs are in the middle of their turns by now
    machine.threads[sleeper].longest_wait = 0;
    machine.run_for(10_000 * MS);
    let longest = machine.threads[sleeper].longest_wait;
    assert!(longest <= MS / 10, "it waited {} us", longest / 1000);
    assert!(machine.got(&[sleeper])[0] > 45 * MS);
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
    let ids = sleepers.map(|sleeper| machine.threads[sleeper].id.slot as usize);
    let cpus = |machine: &Machine| ids.map(|id| machine.scheduler.threads[id].cpu);
    let first = cpus(&machine);
    for _ in 0..500 {
        machine.run_for(MS);
        assert_eq!(cpus(&machine), first);
    }
}

/// Being interrupted once does not protect a CPU from the next time.
#[test]
fn a_cpu_can_be_called_again() {
    let mut scheduler = Scheduler::new(MS);
    let hog = scheduler.add(Normal, ()).unwrap();
    scheduler.join(0, equal(1)[0], 0).unwrap();
    scheduler.wake(hog, 0, &mut |_| ());
    let other = scheduler.add(Normal, ()).unwrap();
    scheduler.wake(other, 0, &mut |_| ());
    let mut now = 0;
    for round in 0..10 {
        while scheduler.running(0) != Some(other) {
            now += 3 * MS;
            scheduler.update(0, now, &mut |_| ());
        }
        assert!(scheduler.block(0, None, now));
        now += 20 * MS;
        scheduler.update(0, now, &mut |_| ());
        // Somebody else needs the CPU for a while, so that there is something to owe.
        let mut called = 0;
        scheduler.wake(other, now, &mut |_| called += 1);
        assert_eq!(called, 1, "round {round}");
        now += MS / 100;
        scheduler.update(0, now, &mut |_| ());
        assert_eq!(scheduler.running(0), Some(other), "round {round}");
    }
}

/// The thread that wakes another one up does not know whether that one is asleep yet.
#[test]
fn a_wake_up_that_comes_too_early_is_not_lost() {
    let mut called = vec![];
    let mut scheduler = Scheduler::new(MS);
    scheduler.join(0, equal(1)[0], 0).unwrap();
    let id = scheduler.add(Normal, 'a').unwrap();
    assert_eq!(scheduler.running(0), None);
    scheduler.wake(id, 0, &mut |cpu| called.push(cpu));
    assert_eq!((scheduler.running(0), &called[..]), (Some(id), &[0][..]));
    scheduler.wake(id, 1, &mut |_| panic!("it is awake"));
    scheduler.wake(id, 2, &mut |_| panic!("it is awake"));
    assert!(!scheduler.block(0, None, 3), "it was told to go on");
    assert_eq!(scheduler.running(0), Some(id));
    assert!(scheduler.block(0, None, 4), "but only once");
    assert_eq!(scheduler.running(0), None);
    scheduler.wake(id, 5, &mut |_| ());
    assert_eq!(scheduler.running(0), Some(id));
}

#[test]
fn sleeping_ends_on_time_or_when_somebody_says_so() {
    let mut scheduler = Scheduler::new(MS);
    scheduler.join(0, equal(1)[0], 0).unwrap();
    let id = scheduler.add(Normal, 'a').unwrap();
    scheduler.wake(id, 0, &mut |_| ());
    assert!(!scheduler.block(0, Some(100), 100), "it is already time");
    assert!(scheduler.block(0, Some(200), 100));
    assert_eq!((scheduler.running(0), scheduler.alarm(0)), (None, Some(200)));
    scheduler.update(0, 199, &mut |_| ());
    assert_eq!((scheduler.running(0), scheduler.alarm(0)), (None, Some(200)));
    scheduler.update(0, 200, &mut |_| ());
    assert_eq!(scheduler.running(0), Some(id));

    assert!(scheduler.block(0, Some(MS), 300));
    scheduler.wake(id, 400, &mut |_| ());
    assert_eq!(scheduler.running(0), Some(id));
    // The time that it was going to sleep until has been forgotten.
    assert!(scheduler.block(0, None, 500));
    assert_eq!(scheduler.alarm(0), None);
    scheduler.update(0, 2 * MS, &mut |_| ());
    assert_eq!(scheduler.running(0), None);
}

#[test]
fn a_thread_that_ended_is_not_mistaken_for_a_new_one() {
    let mut scheduler = Scheduler::new(MS);
    scheduler.join(0, equal(1)[0], 0).unwrap();
    let old = scheduler.add(Normal, 'a').unwrap();
    scheduler.wake(old, 0, &mut |_| ());
    assert_eq!(scheduler.exit(0, 1), 'a');
    assert_eq!((scheduler.running(0), scheduler.get_mut(old)), (None, None));
    let new = scheduler.add(Normal, 'b').unwrap();
    assert_ne!(old, new);
    scheduler.wake(old, 2, &mut |_| panic!("it does not exist"));
    assert_eq!((scheduler.running(0), scheduler.get_mut(old)), (None, None));
    assert_eq!(scheduler.get_mut(new), Some(&mut 'b'));
    assert!(!scheduler.is_ready(new) && !scheduler.is_ready(old));
}

/// CPUs join while the system starts, and some numbers may be missing.
#[test]
fn only_the_cpus_that_have_joined_are_used() {
    let mut scheduler = Scheduler::new(MS);
    let ids = [0; 3].map(|_| scheduler.add(Normal, ()).unwrap());
    for id in ids {
        scheduler.wake(id, 0, &mut |_| panic!("there is nobody"));
    }
    assert!(ids.iter().all(|id| scheduler.is_ready(*id)));
    scheduler.join(3, equal(4)[3], 10).unwrap();
    assert!(scheduler.running(3).is_some());
    scheduler.join(1, equal(4)[1], 20).unwrap();
    assert!(scheduler.running(1).is_some());
    assert_eq!((scheduler.running(0), scheduler.running(2), scheduler.running(9)), (None, None, None));
    assert_eq!(ids.iter().filter(|id| scheduler.is_ready(**id)).count(), 1);
}
