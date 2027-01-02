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

//! Several CPUs at once, in all the orders with a few changes at a bad moment. Each one does here
//! what the kernel does: it runs the actions of its thread, answers when it is called, and sleeps
//! when it has nothing to do.

use super::*;
use crate::interleavings::{Grain, Job, Reason, operation, outcomes, park, shared_locks};
use std::boxed::Box;
use std::cell::Cell;
use std::string::String;

#[derive(Clone, Copy, Debug)]
enum Action {
    Wake(usize),
    Block,
    /// Until this long after the beginning.
    Sleep(u64),
    /// The clock goes on, for everybody.
    Pass(u64),
    Worth(usize, Importance),
    Start(usize),
    Exit,
    /// There will be no more threads in this group.
    Close(usize),
}
use Action::*;

/// After these, a thread never stops.
type Program = Vec<Action>;

struct Computer {
    scheduler: Scheduler<Fake<usize>>,
    programs: Vec<Program>,
    /// How far each one has got.
    next: Vec<Cell<usize>>,
    ids: Vec<Cell<Option<ThreadId>>>,
    /// The group of each thread, and those that there are. The first one means none.
    groups: Vec<usize>,
    shares: Vec<ShareId>,
    is_closed: Vec<Cell<bool>>,
    /// Somebody has woken up this thread since it last did anything.
    is_owed: Vec<Cell<bool>>,
    /// What each CPU is really doing.
    doing: Vec<Cell<Option<usize>>>,
    calls: Vec<Cell<bool>>,
    /// How many there have been.
    all_calls: Cell<usize>,
    /// Which ones left their threads for others the last time that they looked.
    is_aside: Vec<Cell<bool>>,
    now: Cell<u64>,
    /// This CPU joins the others in the middle of everything.
    late: Cell<Option<(usize, Place)>>,
}

impl Computer {
    /// Each CPU starts with the thread that has its number, if there is one. The rest are blocked, one in
    /// each CPU.
    fn new(places: &[Place], threads: &[(Importance, &[Action])]) -> Self {
        Self::in_groups(places, threads, &vec![0; threads.len()])
    }

    /// The same, with the group of each thread.
    fn in_groups(places: &[Place], threads: &[(Importance, &[Action])], groups: &[usize]) -> Self {
        let mut this = Self {
            scheduler: scheduler(places.len() + 1),
            programs: threads.iter().map(|(_, program)| program.to_vec()).collect(),
            next: threads.iter().map(|_| Cell::new(0)).collect(),
            ids: threads.iter().map(|_| Cell::new(None)).collect(),
            groups: groups.to_vec(),
            shares: vec![ShareId::NONE],
            is_closed: (0..=*groups.iter().max().unwrap()).map(|_| Cell::new(false)).collect(),
            is_owed: threads.iter().map(|_| Cell::new(false)).collect(),
            doing: places.iter().map(|_| Cell::new(None)).collect(),
            calls: places.iter().map(|_| Cell::new(false)).collect(),
            all_calls: Cell::new(0),
            is_aside: places.iter().map(|_| Cell::new(false)).collect(),
            now: Cell::new(100 * MS),
            late: Cell::new(None),
        };
        for (cpu, place) in places.iter().enumerate() {
            this.scheduler.join(cpu, *place, (), 0, &mut |_| ());
        }
        for _ in 1..this.is_closed.len() {
            this.shares.push(this.scheduler.add_share().unwrap());
        }
        for (number, (importance, _)) in threads.iter().enumerate() {
            let share = this.shares[groups[number]];
            let id = this.scheduler.add(*importance, share, number, number % places.len()).unwrap();
            this.ids[number].set(Some(id));
        }
        for (cpu, doing) in this.doing.iter().enumerate().take(threads.len()) {
            // Straight there, wherever it would rather be.
            let slot = this.ids[cpu].get().unwrap().slot;
            this.scheduler.start(&mut this.scheduler.lock(cpu), slot, this.now.get());
            doing.set(Some(cpu));
        }
        this
    }

    /// Those that `Start` will start do not exist yet.
    fn without(self, threads: &[usize]) -> Self {
        for thread in threads {
            let id = self.ids[*thread].take().unwrap();
            let slot = self.scheduler.threads.slot(id.slot);
            let mut cpu = self.scheduler.find(id).unwrap();
            slot.thread.get_mut(&mut cpu.key).data = None;
            slot.cpu.store(NOWHERE, Ordering::Relaxed);
            self.scheduler.shares.leave(self.shares[self.groups[*thread]]);
            slot.thread.free(&mut cpu.key);
            self.scheduler.free.lock().push(id.slot);
        }
        self
    }

    /// Another CPU, that has not joined yet.
    fn with_late(mut self, place: Place) -> Self {
        // One more was made for it.
        let cpu = self.doing.len();
        self.late.set(Some((cpu, place)));
        self.doing.push(Cell::new(None));
        self.calls.push(Cell::new(false));
        self.is_aside.push(Cell::new(false));
        self
    }

    fn update(&self, cpu: usize) -> Held<'_, Fake<usize>> {
        // One that is already on its way is as good as a new one.
        let is_on_its_way = self.calls.iter().any(Cell::get);
        let calls = self.all_calls.get();
        let held = self.scheduler.update(cpu, self.now.get(), &mut self.call());
        let is_aside = held.cpu.aside_until.is_some();
        let was_aside = self.is_aside[cpu].replace(is_aside);
        let somebody_comes = is_on_its_way || self.all_calls.get() != calls;
        assert!(was_aside || !is_aside || somebody_comes, "CPU {cpu} is left free for nobody");
        held
    }

    fn call(&self) -> impl FnMut(usize) {
        |cpu| {
            self.calls[cpu].set(true);
            self.all_calls.set(self.all_calls.get() + 1);
            interleavings::wake(cpu);
        }
    }

    /// The CPU changes to what was decided. Until it has, nobody else may touch the thread that it
    /// leaves.
    fn obey(&self, cpu: usize, mut held: Held<Fake<usize>>) {
        let decided = held.running().map(|id| *held.thread(id).expect("it is here"));
        self.doing[cpu].set(None);
        let same = self.doing.iter().position(|doing| decided.is_some() && doing.get() == decided);
        assert_eq!(same, None, "CPU {cpu} starts thread {decided:?}, which is still running there");
        interleavings::pause();
        self.doing[cpu].set(decided);
        drop(held);
    }

    fn run(&self, cpu: usize) -> String {
        if let Some((_, place)) = self.late.get().filter(|(late, _)| *late == cpu) {
            operation();
            self.obey(cpu, self.scheduler.join(cpu, place, (), self.now.get(), &mut self.call()));
        }
        loop {
            operation();
            let now = self.now.get();
            let is_late = self.scheduler.look(cpu).alarm().is_some_and(|alarm| alarm <= now);
            if self.calls[cpu].take() || is_late {
                self.obey(cpu, self.update(cpu));
                continue;
            }
            let thread = self.doing[cpu].get();
            let action = thread.and_then(|thread| self.programs[thread].get(self.next[thread].get()));
            let (Some(thread), Some(action)) = (thread, action) else {
                match park(false) {
                    Reason::Woken => continue,
                    _ => return format!("{}", shared_locks()),
                }
            };
            self.next[thread].set(self.next[thread].get() + 1);
            self.is_owed[thread].set(false);
            self.act(cpu, *action);
        }
    }

    fn act(&self, cpu: usize, action: Action) {
        let (scheduler, now, mut call) = (&self.scheduler, self.now.get(), self.call());
        match action {
            Wake(other) => {
                self.is_owed[other].set(true);
                if let Some(id) = self.ids[other].get() {
                    scheduler.wake(id, cpu, now, &mut call);
                }
            }
            Block => self.obey(cpu, scheduler.block(cpu, None, now, &mut call)),
            Sleep(until) => self.obey(cpu, scheduler.block(cpu, Some(100 * MS + until), now, &mut call)),
            Pass(time) => {
                self.now.set(now + time);
                (0..self.calls.len()).for_each(interleavings::wake); // some alarms can go off
            }
            Worth(other, importance) => {
                if let Some(id) = self.ids[other].get() {
                    scheduler.set_importance(id, importance, now, &mut call);
                }
            }
            Start(other) => {
                let id = scheduler.add(Normal, self.shares[self.groups[other]], other, cpu).unwrap();
                self.ids[other].set(Some(id));
                scheduler.wake(id, cpu, now, &mut call);
            }
            Exit => {
                let (number, held) = scheduler.exit(cpu, now, &mut call);
                assert_eq!(Some(number), self.doing[cpu].get());
                self.obey(cpu, held);
            }
            Close(group) => {
                self.is_closed[group].set(true);
                scheduler.remove_share(self.shares[group]);
            }
        }
    }

    /// Nothing else is going to happen until some time passes.
    fn check(&self) {
        check(&self.scheduler);
        let is_alive =
            |id: &Cell<Option<ThreadId>>| id.get().is_some_and(|id| self.scheduler.find(id).is_some());
        let groups = self.ids.iter().zip(&self.groups).filter(|(id, _)| is_alive(id));
        let used: BTreeSet<_> = groups.map(|(_, group)| *group).collect();
        let in_use =
            (1..self.shares.len()).filter(|group| used.contains(group) || !self.is_closed[*group].get());
        // They are made all at once.
        let all = if self.shares.len() == 1 { 0 } else { 63 };
        assert_eq!(self.scheduler.shares.free() + in_use.count(), all, "groups");
        let mut waiting = 0;
        for (number, id) in self.ids.iter().enumerate() {
            let Some(id) = id.get() else { continue };
            let Some(mut cpu) = self.scheduler.find(id) else { continue };
            let state = self.scheduler.threads.thread(&mut cpu.key, id.slot).state;
            waiting += usize::from(state == State::Ready);
            assert!(state != State::Blocked || !self.is_owed[number].get(), "thread {number} is forgotten");
        }
        for (cpu, doing) in self.doing.iter().enumerate() {
            let mut held = self.scheduler.look(cpu);
            let decided = held.running().map(|id| *held.thread(id).unwrap());
            assert_eq!(decided, doing.get(), "CPU {cpu} does not know what to do");
            let is_aside = held.cpu.aside_until.is_some();
            assert!(waiting == 0 || decided.is_some() || is_aside, "CPU {cpu} is free, and {waiting} wait");
        }
    }

    /// Who runs in each CPU.
    fn picture(&self) -> String {
        let letter =
            |cell: &Cell<Option<usize>>| cell.get().map_or('-', |thread| (b'a' + thread as u8) as char);
        self.doing.iter().map(letter).collect()
    }
}

/// What the logic knows agrees with itself. Nobody may be using it.
pub fn check<T: Send + Sync + 'static>(scheduler: &Scheduler<Fake<T>>) {
    let (threads, mut found) = (&scheduler.threads, BTreeSet::new());
    let mut scarce = 0;
    for number in 0..scheduler.cpus.len() {
        let mut cpu = scheduler.lock(number);
        let cpu = &mut *cpu;
        let mut expect = |key: &mut Key, slot: u32, is_right: &dyn Fn(State) -> bool| {
            assert_eq!(threads.slot(slot).cpu.load(Ordering::Relaxed), number as u32);
            let state = threads.thread(key, slot).state;
            assert!(is_right(state), "{state:?} in CPU {number}");
            assert!(found.insert(slot), "twice");
        };
        if let Some(slot) = cpu.running {
            expect(&mut cpu.key, slot, &|state| state == State::Running);
        }
        let ready = cpu.ready.check(threads, &mut cpu.key);
        for (part, own, slot) in &ready {
            expect(&mut cpu.key, *slot, &|state| state == State::Ready);
            let claim = threads.thread(&mut cpu.key, *slot).claim(0);
            assert_eq!((claim.part, claim.own), (*part, *own));
        }
        for (until, slot) in cpu.sleeping.check(threads, &mut cpu.key) {
            expect(&mut cpu.key, slot, &|state| state == State::Sleeping(until));
        }
        assert_eq!(scheduler.board.is_free(number), cpu.is_free(), "CPU {number}");
        let announced = scheduler.board.announced(number);
        assert_eq!(announced.is_some(), !ready.is_empty());
        if let Some(claim) = announced {
            // Not always the first one: what the others of its share have used changes all the time.
            let is_right = |slot: u32| threads.slot(slot).thread.get(&cpu.key).claim(0) == claim;
            assert!(cpu.ready.firsts().any(is_right), "{claim:?} waits in CPU {number}");
        }
        assert!(!cpu.is_free() || !cpu.is_scarce, "nobody waits here");
        assert_eq!(cpu.waiting.since.is_some(), !cpu.ready.is_empty());
        scarce += u32::from(cpu.is_scarce);
    }
    assert_eq!(scheduler.scarce.lock().0, scarce);
}

/// Tries all the orders, and returns how the CPUs can be left.
fn explore(changes: u32, setup: impl Fn() -> Computer) -> Vec<String> {
    let cpus = setup().doing.len();
    let jobs: Vec<Job<Computer>> = (0..cpus)
        .map(|cpu| Box::new(move |computer: &Computer| computer.run(cpu)) as Job<Computer>)
        .collect();
    let found = outcomes(Grain::Everything, changes, setup, &jobs, |computer, _| {
        computer.check();
        computer.picture()
    });
    found.into_keys().collect()
}

const HOG: (Importance, &[Action]) = (Normal, &[]);

#[test]
fn a_wake_up_arrives_whatever_the_other_one_is_doing() {
    let found = explore(3, || Computer::new(&equal(2), &[(Normal, &[Block]), (Normal, &[Wake(0)])]));
    assert_eq!(found, ["ab"]);
    // Twice, from two places, and it blocks twice too.
    let found = explore(2, || {
        Computer::new(&equal(3), &[(Normal, &[Block, Block]), (Normal, &[Wake(0)]), (Normal, &[Wake(0)])])
    });
    assert_eq!(found, ["-bc", "abc"]);
}

/// The one that wakes it up sees no free CPU, and the one that becomes free sees nobody waiting.
#[test]
fn nobody_waits_while_a_cpu_is_free() {
    let found = explore(3, || Computer::new(&equal(2), &[(Normal, &[Block]), (Normal, &[Wake(2)]), HOG]));
    assert_eq!(found, ["cb"]);
    let found = explore(2, || {
        Computer::new(
            &equal(3),
            &[(Normal, &[Block]), (Normal, &[Wake(3), Wake(4)]), (Normal, &[Exit]), HOG, HOG],
        )
    });
    assert_eq!(found, ["dbe", "ebd"]);
}

#[test]
fn two_threads_want_the_same_cpu() {
    let threads: [(Importance, &[Action]); 5] =
        [(Normal, &[Wake(3)]), (Normal, &[Wake(4)]), (Normal, &[Block]), HOG, HOG];
    assert_eq!(explore(2, || Computer::new(&equal(3), &threads)), ["abd", "abe"]);
}

/// Those that become free look for work at the same time.
#[test]
fn a_waiting_thread_goes_to_only_one_cpu() {
    let threads: [(Importance, &[Action]); 5] =
        [(Normal, &[Block]), (Normal, &[Block]), (Normal, &[Wake(3), Wake(4)]), HOG, HOG];
    assert_eq!(explore(2, || Computer::new(&equal(3), &threads)), ["dec", "edc"]);
}

/// The first thread to wait calls one of them, but before that one comes for it, it gets the second.
#[test]
fn two_cpus_become_free_at_once() {
    // All of them are in the CPU of the one that wakes them up, so the other two can block meanwhile.
    let threads: [(Importance, &[Action]); 8] =
        [(Normal, &[Block]), (Normal, &[Wake(4), Wake(7)]), (Normal, &[Block]), HOG, HOG, HOG, HOG, HOG];
    let found = explore(2, || Computer::new(&equal(3), &threads));
    assert_eq!(found, ["ebh", "hbe"]);
}

/// To see whether somebody waits elsewhere, a CPU may have to release its lock, and then the thread
/// that was going to block can be woken up.
#[test]
fn a_wake_up_arrives_while_another_thread_is_brought() {
    let threads: [(Importance, &[Action]); 4] =
        [(Normal, &[Wake(2), Wake(3), Wake(1)]), (Normal, &[Block]), HOG, HOG];
    let found = explore(2, || Computer::new(&equal(2), &threads));
    assert!(found.iter().all(|cpus| cpus.starts_with('a')), "{found:?}");
}

#[test]
fn a_thread_can_end_while_others_use_it() {
    let threads: [(Importance, &[Action]); 4] = [
        (Normal, &[Exit]),
        (Normal, &[Wake(0), Start(3), Worth(0, Background)]),
        (Normal, &[Worth(3, Background), Wake(0)]),
        HOG,
    ];
    let found = explore(2, || Computer::new(&equal(3), &threads).without(&[3]));
    assert_eq!(found, ["dbc"]);
}

/// The last one leaves its place to other groups, and that can be anybody.
#[test]
fn a_group_ends_while_its_threads_do() {
    let threads: [(Importance, &[Action]); 4] =
        [(Normal, &[Exit]), (Normal, &[Exit]), (Normal, &[Start(3), Close(1)]), (Normal, &[Exit])];
    let setup = || Computer::in_groups(&equal(3), &threads, &[1, 1, 0, 1]).without(&[3]);
    // The last one starts wherever there is a place for it.
    let found = explore(2, setup);
    assert!(found.iter().all(|cpus| cpus.replace('-', "") == "c"), "{found:?}");
}

/// All of them use the same numbers, and those of its group are not the only ones that wait.
#[test]
fn threads_of_several_groups_wait_in_all_the_cpus() {
    let pass = &[Pass(3 * MS), Pass(3 * MS)];
    let threads: [(Importance, &[Action]); 6] =
        [(Normal, &[Wake(3), Wake(4), Wake(5)]), (Normal, pass), HOG, HOG, HOG, (Background, &[Exit])];
    for groups in [[1, 1, 1, 1, 2, 1], [1, 2, 0, 1, 2, 0]] {
        let found = explore(1, || Computer::in_groups(&equal(3), &threads, &groups));
        assert!(found.iter().all(|cpus| !cpus.contains('-')), "{found:?}");
    }
}

/// Two CPUs need room for another thread, and there is none.
#[test]
fn two_threads_start_when_there_is_no_room() {
    let setup = || {
        let threads: [(Importance, &[Action]); 4] = [(Normal, &[Start(2)]), (Normal, &[Start(3)]), HOG, HOG];
        let computer = Computer::new(&equal(2), &threads).without(&[2, 3]);
        while computer.scheduler.free.lock().len() > 1 {
            computer.scheduler.add(Normal, ShareId::NONE, 99, 0).unwrap();
        }
        computer
    };
    assert_eq!(explore(2, setup), ["ab"]);
}

#[test]
fn a_thread_wakes_up_on_time_or_before() {
    let threads: [(Importance, &[Action]); 2] =
        [(Normal, &[Sleep(MS), Block]), (Normal, &[Pass(MS), Wake(0)])];
    // If it wakes up just before somebody wakes it up, it goes on twice.
    assert_eq!(explore(3, || Computer::new(&equal(2), &threads)), ["-b", "ab"]);
    let threads: [(Importance, &[Action]); 3] = [(Normal, &[Sleep(MS)]), (Normal, &[Wake(2), Pass(MS)]), HOG];
    assert_eq!(explore(3, || Computer::new(&equal(2), &threads)), ["ab", "cb"]);
}

/// The turns of all the CPUs end at once, and there is more than one thread that deserves them more.
#[test]
fn turns_end_at_the_same_time() {
    let threads: [(Importance, &[Action]); 5] =
        [(Normal, &[Wake(3), Pass(3 * MS)]), (Normal, &[Wake(4), Pass(3 * MS)]), HOG, HOG, HOG];
    for places in [equal(2), equal(3)] {
        assert!(!explore(1, || Computer::new(&places, &threads)).is_empty());
    }
}

/// One fast core and some slow ones.
fn mixed(cpus: u32) -> Vec<Place> {
    (0..cpus).map(|core| Place { core, efficient: core > 0 }).collect()
}

/// Meanwhile, somebody else can take the core where it goes.
#[test]
fn a_thread_moves_to_a_better_core_or_stays() {
    let threads: [(Importance, &[Action]); 3] = [(Normal, &[Block]), HOG, (Normal, &[Pass(MS), Pass(MS)])];
    let found = explore(2, || Computer::new(&mixed(3), &threads));
    assert_eq!(found, ["-bc", "cb-"]);
    let threads: [(Importance, &[Action]); 4] =
        [(Normal, &[Block]), HOG, (Background, &[Pass(MS), Wake(3), Pass(MS)]), HOG];
    let found = explore(2, || Computer::new(&mixed(3), &threads));
    assert!(found.iter().all(|cpus| !cpus.contains('-')), "{found:?}");
}

#[test]
fn threads_exchange_their_cores_while_others_wake_up() {
    let threads: [(Importance, &[Action]); 4] =
        [(Background, &[]), (Normal, &[Pass(3 * MS), Pass(MS)]), (Normal, &[Wake(3)]), HOG];
    // Nobody goes on by itself: each one waits for the other.
    let alone: [(Importance, &[Action]); 2] = [(Background, &[]), (Normal, &[Pass(3 * MS)])];
    assert_eq!(explore(3, || Computer::new(&mixed(2), &alone)), ["ba"]);
    assert!(!explore(2, || Computer::new(&mixed(3), &threads)).is_empty());
}

#[test]
fn a_cpu_joins_in_the_middle_of_everything() {
    let threads: [(Importance, &[Action]); 4] = [(Normal, &[Wake(2)]), (Normal, &[Wake(3), Block]), HOG, HOG];
    let found = explore(2, || Computer::new(&equal(2), &threads).with_late(equal(3)[2]));
    assert!(found.iter().all(|cpus| !cpus.contains('-')), "{found:?}");
}

/// Whatever they do, the checks have to pass.
#[test]
fn programs_at_random_always_work() {
    for seed in 1..=if cfg!(debug_assertions) { 60 } else { 2000 } {
        let mut random = Random(0x9e37_79b9_7f4a_7c15u64.wrapping_mul(seed));
        let cpus = 2 + random.below(2) as usize;
        let places = vec![equal(3), mixed(3), hp()].swap_remove(random.below(3) as usize);
        let count = cpus + 1 + random.below(3) as usize;
        let threads: Vec<(Importance, Program)> = (0..count)
            .map(|_| {
                let actions = (0..random.below(4)).map(|_| {
                    let other = random.below(count as u64) as usize;
                    match random.below(12) {
                        0..5 => Wake(other),
                        5..7 => Block,
                        7 => Sleep(random.below(3) * MS),
                        8 => Pass(random.below(4) * MS),
                        9 => Worth(other, Normal),
                        10 => Worth(other, Background),
                        _ => Exit,
                    }
                });
                let program = actions.collect();
                (if random.below(3) == 0 { Background } else { Normal }, program)
            })
            .collect();
        let threads: Vec<_> =
            threads.iter().map(|(importance, program)| (*importance, &program[..])).collect();
        // Half of the times, there are no groups.
        let groups: Vec<_> = (0..count).map(|_| (seed % 2 * random.below(3)) as usize).collect();
        std::println!("seed {seed}: {cpus} CPUs of {:?}, {threads:?} in {groups:?}", &places[..cpus]);
        explore(1, || Computer::in_groups(&places[..cpus], &threads, &groups));
    }
}

/// Two threads give each other the turn in each CPU, with the others doing the same.
#[test]
fn cpus_with_different_threads_do_not_slow_each_other_down() {
    let turns: &[Action] = &[Wake(2), Block, Wake(2), Block, Wake(2), Block];
    let others: &[Action] = &[Wake(3), Block, Wake(3), Block, Wake(3), Block];
    let back: [&[Action]; 2] = [&[Wake(0), Block, Wake(0), Block], &[Wake(1), Block, Wake(1), Block]];
    let threads = [(Normal, turns), (Normal, others), (Normal, back[0]), (Normal, back[1])];
    let setup = || Computer::new(&equal(2), &threads);
    let jobs = [0, 1].map(|cpu| Box::new(move |computer: &Computer| computer.run(cpu)) as Job<Computer>);
    let shared = outcomes(Grain::Everything, 1, setup, &jobs, |_, shared| shared.join(" "));
    assert_eq!(shared.into_keys().collect::<Vec<_>>(), ["0 0"]);
}
