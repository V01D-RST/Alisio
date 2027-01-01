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

//! Tests that need threads. They run in the first one, after those of the parent module.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use core::hint::{black_box, spin_loop};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_arch::cpu;
use alisio_kcore::cpu::CoreType;
use alisio_kcore::scheduler::Importance::{self, Background, Normal};

use super::{crash_without_a_stack, hold_registers, recurse};
use crate::console::println;
use crate::lock::Lock;
use crate::memory::{self, PAGES};
use crate::threads::{self, Handle, park, sleep, wake};
use crate::{accounts, cpus, interrupts, iommu, stack, time};

pub fn run(test: &str) {
    match test {
        "cpus" | "missing-cpu" | "slow-clock" | "wrong-clock" => share_work(),
        "thermal-sensor" => {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            on_all_cpus(|_| {
                if interrupts::local_apic().unwrap().firmware_has_thermal_sensor() {
                    COUNT.fetch_add(1, Ordering::Relaxed);
                }
            });
            let count = COUNT.load(Ordering::Relaxed);
            println!("self-test: the firmware has the thermal sensors of {count} CPUs");
        }
        "threads" => {
            start_and_end();
            take_turns();
            wake_up_at_once();
            sleep_without_a_sound();
            run_out_of_memory();
            run_out_of_memory_for_tables();
        }
        "interrupted-threads" => keep_registers_through_switches(),
        "fair" => share_fairly(),
        "hybrid" => use_the_right_cores(),
        "crash-elsewhere" => run_on(2, || panic!("requested on another CPU")),
        "thread-stack-overflow" => run_on(2, || {
            recurse(0);
        }),
        "nmi-elsewhere" => run_on(2, crash_without_a_stack),
        "crash-while-busy" => crash_while_the_others_are_busy(),
        "crash-everywhere" => on_all_cpus(|_| panic!("all at once")),
        _ => panic!("unknown self-test {test:?}"),
    }
}

/// Odd CPUs pretend to be efficient cores.
pub fn pretended_core_type(cpu: usize) -> Option<CoreType> {
    let core_type = if is_efficient(cpu) { CoreType::Efficient } else { CoreType::Performance };
    super::is_running("hybrid").then_some(core_type)
}

fn is_efficient(cpu: usize) -> bool {
    !cpu.is_multiple_of(2)
}

fn spawn(importance: Importance, job: impl FnOnce() + Send + 'static) -> Handle {
    threads::spawn(importance, job).expect("there is memory")
}

/// Runs `job` on all the CPUs at once, with the number of each one.
fn on_all_cpus(job: fn(usize)) {
    let threads: Vec<_> = cpus::working().map(|_| spawn(Normal, move || job(meet()))).collect();
    threads.into_iter().for_each(Handle::join);
}

/// The same, but no thread goes to another CPU while it does not enable interrupts.
fn on_all_cpus_without_interrupts(job: fn(usize)) {
    let job = move || {
        cpu::disable_interrupts();
        job(meet());
        // SAFETY: they have handlers, and nothing is locked.
        unsafe { cpu::enable_interrupts() };
    };
    let threads: Vec<_> = cpus::working().map(|_| spawn(Normal, job)).collect();
    threads.into_iter().for_each(Handle::join);
}

/// Runs `job` on one CPU.
fn run_on(number: usize, job: fn()) {
    static JOB: Lock<(usize, fn())> = Lock::new((0, || ()));
    *JOB.lock() = (number, job);
    on_all_cpus_without_interrupts(|this| {
        let (number, job) = *JOB.lock();
        if this == number {
            job();
        }
    });
}

/// Waits until there is a thread here on each CPU. Returns the number of this one's.
fn meet() -> usize {
    static ARRIVED: AtomicUsize = AtomicUsize::new(0);
    let cpus = cpus::working().count();
    // Without interrupts, a thread stays where it is, so each one must be on a different CPU.
    let interrupts_were_on = cpu::disable_interrupts();
    let number = cpus::current().number;
    let round = ARRIVED.fetch_add(1, Ordering::SeqCst) / cpus;
    while ARRIVED.load(Ordering::SeqCst) < (round + 1) * cpus {
        spin_loop();
    }
    if interrupts_were_on {
        // SAFETY: they were on.
        unsafe { cpu::enable_interrupts() };
    }
    number
}

fn free_pages() -> u64 {
    PAGES.lock().as_ref().unwrap().free_pages()
}

/// How many pages are free, or would be if the kernel did not keep some stacks for other threads.
///
/// It waits until this is the only thread, apart from the one that never ends. The others wake up whoever waits for them, and only then do
/// they give back many stacks at once, if there are too many.
pub fn pages_left() -> u64 {
    let limit = cpu::timestamp() + time::ticks_in(10_000_000);
    let kept = 1 + u64::from(iommu::has_watcher());
    loop {
        let [in_use, all, places] = threads::stacks().map(|count| count as u64);
        if in_use == kept {
            // One table is enough for many stacks, but it stays there when they go. And so do the lists
            // that are as long as they have ever been.
            let lists = (accounts::size_of_table() + threads::size_of_tables()) as u64 / PAGE_SIZE;
            return free_pages() + all * stack::THREAD_PAGES + places / 16 + lists;
        }
        assert!(cpu::timestamp() < limit, "some threads do not end: {:?} stacks", threads::stacks());
        sleep(1000);
    }
}

/// All the CPUs use at once everything that they share. Mistakes would only show sometimes,
/// so each part is repeated many times.
fn share_work() {
    static VISITS: Lock<Vec<usize>> = Lock::new(Vec::new());
    let cpus = cpus::working().count();
    // The threads really are on all of them.
    for _ in 0..100 {
        on_all_cpus(|number| VISITS.lock().push(number));
        let mut visits = core::mem::take(&mut *VISITS.lock());
        visits.sort_unstable();
        assert!(visits.iter().copied().eq(cpus::working().map(|cpu| cpu.number)), "{visits:?}");
    }

    /// Reading and writing apart loses changes if two CPUs do it at once.
    static COUNT: Lock<u64> = Lock::new(0);
    const TIMES: u64 = 20_000;
    on_all_cpus(|_| {
        for _ in 0..TIMES {
            let mut count = COUNT.lock();
            *count = black_box(*count) + 1;
        }
    });
    assert_eq!(*COUNT.lock(), TIMES * cpus as u64);

    let before = free_pages();
    on_all_cpus(|number| {
        let mut blocks: Vec<Vec<usize>> = Vec::new();
        for i in 0..5000 {
            // From 8 bytes to 32 KiB, so that the pages change hands too.
            let block = black_box(vec![number << 32 | i; 1 << (i % 13)]);
            if i % 3 == 0 {
                let old = i / 3 % 32;
                if old < blocks.len() {
                    blocks[old] = block;
                } else {
                    blocks.push(block);
                }
            }
            for block in &blocks {
                assert!(block[0] >> 32 == number && block[0] == block[block.len() - 1]);
            }
        }
    });
    // The heap keeps a few blocks to go faster.
    assert!(before.abs_diff(free_pages()) < 64 * cpus as u64, "{before} pages before, {}", free_pages());

    // Each CPU has its own timer, and its messages do not mix with the others'.
    on_all_cpus(|number| {
        let start = cpu::timestamp();
        for _ in 0..50 {
            sleep(500);
        }
        let ticks = cpu::timestamp() - start;
        for line in 0..5 {
            println!("self-test: line {line} of thread {number}, after {ticks} clock ticks.");
        }
    });
    println!("self-test: {cpus} CPUs shared the work");
}

/// The report has to come out whole, and the others must really stop.
fn crash_while_the_others_are_busy() {
    static PROGRESS: AtomicU64 = AtomicU64::new(0);

    struct Others;
    impl fmt::Display for Others {
        /// This runs in the middle of the report.
        fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
            let before = PROGRESS.load(Ordering::Relaxed);
            time::wait(20_000);
            let after = PROGRESS.load(Ordering::Relaxed);
            f.write_str(if before == after { "the other CPUs have stopped" } else { "they still run" })
        }
    }

    on_all_cpus_without_interrupts(|number| {
        if number == 0 {
            time::wait(50_000);
            assert!(PROGRESS.load(Ordering::Relaxed) > 0, "this test proves nothing");
            panic!("{Others}");
        }
        // SAFETY: they have handlers, and nothing is locked.
        unsafe { cpu::enable_interrupts() };
        loop {
            PROGRESS.fetch_add(1, Ordering::Relaxed);
            match number {
                1 => println!("self-test: CPU 1 does not stop talking"),
                2 => drop(black_box(vec![0u8; 5000])),
                _ => spawn(Normal, || ()).join(),
            }
        }
    });
}

/// Each thread runs once, with what it was given, and leaves nothing behind.
fn start_and_end() {
    let sum = Arc::new(AtomicU64::new(0));
    let add = |number: u64, pause: u64| {
        let sum = sum.clone();
        spawn(Normal, move || {
            sleep(pause);
            assert!(cpu::disable_interrupts(), "nobody could take the CPU away from this thread");
            // SAFETY: they were on.
            unsafe { cpu::enable_interrupts() };
            sum.fetch_add(number, Ordering::Relaxed);
        })
    };
    let threads: Vec<_> = (0..1000).map(|i| add(i, 1000 + i % 7 * 100)).collect();
    threads.into_iter().for_each(Handle::join);
    assert_eq!((sum.load(Ordering::Relaxed), Arc::strong_count(&sum)), (499_500, 1));
    let slow = add(0, 10_000);
    wake(threads::current()); // it must not stop waiting because of this
    slow.join();
    assert_eq!(Arc::strong_count(&sum), 1);
    let before = pages_left();
    for _ in 0..5000 {
        add(1, 0).join();
    }
    let after = pages_left();
    assert_eq!((sum.load(Ordering::Relaxed), Arc::strong_count(&sum)), (504_500, 1));
    assert!(before < after + 16, "{before} pages before, {after} after");
    println!("self-test: 6000 threads started and ended");
}

/// Two threads that wait for each other all the time. If a single wake-up were lost, they
/// would wait forever.
fn take_turns() {
    static TURN: AtomicUsize = AtomicUsize::new(0);
    const TURNS: usize = 5_000;
    fn play(mine: usize, other: threads::ThreadId) {
        for turn in (mine..TURNS).step_by(2) {
            while TURN.load(Ordering::Acquire) != turn {
                park(None);
            }
            TURN.store(turn + 1, Ordering::Release);
            wake(other);
        }
    }
    let this = threads::current();
    let start = cpu::timestamp();
    let other = spawn(Normal, move || play(1, this));
    play(0, other.id());
    other.join();
    let average = (cpu::timestamp() - start) / TURNS as u64 * 1000 / time::ticks_in(1000);
    println!("self-test: two threads gave each other the turn {TURNS} times, in {average} us each");
}

/// A thread that has been asleep does not wait for the end of the turn of those that have not.
fn wake_up_at_once() {
    static STOP: AtomicBool = AtomicBool::new(false);
    static ASKED: AtomicU64 = AtomicU64::new(0);
    static ANSWERED: AtomicU64 = AtomicU64::new(0);
    let is_over = || STOP.load(Ordering::Acquire);
    let hogs = cpus::working().map(|_| spawn(Normal, move || while !is_over() {}));
    let mut threads: Vec<_> = hogs.collect();
    let light = spawn(Normal, move || {
        while !is_over() {
            if ASKED.swap(0, Ordering::AcqRel) != 0 {
                ANSWERED.store(cpu::timestamp(), Ordering::Release);
            }
            park(None);
        }
    });
    let mut delays = [0; 21].map(|_| {
        time::wait(20_000);
        let start = cpu::timestamp();
        ASKED.store(start, Ordering::Release);
        wake(light.id());
        loop {
            match ANSWERED.swap(0, Ordering::AcqRel) {
                0 => spin_loop(),
                end => break end.saturating_sub(start) * 1000 / time::ticks_in(1000),
            }
        }
    });
    STOP.store(true, Ordering::Release);
    wake(light.id());
    threads.push(light);
    threads.into_iter().for_each(Handle::join);
    delays.sort_unstable();
    // A busy host can delay any of them, but not most, unless it does not let the CPUs run at
    // the same time.
    assert!(delays[10] < 1000 || cpus::working().count() > 1, "{delays:?} us");
    println!("self-test: a thread wakes up in {} us when all CPUs are busy", delays[10]);
}

/// Interrupts that reach the threads: none is needed when there is nothing to do.
pub static INTERRUPTS: AtomicU64 = AtomicU64::new(0);

fn sleep_without_a_sound() {
    sleep(10_000); // others may be ending
    let before = INTERRUPTS.load(Ordering::Relaxed);
    let start = cpu::timestamp();
    wake(threads::current()); // it must not wake up because of this
    // Longer than what the counter of the timer reaches in QEMU, 2^32 ns.
    sleep(4_500_000);
    let time = (cpu::timestamp() - start) / time::ticks_in(1000);
    let interrupts = INTERRUPTS.load(Ordering::Relaxed) - before;
    assert!((4500..5500).contains(&time), "it took {time} ms");
    assert!(interrupts <= 10, "{interrupts} interrupts");
    println!("self-test: nothing happened while everybody slept");
}

/// Not being able to start another thread is not the end.
fn run_out_of_memory() {
    static GO: AtomicBool = AtomicBool::new(false);
    const LEFT: u64 = 16 << 20 >> 12;
    let mut waste: Vec<Vec<u8>> = Vec::with_capacity(4096);
    // The stacks that the kernel keeps can be anywhere, so what is free may be in smaller pieces.
    let mut size = 1 << 20;
    while free_pages() > LEFT {
        let mut block = Vec::new();
        match block.try_reserve_exact(size) {
            Ok(()) => waste.push(block),
            Err(_) => size /= 2,
        }
    }
    let witness = Arc::new(());
    let mut threads = Vec::with_capacity(10_000);
    let error = loop {
        let witness = witness.clone();
        let job = move || {
            while !GO.load(Ordering::Acquire) {
                park(None);
            }
            drop(witness);
        };
        match threads::spawn(Normal, job) {
            Ok(thread) => threads.push(thread),
            Err(e) => break e,
        }
    };
    let count = threads.len();
    assert!(count > 400, "only {count} threads");
    assert_eq!(Arc::strong_count(&witness), count + 1, "the job that did not start is lost");
    GO.store(true, Ordering::Release);
    threads.iter().for_each(|thread| wake(thread.id()));
    threads.into_iter().for_each(Handle::join);
    drop(waste);
    assert_eq!(Arc::strong_count(&witness), 1);
    // Their stacks also go back, except for a few.
    let limit = cpu::timestamp() + time::ticks_in(10_000_000);
    while threads::stacks()[1] > threads::MOST_FREE_STACKS + 8 {
        assert!(cpu::timestamp() < limit, "there still are {:?} stacks", threads::stacks());
        sleep(1000);
    }
    spawn(Normal, move || drop(witness)).join();
    println!("self-test: {error:?} after {count} threads, and then everything went on");
}

/// There is memory for a stack, but not for the tables that lead to it.
fn run_out_of_memory_for_tables() {
    const ORDER: usize = 3;
    // Enough for all: the heap cannot ask for more, nor give any back, meanwhile.
    let mut blocks = Vec::with_capacity(1 << 17);
    let mut pages = Vec::with_capacity(1 << 17);
    let mut all = PAGES.lock();
    let allocator = all.as_mut().unwrap();
    let before = allocator.free_pages();
    blocks.extend(core::iter::from_fn(|| allocator.allocate(ORDER)));
    pages.extend(core::iter::from_fn(|| allocator.allocate(0)));
    allocator.free(blocks.pop().unwrap(), ORDER).unwrap();
    let left = allocator.free_pages();
    drop(all);
    let error = memory::map_stack(&stack::of_thread(1 << 20)).unwrap_err();
    assert_eq!(free_pages(), left, "after {error:?}");
    let mut all = PAGES.lock();
    let allocator = all.as_mut().unwrap();
    blocks.iter().for_each(|block| allocator.free(*block, ORDER).unwrap());
    pages.iter().for_each(|page| allocator.free(*page, 0).unwrap());
    assert_eq!(allocator.free_pages(), before);
}

/// Being interrupted, and replaced by another thread, must be invisible to a thread.
fn keep_registers_through_switches() {
    let hold = || {
        let start = cpu::timestamp();
        while cpu::timestamp() - start < time::ticks_in(500_000) {
            // SAFETY: restores the registers that a function must not change.
            let changed = unsafe { hold_registers() };
            assert_eq!(changed, 0);
        }
    };
    let threads: Vec<_> = (0..cpus::working().count() * 3).map(|_| spawn(Normal, hold)).collect();
    threads.into_iter().for_each(Handle::join);
    println!("self-test: the registers survived the other threads");
}

/// Something that threads count, each one in its own cache line to not slow the others down.
#[repr(align(64))]
struct Counter(AtomicU64);

impl Counter {
    const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    fn add(&self, number: u64) {
        self.0.fetch_add(number, Ordering::Relaxed);
    }
}

/// A piece of work that always takes the same, about a microsecond.
fn work() {
    for i in 0..500u32 {
        black_box(i);
    }
}

/// A minute with more work than CPUs. The threads that never stop have to get the same, all
/// have to advance all the time, and those that sleep have to wake up on time.
fn share_fairly() {
    const SECONDS: usize = 60;
    const HOGS: usize = 7;
    const QUIET: usize = 2;
    const SLEEPER: usize = HOGS + QUIET;
    const PAIR: usize = SLEEPER + 1;
    const PARENT: usize = PAIR + 1;
    static DONE: [Counter; PARENT + 1] = [const { Counter::new() }; PARENT + 1];
    static STOP: AtomicBool = AtomicBool::new(false);
    static LATE: [Counter; 2] = [const { Counter::new() }; 2]; // in total, and at most
    let go_on = || !STOP.load(Ordering::Relaxed);

    let mut threads = Vec::new();
    for (number, done) in DONE[..SLEEPER].iter().enumerate() {
        let importance = if number < HOGS { Normal } else { Background };
        threads.push(spawn(importance, move || {
            while go_on() {
                work();
                done.add(1);
            }
        }));
    }
    threads.push(spawn(Normal, move || {
        while go_on() {
            let until = cpu::timestamp() + time::ticks_in(10_000);
            sleep(10_000);
            let late = cpu::timestamp().saturating_sub(until);
            LATE[0].add(late);
            LATE[1].0.fetch_max(late, Ordering::Relaxed);
            DONE[SLEEPER].add(1);
        }
    }));
    // One gives work to the other, and waits for it.
    threads.push(spawn(Normal, move || {
        static WORK: AtomicBool = AtomicBool::new(false);
        let this = threads::current();
        let helper = spawn(Normal, move || {
            while go_on() {
                if WORK.swap(false, Ordering::AcqRel) {
                    work();
                    DONE[PAIR].add(1);
                    wake(this);
                }
                park(None);
            }
            // It may have stopped without doing what it was asked for.
            wake(this);
        });
        while go_on() {
            let before = DONE[PAIR].get();
            WORK.store(true, Ordering::Release);
            wake(helper.id());
            while DONE[PAIR].get() == before && go_on() {
                park(None);
            }
            sleep(1000);
        }
        wake(helper.id());
        helper.join();
    }));
    threads.push(spawn(Normal, move || {
        while go_on() {
            spawn(Normal, || (0..500).for_each(|_| work())).join();
            DONE[PARENT].add(1);
            sleep(5000);
        }
    }));

    let count = || DONE.each_ref().map(Counter::get);
    let mut before = count();
    // If the host is very busy, it can take the CPU away from a thread in the background when
    // it had just got it, and its next turn is far away.
    const PART: usize = 5;
    for second in (0..SECONDS).step_by(PART) {
        sleep(PART as u64 * 1_000_000);
        let now = count();
        let stopped = now.iter().zip(before).position(|(now, before)| *now == before);
        assert!(stopped.is_none(), "thread {stopped:?} did nothing since second {second}: {now:?}");
        before = now;
    }
    STOP.store(true, Ordering::Relaxed);
    threads.into_iter().for_each(Handle::join);

    let done = count();
    let (hogs, quiet) = (&done[..HOGS], &done[HOGS..SLEEPER]);
    let (least, most) = (hogs.iter().min().unwrap(), hogs.iter().max().unwrap());
    let average = hogs.iter().sum::<u64>() / HOGS as u64;
    let shares = [least * 100 / most, quiet[0] * 100 / average, quiet[1] * 100 / average];
    let us = |ticks: u64| ticks * 1000 / time::ticks_in(1000);
    println!(
        "self-test: {HOGS} threads shared {} CPUs for {SECONDS} s: the last one got {} % of the first one, \
         and the {QUIET} in the background, {} % and {} % of the average",
        cpus::working().count(),
        shares[0],
        shares[1],
        shares[2]
    );
    println!(
        "self-test: a thread slept {} times, and woke up {} us late on average and {} at most",
        done[SLEEPER],
        us(LATE[0].get() / done[SLEEPER]),
        us(LATE[1].get())
    );
    assert!(shares[0] >= 90 && shares[1..].iter().all(|share| (3..=12).contains(share)), "{done:?}");
    println!("self-test: the CPUs were shared fairly");
}

/// The computer pretends to have two fast cores and two slow ones.
fn use_the_right_cores() {
    static PLACES: [AtomicUsize; 4] = [const { AtomicUsize::new(usize::MAX) }; 4];
    static STOP: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
    let hog = |number: usize, importance| {
        spawn(importance, move || {
            while !STOP[number].load(Ordering::Relaxed) {
                PLACES[number].store(cpus::current().number, Ordering::Relaxed);
                spin_loop();
            }
        })
    };
    let kinds = |count| PLACES[..count].iter().map(|place| is_efficient(place.load(Ordering::Relaxed)));
    // They may have to move at the beginning, but then they stay.
    let expect = |expected: &[bool]| {
        let start = cpu::timestamp();
        let mut right = 0;
        while right < 100 {
            sleep(1000);
            right = if kinds(expected.len()).eq(expected.iter().copied()) { right + 1 } else { 0 };
            let is_late = cpu::timestamp() - start > time::ticks_in(10_000_000);
            assert!(!is_late, "{PLACES:?} instead of {expected:?}");
        }
    };
    let quiet = hog(0, Background);
    expect(&[true]);
    let first = hog(1, Normal);
    expect(&[true, false]);
    let second = hog(2, Normal);
    expect(&[true, false, false]);
    let last = hog(3, Normal);
    expect(&[true, false, false, true]);
    STOP[1].store(true, Ordering::Relaxed);
    first.join();
    PLACES[1].store(1, Ordering::Relaxed);
    expect(&[true, true, false, false]);
    STOP.iter().for_each(|stop| stop.store(true, Ordering::Relaxed));
    [quiet, second, last].into_iter().for_each(Handle::join);
    println!("self-test: each thread went to the right kind of core");
}
