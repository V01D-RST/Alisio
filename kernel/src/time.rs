//! The clock, which is the time-stamp counter of the CPU, and the timer that follows it.

use core::hint::spin_loop;
use core::sync::atomic::{AtomicU64, Ordering};

use alisio_arch::apic::{self, LocalApic};
use alisio_arch::cpu;
use alisio_arch::port::CpuPorts;
use alisio_kcore::acpi::{TIMER_HZ, Timer};
use alisio_kcore::clock::{Reading, scale};
use alisio_kcore::cpu::{Cpu, Feature};

use crate::console::println;
use crate::interrupts;
use crate::once::Once;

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
}

/// What wakes the CPU up at a given time.
enum Alarm {
    /// The CPU compares its clock by itself.
    Deadline,
    /// A counter of the APIC with its own frequency.
    Countdown { apic: &'static LocalApic, hz: u64 },
}

static CLOCK: Once<Clock> = Once::new();

/// Finds out how fast the clock is, sets the timer up and checks that it works.
///
/// # Safety
/// Only once, after `interrupts::start`, which returned `apic`.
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
    CLOCK.set(Clock { hz, alarm });
    check_timer(acpi);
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

/// Regular interrupts. The time of each one depends on the previous one's, not on when it
/// was handled, so delays do not add up.
struct Ticks {
    /// Clock ticks from one to the next, 0 if they are off.
    period: AtomicU64,
    next: AtomicU64,
    count: AtomicU64,
}

static TICKS: Ticks = Ticks { period: AtomicU64::new(0), next: AtomicU64::new(0), count: AtomicU64::new(0) };

/// Starts to count periods of that length, from 0.
pub fn start_ticks(microseconds: u64) {
    let clock = CLOCK.get().expect("the clock has not started");
    stop_ticks();
    let period = clock.ticks(microseconds);
    let next = cpu::timestamp() + period;
    TICKS.count.store(0, Ordering::Relaxed);
    TICKS.next.store(next, Ordering::Relaxed);
    TICKS.period.store(period, Ordering::Relaxed);
    clock.set_alarm(next);
}

/// The timer may still interrupt once more, but it does not count.
pub fn stop_ticks() {
    TICKS.period.store(0, Ordering::Relaxed);
}

pub fn ticks() -> u64 {
    TICKS.count.load(Ordering::Relaxed)
}

/// Handles the interrupt of the timer.
pub fn on_timer() {
    let (Some(clock), period @ 1..) = (CLOCK.get(), TICKS.period.load(Ordering::Relaxed)) else { return };
    let mut next = TICKS.next.load(Ordering::Relaxed);
    if cpu::timestamp() >= next {
        next += period;
        TICKS.next.store(next, Ordering::Relaxed);
        TICKS.count.fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "qemu")]
        crate::selftest::on_tick();
    }
    clock.set_alarm(next);
}

/// Without a timer, the kernel would stop later on, while waiting for something. It is
/// better to know why. The time comes from the chipset, if possible, so that the log shows
/// whether the CPU declares its true frequency.
fn check_timer(acpi: Option<AcpiClock>) {
    const COUNT: u64 = 10;
    let clock = CLOCK.get().expect("the clock has not started");
    let acpi_start = acpi.map(|acpi| (acpi, acpi.read()));
    let start = cpu::timestamp();
    start_ticks(1000);
    while ticks() < COUNT {
        assert!(cpu::timestamp() - start < clock.hz, "the timer of the CPU does not work");
        spin_loop();
    }
    let elapsed = match acpi_start {
        Some((acpi, start)) => scale(acpi.ticks_since(start).into(), 1_000_000, TIMER_HZ.into()),
        None => scale(cpu::timestamp() - start, 1_000_000, clock.hz),
    };
    stop_ticks();
    let mode = match clock.alarm {
        Alarm::Deadline => "tsc-deadline",
        Alarm::Countdown { .. } => "countdown",
    };
    println!("timer: {mode}, {COUNT} ticks of 1 ms took {}.{:03} ms", elapsed / 1000, elapsed % 1000);
}
