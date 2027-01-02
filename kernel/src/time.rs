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

//! The clock, which is the time-stamp counter of the CPU, and the timer that follows it.

use core::hint::spin_loop;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use alisio_arch::apic::{self, LocalApic};
use alisio_arch::cpu;
use alisio_arch::port::CpuPorts;
use alisio_kcore::acpi::{TIMER_HZ, Timer};
use alisio_kcore::clock::{Reading, first_reaching, lead, scale};
use alisio_kcore::cpu::{Cpu, Feature};

use crate::console::println;
use crate::once::Once;
use crate::{cpus, interrupts};

/// The clock of the chipset. It is slow to read, but its frequency is always the same.
#[derive(Clone, Copy)]
pub struct AcpiClock(Timer);

impl AcpiClock {
    /// `None` if it is stopped: some computers describe one that is turned off, and waiting
    /// for it would never end.
    pub fn new(timer: Timer) -> Option<Self> {
        let clock = Self(timer);
        // It advances every 0.3 microseconds, and a read takes longer than that.
        let first = clock.read();
        (0..1000).any(|_| clock.ticks_since(first) != 0).then_some(clock)
    }

    pub fn read(&self) -> u32 {
        // SAFETY: ring 0, and reading the timer has no side effects (ACPI 6.5, 4.8.3.3).
        unsafe { CpuPorts::new() }.read_u32(self.0.port)
    }

    /// Ticks at [`TIMER_HZ`]. The longest time that this can measure is 4.6 seconds.
    pub fn ticks_since(&self, earlier: u32) -> u32 {
        self.0.ticks_between(earlier, self.read())
    }

    pub fn wait(&self, seconds: u32) {
        for _ in 0..seconds {
            let start = self.read();
            while self.ticks_since(start) < TIMER_HZ {
                spin_loop();
            }
        }
    }
}

struct Clock {
    hz: u64,
    alarm: Alarm,
    /// Of the first CPU, if it has one. The others must have the same.
    adjustment: Option<u64>,
}

/// What wakes the CPU up at a given time.
enum Alarm {
    /// The CPU compares its clock by itself.
    Deadline,
    /// A counter of the APIC with its own frequency.
    Countdown { apic: &'static LocalApic, hz: u64 },
}

static CLOCK: Once<Clock> = Once::new();

/// Finds out how fast the clock is, sets the timer of the first CPU up and checks that it works.
///
/// # Safety
/// Only once, on the first CPU, after `interrupts::start`, which returned `apic`.
pub unsafe fn start(processor: &Cpu, acpi: Option<AcpiClock>, apic: &'static LocalApic) {
    let (hz, source) = match (processor.clock_hz(), acpi) {
        (Some(hz), _) => (hz, "according to the CPU"),
        (None, Some(acpi)) => (measure_clock(&acpi), "measured"),
        (None, None) => panic!("this computer has no clock that the kernel can use"),
    };
    println!("clock: {}.{:03} MHz, {source}", hz / 1_000_000, hz / 1000 % 1000);
    if !processor.has(Feature::InvariantTsc) {
        println!("clock: this CPU does not promise that it is constant");
    }
    // SAFETY: this vector has a handler, and the CPU has the mode if it says so.
    let alarm = unsafe {
        if processor.has(Feature::TscDeadline) {
            apic.use_deadlines(interrupts::TIMER);
            Alarm::Deadline
        } else {
            apic.use_countdown(interrupts::TIMER);
            Alarm::Countdown { apic, hz: measure_countdown(apic, hz) }
        }
    };
    // SAFETY: as above.
    let adjustment = processor.has(Feature::TscAdjust).then(|| unsafe { cpu::clock_adjustment() });
    let clock = CLOCK.set(Clock { hz, alarm, adjustment });
    let elapsed = measure_ticks(10, acpi);
    let mode = match clock.alarm {
        Alarm::Deadline => "tsc-deadline",
        Alarm::Countdown { .. } => "countdown",
    };
    println!("timer: {mode}, 10 ticks of 1 ms took {}.{:03} ms", elapsed / 1000, elapsed % 1000);
}

/// Sets up the timer of another CPU like that of the first one.
///
/// # Safety
/// After [`start`] and after `interrupts::prepare` on this CPU.
pub unsafe fn start_here() {
    let apic = interrupts::local_apic().expect("interrupts have started");
    // SAFETY: this vector has a handler, and the caller promises the rest.
    unsafe {
        match clock().alarm {
            Alarm::Deadline => apic.use_deadlines(interrupts::TIMER),
            Alarm::Countdown { .. } => apic.use_countdown(interrupts::TIMER),
        }
    }
}

/// Ticks of the clock in that time.
pub fn ticks_in(microseconds: u64) -> u64 {
    clock().ticks(microseconds)
}

/// That many ticks of the clock, in microseconds.
pub fn microseconds(ticks: u64) -> u64 {
    scale(ticks, 1_000_000, clock().hz)
}

const NANOSECONDS: u64 = 1_000_000_000;

/// Nanoseconds since the clock started, which is when the computer did.
pub fn now() -> u64 {
    scale(cpu::timestamp(), NANOSECONDS, clock().hz)
}

/// What the clock will say when [`now`] is that. `None` if it never will: the largest number is
/// centuries away.
pub fn instant(nanoseconds: u64) -> Option<u64> {
    first_reaching(nanoseconds, NANOSECONDS, clock().hz)
}

/// Whether that time is past, if there is one.
pub fn has_come(time: Option<u64>) -> bool {
    time.is_some_and(|time| cpu::timestamp() >= time)
}

/// Asks for an interrupt on this CPU at that time, or for none, instead of the previous one.
/// It may come early.
pub fn set_alarm(time: Option<u64>) {
    match (time, &clock().alarm) {
        (Some(time), _) => clock().set_alarm(time),
        // SAFETY: `start` has checked that the CPU has this mode.
        (None, Alarm::Deadline) => unsafe { apic::set_deadline(0) },
        (None, Alarm::Countdown { apic, .. }) => apic.set_countdown(0),
    }
}

/// What the timer of this CPU is waiting for, or 0 if it has nothing to do. It may not have started.
#[cfg(feature = "qemu")]
pub fn timer_here() -> u64 {
    match CLOCK.get().map(|clock| &clock.alarm) {
        // SAFETY: `start` has checked that the CPU has this mode.
        Some(Alarm::Deadline) => unsafe { apic::deadline() },
        Some(Alarm::Countdown { apic, .. }) => apic.countdown().into(),
        None => 0,
    }
}

fn clock() -> &'static Clock {
    CLOCK.get().expect("the clock has not started")
}

/// Waits without sleeping.
pub fn wait(microseconds: u64) {
    wait_until(microseconds, || false);
}

/// Waits without sleeping until `done`, but not longer than that. Returns whether it was done.
pub fn wait_until(microseconds: u64, mut done: impl FnMut() -> bool) -> bool {
    let ticks = clock().ticks(microseconds);
    let start = cpu::timestamp();
    loop {
        // In this order: this CPU may have been stopped for a while in between.
        let time_is_up = cpu::timestamp() - start >= ticks;
        if done() {
            return true;
        }
        if time_is_up {
            return false;
        }
        spin_loop();
    }
}

/// Two CPUs comparing their clocks: one asks and the other answers with its time.
struct Conversation {
    /// Number of the last question.
    question: AtomicU32,
    /// 0 if there is no answer yet.
    answer: AtomicU64,
}

static CONVERSATION: Conversation = Conversation { question: AtomicU32::new(0), answer: AtomicU64::new(0) };
const QUESTIONS: u32 = 100;

/// Ticks that the clock of another CPU is ahead of this one, or behind if negative. That one
/// must be running [`follow_first_cpu`].
pub fn compare_clocks() -> i64 {
    let ask = |number| {
        let before = cpu::timestamp();
        CONVERSATION.question.store(number, Ordering::Release);
        let mut answer = 0;
        let answered = wait_until(1_000_000, || {
            answer = CONVERSATION.answer.swap(0, Ordering::Acquire);
            answer != 0
        });
        assert!(answered, "a CPU stopped while it was starting");
        lead(before, answer, cpu::timestamp())
    };
    (1..=QUESTIONS).map(ask).max_by_key(|lead| lead.unsigned_abs()).unwrap_or(0)
}

/// Sets the clock of this CPU as the first one's, if possible, and lets that one check it.
pub fn follow_first_cpu() {
    #[cfg(feature = "qemu")]
    crate::selftest::disturb_clock();
    let same_feature = cpus::current().processor.get().is_some_and(|p| p.has(Feature::TscAdjust));
    if let Some(adjustment) = clock().adjustment.filter(|_| same_feature) {
        // SAFETY: this CPU has the register, and its timer has not started.
        unsafe {
            if cpu::clock_adjustment() != adjustment {
                cpu::set_clock_adjustment(adjustment);
            }
        }
    }
    for number in 1..=QUESTIONS {
        while CONVERSATION.question.load(Ordering::Acquire) != number {
            spin_loop();
        }
        let answer = cpu::timestamp();
        #[cfg(feature = "qemu")]
        let answer = crate::selftest::wrong_time(answer);
        CONVERSATION.answer.store(answer.max(1), Ordering::Release);
    }
}

/// Reads another clock with as little delay as possible.
fn read_with(other: impl Fn() -> u32) -> Reading {
    let attempts = (0..10).map(|_| {
        let before = cpu::timestamp();
        let value = other();
        Reading { before, value, after: cpu::timestamp() }
    });
    Reading::best(attempts).expect("there are several attempts")
}

fn measure_clock(acpi: &AcpiClock) -> u64 {
    let start = read_with(|| acpi.read());
    while acpi.ticks_since(start.value) < TIMER_HZ / 50 {
        spin_loop();
    }
    let end = read_with(|| acpi.read());
    let elapsed = acpi.0.ticks_between(start.value, end.value);
    scale(start.ticks_until(&end), TIMER_HZ.into(), elapsed.into())
}

fn measure_countdown(apic: &LocalApic, clock_hz: u64) -> u64 {
    apic.set_countdown(u32::MAX);
    let start = read_with(|| apic.countdown());
    while cpu::timestamp() - start.after < clock_hz / 50 {
        spin_loop();
    }
    let end = read_with(|| apic.countdown());
    apic.set_countdown(0);
    match start.value - end.value {
        0 => panic!("the timer of the CPU is stopped"),
        counted => scale(counted.into(), clock_hz, start.ticks_until(&end)),
    }
}

impl Clock {
    fn ticks(&self, microseconds: u64) -> u64 {
        scale(microseconds, self.hz, 1_000_000)
    }

    /// Asks for an interrupt at that time, or now if it is past, and forgets the previous
    /// request. It may come early, if the time is so far away that the counter does not reach.
    fn set_alarm(&self, time: u64) {
        match &self.alarm {
            // SAFETY: `start` has checked that the CPU has this mode.
            Alarm::Deadline => unsafe { apic::set_deadline(time.max(1)) },
            Alarm::Countdown { apic, hz } => {
                let left = scale(time.saturating_sub(cpu::timestamp()), *hz, self.hz);
                apic.set_countdown(u32::try_from(left.saturating_add(1)).unwrap_or(u32::MAX));
            }
        }
    }
}

/// Regular interrupts of a CPU that does not run threads yet. The time of each one depends on
/// the previous one's, not on when it was handled, so delays do not add up.
pub struct Ticks {
    /// Clock ticks from one to the next, 0 if they are off.
    period: AtomicU64,
    next: AtomicU64,
    count: AtomicU64,
}

impl Ticks {
    pub const fn new() -> Self {
        Self { period: AtomicU64::new(0), next: AtomicU64::new(0), count: AtomicU64::new(0) }
    }
}

/// Starts to count periods of that length on this CPU, from 0.
pub fn start_ticks(microseconds: u64) {
    let (clock, ticks) = (clock(), &cpus::current().ticks);
    stop_ticks();
    let period = clock.ticks(microseconds);
    let next = cpu::timestamp() + period;
    ticks.count.store(0, Ordering::Relaxed);
    ticks.next.store(next, Ordering::Relaxed);
    ticks.period.store(period, Ordering::Relaxed);
    clock.set_alarm(next);
}

/// The timer may still interrupt once more, but it does not count.
pub fn stop_ticks() {
    cpus::current().ticks.period.store(0, Ordering::Relaxed);
}

/// Those of this CPU.
pub fn ticks() -> u64 {
    cpus::current().ticks.count.load(Ordering::Relaxed)
}

/// Handles the interrupt of the timer.
pub fn on_timer() {
    let ticks = &cpus::current().ticks;
    let (Some(clock), period @ 1..) = (CLOCK.get(), ticks.period.load(Ordering::Relaxed)) else { return };
    let mut next = ticks.next.load(Ordering::Relaxed);
    if cpu::timestamp() >= next {
        next += period;
        ticks.next.store(next, Ordering::Relaxed);
        ticks.count.fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "qemu")]
        crate::selftest::on_tick();
    }
    clock.set_alarm(next);
}

/// Without a timer, the kernel would stop later on, while waiting for something. It is
/// better to know why.
pub fn check() {
    measure_ticks(2, None);
}

/// Returns the microseconds that some ticks of 1 ms took. The time comes from the chipset, if
/// possible, so that the log shows whether the CPU declares its true frequency.
fn measure_ticks(count: u64, acpi: Option<AcpiClock>) -> u64 {
    let clock = clock();
    let acpi_start = acpi.map(|acpi| (acpi, acpi.read()));
    let start = cpu::timestamp();
    start_ticks(1000);
    let mut seen = 0;
    while seen < count {
        // A virtual machine on a busy computer can get all of them late, but it gets them.
        let has_come = wait_until(2_000_000, || ticks() > seen);
        assert!(has_come, "the timer of CPU {} does not work", cpus::current().number);
        seen = ticks();
    }
    let elapsed = match acpi_start {
        Some((acpi, start)) => scale(acpi.ticks_since(start).into(), 1_000_000, TIMER_HZ.into()),
        None => scale(cpu::timestamp() - start, 1_000_000, clock.hz),
    };
    stop_ticks();
    elapsed
}
