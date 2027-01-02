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

//! What is connected: how to start to use it (xHCI, section 4.3), how to talk to it, and what to do when that
//! fails or when it is not there any more.

use core::fmt;

use super::Speed;
use super::blocks::{Block, Code, Command, Setup, Slot};
use super::bus::{Bus, MS, PATIENCE, PIECE, SLOTS, data, new_ring};
use super::contexts::{CONTROL, EndpointContext, Input, Kind, SlotContext};
use super::descriptors::{self, Configuration, MOST_ENDPOINTS, MOST_INTERFACES};
use super::hubs;
use super::loans::{Loan, MOST_OF_ONE};
use super::memory::PAGE;
use super::ports::{Link, MOST_PORTS, Path, Port};
use super::registers::Machine;
use super::rings::{BLOCK, Writer};
use super::start::Failure;
use crate::devices::{Connection, Identity};
use crate::log;

/// The endpoint of control and the others.
pub(super) const MOST_PIPES: usize = 1 + MOST_ENDPOINTS;
/// The longest data that a driver can send with a request to its device.
pub const MOST_SENT: usize = 64;
/// How long a device can take to move something. A stick that is full can need many seconds to write.
pub const PATIENCE_TO_MOVE: u64 = 30_000 * MS;

/// Why something with a device has not worked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// It is not there any more.
    Gone,
    /// It takes too long.
    Silent,
    /// It says that it does not know how to do that.
    Refused,
    /// The controller gives this code.
    Failed(Code),
    /// The port does not work with it.
    Disabled,
    /// What it says about that cannot be.
    Strange(&'static str),
    /// There are too many devices, or too much for its bus.
    NoRoom,
    /// It is behind too many hubs.
    TooDeep,
}

impl Problem {
    fn of(code: Code) -> Self {
        match code {
            Code::STALL => Self::Refused,
            Code::RESOURCE | Code::BANDWIDTH | Code::NO_SLOTS | Code::SECONDARY_BANDWIDTH => Self::NoRoom,
            Code::ABORTED => Self::Silent,
            code => Self::Failed(code),
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Gone => write!(f, "it is not there any more"),
            Self::Silent => write!(f, "it does not answer"),
            Self::Refused => write!(f, "it does not want to do something"),
            Self::Failed(code) => write!(f, "it does not understand the controller: {code:?}"),
            Self::Disabled => write!(f, "the port does not work with it"),
            Self::Strange(what) => write!(f, "what it says about {what} cannot be"),
            Self::NoRoom => write!(f, "there is no room for it"),
            Self::TooDeep => write!(f, "it is behind too many hubs"),
        }
    }
}

/// What an endpoint does: the blocks that the controller has, which are together, and the data of all of them.
#[derive(Clone, Copy)]
struct Going {
    /// The address of the first one, and how many there are.
    first: u64,
    count: usize,
    /// It is a request: if it has data, it is that of its second block.
    is_request: bool,
    /// Where the data starts in its page. In each block there is what goes until the end of a page.
    offset: usize,
    size: usize,
}

impl Going {
    fn index_of(&self, block: u64) -> Option<usize> {
        let offset = block.checked_sub(self.first)? as usize;
        (offset.is_multiple_of(BLOCK) && offset / BLOCK < self.count).then_some(offset / BLOCK)
    }

    /// How much data there is until the end of that block, if it has any.
    fn until(&self, index: usize) -> Option<usize> {
        if self.is_request {
            return (self.count == 3 && index == 1).then_some(self.size);
        }
        Some(((index + 1) * PAGE - self.offset).min(self.size))
    }
}

/// One of the endpoints that work, and what it does now.
#[derive(Clone, Copy)]
struct Pipe {
    ring: Writer,
    going: Option<Going>,
    /// How much data there has been, and how it has ended.
    moved: usize,
    result: Option<Code>,
}

impl Pipe {
    fn new(ring: Writer) -> Self {
        Self { ring, going: None, moved: 0, result: None }
    }
}

/// A device can always give less than what is asked for.
fn has_worked(code: Code) -> bool {
    code.is_right() || code == Code::SHORT
}

/// What a driver has asked its interface for.
#[derive(Clone, Copy)]
enum Order {
    Control(Setup, [u8; MOST_SENT]),
    /// Data that goes through an endpoint, to or from what the driver has lent.
    Move {
        pipe: usize,
        loan: usize,
        offset: usize,
        len: usize,
    },
    /// To forget all that its endpoints of that kind were doing.
    Restart,
}

/// What comes out of that.
#[derive(Clone, Copy)]
enum Outcome {
    /// It is where the controller left it: that long.
    Data(usize),
    /// How much has moved.
    Moved(usize),
}

/// How that goes.
#[derive(Clone, Copy, Default)]
enum Errand {
    #[default]
    Nothing,
    Asked(Order),
    Going,
    Done(Result<Outcome, Problem>),
}

/// The same for the data of one of its endpoints.
#[derive(Clone, Copy, Default)]
enum Reading {
    #[default]
    Nothing,
    Going,
    Failed(Problem),
}

/// Something that is connected.
pub(super) struct Device {
    /// There never is another one like this.
    pub id: u32,
    link: Link,
    pub path: Path,
    pub speed: Speed,
    /// As the port of the controller numbers it.
    speed_number: u8,
    /// See [`SlotContext::translator`].
    translator: Option<(Slot, u8)>,
    identity: descriptors::Device,
    pipes: [Option<Pipe>; MOST_PIPES],
    configuration: Configuration,
    /// Those of a hub.
    pub ports: [Port; MOST_PORTS],
    /// Its interfaces can be used.
    is_ready: bool,
    /// How many of them somebody knows.
    known: usize,
    errands: [Errand; MOST_INTERFACES],
    readings: [Reading; MOST_PIPES],
    /// Which of the loans the controller is using for it.
    used: Option<usize>,
}

impl Device {
    /// The controller has finished with one of its blocks.
    pub fn has_ended(&mut self, context: u8, block: u64, code: Code, left: u32) {
        let index = match context {
            CONTROL => Some(0),
            _ => self.pipe_of(|endpoint| endpoint.context() == context),
        };
        let Some(pipe) = index.and_then(|index| self.pipes[index].as_mut()) else { return };
        let Some(going) = pipe.going else { return };
        // It can be of something that was cancelled, or be the second one that says the same: when less data comes
        // than what fits, some controllers say it there and at the end, and others only once (section 4.10.1.1.2).
        let Some(index) = going.index_of(block).filter(|_| !code.is_stop() && pipe.result.is_none()) else {
            return;
        };
        if let Some(until) = going.until(index) {
            pipe.moved = until.saturating_sub(left as usize);
        }
        // After the data of a request there is something else. After any other, no more comes.
        if !has_worked(code) || !going.is_request || index + 1 == going.count {
            pipe.result = Some(code);
        }
    }

    fn pipe_of(&self, is_it: impl Fn(&descriptors::Endpoint) -> bool) -> Option<usize> {
        let mut endpoints = self.configuration.endpoints.iter();
        endpoints.position(|endpoint| endpoint.as_ref().is_some_and(&is_it)).map(|index| index + 1)
    }

    /// Whether something that goes on or that has to begin needs that loan.
    fn needs(&self, index: usize) -> bool {
        let waits_for_it = |errand: &Errand| match errand {
            Errand::Asked(Order::Move { loan, .. }) => *loan == index,
            _ => false,
        };
        self.used == Some(index) || self.errands.iter().any(waits_for_it)
    }

    /// The number of the context of that one.
    fn context_of(&self, pipe: usize) -> u8 {
        pipe.checked_sub(1)
            .map_or(CONTROL, |index| self.configuration.endpoints[index].expect("it has a ring").context())
    }
}

/// An interface of a device that is connected: what a driver takes care of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    slot: Slot,
    id: u32,
    index: usize,
}

#[cfg(test)]
impl Interface {
    pub const EXAMPLE: Self = Self { slot: 1, id: 0, index: 0 };
}

/// What a driver was waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// What it has asked for. If it was to move data, what comes is how much, in four bytes.
    Request,
    /// What came from the endpoint with that address.
    Data(u8),
}

/// What the task of a device has to do.
enum Work {
    Leave,
    Errand(usize, Order),
    /// An endpoint has stopped because of that.
    Unblock(usize, Code),
}

impl<M: Machine> Bus<'_, M> {
    /// What each task does: it takes care of whatever there is in a port, one after another.
    pub async fn work(&self) {
        loop {
            let link = self.turns.until(|| self.take_port()).await;
            let is_hopeless = self.attend_to(link).await;
            self.leave_port(link, is_hopeless);
        }
    }

    /// Until it is not there. Returns whether there is no way to use it.
    async fn attend_to(&self, link: Link) -> bool {
        /// Connectors do not touch well at first (USB 2.0, section 7.1.7.3).
        const TIME_TO_SETTLE: u64 = 100 * MS;
        const TIMES: usize = 3;
        /// If it has worked for this long, what fails now has nothing to do with what failed before.
        const LONG: u64 = 60_000 * MS;
        let has_gone = || (!self.is_there(link)).then_some(());
        if self.turns.until_or(self.turns.after(TIME_TO_SETTLE), has_gone).await.is_some() {
            return false;
        }
        let (mut times, mut is_first) = (0, true);
        while times < TIMES {
            let limit = self.turns.after(LONG);
            let result = self.use_it(link, is_first).await;
            let Some(problem) = result.err().filter(|_| self.is_there(link)) else { return false };
            let path = self.path(link).unwrap_or_default();
            log!("{path}: the device does not work: {problem}");
            if problem == Problem::TooDeep {
                break;
            }
            is_first = false;
            times = if self.turns.now() >= limit { 1 } else { times + 1 };
        }
        true
    }

    /// Resets it, and then does what it is for.
    async fn use_it(&self, link: Link, is_first: bool) -> Result<(), Problem> {
        let slot = {
            // Until it has an address, it answers to that of all the new ones.
            let _taken = self.addressing.take(&self.turns).await;
            let slot = self.give_slot(link, is_first).await;
            if slot.is_err() {
                // Even if it is another one: that has had the reset.
                self.silence(link).await;
            }
            slot?
        };
        let result = self.live(slot).await;
        if result == Err(Problem::Gone) {
            self.device(slot, |device| log!("{}: nothing is there any more", device.path));
        }
        if result.is_err() {
            self.silence(link).await;
        }
        self.leave_hub(slot).await;
        self.forget(slot).await;
        result
    }

    async fn give_slot(&self, link: Link, is_first: bool) -> Result<Slot, Problem> {
        let speed = self.reset(link, is_first).await?;
        // USB 2.0, section 7.1.7.5.
        self.turns.rest(10 * MS).await;
        let slot = self.enable(link, speed).await?;
        if let Err(problem) = self.give_address(slot).await {
            self.forget(slot).await;
            return Err(problem);
        }
        Ok(slot)
    }

    fn path(&self, link: Link) -> Option<Path> {
        let port = link.place.port;
        match link.place.hub {
            None => Some(Path { port, route: 0 }),
            Some((slot, _)) => self.device(slot, |hub| hub.path)?.behind(port),
        }
    }

    /// Asks the controller for a place for it.
    async fn enable(&self, link: Link, speed: Speed) -> Result<Slot, Problem> {
        let path = self.path(link).ok_or(Problem::Gone)?;
        let protocol = self.capabilities.protocol(path.port).ok_or(Problem::Gone)?;
        let speed_number = protocol.number(speed).unwrap_or(speed.usual_number());
        // Only a hub of high speed can speak to slow devices, so if this is not one, it is another one before.
        let is_slow = matches!(speed, Speed::Low | Speed::Full);
        let translator = link.place.hub.filter(|_| is_slow).and_then(|(slot, _)| {
            self.device(slot, |hub| match hub.speed {
                Speed::High => Some((slot, link.place.port)),
                _ => hub.translator,
            })?
        });
        let (code, slot) = self.command(Command::EnableSlot(protocol.slot_kind)).await;
        if !code.is_right() {
            return Err(Problem::of(code));
        }
        if !(1..=SLOTS).contains(&slot.into()) {
            self.give_up(Failure::Strange).await;
        }
        self.show_room(slot, true);
        let ring = new_ring(&self.shared, slot, 0);
        let mut pipes = [None; MOST_PIPES];
        pipes[0] = Some(Pipe::new(ring));
        let id = self.count.get();
        self.count.set(id.wrapping_add(1));
        // What any device takes in one packet, until it says something else.
        let max_packet = match speed {
            Speed::Low | Speed::Full => 8,
            Speed::High => 64,
            Speed::Super => 512,
        };
        let device = Device {
            id,
            link,
            path,
            speed,
            speed_number,
            translator,
            identity: descriptors::Device { class: 0, max_packet, vendor: 0, model: 0 },
            pipes,
            configuration: Configuration::default(),
            ports: [Port::EMPTY; _],
            is_ready: false,
            known: 0,
            errands: Default::default(),
            readings: Default::default(),
            used: None,
        };
        self.with(|memory| memory.devices[usize::from(slot) - 1] = Some(device));
        Ok(slot)
    }

    fn slot_context(&self, slot: Slot) -> Option<SlotContext> {
        self.device(slot, |device| {
            let Path { port, route } = device.path;
            let last = (0..MOST_PIPES).filter(|pipe| device.pipes[*pipe].is_some());
            let last = last.map(|pipe| device.context_of(pipe)).max().unwrap_or(CONTROL);
            SlotContext {
                route,
                speed: device.speed_number,
                port,
                last,
                hub: None,
                translator: device.translator,
            }
        })
    }

    fn control_context(&self, slot: Slot) -> Option<(u8, EndpointContext)> {
        self.device(slot, |device| {
            let ring = device.pipes[0].expect("all of them have it").ring.end(&self.shared).0;
            let max_packet = device.identity.max_packet;
            (
                CONTROL,
                EndpointContext { kind: Kind::Control, max_packet, burst: 0, interval: 0, payload: 0, ring },
            )
        })
    }

    /// The same for one of the others, if it has it.
    fn endpoint_context(&self, slot: Slot, pipe: usize) -> Option<(u8, EndpointContext)> {
        self.device(slot, |device| {
            let endpoint = device.configuration.endpoints[pipe - 1]?;
            let descriptors::Endpoint { kind, max_packet, burst, interval, payload, .. } = endpoint;
            let ring = device.pipes[pipe]?.ring.end(&self.shared).0;
            Some((endpoint.context(), EndpointContext { kind, max_packet, burst, interval, payload, ring }))
        })?
    }

    async fn give_address(&self, slot: Slot) -> Result<(), Problem> {
        let context = self.slot_context(slot).ok_or(Problem::Gone)?;
        let control = self.control_context(slot);
        let command = |input| Command::AddressDevice { slot, input };
        let input = Input { slot: &context, endpoints: control, replaces: false };
        let code = self.command_about(command, input).await;
        if !code.is_right() {
            return Err(Problem::of(code));
        }
        // USB 2.0, section 9.2.6.3.
        self.turns.rest(2 * MS).await;
        Ok(())
    }

    /// Finds out what it is, and then takes care of it until it is not there.
    async fn live(&self, slot: Slot) -> Result<(), Problem> {
        use descriptors::Device as What;
        let speed = self.speed(slot).ok_or(Problem::Gone)?;
        let start = |bytes: &[u8]| What::read_max_packet(bytes, speed);
        let max_packet =
            self.control(slot, What::ASK_START, &[], start).await?.ok_or(Problem::Strange("itself"))?;
        let before =
            self.device(slot, |device| core::mem::replace(&mut device.identity.max_packet, max_packet));
        if before != Some(max_packet) {
            let context = self.slot_context(slot).ok_or(Problem::Gone)?;
            let command = |input| Command::EvaluateContext { slot, input };
            let endpoints = self.control_context(slot);
            let code =
                self.command_about(command, Input { slot: &context, endpoints, replaces: false }).await;
            if !code.is_right() {
                return Err(Problem::of(code));
            }
        }
        let read = |bytes: &[u8]| What::read(bytes, speed);
        let what = self.control(slot, What::ASK, &[], read).await?.ok_or(Problem::Strange("itself"))?;
        self.device(slot, |device| device.identity = what);
        let ask = |bytes: &[u8]| Configuration::ask(bytes, PAGE);
        let strange = Problem::Strange("what it can do");
        let ask = self.control(slot, Configuration::ASK_START, &[], ask).await?.ok_or(strange)?;
        let read = |bytes: &[u8]| Configuration::read(bytes, speed);
        let configuration = self.control(slot, ask, &[], read).await?.ok_or(strange)?;
        let context = self.configure(slot, configuration).await?;
        if what.class == hubs::CLASS {
            let pipe =
                self.device(slot, |device| device.pipe_of(|endpoint| endpoint.kind == Kind::InterruptIn));
            let pipe = pipe.flatten().ok_or(strange)?;
            self.device(slot, |hub| log!("{}: {:04x}:{:04x}, a hub", hub.path, what.vendor, what.model));
            return self.be_hub(slot, context, pipe).await;
        }
        self.serve(slot).await
    }

    /// Makes the device do all that it can, and tells the controller about its endpoints.
    async fn configure(&self, slot: Slot, configuration: Configuration) -> Result<SlotContext, Problem> {
        const SET_CONFIGURATION: u8 = 9;
        self.device(slot, |device| {
            device.configuration = configuration;
            for (index, _) in configuration.endpoints.iter().enumerate().filter(|(_, one)| one.is_some()) {
                device.pipes[index + 1] = Some(Pipe::new(new_ring(&self.shared, slot, index + 1)));
            }
        });
        let endpoints: [_; MOST_ENDPOINTS] =
            core::array::from_fn(|index| self.endpoint_context(slot, index + 1));
        let context = self.slot_context(slot).ok_or(Problem::Gone)?;
        // This goes first, because it finds out whether there is room for all of it.
        if endpoints.iter().any(Option::is_some) {
            let command = |input| Command::ConfigureEndpoints { slot, input };
            let endpoints = endpoints.into_iter().flatten();
            let code =
                self.command_about(command, Input { slot: &context, endpoints, replaces: false }).await;
            if !code.is_right() {
                return Err(Problem::of(code));
            }
        }
        let setup = Setup::new(0, SET_CONFIGURATION, configuration.value.into(), 0, 0);
        self.control(slot, setup, &[], |_| ()).await?;
        Ok(context)
    }

    /// Does what the drivers of its interfaces ask for, until it cannot.
    async fn serve(&self, slot: Slot) -> Result<(), Problem> {
        self.device(slot, |device| {
            for interface in device.configuration.interfaces.iter().flatten() {
                log!("{}: {}, class {:06x}", device.path, identity(device, interface), interface.class);
            }
            device.is_ready = true;
        });
        self.know_device(slot);
        loop {
            match self.turns.until(|| self.next_work(slot)).await {
                Work::Leave => return Err(Problem::Gone),
                Work::Errand(index, Order::Control(setup, sent)) => {
                    let _taken = self.control_turn(slot).await;
                    let sent = &sent[..sent.len().min(setup.len().into())];
                    let result = self.exchange(slot, setup, sent).await;
                    self.give_result(slot, index, result.map(Outcome::Data));
                    // Until somebody has it, nobody else can write there.
                    let is_taken =
                        || self.device(slot, |device| !matches!(device.errands[index], Errand::Done(_)));
                    let has_ended = || !self.has(slot) || is_taken() != Some(false);
                    self.turns.until(|| has_ended().then_some(())).await;
                }
                Work::Errand(index, Order::Move { pipe, loan, offset, len }) => {
                    self.device(slot, |device| device.used = Some(loan));
                    // If this fails, it still is used until the controller forgets the device.
                    let result = self.move_data(slot, index, pipe, (loan, offset, len)).await?;
                    self.device(slot, |device| device.used = None);
                    self.give_result(slot, index, result.map(Outcome::Moved));
                }
                Work::Errand(index, Order::Restart) => {
                    for pipe in 1..MOST_PIPES {
                        let is_its = |endpoint: descriptors::Endpoint| {
                            endpoint.interface == index && endpoint.kind.is_bulk()
                        };
                        let endpoint =
                            self.device(slot, |device| device.configuration.endpoints[pipe - 1]).flatten();
                        if endpoint.is_some_and(is_its) {
                            self.renew(slot, pipe).await?;
                        }
                    }
                    self.give_result(slot, index, Ok(Outcome::Moved(0)));
                }
                Work::Unblock(pipe, code) => {
                    self.revive(slot, pipe).await?;
                    let failed = Reading::Failed(Problem::of(code));
                    self.device(slot, |device| device.readings[pipe] = failed);
                }
            }
        }
    }

    /// See [`Self::know`].
    pub(super) fn know_device(&self, slot: Slot) {
        self.device(slot, |device| device.link).into_iter().for_each(|link| self.know(link));
    }

    fn next_work(&self, slot: Slot) -> Option<Work> {
        if !self.has(slot) {
            return Some(Work::Leave);
        }
        self.device(slot, |device| {
            for (index, errand) in device.errands.iter_mut().enumerate() {
                if let Errand::Asked(order) = *errand {
                    *errand = Errand::Going;
                    return Some(Work::Errand(index, order));
                }
            }
            (1..MOST_PIPES).find_map(|pipe| {
                let code = device.pipes[pipe]?.result.filter(|code| !has_worked(*code))?;
                matches!(device.readings[pipe], Reading::Going).then_some(Work::Unblock(pipe, code))
            })
        })?
    }

    fn give_result(&self, slot: Slot, index: usize, result: Result<Outcome, Problem>) {
        self.device(slot, |device| {
            // If it is something else, nobody wants this any more.
            if matches!(device.errands[index], Errand::Going) {
                device.errands[index] = Errand::Done(result);
            }
        });
    }

    /// The controller must not know anything of it any more.
    async fn forget(&self, slot: Slot) {
        // Section 4.6.4: nothing can be going on.
        for pipe in 0..MOST_PIPES {
            let busy = self.device(slot, |device| {
                let is_busy =
                    device.pipes[pipe].is_some_and(|pipe| pipe.going.is_some() && pipe.result.is_none());
                is_busy.then(|| device.context_of(pipe))
            });
            if let Some(endpoint) = busy.flatten() {
                // If it is not possible, it has already stopped.
                self.command(Command::StopEndpoint { slot, endpoint }).await;
            }
        }
        self.must("forget a device", Command::DisableSlot(slot)).await;
        self.show_room(slot, false);
        self.with(|memory| memory.devices[usize::from(slot) - 1] = None);
    }

    pub(super) fn device<T>(&self, slot: Slot, job: impl FnOnce(&mut Device) -> T) -> Option<T> {
        self.with(|memory| memory.devices[usize::from(slot) - 1].as_mut().map(job))
    }

    pub(super) fn speed(&self, slot: Slot) -> Option<Speed> {
        self.device(slot, |device| device.speed)
    }

    /// Whether it still is where it was.
    fn has(&self, slot: Slot) -> bool {
        self.device(slot, |device| device.link).is_some_and(|link| self.is_there(link))
    }

    /// Gives something to an endpoint, which has nothing else to do. Its data starts there in a page, and has
    /// that size.
    fn begin(&self, slot: Slot, pipe: usize, blocks: &[Block], (offset, size): (usize, usize)) {
        let context = self.device(slot, |device| {
            let context = device.context_of(pipe);
            let one = device.pipes[pipe].as_mut().expect("it has a ring");
            // If the controller only says that it has worked, all of it has moved.
            (one.moved, one.result) = (size, None);
            let first = one.ring.add(&self.shared, blocks);
            one.going = Some(Going { first, count: blocks.len(), is_request: pipe == 0, offset, size });
            context
        });
        context.into_iter().for_each(|context| self.ring(slot, context));
    }

    /// Waits for the end of that. Gives how it was, and how much data there has been.
    async fn end(&self, slot: Slot, pipe: usize, limit: u64) -> Result<(Code, usize), Problem> {
        self.end_or(slot, pipe, limit, || None).await
    }

    /// The same, but it can also be over because of something else.
    async fn end_or(
        &self,
        slot: Slot,
        pipe: usize,
        limit: u64,
        is_over: impl Fn() -> Option<Problem>,
    ) -> Result<(Code, usize), Problem> {
        let result = |device: &mut Device| {
            let pipe = device.pipes[pipe].as_mut().expect("it has a ring");
            pipe.result.map(|code| (code, pipe.moved))
        };
        // What has ended counts, even if the device went away afterwards.
        let look = || match self.device(slot, result) {
            Some(Some(result)) => Some(Ok(result)),
            _ if !self.has(slot) => Some(Err(Problem::Gone)),
            _ => is_over().map(Err),
        };
        self.turns.until_or(limit, look).await.unwrap_or(Err(Problem::Silent))
    }

    /// Does what the driver of an interface has asked for with that part of a loan. The outer result is as in
    /// [`Self::read_pipe`].
    async fn move_data(
        &self,
        slot: Slot,
        index: usize,
        pipe: usize,
        (loan, offset, len): (usize, usize, usize),
    ) -> Result<Result<usize, Problem>, Problem> {
        let endpoint = self.device(slot, |device| device.configuration.endpoints[pipe - 1]).flatten();
        let max_packet = endpoint.ok_or(Problem::Gone)?.max_packet.into();
        let blocks = self.with(|memory| {
            memory.loans[loan]
                .as_ref()
                .expect("nobody takes it while it is used")
                .blocks(offset, len, max_packet)
        });
        self.begin(slot, pipe, blocks.get(), (offset % PAGE, len));
        let is_wanted = || self.device(slot, |device| matches!(device.errands[index], Errand::Going));
        let is_over = || (is_wanted() == Some(false)).then_some(Problem::Silent);
        match self.end_or(slot, pipe, self.turns.after(PATIENCE_TO_MOVE), is_over).await {
            Ok((code, moved)) if has_worked(code) => Ok(Ok(moved)),
            Ok((code, _)) => {
                self.revive(slot, pipe).await?;
                Ok(Err(Problem::of(code)))
            }
            Err(Problem::Silent) => {
                self.renew(slot, pipe).await?;
                Ok(Err(Problem::Silent))
            }
            Err(problem) => Err(problem),
        }
    }

    /// Lets the controller use an endpoint again, after something that has failed or that takes too long. What
    /// it was doing is forgotten (section 4.6.8).
    async fn restart(&self, slot: Slot, pipe: usize, has_halted: bool) -> Result<(), Problem> {
        let endpoint = self.device(slot, |device| device.context_of(pipe)).ok_or(Problem::Gone)?;
        // If it cannot be stopped, it has just halted.
        if has_halted || !self.command(Command::StopEndpoint { slot, endpoint }).await.0.is_right() {
            // Some errors do not halt it, and then this is neither possible nor needed.
            self.command(Command::ResetEndpoint { slot, endpoint }).await;
        }
        let end = self.device(slot, |device| {
            let pipe = device.pipes[pipe].as_mut().expect("it has a ring");
            pipe.going = None;
            pipe.ring.end(&self.shared)
        });
        let (address, cycle) = end.ok_or(Problem::Gone)?;
        let (code, _) = self.command(Command::SetDequeue { slot, endpoint, address, cycle }).await;
        if code.is_right() { Ok(()) } else { Err(Problem::Failed(code)) }
    }

    /// The same for one that is not of control: the device has to start to count again too.
    async fn revive(&self, slot: Slot, pipe: usize) -> Result<(), Problem> {
        self.restart(slot, pipe, true).await?;
        self.clear_halt(slot, pipe).await
    }

    async fn clear_halt(&self, slot: Slot, pipe: usize) -> Result<(), Problem> {
        const TO_ENDPOINT: u8 = 2;
        const CLEAR_FEATURE: u8 = 1;
        const HALT: u16 = 0;
        let endpoint = self.device(slot, |device| device.configuration.endpoints[pipe - 1]).flatten();
        let address = endpoint.ok_or(Problem::Gone)?.address;
        let setup = Setup::new(TO_ENDPOINT, CLEAR_FEATURE, HALT, address.into(), 0);
        self.control(slot, setup, &[], |_| ()).await
    }

    /// Makes both sides of one that is not of control forget all, whatever it was doing. If it has not failed,
    /// the controller only starts to count again when it is taken away and put back (section 4.6.8).
    async fn renew(&self, slot: Slot, pipe: usize) -> Result<(), Problem> {
        let endpoint = self.device(slot, |device| device.context_of(pipe)).ok_or(Problem::Gone)?;
        if !self.command(Command::StopEndpoint { slot, endpoint }).await.0.is_right() {
            // It has failed, or it was already stopped, and then this does nothing.
            self.command(Command::ResetEndpoint { slot, endpoint }).await;
        }
        self.device(slot, |device| {
            device.pipes[pipe] = Some(Pipe::new(new_ring(&self.shared, slot, pipe)));
        });
        let context = self.slot_context(slot).ok_or(Problem::Gone)?;
        let endpoints = self.endpoint_context(slot, pipe);
        let command = |input| Command::ConfigureEndpoints { slot, input };
        let code = self.command_about(command, Input { slot: &context, endpoints, replaces: true }).await;
        if !code.is_right() {
            return Err(Problem::of(code));
        }
        self.clear_halt(slot, pipe).await
    }

    /// Asks the device for something. `sent` is what goes with it, and `read` gets what comes.
    pub(super) async fn control<T>(
        &self,
        slot: Slot,
        setup: Setup,
        sent: &[u8],
        read: impl FnOnce(&[u8]) -> T,
    ) -> Result<T, Problem> {
        let _taken = self.control_turn(slot).await;
        let len = self.exchange(slot, setup, sent).await?;
        Ok(self.read_data(slot, 0, len, read))
    }

    /// Only one can ask it for something at a time.
    async fn control_turn(&self, slot: Slot) -> impl Sized {
        self.controls[usize::from(slot) - 1].take(&self.turns).await
    }

    /// The same as [`Self::control`], for whoever has the turn. Gives how long what has come is.
    async fn exchange(&self, slot: Slot, setup: Setup, sent: &[u8]) -> Result<usize, Problem> {
        // The last request could have been left half done.
        if !self.has(slot) {
            return Err(Problem::Gone);
        }
        let (place, _) = data(slot, 0);
        let len = usize::from(setup.len());
        if setup.is_in() {
            // Nobody can be given what was there before.
            self.shared.clear(place..place + len.next_multiple_of(4));
        } else {
            self.shared.write_bytes(place, sent);
        }
        let address = self.shared.address(place);
        match Block::control(setup, address) {
            [Some(first), Some(data), Some(last)] => self.begin(slot, 0, &[first, data, last], (0, len)),
            [first, _, last] => self.begin(slot, 0, &[first, last].map(Option::unwrap), (0, 0)),
        }
        // USB 2.0, section 9.2.6.1.
        match self.end(slot, 0, self.turns.after(PATIENCE)).await {
            Ok((code, moved)) if has_worked(code) => Ok(moved),
            Ok((code, _)) => {
                self.restart(slot, 0, true).await?;
                Err(Problem::of(code))
            }
            Err(problem) => {
                if problem == Problem::Silent {
                    self.restart(slot, 0, false).await?;
                }
                Err(problem)
            }
        }
    }

    fn read_data<T>(&self, slot: Slot, pipe: usize, len: usize, read: impl FnOnce(&[u8]) -> T) -> T {
        let (place, room) = data(slot, pipe);
        let mut bytes = [0; PAGE];
        let bytes = &mut bytes[..len.min(room)];
        self.shared.read_bytes(place, bytes);
        read(bytes)
    }

    /// Waits for data to come from an endpoint of interrupt, as long as it takes. It can fail this time, or
    /// for ever, which is the outer result.
    pub(super) async fn read_pipe<T>(
        &self,
        slot: Slot,
        pipe: usize,
        read: impl FnOnce(&[u8]) -> T,
    ) -> Result<Result<T, Problem>, Problem> {
        self.start_reading(slot, pipe).ok_or(Problem::Gone)?;
        let (code, moved) = self.end(slot, pipe, u64::MAX).await?;
        if !has_worked(code) {
            self.revive(slot, pipe).await?;
            return Ok(Err(Problem::of(code)));
        }
        Ok(Ok(self.read_data(slot, pipe, moved, read)))
    }

    /// Asks for one packet. It can be shorter.
    fn start_reading(&self, slot: Slot, pipe: usize) -> Option<()> {
        let endpoint = self.device(slot, |device| device.configuration.endpoints[pipe - 1])??;
        let (place, _) = data(slot, pipe);
        let size = usize::from(endpoint.max_packet).min(PIECE);
        self.begin(slot, pipe, &[Block::normal(self.shared.address(place), size as u32)], (0, size));
        Some(())
    }
}

/// What the drivers of the interfaces do.
impl<M: Machine> Bus<'_, M> {
    /// An interface that nobody knows yet, with what it is. Each one comes once.
    pub fn next_interface(&self) -> Option<(Interface, Identity)> {
        self.with(|memory| {
            memory.devices.iter_mut().zip(1..).find_map(|(device, slot)| {
                let device = device.as_mut().filter(|device| device.is_ready)?;
                let interface = device.configuration.interfaces.get(device.known)?.as_ref()?;
                let identity = identity(device, interface);
                device.known += 1;
                Some((Interface { slot, id: device.id, index: device.known - 1 }, identity))
            })
        })
    }

    fn of<T>(&self, interface: Interface, job: impl FnOnce(&mut Device) -> T) -> Option<T> {
        let Interface { slot, id, .. } = interface;
        let is_it = self.device(slot, |device| device.id == id && device.is_ready) == Some(true);
        if is_it && self.has(slot) { self.device(slot, job) } else { None }
    }

    /// Whether it still is connected.
    pub fn has_interface(&self, interface: Interface) -> bool {
        self.of(interface, |_| ()).is_some()
    }

    /// The number that it has for its device, and its endpoints.
    pub fn describe(
        &self,
        interface: Interface,
    ) -> Option<(u8, [Option<descriptors::Endpoint>; MOST_ENDPOINTS])> {
        self.of(interface, |device| {
            let number = device.configuration.interfaces[interface.index].expect("it is there").number;
            let is_its = |endpoint: &descriptors::Endpoint| endpoint.interface == interface.index;
            (number, device.configuration.endpoints.map(|endpoint| endpoint.filter(is_its)))
        })
    }

    /// Asks its device for something, one thing at a time. The caller must have looked at what it is. Returns
    /// whether it is possible.
    pub fn ask(&self, interface: Interface, setup: Setup, sent: &[u8]) -> bool {
        let len = usize::from(setup.len());
        let is_right = if setup.is_in() { len <= PAGE && sent.is_empty() } else { sent.len() == len };
        let mut data = [0; MOST_SENT];
        let Some(place) = data.get_mut(..sent.len()).filter(|_| is_right) else { return false };
        place.copy_from_slice(sent);
        self.order(interface, Order::Control(setup, data))
    }

    /// One thing at a time.
    fn order(&self, interface: Interface, order: Order) -> bool {
        let order = |device: &mut Device| {
            let errand = &mut device.errands[interface.index];
            let is_free = matches!(errand, Errand::Nothing);
            if is_free {
                *errand = Errand::Asked(order);
            }
            is_free
        };
        self.of(interface, order) == Some(true)
    }

    /// Lets the driver of that interface move data to and from its own memory, which is in those pages for the
    /// controller. Gives a number for it, or nothing if there is no room or it cannot reach them. It can be used
    /// until [`Self::next_unused`] gives the same number.
    pub fn lend(&self, interface: Interface, pages: &[u64]) -> Option<usize> {
        let is_near = |page: &u64| self.capabilities.reaches_all || page >> 32 == 0;
        if !pages.iter().all(is_near) || !self.has_interface(interface) {
            return None;
        }
        let new = Loan::new(interface, pages)?;
        self.with(|memory| {
            let is_its = |loan: &&Loan| loan.owner == interface;
            if memory.loans.iter().flatten().filter(is_its).count() >= MOST_OF_ONE {
                return None;
            }
            let index = memory.loans.iter().position(Option::is_none)?;
            memory.loans[index] = Some(new);
            Some(index)
        })
    }

    /// Its driver does not want that any more.
    pub fn take_back(&self, interface: Interface, loan: usize) -> bool {
        self.with(|memory| {
            let loan = memory.loans.get_mut(loan).and_then(Option::as_mut);
            let loan = loan.filter(|loan| loan.owner == interface && !loan.is_over);
            loan.map(|loan| loan.is_over = true).is_some()
        })
    }

    /// A loan that nobody wants, and that the controller will not use again. Each one comes once.
    pub fn next_unused(&self) -> Option<usize> {
        self.with(|memory| {
            let is_used = |index: usize| memory.devices.iter().flatten().any(|device| device.needs(index));
            let is_over = |index: &usize| memory.loans[*index].as_ref().is_some_and(|loan| loan.is_over);
            let index = (0..memory.loans.len()).find(|index| is_over(index) && !is_used(*index))?;
            memory.loans[index] = None;
            Some(index)
        })
    }

    /// Moves data through the endpoint with that address, which has to be one of bulk: it says which way it
    /// goes. The rest says where it is in one of its loans. Returns whether that is possible.
    pub fn start_moving(
        &self,
        interface: Interface,
        address: u8,
        loan: usize,
        offset: usize,
        len: usize,
    ) -> bool {
        let is_right = self.with(|memory| {
            let loan = memory.loans.get(loan).and_then(Option::as_ref);
            loan.is_some_and(|loan| loan.owner == interface && !loan.is_over && loan.has(offset, len))
        });
        let pipe = self.of(interface, |device| {
            device.pipe_of(|endpoint| {
                (endpoint.interface, endpoint.address) == (interface.index, address)
                    && endpoint.kind.is_bulk()
            })
        });
        let Some(pipe) = pipe.flatten().filter(|_| is_right) else { return false };
        self.order(interface, Order::Move { pipe, loan, offset, len })
    }

    /// Makes its endpoints of bulk forget all that they were doing, at both sides.
    pub fn start_again(&self, interface: Interface) -> bool {
        self.order(interface, Order::Restart)
    }

    /// Starts to wait for data from one of its endpoints of interrupt, or goes on with it. Returns whether that
    /// is possible.
    pub fn read(&self, interface: Interface, address: u8) -> bool {
        let start = self.of(interface, |device| {
            let pipe = device.pipe_of(|endpoint| {
                (endpoint.interface, endpoint.address, endpoint.kind)
                    == (interface.index, address, Kind::InterruptIn)
            })?;
            let is_new = matches!(device.readings[pipe], Reading::Nothing);
            if is_new {
                device.readings[pipe] = Reading::Going;
            }
            Some(is_new.then_some(pipe))
        });
        match start.flatten() {
            Some(Some(pipe)) => self.start_reading(interface.slot, pipe).is_some(),
            Some(None) => true,
            None => false,
        }
    }

    /// Something that its driver was waiting for, with how it ended and what came. `wants` says for which ones
    /// it still waits.
    pub fn take<T>(
        &self,
        interface: Interface,
        wants: impl Fn(Ended) -> bool,
        read: impl FnOnce(Ended, Result<&[u8], Problem>) -> T,
    ) -> Option<T> {
        let (what, pipe, result) = self.of(interface, |device| {
            if let Errand::Done(result) = device.errands[interface.index]
                && wants(Ended::Request)
            {
                device.errands[interface.index] = Errand::Nothing;
                return Some((Ended::Request, 0, result));
            }
            (1..MOST_PIPES).find_map(|pipe| {
                let endpoint = device.configuration.endpoints[pipe - 1]?;
                let what = Ended::Data(endpoint.address);
                if endpoint.interface != interface.index || !wants(what) {
                    return None;
                }
                let (code, moved) = device.pipes[pipe].map(|pipe| (pipe.result, pipe.moved))?;
                let result = match (device.readings[pipe], code) {
                    (Reading::Failed(problem), _) => Err(problem),
                    (Reading::Going, Some(code)) if has_worked(code) => Ok(Outcome::Data(moved)),
                    _ => return None,
                };
                device.readings[pipe] = Reading::Nothing;
                Some((what, pipe, result))
            })
        })??;
        Some(match result {
            Ok(Outcome::Data(len)) => {
                self.read_data(interface.slot, pipe, len, |bytes| read(what, Ok(bytes)))
            }
            Ok(Outcome::Moved(count)) => read(what, Ok(&(count as u32).to_le_bytes())),
            Err(problem) => read(what, Err(problem)),
        })
    }

    /// Nobody will take what the driver of that interface has asked for, and what it has lent is not for the next
    /// one.
    pub fn leave(&self, interface: Interface) {
        // What is going on ends as always, and then nobody wants it. If it is to move data, it ends now.
        self.of(interface, |device| device.errands[interface.index] = Errand::Nothing);
        self.with(|memory| {
            let its = memory.loans.iter_mut().flatten().filter(|loan| loan.owner == interface);
            its.for_each(|loan| loan.is_over = true);
        });
    }
}

fn identity(device: &Device, interface: &descriptors::Interface) -> Identity {
    let descriptors::Device { vendor, model, .. } = device.identity;
    Identity { connection: Connection::Usb, vendor, model, class: interface.class }
}
