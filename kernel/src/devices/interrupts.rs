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

//! From the message of a device to the thread that waits for it.
//!
//! Each interrupt that somebody listens to has a vector of its own, in one of the CPUs. The kernel only
//! tells the driver. What comes before the driver waits again is silenced, so a device that never stops
//! asking does not take the CPU from the others.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};

use alisio_abi::program::{Error, MAX_INTERRUPTS};
use alisio_kcore::acpi::Input;
use alisio_kcore::pci::{Attention, Function, Message, Reaction, Single};

use super::Device;
use super::registers::{Configuration, Entry};
use crate::cpus::{self, PerCpu};
use crate::interrupts;
use crate::iommu;
use crate::lock::Lock;
use crate::threads;
use crate::waits::{self, Event};

/// The vectors for devices. Those before are exceptions, and the interrupts of the first PCs; those after
/// are of the kernel (`crate::interrupts`).
const FIRST: u8 = 48;
const COUNT: usize = 192;
const _: () = assert!(FIRST as usize + COUNT == 0xf0);

/// What there is for each vector. Its lock comes before those of the lines.
static VECTORS: [Lock<Slot>; COUNT] = [const { Lock::new(Slot::Unused) }; COUNT];

enum Slot {
    Unused,
    Used(Arc<Line>),
    /// It was of a device that could still have sent something when it was silenced.
    Left,
}

/// One of the interrupts of a device, for its driver. When it is dropped, it is silenced.
pub struct Interrupt {
    device: Arc<Device>,
    number: u16,
    /// Position in [`VECTORS`].
    vector: usize,
    /// What its driver waits for, after [`Self::prepare_to_wait`].
    pub event: Arc<Event>,
    line: Arc<Line>,
}

struct Line {
    signals: Signals,
    /// Whoever changes it also changes whether the device is silent.
    attention: Lock<Attention>,
    event: Arc<Event>,
}

/// What to change in the device.
pub enum Signals {
    Entry(Entry),
    Single(Function<Configuration>, Single),
    /// The one of an interrupt controller where its line arrives. What changes while it is silent is lost,
    /// but then the driver looks before it waits: see [`Interrupt::prepare_to_wait`].
    Line(Input),
}

impl Signals {
    fn start(&self, message: Message) {
        match self {
            Self::Entry(entry) => entry.start(message),
            Self::Single(function, single) => single.start(function, message),
            Self::Line(input) => interrupts::start_line(input, message),
        }
    }

    fn silence(&self, is_silent: bool) {
        match self {
            Self::Entry(entry) => entry.silence(is_silent),
            Self::Single(function, single) => single.silence(function, is_silent),
            Self::Line(input) => interrupts::silence_line(input, is_silent),
        }
    }
}

impl Interrupt {
    /// The current account pays for it.
    pub(super) fn new(device: Arc<Device>, number: u16, signals: Signals) -> Result<Self, Error> {
        let (attention, event) = (Lock::new(Attention::default()), Arc::new(Event::new(true)));
        let line = Arc::new(Line { signals, attention, event: event.clone() });
        let vector = VECTORS.iter().position(|slot| {
            let mut slot = slot.lock();
            let is_free = !matches!(*slot, Slot::Used(_));
            if is_free {
                *slot = Slot::Used(line.clone());
            }
            is_free
        });
        let vector = vector.ok_or(Error::FULL)?;
        let sender = device.sender();
        let is_checked = sender.is_some() && iommu::checks_interrupts();
        let (cpu, sent) = (next_cpu(is_checked), FIRST + vector as u8);
        let message = sender.and_then(|sender| sender.let_interrupt(sent, cpu));
        line.signals.start(message.unwrap_or_else(|| Message::to(cpu as u8, sent)));
        Ok(Self { device, number, vector, event, line })
    }

    /// Its driver has seen all that there was, and what comes from here on is news.
    pub fn prepare_to_wait(&self) {
        let mut attention = self.line.attention.lock();
        let was_silent = attention.on_wait();
        if was_silent {
            self.line.signals.silence(false);
        }
        drop(attention);
        if was_silent {
            waits::with(|waits| waits.signal(&self.event));
        }
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        self.line.signals.silence(true);
        if let Some(sender) = self.device.sender() {
            sender.forget_interrupt(FIRST + self.vector as u8);
        }
        // From here on, no CPU is using the line.
        let slot = core::mem::replace(&mut *VECTORS[self.vector].lock(), Slot::Left);
        drop(slot);
        self.device.forget_number(self.number);
    }
}

/// Each one goes to another CPU, so that they all do a part. An IOMMU can send them to any of them.
fn next_cpu(is_checked: bool) -> u32 {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    // By itself, a message only has room for 8 bits, and the largest number is all of the CPUs. There always
    // is one: the first has the number 0 in most computers, and a small one in the rest.
    let reachable = || cpus::working().map(PerCpu::apic_id).filter(|id| is_checked || *id < 0xff);
    let position = NEXT.fetch_add(1, Ordering::Relaxed) % reachable().count().max(1);
    reachable().nth(position).expect("there must be a CPU that devices can reach")
}

/// An interrupt has arrived at this CPU, which has the rest of them off. Returns whether it was, or could
/// be, of a device.
pub fn arrive(vector: u8) -> bool {
    let Some(slot) = vector.checked_sub(FIRST).and_then(|index| VECTORS.get(usize::from(index))) else {
        return false;
    };
    #[cfg(feature = "qemu")]
    crate::selftest::FROM_DEVICES.fetch_add(1, Ordering::Relaxed);
    let slot = slot.lock();
    let line = match &*slot {
        Slot::Unused => return false,
        Slot::Left => return true,
        Slot::Used(line) => line,
    };
    let mut attention = line.attention.lock();
    let reaction = attention.on_interrupt();
    if reaction == Reaction::Silence {
        line.signals.silence(true);
    }
    drop(attention);
    let must_look = reaction == Reaction::Tell && waits::signal_soon(&line.event);
    drop(slot);
    if must_look {
        // The driver can start to run here.
        threads::look_again();
    }
    true
}

/// Which interrupts of a device are in use, one bit for each.
#[derive(Default)]
pub struct Numbers(u64);

const _: () = assert!(MAX_INTERRUPTS as u32 == u64::BITS);

impl Numbers {
    /// `count` is how many the device has.
    pub fn take(&mut self, number: u64, count: u16) -> Result<u16, Error> {
        if number >= u64::from(count).min(MAX_INTERRUPTS) {
            return Err(Error::BAD_ARGUMENT);
        }
        let bit = 1 << number;
        if self.0 & bit != 0 {
            return Err(Error::IN_USE);
        }
        self.0 |= bit;
        Ok(number as u16)
    }

    pub fn leave(&mut self, number: u16) {
        self.0 &= !(1 << number);
    }
}
