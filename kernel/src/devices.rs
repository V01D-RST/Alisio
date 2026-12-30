//! Devices on PCI Express, where the firmware left them, and the programs that drive them
//! (docs/adr/0014).
//!
//! A device without a driver is never touched. When its driver ends, in whatever way, the device stops
//! before anything that it could be using is free: see [`stop`].

mod interrupts;
mod registers;

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};

use alisio_abi::program::{Error, Rights};
use alisio_kcore::acpi::ConfigurationSpace;
use alisio_kcore::pci::{
    Config, Function, Identity, Left, Messages, Place, StillActive, ZONES, Zone, find_all,
};

use crate::console::println;
use crate::lock::Lock;
use crate::memory::{self, map_device};
use crate::once::Once;
use crate::space::{Memory, Space};
use crate::threads;

pub use interrupts::{Interrupt, arrive};
use interrupts::{Numbers, Signals};
use registers::{Configuration, Entries};

/// All those that can have a driver. `None` until [`find`].
static ALL: Once<Vec<Arc<Device>>> = Once::new();

/// Something that a program can drive.
pub struct Device {
    place: Place,
    identity: Identity,
    function: Function<Configuration>,
    /// Those that lead to it, which have to let it act.
    bridges: Vec<Function<Configuration>>,
    /// Where the registers of the others start.
    others: Vec<u64>,
    /// Where the kernel sees the table of its interrupts, if it has one, since its first driver.
    entries: Once<Entries>,
    state: Lock<State>,
}

enum State {
    /// Nobody uses it.
    Free,
    /// It is being turned on or off, which takes a while.
    Changing,
    Driven(Driven),
}

/// What is known of a device while it has a driver.
struct Driven {
    /// Which process it is.
    driver: u64,
    zones: [Option<Zone>; ZONES],
    messages: Option<Messages>,
    /// Which of its interrupts somebody listens to.
    numbers: Numbers,
    /// Whether it can use the RAM and interrupt.
    can_act: bool,
}

/// Looks for all the devices, and only that: none of them changes. `spaces` must be what the firmware says.
///
/// # Safety
/// Only once, after `memory::take_over`. Nothing else may use the configuration of the devices.
pub unsafe fn find(spaces: impl Iterator<Item = ConfigurationSpace>) {
    let (mut devices, mut bridge_count) = (Vec::new(), 0);
    for space in spaces {
        let mut bus = None;
        let config = |place: Place| {
            if bus.is_none_or(|(number, _)| number != place.bus) {
                let address = space.address + Place { device: 0, function: 0, ..place }.offset();
                let registers = map_device(address, 1 << 20);
                let registers = registers.inspect_err(|e| println!("PCI bus {:x} ignored: {e:?}", place.bus));
                bus = Some((place.bus, registers.ok()));
            }
            let (_, registers) = bus?;
            let offset = Place { bus: 0, ..place }.offset() as usize;
            // SAFETY: promised by the caller, and that is mapped for good.
            registers.map(|registers| unsafe { Configuration::new(registers.wrapping_byte_add(offset)) })
        };
        let found = find_all(space.segment, space.buses.clone(), config);
        let zones: Vec<_> = found.iter().map(|found| found.function.zone_addresses()).collect();
        for (index, one) in found.iter().enumerate() {
            if one.function.is_bridge() {
                bridge_count += 1;
                continue;
            }
            let bridges = core::iter::successors(one.behind, |bridge| found[*bridge].behind);
            let others = zones.iter().enumerate().filter(|(other, _)| *other != index);
            devices.push(Arc::new(Device {
                place: one.place,
                identity: one.identity,
                function: one.function,
                bridges: bridges.map(|bridge| found[bridge].function).collect(),
                others: others.flat_map(|(_, zones)| zones.iter().flatten().copied()).collect(),
                entries: Once::new(),
                state: Lock::new(State::Free),
            }));
        }
    }
    println!("devices: {}, and {bridge_count} bridges", devices.len());
    for some in devices.chunks(4) {
        println!("{}", fmt::from_fn(|f| some.iter().try_for_each(|device| write!(f, "  {device}"))));
    }
    ALL.set(devices);
}

/// The ones that there are never change, nor their order.
pub fn get(index: u64) -> Option<Arc<Device>> {
    ALL.get()?.get(usize::try_from(index).ok()?).cloned()
}

/// Its number is only for the log. There is nothing here that tells one computer from another.
impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {}", self.place, self.identity)
    }
}

fn sleep(milliseconds: u32) {
    threads::sleep(u64::from(milliseconds) * 1000);
}

impl Device {
    /// What its configuration says at `offset`, which can be anything.
    pub fn read(&self, offset: u64) -> Result<u32, Error> {
        let offset = u16::try_from(offset).map_err(|_| Error::BAD_ARGUMENT)?;
        if !offset.is_multiple_of(4) || offset >= Configuration::SIZE {
            return Err(Error::BAD_ARGUMENT);
        }
        Ok(self.function.0.read(offset))
    }

    /// Turns it on for a process, whose thread is this one, and which will have it until [`stop`].
    pub fn start(&self, driver: u64) -> Result<(), Error> {
        let mut state = self.state.lock();
        if !matches!(*state, State::Free) {
            return Err(Error::IN_USE);
        }
        *state = State::Changing;
        drop(state);
        static WAS_TOLD: AtomicBool = AtomicBool::new(false);
        if !WAS_TOLD.swap(true, Ordering::Relaxed) {
            // STUB: until the kernel can use one.
            println!("drivers: there is no IOMMU, so a mistake in one of them can damage any memory");
        }
        let zones = self.function.turn_on(sleep);
        let state = match zones {
            Some(zones) => {
                let messages = self.prepare_messages(&zones);
                let numbers = Numbers::default();
                State::Driven(Driven { driver, zones, messages, numbers, can_act: false })
            }
            None => State::Free,
        };
        *self.state.lock() = state;
        zones.map(drop).ok_or(Error::GONE)
    }

    /// Leaves the table of its interrupts, if it has one, with all of them silent.
    fn prepare_messages(&self, zones: &[Option<Zone>; ZONES]) -> Option<Messages> {
        let messages = self.function.messages(zones)?;
        let Messages::Table(table) = messages else { return Some(messages) };
        let entries = self.entries.get().or_else(|| {
            let address = zones[table.zone]?.address + table.offset;
            let size = table.range().end - table.offset;
            let registers = map_device(address, size);
            let registers = registers.inspect_err(|e| println!("{self}: no table of interrupts: {e:?}"));
            // SAFETY: the device says that its table is there, and nobody else is going to see it. It is
            // mapped for good.
            Some(self.entries.set(unsafe { Entries::new(registers.ok()?, table.count) }))
        })?;
        entries.silence_all();
        table.set(&self.function, true);
        Some(messages)
    }

    /// Runs something that only its driver can do.
    fn as_driver<R>(
        &self,
        driver: u64,
        job: impl FnOnce(&mut Driven) -> Result<R, Error>,
    ) -> Result<R, Error> {
        match &mut *self.state.lock() {
            State::Driven(driven) if driven.driver == driver => job(driven),
            _ => Err(Error::NO_PERMISSION),
        }
    }

    /// The registers of a zone, without the table of its interrupts. The current account pays for the list
    /// of the pages.
    pub fn registers(&self, driver: u64, zone: u64) -> Result<Memory, Error> {
        let (zone, hidden) = self.as_driver(driver, |driven| {
            let index = usize::try_from(zone).ok().filter(|zone| *zone < ZONES).ok_or(Error::BAD_ARGUMENT)?;
            let zone = driven.zones[index].ok_or(Error::BAD_ARGUMENT)?;
            let hidden = match driven.messages {
                Some(Messages::Table(table)) => {
                    let start = driven.zones[table.zone].map_or(0, |zone| zone.address);
                    start + table.range().start..start + table.range().end
                }
                _ => 0..0,
            };
            Ok((zone, hidden))
        })?;
        if zone.size > Memory::MAX_SIZE {
            return Err(Error::OUT_OF_MEMORY);
        }
        // A device could say anything, and its driver would believe it.
        let pages = || zone.pages(&hidden, &self.others).ok_or(Error::NO_PERMISSION);
        if pages()?.flatten().any(memory::is_mapped) {
            return Err(Error::NO_PERMISSION);
        }
        Memory::of_device(pages()?)
    }

    /// Starts to listen to one of its interrupts.
    pub fn listen(self: &Arc<Self>, driver: u64, number: u64) -> Result<Interrupt, Error> {
        let (number, messages) = self.as_driver(driver, |driven| {
            let messages = driven.messages.ok_or(Error::BAD_ARGUMENT)?;
            Ok((driven.numbers.take(number, &messages)?, messages))
        })?;
        let signals = match messages {
            Messages::Table(_) => {
                Signals::Entry(self.entries.get().expect("the driver has started").get(number))
            }
            Messages::Single(single) => Signals::Single(self.function, single),
        };
        let interrupt = Interrupt::new(self.clone(), number, signals);
        match interrupt {
            Ok(_) => self.let_act(driver)?,
            Err(_) => self.forget_number(number),
        }
        interrupt
    }

    /// Nobody listens to it any more.
    fn forget_number(&self, number: u16) {
        if let State::Driven(driven) = &mut *self.state.lock() {
            driven.numbers.leave(number);
        }
    }

    /// Lets it use a part of a memory, which stays until the loan ends.
    pub fn lend(&self, driver: u64, memory: Arc<Memory>) -> Result<Loan, Error> {
        self.let_act(driver)?;
        Ok(Loan { _memory: memory })
    }

    /// From here on, it can use the RAM and interrupt.
    fn let_act(&self, driver: u64) -> Result<(), Error> {
        self.as_driver(driver, |driven| {
            if !driven.can_act {
                self.function.let_act(&self.bridges);
                driven.can_act = true;
            }
            Ok(())
        })
    }
}

#[cfg(feature = "qemu")]
impl Device {
    /// One that is not there: what it says is in that memory.
    ///
    /// # Safety
    /// It must have a whole configuration, and nothing else may use it while the device exists.
    pub unsafe fn pretend(configuration: *mut u32) -> Self {
        // SAFETY: promised by the caller.
        let function = Function(unsafe { Configuration::new(configuration) });
        Self {
            place: Place { segment: 0, bus: 0, device: 0, function: 0 },
            identity: function.identity().expect("it must have one"),
            function,
            bridges: Vec::new(),
            others: Vec::new(),
            entries: Once::new(),
            state: Lock::new(State::Free),
        }
    }
}

/// Memory that a device can be using. Without an IOMMU, nothing prevents it from using the rest too.
pub struct Loan {
    _memory: Arc<Memory>,
}

/// Stops the devices of a process that has ended, and takes their registers away from its space. Afterwards
/// they do not use any memory nor interrupt. It can take seconds, and it waits for other CPUs, so nothing
/// can be locked.
///
/// There is no way to go on with a device that does not stop: it could write in the memory of whoever comes
/// next.
pub fn stop(devices: &[Arc<Device>], space: &Space) {
    if devices.is_empty() {
        return;
    }
    let check = |device: &Device, result: Result<Left, StillActive>| match result {
        Ok(Left::Gone) => println!("{device} does not answer any more"),
        Ok(Left::Reset | Left::Quiet) => (),
        Err(StillActive) => panic!("{device} does not stop, and it could damage any memory"),
    };
    for device in devices {
        *device.state.lock() = State::Changing;
        check(device, device.function.silence().map(|()| Left::Quiet));
    }
    // Another process can have the same space.
    space.remove_registers();
    for device in devices {
        check(device, device.function.stop(sleep));
    }
}

/// Somebody else can drive them. Nothing of the previous driver can be left.
pub fn leave(devices: &[Arc<Device>]) {
    for device in devices {
        *device.state.lock() = State::Free;
    }
}

/// What a driver can let its device do with a memory.
pub fn check_loan(access: Rights) -> Result<(), Error> {
    let is_right = access != Rights::NONE && Rights::READ.and(Rights::WRITE).include(access);
    is_right.then_some(()).ok_or(Error::BAD_ARGUMENT)
}
