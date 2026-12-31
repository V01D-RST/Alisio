//! Devices on PCI Express, where the firmware left them, and the programs that drive them
//! (docs/adr/0014).
//!
//! A device without a driver is never touched. When its driver ends, in whatever way, the device stops
//! before anything that it could be using is free: see [`stop`]. If the computer has IOMMUs, it does not
//! even see anything else: see [`Guard`].

mod interrupts;
mod registers;

use alloc::boxed::Box;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::{Error, Rights};
use alisio_kcore::acpi::{ConfigurationSpace, Remapping};
use alisio_kcore::iommu::{Fault, look_after};
use alisio_kcore::pci::{
    Config, Function, Identity, Left, Messages, Place, StillActive, ZONES, Zone, find_all,
};

use crate::console::println;
use crate::iommu::{self, Domain, Guard, Lent};
use crate::lock::Lock;
use crate::memory::{self, map_device};
use crate::once::Once;
use crate::process::{Ending, Process};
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
    /// `None` if nothing checks what it does.
    guard: Option<Guard>,
    state: Lock<State>,
}

enum State {
    /// Nobody uses it.
    Free,
    /// It is being turned on or off, which takes a while.
    Changing,
    Driven(Box<Driven>),
    /// It did not stop. It cannot use any memory, but nobody can use it any more.
    Lost,
}

/// What is known of a device while it has a driver.
struct Driven {
    /// Which process it is.
    driver: u64,
    process: Weak<Process>,
    /// What it sees, if it has a guard.
    domain: Option<Arc<Domain>>,
    zones: [Option<Zone>; ZONES],
    messages: Option<Messages>,
    /// Which of its interrupts somebody listens to.
    numbers: Numbers,
    /// Whether it can use the RAM and interrupt.
    can_act: bool,
}

/// Looks for all the devices, and only that: none of them changes. `spaces` must be what the firmware says,
/// as `table` if the IOMMUs are used.
///
/// # Safety
/// Only once, after `memory::take_over` and `iommu::find`, and before `iommu::start`. Nothing else may use
/// the configuration of the devices.
pub unsafe fn find(spaces: impl Iterator<Item = ConfigurationSpace>, table: Option<&Remapping>) {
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
        let mut cares = table.map(|table| look_after(table, &found));
        for (index, one) in found.iter().enumerate() {
            if one.function.is_bridge() {
                bridge_count += 1;
                continue;
            }
            let bridges = core::iter::successors(one.behind, |bridge| found[*bridge].behind);
            let others = zones.iter().enumerate().filter(|(other, _)| *other != index);
            let guard = cares.as_mut().and_then(|cares| {
                let is_screen = one.identity.class >> 16 == 3;
                let care = core::mem::take(&mut cares[index]);
                #[cfg(feature = "qemu")]
                let care = crate::selftest::add_needs(care, one.identity);
                let guard = Guard::new(care, one.place, is_screen);
                if guard.is_none() {
                    println!("IOMMU: nothing checks what {} does", one.place);
                }
                guard
            });
            devices.push(Arc::new(Device {
                place: one.place,
                identity: one.identity,
                function: one.function,
                bridges: bridges.map(|bridge| found[bridge].function).collect(),
                others: others.flat_map(|(_, zones)| zones.iter().flatten().copied()).collect(),
                entries: Once::new(),
                guard,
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
    pub fn start(&self, driver: u64, process: Weak<Process>) -> Result<(), Error> {
        if self.guard.as_ref().is_some_and(|guard| guard.is_hidden) {
            println!("{self} cannot have a driver: the IOMMU cannot tell it from others");
            return Err(Error::NO_PERMISSION);
        }
        match &mut *self.state.lock() {
            state @ State::Free => *state = State::Changing,
            State::Changing | State::Driven(_) => return Err(Error::IN_USE),
            State::Lost => return Err(Error::GONE),
        }
        let driven = self.turn_on(driver, process);
        let (state, result) = match driven {
            Ok(driven) => (State::Driven(driven), Ok(())),
            Err(error) => (State::Free, Err(error)),
        };
        self.change_to(state);
        result
    }

    /// Returns how it was before, which is not dropped with anything locked.
    fn change_to(&self, state: State) -> State {
        core::mem::replace(&mut *self.state.lock(), state)
    }

    fn turn_on(&self, driver: u64, process: Weak<Process>) -> Result<Box<Driven>, Error> {
        let domain = self.guard.as_ref().map(Guard::new_domain).transpose()?.map(Arc::new);
        let zones = self.function.turn_on(sleep).ok_or(Error::GONE)?;
        if let Some((guard, domain)) = self.guard.as_ref().zip(domain.as_ref()) {
            self.bridges.iter().chain([&self.function]).for_each(Function::keep_apart);
            guard.show(domain);
            // Whatever it did before is not a mistake of this driver.
            iommu::look_at_faults();
        }
        let messages = self.prepare_messages(&zones);
        let numbers = Numbers::default();
        Ok(Box::new(Driven { driver, process, domain, zones, messages, numbers, can_act: false }))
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

    /// Whether it can only send its own interrupts.
    fn is_checked(&self) -> bool {
        self.guard.is_some() && iommu::checks_interrupts()
    }

    /// The registers of a zone, without the table of its interrupts. The current account pays for the list
    /// of the pages.
    pub fn registers(&self, driver: u64, zone: u64) -> Result<Memory, Error> {
        let (zone, table) = self.as_driver(driver, |driven| {
            let index = usize::try_from(zone).ok().filter(|zone| *zone < ZONES).ok_or(Error::BAD_ARGUMENT)?;
            let zone = driven.zones[index].ok_or(Error::BAD_ARGUMENT)?;
            let table = match driven.messages {
                Some(Messages::Table(table)) => driven.zones[table.zone].map(|zone| (table, zone)),
                _ => None,
            };
            Ok((zone, table))
        })?;
        if zone.size > Memory::MAX_SIZE {
            return Err(Error::OUT_OF_MEMORY);
        }
        let (hidden, own) = match table {
            Some((table, zone)) => (table.hidden(&zone, self.is_checked()), table.pages(&zone)),
            None => (0..0, 0..0),
        };
        // A device could say anything, and its driver would believe it. The kernel has nothing of others
        // where it has that table.
        let pages = || zone.pages(&hidden, &self.others).ok_or(Error::NO_PERMISSION);
        if pages()?.flatten().any(|page| !own.contains(&page) && memory::is_mapped(page)) {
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

    /// Lets it use a part of a memory, which must be right and stays until the loan ends.
    pub fn lend(
        &self,
        driver: u64,
        memory: Arc<Memory>,
        [offset, size]: [u64; 2],
        access: Rights,
    ) -> Result<Loan, Error> {
        let domain = self.as_driver(driver, |driven| Ok(driven.domain.clone()))?;
        let lent = domain.map(|domain| domain.lend(&memory, [offset, size], access)).transpose()?;
        self.let_act(driver)?;
        Ok(Loan { lent, memory, offset, size })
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
            guard: None,
            state: Lock::new(State::Free),
        }
    }
}

/// Memory that a device can be using. If nothing checks it, nothing prevents it from using the rest too.
pub struct Loan {
    /// It goes away before the memory.
    lent: Option<Lent>,
    memory: Arc<Memory>,
    offset: u64,
    size: u64,
}

impl Loan {
    /// Of each page, for the device.
    pub fn addresses(&self) -> impl Iterator<Item = u64> {
        let start = self.lent.as_ref().map(|lent| lent.place.start);
        let pages = self.memory.addresses(self.offset, self.size);
        pages.zip(0..).map(move |(page, index)| start.map_or(page, |start| start + index * PAGE_SIZE))
    }
}

/// Stops the devices of a process that has ended, and takes their registers away from its space. Afterwards
/// they do not use any memory nor interrupt. It can take seconds, and it waits for other CPUs, so nothing
/// can be locked.
///
/// If nothing checks what a device does, there is no way to go on when it does not stop: it could write in
/// the memory of whoever comes next.
pub fn stop(devices: &[Arc<Device>], space: &Space) {
    if devices.is_empty() {
        return;
    }
    for device in devices {
        let before = device.change_to(State::Changing);
        device.check(device.function.silence().map(|()| Left::Quiet));
        if let Some(guard) = &device.guard {
            guard.take_away();
        }
        if let State::Driven(driven) = before
            && let Some(domain) = &driven.domain
        {
            // The loans that are left have nothing to take away.
            domain.end();
        }
    }
    // Another process can have the same space.
    space.remove_registers();
    for device in devices {
        if !matches!(*device.state.lock(), State::Lost) {
            device.check(device.function.stop(sleep));
        }
    }
    // Whatever they did is not a mistake of the next drivers.
    iommu::look_at_faults();
}

impl Device {
    /// After trying to stop it.
    fn check(&self, result: Result<Left, StillActive>) {
        match result {
            Ok(Left::Gone) => println!("{self} does not answer any more"),
            Ok(Left::Reset | Left::Quiet) => (),
            Err(StillActive) if self.guard.is_some() => {
                println!("{self} does not stop, but it cannot use any memory: nobody can drive it any more");
                self.change_to(State::Lost);
            }
            Err(StillActive) => panic!("{self} does not stop, and it could damage any memory"),
        }
    }
}

/// Somebody else can drive them. Nothing of the previous driver can be left.
pub fn leave(devices: &[Arc<Device>]) {
    for device in devices {
        if let state @ State::Changing = &mut *device.state.lock() {
            *state = State::Free;
        }
    }
}

/// Who has done something in a segment, as the IOMMU knows it.
pub struct Culprit {
    segment: u16,
    source: u16,
    /// `None` if it is something else, or it is not where it says.
    device: Option<&'static Arc<Device>>,
    driver: Option<Arc<Process>>,
}

pub fn culprit(segment: u16, source: u16) -> Culprit {
    let is_it = |device: &&Arc<Device>| (device.place.segment, device.place.signature()) == (segment, source);
    let device = ALL.get().and_then(|all| all.iter().find(is_it));
    let driver = device.and_then(|device| match &*device.state.lock() {
        State::Driven(driven) => driven.process.upgrade(),
        _ => None,
    });
    Culprit { segment, source, device, driver }
}

impl fmt::Display for Culprit {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.device {
            Some(device) => write!(f, "{device}"),
            None => write!(f, "something at {}", Place::signed(self.segment, self.source)),
        }
    }
}

impl Culprit {
    /// Tells what it tried, and that it could not. If it was for a driver, it ends: it is wrong, or its
    /// device is.
    pub fn answer_for(&self, Fault { attempt, reason, .. }: Fault) {
        #[cfg(feature = "qemu")]
        crate::selftest::FAULTS.fetch_add(1, Ordering::Relaxed);
        /// Without a driver to end, it could go on for ever.
        const MOST: u32 = 20;
        static TOLD: AtomicU32 = AtomicU32::new(0);
        let driver = self.driver.as_ref().filter(|driver| !driver.is_ending());
        if driver.is_some() || TOLD.fetch_add(1, Ordering::Relaxed) < MOST {
            println!("IOMMU: {self} tried to {attempt}, and it cannot (reason {reason:#x})");
        }
        if let Some(driver) = driver {
            driver.end(Ending::BadDevice);
        }
    }
}

/// What a driver can let its device do with a memory.
pub fn check_loan(access: Rights) -> Result<(), Error> {
    let is_right = access != Rights::NONE && Rights::READ.and(Rights::WRITE).include(access);
    is_right.then_some(()).ok_or(Error::BAD_ARGUMENT)
}
