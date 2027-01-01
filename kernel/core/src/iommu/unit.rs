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

//! What to write in the registers of a unit, and in which order.

use core::fmt;
use core::hint::spin_loop;

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::Error;

use super::{Interrupts, Memory};
use crate::pci::Message;

/// How to reach the registers of a unit, by their offset. Each access arrives once, and in order.
pub trait Registers {
    fn read(&self, offset: u32) -> u32;
    fn write(&self, offset: u32, value: u32);
    /// For those of 64 bits.
    fn read_wide(&self, offset: u32) -> u64;
    fn write_wide(&self, offset: u32, value: u64);
}

// Offsets of the registers (11.4).
const CAPABILITIES: u32 = 0x08;
const MORE_CAPABILITIES: u32 = 0x10;
const COMMAND: u32 = 0x18;
const STATUS: u32 = 0x1c;
const ROOT: u32 = 0x20;
const FAULT_STATUS: u32 = 0x34;
const FAULT_CONTROL: u32 = 0x38;
const FAULT_DATA: u32 = 0x3c;
const FAULT_ADDRESS: u32 = 0x40;
const FAULT_UPPER_ADDRESS: u32 = 0x44;
const PROTECTED_MEMORY: u32 = 0x64;
const QUEUE_HEAD: u32 = 0x80;
const QUEUE_TAIL: u32 = 0x88;
const QUEUE: u32 = 0x90;
const INTERRUPTS: u32 = 0xb8;

// Bits of the command, and of the status that says when it is done (11.4.4).
const TRANSLATE: u32 = 1 << 31;
const SET_ROOT: u32 = 1 << 30;
const USE_QUEUE: u32 = 1 << 26;
const CHECK_INTERRUPTS: u32 = 1 << 25;
const SET_INTERRUPTS: u32 = 1 << 24;
/// Messages that do not say which entry they are for arrive too.
const LET_OLD_MESSAGES: u32 = 1 << 23;
/// Those that keep things on: the rest only do something once.
const KEPT: u32 = 0x96ff_ffff;

// Of the status of faults (11.4.7.1).
const TOO_MANY: u32 = 1 << 0;
const IS_PENDING: u32 = 1 << 1;
/// It did not understand something in the queue, or a device did not answer.
const QUEUE_ERRORS: u32 = 0b111 << 4;

/// What a unit can do (11.4.2 and 11.4.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub basic: u64,
    pub extended: u64,
}

impl Capabilities {
    /// How many different ways of seeing the memory there can be at once.
    pub fn domains(&self) -> u32 {
        16 << (2 * (self.basic & 0b111)).min(12)
    }

    /// Those of the addresses that devices can use.
    fn address_bits(&self) -> u32 {
        (self.basic >> 16 & 0x3f) as u32 + 1
    }

    /// From the fewest.
    fn all_levels(&self) -> impl DoubleEndedIterator<Item = u32> {
        let basic = self.basic;
        (3..=5).filter(move |levels| basic >> (8 + levels - 2) & 1 != 0)
    }

    /// The fewest that the tables can have for addresses of that many bits, or the most that there are if
    /// they are not enough. And how many bits devices can use then.
    pub fn levels_and_bits(&self, wanted: u32) -> (u32, u32) {
        let bits_of = |levels: u32| (12 + 9 * levels).min(self.address_bits());
        let enough = self.all_levels().find(|levels| bits_of(*levels) >= wanted);
        let levels = enough.or(self.all_levels().next_back()).expect("it was checked");
        (levels, bits_of(levels))
    }

    /// Whether it sees what the CPUs have not written to the RAM yet.
    pub fn is_watching(&self) -> bool {
        self.extended & 1 << 0 != 0
    }

    /// It can remember that there was nothing, or take a while to see what is new (6.1 and 6.8).
    fn must_know_what_is_new(&self) -> bool {
        const NEEDS_FLUSH: u64 = 1 << 4;
        const REMEMBERS_NOTHING: u64 = 1 << 7;
        self.basic & (NEEDS_FLUSH | REMEMBERS_NOTHING) != 0
    }

    /// Whether a device can read nothing from where it can only write, to know that the rest has arrived
    /// (3.14).
    pub fn lets_read_nothing(&self) -> bool {
        self.basic & 1 << 22 != 0
    }

    pub fn checks_interrupts(&self) -> bool {
        self.extended & 1 << 3 != 0
    }

    /// Whether it can send interrupts to CPUs with identifiers of 32 bits, as those of x2APIC mode.
    pub fn has_wide_ids(&self) -> bool {
        self.checks_interrupts() && self.extended & 1 << 4 != 0
    }

    /// Offset of the first register for faults, and how many there are, of 16 bytes.
    fn faults(&self) -> (u32, u32) {
        ((self.basic >> 24 & 0x3ff) as u32 * 16, (self.basic >> 40 & 0xff) as u32 + 1)
    }

    /// How many bytes of registers this uses.
    pub fn registers_size(&self) -> u64 {
        let (start, count) = self.faults();
        u64::from(start + 16 * count).max(PAGE_SIZE)
    }

    fn check(&self) -> Result<(), Unfit> {
        const HAS_QUEUE: u64 = 1 << 1;
        const LETS_THROUGH: u64 = 1 << 6;
        if self.basic == 0 || self.basic == u64::MAX {
            Err(Unfit::Silent)
        } else if self.extended & HAS_QUEUE == 0 {
            Err(Unfit::NoQueue)
        } else if self.extended & LETS_THROUGH == 0 {
            Err(Unfit::NoWayThrough)
        } else if self.all_levels().next().is_none() {
            Err(Unfit::NoTables)
        } else {
            Ok(())
        }
    }
}

/// Why the kernel does not use a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unfit {
    /// There is nothing there, whatever the firmware says.
    Silent,
    /// It can only be told what to forget in a way that newer units do not have.
    NoQueue,
    /// It has no way of leaving a device alone.
    NoWayThrough,
    /// It has no tables of 3, 4 or 5 levels.
    NoTables,
    OutOfMemory,
}

impl fmt::Display for Unfit {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Silent => "it does not answer",
            Self::NoQueue => "it is too old: it has no queue",
            Self::NoWayThrough => "it is too old: it cannot leave the graphics card alone",
            Self::NoTables => "it has no tables that the kernel knows",
            Self::OutOfMemory => "there is no memory for it",
        })
    }
}

/// The number of one way of seeing the memory. What a unit remembers is of one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Domain(pub u16);

/// How a device sees the memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sight {
    /// All of it, as if there was no unit.
    All,
    /// What [`super::Tables`] say.
    Tables { root: u64, levels: u32, domain: Domain },
}

/// Something that a device could not do (7.1 and 11.4.7.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    /// `Place::signature` of the device.
    pub source: u16,
    /// See table 30 of the manual, and table 15 for interrupts.
    pub reason: u8,
    pub attempt: Attempt,
}

/// The addresses are of pages, and those that the device knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt {
    Read(u64),
    Write(u64),
    /// With the number of an entry.
    Interrupt(u16),
}

impl fmt::Display for Attempt {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Read(address) => write!(f, "read at {address:#x}"),
            Self::Write(address) => write!(f, "write at {address:#x}"),
            Self::Interrupt(number) => write!(f, "send the interrupt {number}"),
        }
    }
}

/// How many times to ask before giving up. Each one takes at least 0.1 microseconds in any computer, and those
/// that wait for the unit in other CPUs have less patience than seconds.
const PATIENCE: u32 = 1_000_000;

/// Pages that a unit needs, besides those for each bus.
const PAGES: usize = 3;

/// One of the units. Only one CPU at a time can use it.
///
/// If it stops doing what it is told, there is no way to know what the devices can reach, so the system
/// stops.
#[derive(Debug)]
pub struct Unit<R, M> {
    pub capabilities: Capabilities,
    registers: R,
    memory: M,
    /// Of the table with an entry for each bus.
    root: u64,
    /// Of the page with what it has to forget.
    queue: u64,
    /// Where the next thing goes, in bytes.
    tail: u64,
    /// Of the page where it says how far it has gone.
    progress: u64,
    /// How many times it was told to say it.
    asked: u32,
    /// One bit for each domain that is in use.
    domains: [u64; 4],
    /// Whether some device must not see everything.
    must_translate: bool,
    /// How far [`Self::start`] has gone.
    has_queue: bool,
    has_started: bool,
}

impl<R: Registers, M: Memory> Unit<R, M> {
    /// This does not change anything in the unit until [`Self::start`]. The rest can be used before.
    pub fn new(registers: R, mut memory: M) -> Result<Self, Unfit> {
        let capabilities = Self::look_at(&registers);
        capabilities.check()?;
        let pages = [(); PAGES].map(|()| memory.take_table());
        let [Some(root), Some(queue), Some(progress)] = pages else {
            pages.into_iter().flatten().for_each(|page| memory.free_page(page));
            return Err(Unfit::OutOfMemory);
        };
        Ok(Self {
            capabilities,
            registers,
            memory,
            root,
            queue,
            tail: 0,
            progress,
            asked: 0,
            // 0 is of the unit if it remembers what there is not (6.1), and the other is for those that see
            // everything.
            domains: [1 << 0 | 1 << EVERYTHING.0, 0, 0, 0],
            must_translate: false,
            has_queue: false,
            has_started: false,
        })
    }

    pub fn look_at(registers: &R) -> Capabilities {
        let [basic, extended] = [CAPABILITIES, MORE_CAPABILITIES].map(|at| registers.read_wide(at));
        Capabilities { basic, extended }
    }

    /// From here on the unit does what this says, whatever the firmware left. With `interrupts`, devices only
    /// send those that are there.
    pub fn start(&mut self, interrupts: Option<&Interrupts>) {
        self.set_silent(true);
        if self.is(CHECK_INTERRUPTS) {
            self.command(CHECK_INTERRUPTS, false);
        }
        if self.is(USE_QUEUE) {
            // It must have nothing to do (6.5.2).
            let is_empty =
                |unit: &Self| unit.registers.read_wide(QUEUE_HEAD) == unit.registers.read_wide(QUEUE_TAIL);
            self.wait_until(is_empty);
            self.command(USE_QUEUE, false);
        }
        while self.take_fault().is_some() {}
        self.registers.write(FAULT_STATUS, TOO_MANY | QUEUE_ERRORS);

        self.tail = 0;
        self.registers.write_wide(QUEUE_TAIL, 0);
        self.registers.write_wide(QUEUE, self.queue); // one page, and 16 bytes for each thing
        self.command(USE_QUEUE, true);
        self.has_queue = true;

        self.registers.write_wide(ROOT, self.root); // legacy mode: 128 bits for each device
        self.command(SET_ROOT, true);
        self.forget_everything();
        if self.is(LET_OLD_MESSAGES) {
            self.command(LET_OLD_MESSAGES, false);
        }
        if let Some(Interrupts { address, is_wide }) = interrupts {
            let wide = if *is_wide { 1 << 11 } else { 0 };
            self.registers.write_wide(INTERRUPTS, address | wide | (Interrupts::BITS - 1));
            self.command(SET_INTERRUPTS, true);
            self.forget_interrupts();
            self.command(CHECK_INTERRUPTS, true);
        }
        self.stop_protecting();
        self.has_started = true;
        self.translate();
    }

    /// Without this, all the devices see everything, unless the firmware left it on. Nothing turns it off
    /// then: Linux does not either, because some graphics cards hang.
    fn translate(&mut self) {
        if self.has_started && self.must_translate && !self.is(TRANSLATE) {
            self.command(TRANSLATE, true);
        }
    }

    /// The firmware can leave some memory that no device reaches, whatever the tables say (11.4.8).
    fn stop_protecting(&self) {
        const ENABLED: u32 = 1 << 31;
        const ACTIVE: u32 = 1 << 0;
        const HAS_ANY: u64 = 0b11 << 5;
        if self.capabilities.basic & HAS_ANY == 0 {
            return;
        }
        let control = self.registers.read(PROTECTED_MEMORY);
        if control & (ENABLED | ACTIVE) != 0 {
            self.registers.write(PROTECTED_MEMORY, control & !(ENABLED | ACTIVE));
            self.wait_until(|unit| unit.registers.read(PROTECTED_MEMORY) & ACTIVE == 0);
        }
    }

    fn is(&self, status: u32) -> bool {
        self.registers.read(STATUS) & status != 0
    }

    /// Only one thing at a time, and it has to be done before the next (11.4.4.1).
    fn command(&self, what: u32, is_on: bool) {
        let kept = self.registers.read(STATUS) & KEPT;
        self.registers.write(COMMAND, if is_on { kept | what } else { kept & !what });
        self.wait_until(|unit| unit.is(what) == is_on);
    }

    fn wait_until(&self, has_come: impl Fn(&Self) -> bool) {
        for _ in 0..PATIENCE {
            if has_come(self) {
                return;
            }
            spin_loop();
        }
        let [status, faults] = [STATUS, FAULT_STATUS].map(|at| self.registers.read(at));
        panic!("the IOMMU does not answer: status {status:#x}, faults {faults:#x}");
    }

    /// Tells it to forget some things (6.5.2), and waits until it has. What devices had already sent has
    /// arrived too.
    fn tell(&mut self, what: &[[u64; 2]]) {
        /// Write that number there, when all the previous is done (6.5.2.9).
        const SAY_IT: u64 = 1 << 5 | 5;
        self.asked = self.asked.wrapping_add(1);
        let last = [u64::from(self.asked) << 32 | SAY_IT, self.progress];
        for [low, high] in what.iter().chain([&last]) {
            let place = self.queue + self.tail;
            self.memory.write(place, *low);
            self.memory.write(place + 8, *high);
            self.memory.show_all(place, 16);
            self.tail = (self.tail + 16) % PAGE_SIZE;
        }
        self.registers.write_wide(QUEUE_TAIL, self.tail);
        self.wait_until(|unit| {
            if unit.memory.read(unit.progress) as u32 == unit.asked {
                return true;
            }
            let errors = unit.registers.read(FAULT_STATUS) & QUEUE_ERRORS;
            assert_eq!(errors, 0, "the IOMMU does not understand what it was told");
            false
        });
    }

    /// Of all the pages of a domain, or of all of them (6.5.2.3). It waits for what was on its way.
    fn all_pages(&self, domain: Option<Domain>) -> [u64; 2] {
        let waits = (self.capabilities.basic >> 54 & 0b11) << 6;
        let which = domain.map_or(0b01 << 4, |domain| u64::from(domain.0) << 16 | 0b10 << 4);
        [which | waits | 2, 0]
    }

    /// What devices see. It does not happen often: when they get a driver, or lose it.
    fn forget_everything(&mut self) {
        /// Of what there is for each device (6.5.2.1).
        const ALL_DEVICES: [u64; 2] = [0b01 << 4 | 1, 0];
        if self.has_queue {
            // In that order (6.5.3.3).
            self.tell(&[ALL_DEVICES, self.all_pages(None)]);
        }
    }

    /// Something was taken away from the tables of a domain. When this returns, no device reaches it.
    pub fn forget(&mut self, domain: Domain) {
        self.tell(&[self.all_pages(Some(domain))]);
    }

    /// There is something new in the tables of a domain.
    pub fn has_mapped(&mut self, domain: Domain) {
        if self.capabilities.must_know_what_is_new() {
            self.forget(domain);
        }
    }

    /// Something has changed in the table of the interrupts. When this returns, the previous ones that were
    /// on their way have arrived.
    pub fn forget_interrupts(&mut self) {
        const ALL_ENTRIES: [u64; 2] = [4, 0]; // 6.5.2.8
        self.tell(&[ALL_ENTRIES]);
    }

    /// `None` if there are too many.
    pub fn take_domain(&mut self) -> Option<Domain> {
        let limit = self.capabilities.domains().min(u64::BITS * self.domains.len() as u32);
        let number = (0..limit as u16).find(|number| !self.has_domain(*number))?;
        self.domains[usize::from(number / 64)] |= 1 << (number % 64);
        Some(Domain(number))
    }

    fn has_domain(&self, number: u16) -> bool {
        self.domains[usize::from(number / 64)] >> (number % 64) & 1 != 0
    }

    /// After this, its tables can be used for something else. If a device still saw them, it could write in any
    /// memory, so the system stops.
    pub fn leave_domain(&mut self, domain: Domain) {
        const PRESENT: u64 = 1 << 0;
        let Domain(number) = domain;
        assert!(self.has_domain(number));
        let buses = (0..=u8::MAX).map(|bus| u16::from(bus) << 8).filter(|bus| self.entry_of(*bus).is_some());
        for source in buses.flat_map(|bus| bus..=bus | 0xff) {
            let entry = self.entry_of(source).expect("the bus has a table");
            let sees_it = self.memory.read(entry) & PRESENT != 0
                && self.memory.read(entry + 8) >> 8 & 0xffff == number.into();
            assert!(!sees_it, "{source:04x} still sees that");
        }
        self.domains[usize::from(number / 64)] &= !(1 << (number % 64));
    }

    /// Where the entry of a device is (9.3), if its bus has a table.
    fn entry_of(&self, source: u16) -> Option<u64> {
        let table = self.memory.read(self.entry_of_bus(source)) & !(PAGE_SIZE - 1);
        (table != 0).then_some(table + u64::from(source % 256) * 16)
    }

    fn entry_of_bus(&self, source: u16) -> u64 {
        self.root + u64::from(source / 256) * 16
    }

    /// Prepares what is necessary to [`Self::show`] something to a device, or to [`Self::hide`] it all.
    pub fn add(&mut self, source: u16) -> Result<(), Error> {
        const PRESENT: u64 = 1 << 0;
        if self.entry_of(source).is_none() {
            let table = self.memory.take_table().ok_or(Error::OUT_OF_MEMORY)?;
            self.memory.show(self.entry_of_bus(source), table | PRESENT);
            self.forget_everything();
        }
        Ok(())
    }

    /// From when this returns, the device sees that, and nothing of what it saw before.
    pub fn show(&mut self, source: u16, sight: Sight) {
        const PRESENT: u64 = 1 << 0;
        const LET_THROUGH: u64 = 0b10 << 2;
        let entry = self.entry_of(source).expect("it was added");
        let [low, high] = match sight {
            Sight::All => {
                // It has to be the most that there is (9.3).
                let levels = self.capabilities.all_levels().next_back().expect("it was checked");
                [LET_THROUGH | PRESENT, context_width(levels, EVERYTHING)]
            }
            Sight::Tables { root, levels, domain } => [root | PRESENT, context_width(levels, domain)],
        };
        // It must never be there by halves.
        self.memory.show(entry, 0);
        self.memory.show(entry + 8, high);
        self.memory.show(entry, low);
        self.forget_everything();
        self.must_translate |= sight != Sight::All;
        self.translate();
    }

    /// From when this returns, the device sees nothing.
    pub fn hide(&mut self, source: u16) {
        let entry = self.entry_of(source).expect("it was added");
        self.memory.show(entry, 0);
        self.forget_everything();
        self.must_translate = true;
        self.translate();
    }

    /// From here on, what the device tries and cannot do is not a fault for [`Self::take_fault`], until what it sees
    /// changes.
    pub fn ignore(&mut self, source: u16) {
        const NO_FAULTS: u64 = 1 << 1;
        if let Some(entry) = self.entry_of(source) {
            let low = self.memory.read(entry);
            self.memory.show(entry, low | NO_FAULTS);
            self.forget_everything();
        }
    }

    /// What to send when there are faults. `upper` is the upper half of the
    /// address, where the CPUs with identifiers of 32 bits have the rest of them (5.1.6).
    pub fn tell_faults(&self, message: Message, upper: u32) {
        self.registers.write(FAULT_DATA, message.data);
        self.registers.write(FAULT_ADDRESS, message.address);
        self.registers.write(FAULT_UPPER_ADDRESS, upper);
        self.set_silent(false);
    }

    /// Whether it does not tell anybody that there are faults. If there were any that nobody has looked at,
    /// it tells it later (11.4.7.2).
    fn set_silent(&self, is_silent: bool) {
        const SILENT: u32 = 1 << 31;
        const OTHERS: u32 = 0x3fff_ffff;
        let control = self.registers.read(FAULT_CONTROL) & OTHERS;
        self.registers.write(FAULT_CONTROL, if is_silent { control | SILENT } else { control });
        // It has arrived when this has.
        self.registers.read(FAULT_CONTROL);
    }

    /// Something that a device could not do, more or less from the oldest. After `None`, the unit tells it
    /// when there is another one.
    pub fn take_fault(&self) -> Option<Fault> {
        const IS_THERE: u32 = 1 << 31;
        let (start, count) = self.capabilities.faults();
        // Each time, only if something came while this was looking. A unit that contradicts itself must not
        // keep this CPU for ever.
        for _ in 0..100 {
            let status = self.registers.read(FAULT_STATUS);
            if status & (TOO_MANY | IS_PENDING) == 0 {
                break;
            }
            let first = status >> 8 & 0xff;
            for at in (0..count).map(|step| start + 16 * ((first + step) % count)) {
                let reason = self.registers.read(at + 12);
                if reason & IS_THERE != 0 {
                    let [low, high, source] = [0, 4, 8].map(|offset| self.registers.read(at + offset));
                    self.registers.write(at + 12, IS_THERE);
                    return Some(Fault::new([low, high, source, reason]));
                }
            }
            // There were no more. It lost others, and until it knows that this knows it, it does not look.
            self.registers.write(FAULT_STATUS, TOO_MANY);
        }
        None
    }
}

/// The only one for all the devices that see everything.
const EVERYTHING: Domain = Domain(1);

/// The second half of the entry of a device (9.3).
fn context_width(levels: u32, domain: Domain) -> u64 {
    u64::from(domain.0) << 8 | u64::from(levels - 2)
}

impl Fault {
    /// 11.4.7.6.
    fn new([low, high, source, reason]: [u32; 4]) -> Self {
        const IS_READ: u32 = 1 << 30;
        /// The first and the last that are about interrupts (table 15).
        const OF_INTERRUPTS: core::ops::RangeInclusive<u8> = 0x20..=0x2f;
        let address = u64::from(high) << 32 | u64::from(low & !0xfff);
        let (kind, reason) = (reason & IS_READ, reason as u8);
        let attempt = if OF_INTERRUPTS.contains(&reason) {
            Attempt::Interrupt((high >> 16) as u16)
        } else if kind != 0 {
            Attempt::Read(address)
        } else {
            Attempt::Write(address)
        };
        Self { source: source as u16, reason, attempt }
    }
}
