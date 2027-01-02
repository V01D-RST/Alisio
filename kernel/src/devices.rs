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

//! Devices, and the programs that drive them (docs/adr/0014).
//!
//! A device without a driver is never touched, except the screen. When its driver ends, in whatever way, the
//! device stops before anything that it could be using is free: see [`stop`]. If the computer has IOMMUs, it
//! does not even see anything else: see [`crate::iommu::Guard`].

mod built_in;
mod interrupts;
mod on_pci;
mod registers;

use alloc::boxed::Box;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::{Error, Rights};
use alisio_kcore::acpi::{ConfigurationSpace, Remapping};
use alisio_kcore::iommu::Fault;
use alisio_kcore::pci::{Left, Messages, Place, StillActive};

use crate::console::println;
use crate::iommu::{self, Domain, Lent, Sender};
use crate::lock::Lock;
use crate::once::Once;
use crate::process::{Ending, Process};
use crate::space::{Memory, Space};
use crate::threads;

pub use built_in::BuiltIn;
pub use interrupts::{Interrupt, arrive};
use interrupts::{Numbers, Signals};
use on_pci::OnPci;

/// All those that can have a driver. `None` until [`find`].
static ALL: Once<Vec<Arc<Device>>> = Once::new();

/// Something that a program can drive.
pub struct Device {
    kind: Kind,
    state: Lock<State>,
}

enum Kind {
    OnPci(OnPci),
    BuiltIn(BuiltIn),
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
    /// Which of its interrupts somebody listens to.
    numbers: Numbers,
    /// `None` if it is not there.
    on_pci: Option<on_pci::Driven>,
}

/// Looks for all the devices, and only that: none of them changes. `spaces` must be what the firmware says,
/// as `table` if the IOMMUs are used, and `others`.
///
/// # Safety
/// Only once, after `memory::take_over` and `iommu::find`, and before `iommu::start`. Nothing else may use
/// the devices, nor their configuration.
pub unsafe fn find(
    spaces: impl Iterator<Item = ConfigurationSpace>,
    table: Option<&Remapping>,
    others: impl Iterator<Item = BuiltIn>,
) {
    let mut on_pci = Vec::new();
    // SAFETY: promised by the caller.
    let bridge_count = unsafe { on_pci::find(spaces, table, &mut on_pci) };
    println!("devices: {}, and {bridge_count} bridges", on_pci.len());
    for some in on_pci.chunks(4) {
        println!("{}", fmt::from_fn(|f| some.iter().try_for_each(|device| write!(f, "  {device}"))));
    }
    let others = others.inspect(|device| println!("  {device}")).map(Kind::BuiltIn);
    let all = on_pci.into_iter().map(Kind::OnPci).chain(others);
    ALL.set(all.map(|kind| Arc::new(Device { kind, state: Lock::new(State::Free) })).collect());
}

/// The ones that there are never change, nor their order.
pub fn get(index: u64) -> Option<Arc<Device>> {
    ALL.get()?.get(usize::try_from(index).ok()?).cloned()
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.kind {
            Kind::OnPci(device) => write!(f, "{device}"),
            Kind::BuiltIn(device) => write!(f, "{device}"),
        }
    }
}

fn sleep(milliseconds: u32) {
    threads::sleep(u64::from(milliseconds) * 1000);
}

impl Device {
    /// What its configuration says at `offset`, which can be anything.
    pub fn read(&self, offset: u64) -> Result<u32, Error> {
        const SIZE: u16 = 4096;
        let offset = u16::try_from(offset).map_err(|_| Error::BAD_ARGUMENT)?;
        if !offset.is_multiple_of(4) || offset >= SIZE {
            return Err(Error::BAD_ARGUMENT);
        }
        Ok(match &self.kind {
            Kind::OnPci(device) => device.read(offset),
            Kind::BuiltIn(device) => device.read(offset),
        })
    }

    /// Turns it on for a process, whose thread is this one, and which will have it until [`stop`].
    pub fn start(&self, driver: u64, process: Weak<Process>) -> Result<(), Error> {
        if let Kind::OnPci(device) = &self.kind {
            device.check_driver()?;
        }
        match &mut *self.state.lock() {
            state @ State::Free => *state = State::Changing,
            State::Changing | State::Driven(_) => return Err(Error::IN_USE),
            State::Lost => return Err(Error::GONE),
        }
        let on_pci = match &self.kind {
            Kind::OnPci(device) => device.turn_on().map(Some),
            Kind::BuiltIn(device) => {
                device.turn_on();
                Ok(None)
            }
        };
        let (state, result) = match on_pci {
            Ok(on_pci) => {
                let driven = Driven { driver, process, numbers: Numbers::default(), on_pci };
                (State::Driven(Box::new(driven)), Ok(()))
            }
            Err(error) => (State::Free, Err(error)),
        };
        self.change_to(state);
        result
    }

    /// Returns how it was before, which is not dropped with anything locked.
    fn change_to(&self, state: State) -> State {
        core::mem::replace(&mut *self.state.lock(), state)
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

    /// As [`Self::as_driver`], if it is on PCI Express.
    fn on_pci<R>(
        &self,
        driver: u64,
        job: impl FnOnce(&OnPci, &mut on_pci::Driven) -> Result<R, Error>,
    ) -> Result<R, Error> {
        self.as_driver(driver, |driven| match (&self.kind, &mut driven.on_pci) {
            (Kind::OnPci(device), Some(driven)) => job(device, driven),
            _ => Err(Error::BAD_ARGUMENT),
        })
    }

    /// As [`Self::as_driver`], if it is not.
    fn built_in<R>(&self, driver: u64, job: impl FnOnce(&BuiltIn) -> Result<R, Error>) -> Result<R, Error> {
        self.as_driver(driver, |_| match &self.kind {
            Kind::BuiltIn(device) => job(device),
            Kind::OnPci(_) => Err(Error::BAD_ARGUMENT),
        })
    }

    /// The registers of a zone. The current account pays for the list of the pages.
    pub fn registers(&self, driver: u64, zone: u64) -> Result<Memory, Error> {
        match &self.kind {
            Kind::OnPci(device) => device.registers(self.on_pci(driver, |_, driven| driven.zone(zone))?),
            Kind::BuiltIn(device) => self.built_in(driver, |_| Ok(())).and_then(|()| device.registers(zone)),
        }
    }

    pub fn read_port(&self, driver: u64, port: u64) -> Result<u8, Error> {
        self.built_in(driver, |device| device.read_port(port))
    }

    pub fn write_port(&self, driver: u64, port: u64, value: u64) -> Result<(), Error> {
        self.built_in(driver, |device| device.write_port(port, value))
    }

    /// How the IOMMU knows whoever sends its interrupts, if it has to.
    fn sender(&self) -> Option<Sender> {
        match &self.kind {
            Kind::OnPci(device) => device.guard.as_ref().map(|guard| guard.sender),
            Kind::BuiltIn(BuiltIn::Keyboard(keyboard)) => keyboard.sender,
            Kind::BuiltIn(BuiltIn::Screen(_)) => None,
        }
    }

    /// Starts to listen to one of its interrupts.
    pub fn listen(self: &Arc<Self>, driver: u64, number: u64) -> Result<Interrupt, Error> {
        let (number, signals) = self.as_driver(driver, |driven| match (&self.kind, &driven.on_pci) {
            (Kind::OnPci(device), Some(on_pci)) => {
                let messages = on_pci.messages.ok_or(Error::BAD_ARGUMENT)?;
                let count = match messages {
                    Messages::Table(table) => table.count,
                    Messages::Single(_) => 1,
                };
                let number = driven.numbers.take(number, count)?;
                Ok((number, device.signals(messages, number)))
            }
            (Kind::BuiltIn(BuiltIn::Keyboard(keyboard)), _) => {
                if iommu::checks_interrupts() && keyboard.sender.is_none() {
                    println!(
                        "the keyboard cannot interrupt: the firmware does not say how the IOMMU sees it"
                    );
                    return Err(Error::NO_PERMISSION);
                }
                Ok((driven.numbers.take(number, 1)?, Signals::Line(keyboard.input)))
            }
            _ => Err(Error::BAD_ARGUMENT),
        })?;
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
        place: [u64; 2],
        access: Rights,
    ) -> Result<Loan, Error> {
        let domain = self.on_pci(driver, |_, driven| Ok(driven.domain.clone()))?;
        let loan = Loan::new(domain, memory, place, access)?;
        self.let_act(driver)?;
        Ok(loan)
    }

    /// From here on, it can use the RAM and interrupt.
    fn let_act(&self, driver: u64) -> Result<(), Error> {
        self.as_driver(driver, |driven| {
            if let (Kind::OnPci(device), Some(driven)) = (&self.kind, &mut driven.on_pci) {
                device.let_act(driven);
            }
            Ok(())
        })
    }
}

#[cfg(feature = "qemu")]
impl Device {
    /// See [`OnPci::pretend`].
    ///
    /// # Safety
    /// As there.
    pub unsafe fn pretend(configuration: *mut u32) -> Self {
        // SAFETY: promised by the caller.
        let kind = Kind::OnPci(unsafe { OnPci::pretend(configuration) });
        Self { kind, state: Lock::new(State::Free) }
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
    /// `domain` is what the device sees, if anything checks it.
    fn new(
        domain: Option<Arc<Domain>>,
        memory: Arc<Memory>,
        [offset, size]: [u64; 2],
        access: Rights,
    ) -> Result<Self, Error> {
        let lent = domain.map(|domain| domain.lend(&memory, [offset, size], access)).transpose()?;
        Ok(Self { lent, memory, offset, size })
    }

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
        if let Kind::OnPci(on_pci) = &device.kind {
            let driven = if let State::Driven(driven) = &before { driven.on_pci.as_ref() } else { None };
            device.check(on_pci.silence(driven));
        }
    }
    // Another process can have the same space.
    space.remove_registers();
    for device in devices {
        match &device.kind {
            Kind::OnPci(_) if matches!(*device.state.lock(), State::Lost) => (),
            Kind::OnPci(on_pci) => device.check(on_pci.stop()),
            Kind::BuiltIn(built_in) => built_in.stop(),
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
            Err(StillActive) if matches!(&self.kind, Kind::OnPci(device) if device.guard.is_some()) => {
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
    let is_it = |device: &&Arc<Device>| {
        let Kind::OnPci(device) = &device.kind else { return false };
        (device.place.segment, device.place.signature()) == (segment, source)
    };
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
