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

//! The chips that only let each device use what it was lent, if the computer has them (docs/adr/0014).
//!
//! What they have to be told is in `alisio_kcore::iommu`. Here is who sees what: a device with a driver sees
//! a [`Domain`], where its loans are, and without one, nothing. Either all the units are used or none is, so
//! that nobody has to know which devices are safe.
//!
//! The lock of a domain and that of a unit are never held at the same time.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;
use core::ptr::{with_exposed_provenance, with_exposed_provenance_mut};

use alisio_abi::boot::{MemoryRegion, PAGE_SIZE, ram_ranges};
use alisio_abi::program::{Error, Rights};
use alisio_arch::{apic::LocalApic, cpu};
use alisio_kcore::acpi::{Remapping, UnitPlace};
use alisio_kcore::cpu::{Cpu, Feature};
use alisio_kcore::iommu::{
    self, Access, Addresses, Capabilities, Care, Checks, Interrupts, Mode, Registers, Sight, Tables,
};
use alisio_kcore::pci::{Message, Place};
use alisio_kcore::scheduler::{Importance, ThreadId};

use crate::console::println;
use crate::lock::Lock;
use crate::memory::{self, Room, direct_map, map_device};
use crate::once::Once;
use crate::space::Memory;
use crate::{devices, interrupts, threads};

/// `None` if they are not used.
static ALL: Once<Units> = Once::new();

struct Units {
    each: Vec<Unit>,
    /// Of the computer.
    memory: &'static [MemoryRegion],
    /// `None` if any device can send any interrupt.
    interrupts: Once<Lock<Interrupts>>,
}

struct Unit {
    segment: u16,
    address: u64,
    registers: Lock<iommu::Unit<Mapped, Ram>>,
    capabilities: Capabilities,
    ram: Ram,
}

/// Where the registers of a unit are.
struct Mapped(usize);

impl Registers for Mapped {
    fn read(&self, offset: u32) -> u32 {
        // SAFETY: all of those that the unit has are mapped, for good. Reading them has no effects.
        unsafe { with_exposed_provenance::<u32>(self.0 + offset as usize).read_volatile() }
    }

    fn write(&self, offset: u32, value: u32) {
        // SAFETY: as above. The tables that it is told to use are right, and stay until it is told that they
        // are not.
        unsafe { with_exposed_provenance_mut::<u32>(self.0 + offset as usize).write_volatile(value) };
    }

    fn read_wide(&self, offset: u32) -> u64 {
        // SAFETY: as in `read`.
        unsafe { with_exposed_provenance::<u64>(self.0 + offset as usize).read_volatile() }
    }

    fn write_wide(&self, offset: u32, value: u64) {
        // SAFETY: as in `write`.
        unsafe { with_exposed_provenance_mut::<u64>(self.0 + offset as usize).write_volatile(value) };
    }
}

/// The memory where the tables are. The current account pays for each page, and must have a [`Room`] unless
/// this is still starting.
#[derive(Clone, Copy)]
struct Ram {
    is_watched: bool,
    /// Size of a line of the caches.
    line: usize,
}

impl iommu::Memory for Ram {
    fn is_watched(&self) -> bool {
        self.is_watched
    }

    fn take_page(&mut self) -> Option<u64> {
        memory::take_page()
    }

    fn free_page(&mut self, page: u64) {
        memory::free_page(page);
    }

    fn read(&self, address: u64) -> u64 {
        // SAFETY: it is in one of the pages of `take_page`, which are in the direct map. The unit can be
        // writing there, so it has to be looked at each time.
        unsafe { direct_map(address).read_volatile() }
    }

    fn write(&mut self, address: u64, value: u64) {
        // SAFETY: as above. A unit sees each value whole.
        unsafe { direct_map(address).write_volatile(value) };
    }

    fn flush(&mut self, address: u64, len: u64) {
        // SAFETY: as above.
        unsafe { cpu::flush(direct_map(address).cast(), len as usize, self.line) };
    }
}

/// Looks for the units, and only that: none of them changes until [`start`].
///
/// # Safety
/// Only once, after `memory::take_over`. `table` and `memory` must be what the firmware says, and nothing
/// else may use the units.
pub unsafe fn find(table: Option<&Remapping>, memory: &'static [MemoryRegion], is_wanted: bool) {
    // SAFETY: promised by the caller.
    let one = |place: UnitPlace| unsafe { Unit::find(&place) };
    let each = match table {
        _ if !is_wanted => Err("iommu=off".into()),
        None => Err("the firmware does not say that there is any".into()),
        Some(table) => table.units().map(one).collect::<Result<Vec<_>, String>>(),
    };
    match each {
        Ok(each) if !each.is_empty() => _ = ALL.set(Units { each, memory, interrupts: Once::new() }),
        Ok(_) => tell_there_is_none("the firmware says that there is none"),
        Err(why) => tell_there_is_none(&why),
    }
}

fn tell_there_is_none(why: &str) {
    println!("IOMMU: none, so a mistake in a driver can damage any memory ({why})");
}

/// The table, if the units are used.
pub fn in_use<'a, 'b>(table: Option<&'b Remapping<'a>>) -> Option<&'b Remapping<'a>> {
    table.filter(|_| ALL.get().is_some())
}

impl Unit {
    /// # Safety
    /// It must be what the firmware says, and nothing else may use it.
    unsafe fn find(place: &UnitPlace) -> Result<Self, String> {
        let address = place.address;
        let map = |start, len| {
            map_device(address + start, len).map_err(|e| format!("{address:x} cannot be reached: {e:?}"))
        };
        let registers = map(0, PAGE_SIZE)?.expose_provenance();
        let size = iommu::Unit::<_, Ram>::look_at(&Mapped(registers)).registers_size();
        if size > PAGE_SIZE {
            map(PAGE_SIZE, size - PAGE_SIZE)?;
        }
        let capabilities = iommu::Unit::<_, Ram>::look_at(&Mapped(registers));
        let ram = Ram { is_watched: capabilities.is_watching(), line: cpu::cache_line_size() };
        let Capabilities { basic, extended } = capabilities;
        let unit = iommu::Unit::new(Mapped(registers), ram)
            .map_err(|unfit| format!("{unfit}: {address:x}, which says {basic:x} {extended:x}"))?;
        Ok(Self { segment: place.segment, address, registers: Lock::new(unit), capabilities, ram })
    }
}

impl Units {
    /// The memory that a device always needs is never of the kernel, whatever the firmware says (8.4), and
    /// the device can reach it.
    fn can_reserve(&self, unit: &Unit, range: &Range<u64>) -> bool {
        let is_in = |(start, end): (u64, u64)| range.start < end && start < range.end;
        !ram_ranges(self.memory).any(is_in) && range.end <= 1 << self.shape(unit).1
    }

    /// How many levels the tables of a unit have, and how many bits devices can use, to reach all the RAM.
    fn shape(&self, unit: &Unit) -> (u32, u32) {
        let end = ram_ranges(self.memory).last().map_or(0, |(_, end)| end);
        unit.capabilities.levels_and_bits(u64::BITS - end.leading_zeros())
    }
}

/// Something that a unit can tell from the rest.
#[derive(Clone, Copy)]
pub struct Sender {
    unit: &'static Unit,
    /// How it knows it.
    source: u16,
}

impl Sender {
    /// The controller for devices that the MADT calls `id`. `None` if the firmware does not say who checks
    /// it. `table` is there if the units are used.
    pub fn of_controller(table: &Remapping, id: u8) -> Option<Self> {
        let (unit, source) = table.io_apic(id)?;
        Some(Self { unit: &ALL.get()?.each[unit], source })
    }

    /// Lets it interrupt that CPU, and returns how. `None` if nobody checks that.
    pub fn let_interrupt(&self, vector: u8, cpu: u32) -> Option<Message> {
        let mut ram = self.unit.ram;
        let message = checked()?.lock().set(vector, self.source, cpu, &mut ram);
        self.unit.registers.lock().forget_interrupts();
        Some(message)
    }

    /// Nobody can send that any more.
    pub fn forget_interrupt(&self, vector: u8) {
        if let Some(interrupts) = checked() {
            interrupts.lock().clear(vector, &mut self.unit.ram.clone());
            self.unit.registers.lock().forget_interrupts();
        }
    }
}

/// What stands between a device and the memory.
pub struct Guard {
    pub sender: Sender,
    reserved: Vec<Range<u64>>,
    /// Whether the unit cannot tell it from others.
    pub is_hidden: bool,
    /// What it sees without a driver, if it always needs something.
    idle: Option<Domain>,
}

impl Guard {
    /// `None` if nobody checks what the device does. Only before [`start`].
    pub fn new(care: Care, place: Place, is_screen: bool) -> Option<Self> {
        let units = ALL.get()?;
        let unit = &units.each[care.unit?];
        let source = place.signature();
        let mut reserved = care.reserved;
        reserved.retain(|range| {
            let is_right = units.can_reserve(unit, range);
            if !is_right {
                println!("IOMMU: {place} does not get {range:x?}, which the firmware says that it needs");
            }
            is_right
        });
        unit.registers.lock().add(source).expect("there must be memory for each device");
        let sender = Sender { unit, source };
        let mut guard = Self { sender, reserved, is_hidden: care.is_hidden, idle: None };
        if !guard.reserved.is_empty() {
            guard.idle = Some(guard.new_domain().expect("there must be memory for each device"));
        }
        if is_screen {
            // Until it has a driver, the screen must go on as the firmware left it.
            unit.registers.lock().show(source, Sight::All);
        } else {
            guard.take_away();
        }
        Some(guard)
    }

    /// Where its driver can put things. The current account pays for it.
    pub fn new_domain(&self) -> Result<Domain, Error> {
        let units = ALL.get().expect("there is one");
        let unit = self.sender.unit;
        let (levels, bits) = units.shape(unit);
        let reserved = || self.reserved.iter();
        let count = 1 + reserved().map(|range| Tables::most_pages(range.end - range.start)).sum::<u64>();
        let _room = Room::new(count).ok_or(Error::OUT_OF_MEMORY)?;
        let addresses = Addresses::new(ram_ranges(units.memory), bits, &self.reserved)?;
        let mut ram = unit.ram;
        let number = unit.registers.lock().take_domain().ok_or(Error::FULL)?;
        let tables = Tables::new(levels, &mut ram).expect("there is room for it");
        let root = tables.root;
        let seen = Lock::new(Some(Seen { tables, addresses }));
        let domain = Domain { unit, number, root, levels, seen };
        for range in reserved() {
            let pages = |place: Range<u64>| place.step_by(PAGE_SIZE as usize);
            domain.map(range, Access { read: true, write: true }, pages)?;
        }
        Ok(domain)
    }

    /// From when this returns, the device sees that, and nothing else.
    pub fn show(&self, domain: &Domain) {
        let Domain { number, root, levels, .. } = *domain;
        let Sender { unit, source } = self.sender;
        unit.registers.lock().show(source, Sight::Tables { root, levels, domain: number });
    }

    /// From when this returns, the device does not see anything of a driver, and what it had already sent has
    /// arrived.
    pub fn take_away(&self) {
        match &self.idle {
            Some(idle) => self.show(idle),
            None => self.sender.unit.registers.lock().hide(self.sender.source),
        }
    }
}

/// `None` if any device can send any interrupt.
fn checked() -> Option<&'static Lock<Interrupts>> {
    ALL.get()?.interrupts.get()
}

/// Whether each device can only send its own interrupts.
pub fn checks_interrupts() -> bool {
    checked().is_some()
}

/// What a device sees, apart from the memory that it always needs.
pub struct Domain {
    unit: &'static Unit,
    number: iommu::Domain,
    root: u64,
    levels: u32,
    /// `None` once no device sees it.
    seen: Lock<Option<Seen>>,
}

struct Seen {
    tables: Tables,
    addresses: Addresses,
}

/// How much is changed each time. Meanwhile, this CPU does not receive interrupts.
const AT_ONCE: u64 = 64 * PAGE_SIZE;

/// The parts of some addresses that are changed at once.
fn parts(all: &Range<u64>) -> impl Iterator<Item = Range<u64>> + use<> {
    let end = all.end;
    all.clone().step_by(AT_ONCE as usize).map(move |start| start..end.min(start + AT_ONCE))
}

impl Domain {
    fn change<R>(&self, job: impl FnOnce(&mut Seen) -> R) -> Result<R, Error> {
        self.seen.lock().as_mut().map(job).ok_or(Error::NO_PERMISSION)
    }

    /// `pages` says what goes in a part of `place`. The caller has a [`Room`] for the tables.
    fn map<I: Iterator<Item = u64>>(
        &self,
        place: &Range<u64>,
        access: Access,
        pages: impl Fn(Range<u64>) -> I,
    ) -> Result<(), Error> {
        let mut ram = self.unit.ram;
        for part in parts(place) {
            let start = part.start;
            self.change(|seen| seen.tables.map(start, pages(part), access, &mut ram))??;
        }
        self.unit.registers.lock().has_mapped(self.number);
        Ok(())
    }

    /// Puts a part of a memory somewhere, until what this gives is dropped. The current account pays for the
    /// tables.
    pub fn lend(
        self: &Arc<Self>,
        memory: &Memory,
        [offset, size]: [u64; 2],
        access: Rights,
    ) -> Result<Lent, Error> {
        let room = Room::new(Tables::most_pages(size)).ok_or(Error::OUT_OF_MEMORY)?;
        let start = self.change(|seen| seen.addresses.take(size))??;
        let lent = Lent { domain: self.clone(), place: start..start + size };
        let write = access.include(Rights::WRITE);
        // Some units have no way to let a device only write.
        let must_read = write && !self.unit.capabilities.lets_read_nothing();
        let access = Access { read: access.include(Rights::READ) || must_read, write };
        self.map(&lent.place, access, |part| {
            memory.addresses(offset + part.start - start, part.end - part.start)
        })?;
        drop(room);
        Ok(lent)
    }

    /// No device sees it any more. What it had lent can be used for something else.
    pub fn end(&self) {
        let Some(seen) = self.seen.lock().take() else { return };
        self.unit.registers.lock().leave_domain(self.number);
        seen.tables.free(&mut self.unit.ram.clone());
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        self.end();
    }
}

/// Something that a device sees.
pub struct Lent {
    domain: Arc<Domain>,
    /// Where, for the device.
    pub place: Range<u64>,
}

impl Drop for Lent {
    /// When this ends, the device does not reach it, and what it had sent there has arrived.
    fn drop(&mut self) {
        let mut ram = self.domain.unit.ram;
        for part in parts(&self.place) {
            let count = (part.end - part.start) / PAGE_SIZE;
            if self.domain.change(|seen| seen.tables.unmap(part.start, count, &mut ram)).is_err() {
                return;
            }
        }
        self.domain.unit.registers.lock().forget(self.domain.number);
        _ = self.domain.change(|seen| seen.addresses.give_back(self.place.start));
    }
}

/// Decides how interrupts work in this computer, and turns the units on if they are used: from here on,
/// devices only see what their [`Guard`] says.
///
/// # Safety
/// Only once, after [`find`] and after each device has its guard, and before the CPUs change to that mode.
/// `table` must be the same.
pub unsafe fn start(table: Option<&Remapping>, processor: &Cpu) -> Mode {
    let units = ALL.get().zip(table);
    let all = || units.iter().flat_map(|(units, _)| &units.each);
    let checks =
        units.map_or(Checks::Nothing, |(_, table)| Checks::of(table, all().map(|unit| unit.capabilities)));
    let mode = Mode::choose(processor.has(Feature::X2apic), LocalApic::is_in_x2apic(), checks);
    let Some((units, _)) = units else { return mode };
    if mode.is_checked {
        // All of them read it.
        let mut ram = Ram { is_watched: all().all(|unit| unit.ram.is_watched), ..units.each[0].ram };
        let table = Interrupts::new(mode.is_x2apic, &mut ram).expect("there must be memory for a page");
        units.interrupts.set(Lock::new(table));
    }
    for unit in all() {
        let table = units.interrupts.get().map(Lock::lock);
        unit.registers.lock().start(table.as_deref());
    }
    println!(
        "IOMMU: each device only sees what it is lent, and {}",
        if mode.is_checked { "only sends its own interrupts" } else { "can send any interrupt" }
    );
    for unit in all() {
        let Capabilities { basic, extended } = unit.capabilities;
        println!("  unit at {:x}, which says {basic:x} {extended:x}", unit.address);
    }
    mode
}

/// Who looks at what the units have blocked.
static WATCHER: Once<ThreadId> = Once::new();

/// Starts to look at what they block. That CPU receives the news.
pub fn watch(apic_id: u32) {
    let Some(units) = ALL.get() else { return };
    let watcher = threads::spawn(Importance::Normal, || {
        loop {
            match look_at_faults() {
                // A device can go on for ever, and nobody waits for this.
                true => threads::sleep(10_000),
                false => threads::park(None),
            }
        }
    });
    WATCHER.set(watcher.expect("there must be memory for a thread").id());
    // The identifiers over 8 bits only exist in the mode where the unit takes the rest from there (5.1.6.2).
    let message = Message::to(apic_id as u8, interrupts::BLOCKED);
    for unit in &units.each {
        unit.registers.lock().tell_faults(message, apic_id & !0xff);
    }
}

/// It never ends.
#[cfg(feature = "qemu")]
pub fn has_watcher() -> bool {
    WATCHER.get().is_some()
}

/// A unit has blocked something.
pub fn on_interrupt() {
    if let Some(watcher) = WATCHER.get() {
        threads::wake(*watcher);
    }
}

/// Tells what the units have blocked, and ends the drivers whose devices tried it. Returns whether there can
/// be more.
pub fn look_at_faults() -> bool {
    const AT_ONCE: usize = 32;
    let mut has_more = false;
    for unit in ALL.get().iter().flat_map(|units| &units.each) {
        let next = || {
            let mut registers = unit.registers.lock();
            let fault = registers.take_fault()?;
            // A moment later, it could be the device of another driver.
            let culprit = devices::culprit(unit.segment, fault.source);
            // Once is enough.
            registers.ignore(fault.source);
            Some((fault, culprit))
        };
        let count =
            core::iter::from_fn(next).take(AT_ONCE).map(|(fault, culprit)| culprit.answer_for(fault)).count();
        has_more |= count == AT_ONCE;
    }
    has_more
}
