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

//! A controller that works: its commands, what it says, and the memory where both sides write (xHCI, sections
//! 4.2 and 4.6).
//!
//! All of this runs in one thread. [`Bus::work`] is what each task does, and [`Bus::turn`] lets them go on after
//! something happens: see [`turns`](super::turns).

use core::cell::{Cell, RefCell};
use core::mem::MaybeUninit;
use core::pin::Pin;

use super::blocks::{Code, Command, Event, Slot};
use super::contexts::{EndpointContext, Input, input_size, output_size, write_input};
use super::devices::{Device, MOST_PIPES};
use super::loans::{Loan, MOST_LOANS, MOST_TOUCHED};
use super::memory::{PAGE, Shared};
use super::ports::Port;
use super::registers::*;
use super::rings::{BLOCK, Reader, Writer};
use super::start::{self, Failure};
use super::turns::{Lock, Turns};

pub(super) const MS: u64 = 1_000_000;
/// If something takes longer, the manual says that it will never end.
pub(super) const PATIENCE: u64 = 5000 * MS;

/// How many devices there can be, with hubs. Each one needs memory all the time.
pub const SLOTS: usize = 32;
/// What is behind a port that has just got power can take this long to appear, with a lot of margin: USB 2.0,
/// section 7.1.7.3, says 100 ms after the power is right, and USB 3.2, section 7.5, less than a second.
const TIME_TO_APPEAR: u64 = 2000 * MS;
/// How many tasks have to run [`Bus::work`].
pub const TASKS: usize = SLOTS;

// Where everything is in the shared memory. First, what there is once.
/// Where each device is, and after it, where the events are.
const DEVICE_LIST: usize = 0;
const EVENT_LIST: usize = PAGE / 2;
const INPUT: usize = PAGE;
const COMMAND_BLOCKS: usize = 2 * PAGE;
const EVENT_BLOCKS: usize = 3 * PAGE;
const SPARE_LIST: usize = 4 * PAGE;
/// Then, what each device needs.
const ROOMS: usize = 5 * PAGE;
/// And at the end, the pages that the controller wants for itself.
const SPARES: usize = ROOMS + SLOTS * ROOM;
/// Those that fit in their list, which is one page.
const MOST_SPARES: usize = PAGE / 8;

// What there is in the room of a device.
/// Where the controller writes how it is.
const OUTPUT: usize = 0;
const RINGS: usize = PAGE;
const RING: usize = 64 * BLOCK;
/// What comes and goes through its control endpoint.
const CONTROL_DATA: usize = 3 * PAGE;
/// The same for each of the others.
const DATA: usize = 4 * PAGE;
/// The most that comes at once from one of the others.
pub const PIECE: usize = 1024;
const ROOM: usize = 6 * PAGE;

const _: () = {
    assert!(EVENT_LIST + BLOCK <= INPUT);
    assert!(input_size(64) <= PAGE && output_size(64) <= RINGS - OUTPUT && (SLOTS + 1) * 8 <= EVENT_LIST);
    assert!(RINGS + MOST_PIPES * RING <= CONTROL_DATA && DATA + (MOST_PIPES - 1) * PIECE <= ROOM);
    // See `Writer`.
    assert!(3 * MOST_TOUCHED < RING / BLOCK && PAGE.is_multiple_of(RING));
};

/// How many pages the shared memory must have, all of them with zeros.
pub fn pages(capabilities: &Capabilities) -> usize {
    SPARES / PAGE + capabilities.spares
}

/// The most that [`pages`] gives, for a controller that this can use.
pub const MOST_PAGES: usize = SPARES / PAGE + MOST_SPARES;

/// What is known of the ports, of the devices and of what their drivers have lent. It is too much for the stack
/// of a program.
pub struct Memory {
    pub(super) ports: [Port; u8::MAX as usize],
    pub(super) devices: [Option<Device>; SLOTS],
    pub(super) loans: [Option<Loan>; MOST_LOANS],
}

impl Memory {
    /// As it has to be at the start. It is prepared where it is, because it does not fit on the stack, and it
    /// would take a lot of room in the file of the program.
    fn prepare(place: &mut MaybeUninit<Self>) -> &mut Self {
        let memory = place.as_mut_ptr();
        // SAFETY: nothing is read before it is written, and at the end all of it is.
        unsafe {
            let (ports, devices) = (&raw mut (*memory).ports, &raw mut (*memory).devices);
            (0..u8::MAX.into()).for_each(|index| ports.cast::<Port>().add(index).write(Port::EMPTY));
            (0..SLOTS).for_each(|index| devices.cast::<Option<Device>>().add(index).write(None));
            (&raw mut (*memory).loans).write([const { None }; _]);
            &mut *memory
        }
    }
}

/// A command that the controller has not finished, and how it did when it has.
#[derive(Clone, Copy)]
struct Pending {
    block: u64,
    answer: Option<(Code, Slot)>,
}

pub struct Bus<'a, M> {
    pub(super) machine: M,
    pub(super) capabilities: Capabilities,
    pub(super) shared: Shared<'a>,
    pub(super) turns: Turns,
    memory: RefCell<&'a mut Memory>,
    commands: Cell<Writer>,
    pending: Cell<Option<Pending>>,
    events: RefCell<Reader>,
    /// Whoever writes a command, and waits for it.
    command: Lock,
    /// Whoever has a device that still has no address: they all have the same one.
    pub(super) addressing: Lock,
    /// Whoever asks each device for something.
    pub(super) controls: [Lock; SLOTS],
    failure: Cell<Option<Failure>>,
    /// See [`Self::has_settled`].
    settles_at: Cell<u64>,
    /// How many devices there have been.
    pub(super) count: Cell<u32>,
}

impl<'a, M: Machine> Bus<'a, M> {
    /// Makes the controller work. It must be as [`start::stop`] leaves it, and see that memory, which has to be
    /// new: with zeros, as the kernel gives it.
    pub fn start(
        machine: M,
        capabilities: Capabilities,
        shared: Shared<'a>,
        memory: &'a mut MaybeUninit<Memory>,
    ) -> Result<Self, Failure> {
        let register = |offset| capabilities.operational + offset;
        let settles_at = machine.now().saturating_add(TIME_TO_APPEAR);
        if capabilities.spares > MOST_SPARES {
            return Err(Failure::Strange);
        }
        let last = (0..pages(&capabilities)).map(|page| shared.address(page * PAGE)).max();
        if !capabilities.reaches_all && last.is_some_and(|last| last >> 32 != 0) {
            return Err(Failure::TooFar);
        }
        machine.write(register(CONFIGURE), u32::from(capabilities.slots).min(SLOTS as u32));

        for index in 0..capabilities.spares {
            shared.write_long(SPARE_LIST + 8 * index, shared.address(SPARES + index * PAGE));
        }
        if capabilities.spares > 0 {
            shared.write_long(DEVICE_LIST, shared.address(SPARE_LIST));
        }
        machine.write_long(register(DEVICES), shared.address(DEVICE_LIST));

        let commands = Writer::new(&shared, COMMAND_BLOCKS, PAGE);
        machine.write_long(register(COMMAND_RING), shared.address(COMMAND_BLOCKS) | RING_CYCLE);

        let events = Reader::new(&shared, EVENT_BLOCKS, PAGE);
        shared.write_long(EVENT_LIST, shared.address(EVENT_BLOCKS));
        shared.write(EVENT_LIST + 8, (PAGE / BLOCK) as u32);
        // The last one makes it look at the others (section 4.9.4).
        machine.write(capabilities.runtime + EVENT_SEGMENTS, 1);
        machine.write_long(capabilities.runtime + EVENT_DEQUEUE, shared.address(EVENT_BLOCKS));
        machine.write_long(capabilities.runtime + EVENT_TABLE, shared.address(EVENT_LIST));
        machine.write(capabilities.runtime + INTERRUPTER, IS_PENDING | IS_ENABLED);

        machine.write(register(COMMAND), machine.read(register(COMMAND)) | RUN | INTERRUPTS);
        let new = Self {
            machine,
            capabilities,
            shared,
            turns: Turns::default(),
            memory: RefCell::new(Memory::prepare(memory)),
            commands: Cell::new(commands),
            pending: Cell::new(None),
            events: RefCell::new(events),
            command: Lock::default(),
            addressing: Lock::default(),
            controls: Default::default(),
            failure: Cell::new(None),
            settles_at: Cell::new(settles_at),
            count: Cell::new(0),
        };
        new.start_ports();
        Ok(new)
    }

    /// Lets all the tasks go on. Afterwards, somebody has to come back when the controller interrupts, and at
    /// [`Self::limit`].
    pub fn turn<T: Future>(&self, tasks: Pin<&mut [T]>) {
        self.read_events();
        self.turns.run(tasks, || self.machine.now());
        if self.is_finding_out() {
            self.settles_at.set(self.turns.after(TIME_TO_APPEAR));
        }
    }

    pub fn limit(&self) -> u64 {
        let settles_at = if self.has_settled() { u64::MAX } else { self.settles_at.get() };
        self.turns.limit().min(settles_at)
    }

    /// Whether all that was connected when this started must be known by now: for some time, nothing has
    /// appeared of which nobody knows yet what it is.
    pub fn has_settled(&self) -> bool {
        self.turns.now() >= self.settles_at.get()
    }

    /// If there is something here, nothing works any more.
    pub fn failure(&self) -> Option<Failure> {
        self.failure.get()
    }

    pub(super) fn fail(&self, failure: Failure) {
        self.failure.set(self.failure.get().or(Some(failure)));
    }

    /// The last thing.
    pub fn finish(self) -> Result<(), Failure> {
        start::silence(&self.machine, &self.capabilities)
    }

    pub(super) fn with<T>(&self, job: impl FnOnce(&mut Memory) -> T) -> T {
        job(&mut self.memory.borrow_mut())
    }

    pub(super) fn register(&self, offset: u64) -> u64 {
        self.capabilities.operational + offset
    }

    /// Everything that the controller has written until now.
    fn read_events(&self) {
        let status = self.machine.read(self.register(STATUS));
        // All the bits are what there is where nobody answers.
        if status & (HOST_ERROR | CONTROLLER_ERROR) != 0 || status == !0 {
            return self.fail(Failure::Broken(status));
        }
        // In this order (section 5.4.2).
        self.machine.write(self.register(STATUS), HAS_EVENTS | PORT_CHANGE);
        self.machine.write(self.capabilities.runtime + INTERRUPTER, IS_PENDING | IS_ENABLED);
        loop {
            let next = || self.events.borrow_mut().next(&self.shared);
            core::iter::from_fn(next).for_each(|event| self.attend(Event::read(event)));
            let register = self.capabilities.runtime + EVENT_DEQUEUE;
            let address = self.events.borrow().address(&self.shared);
            self.machine.write_long(register, address | IS_BUSY);
            // Something that came just before that would not interrupt (section 4.17.5). When the controller has
            // answered this, it has seen that, and what it had written is here.
            self.machine.read(register);
            if self.events.borrow().is_empty(&self.shared) {
                return;
            }
        }
    }

    fn attend(&self, event: Event) {
        /// The controller had nowhere to write, so something is lost (table 6-90).
        const RING_FULL: Code = Code(21);
        match event {
            Event::Command { block, code, slot } => {
                // The other one that comes here says that the ring has stopped, and that is seen elsewhere.
                if let Some(pending) = self.pending.get().filter(|pending| pending.block == block)
                    && code != Code::RING_STOPPED
                {
                    self.pending.set(Some(Pending { answer: Some((code, slot)), ..pending }));
                }
            }
            Event::Port(port) => self.look_at_port(port),
            Event::Transfer { slot, endpoint, block, code, left } => {
                self.with(|memory| {
                    let device =
                        usize::from(slot).checked_sub(1).and_then(|index| memory.devices.get_mut(index));
                    if let Some(device) = device.and_then(Option::as_mut) {
                        device.has_ended(endpoint, block, code, left);
                    }
                });
            }
            Event::Other { code: RING_FULL, .. } => {
                self.fail(Failure::Refused("write what happens", RING_FULL));
            }
            Event::Other { .. } => (),
        }
    }

    /// The controller has something to do: for 0, a command, and for a device, in that endpoint.
    pub(super) fn ring(&self, slot: Slot, endpoint: u8) {
        self.machine.write(self.capabilities.doorbells + 4 * u64::from(slot), endpoint.into());
    }

    /// Tells the controller to do something, and waits until it has done it. Gives how it did, and the slot.
    pub(super) async fn command(&self, command: Command) -> (Code, Slot) {
        let _taken = self.command.take(&self.turns).await;
        self.give(command).await
    }

    /// The same for one that also says how a device and some of its endpoints are now: see [`write_input`].
    pub(super) async fn command_about(
        &self,
        command: impl FnOnce(u64) -> Command,
        input: Input<'_, impl IntoIterator<Item = (u8, EndpointContext)>>,
    ) -> Code {
        // There is one place for that, and the controller reads it until the command ends.
        let _taken = self.command.take(&self.turns).await;
        let size = if self.capabilities.has_big_contexts { 64 } else { 32 };
        write_input(&self.shared, INPUT, size, input);
        self.give(command(self.shared.address(INPUT))).await.0
    }

    async fn give(&self, command: Command) -> (Code, Slot) {
        let mut ring = self.commands.get();
        let block = ring.add(&self.shared, &[command.block()]);
        self.commands.set(ring);
        self.pending.set(Some(Pending { block, answer: None }));
        self.ring(0, 0);
        let answer = || self.pending.get().and_then(|pending| pending.answer);
        if let Some(answer) = self.turns.until_or(self.turns.after(PATIENCE), answer).await {
            return answer;
        }
        // Section 4.6.1.2. A device that does not answer can keep it waiting for ever.
        let register = self.register(COMMAND_RING);
        self.machine.write_long(register, ABORT);
        let has_stopped = || (self.machine.read(register) & RING_RUNS == 0).then_some(());
        if self.turns.until_or(self.turns.after(PATIENCE), has_stopped).await.is_none() {
            self.give_up(Failure::Stuck("end a command")).await;
        }
        // It could have ended just before.
        answer().unwrap_or((Code::ABORTED, 0))
    }

    /// One that only fails if one of the two sides is wrong about the other.
    pub(super) async fn must(&self, what: &'static str, command: Command) {
        let (code, _) = self.command(command).await;
        if !code.is_right() {
            self.give_up(Failure::Refused(what, code)).await;
        }
    }

    /// Nobody comes back from here: the program has to end.
    pub(super) async fn give_up(&self, failure: Failure) {
        self.fail(failure);
        self.turns.until(|| None::<()>).await;
    }

    /// Leaves the room of a device as if nobody had been there, and tells the controller about it, or that it is
    /// not there any more.
    pub(super) fn show_room(&self, slot: Slot, is_there: bool) {
        let room = room(slot);
        if is_there {
            self.shared.clear(room..room + ROOM);
        }
        let address = if is_there { self.shared.address(room + OUTPUT) } else { 0 };
        self.shared.write_long(DEVICE_LIST + 8 * usize::from(slot), address);
    }
}

fn room(slot: Slot) -> usize {
    ROOMS + (usize::from(slot) - 1) * ROOM
}

/// A new ring for one of the endpoints of a device: 0 for that of control.
pub(super) fn new_ring(shared: &Shared, slot: Slot, pipe: usize) -> Writer {
    Writer::new(shared, room(slot) + RINGS + pipe * RING, RING)
}

/// Where the data of that endpoint goes, and how much fits there.
pub(super) fn data(slot: Slot, pipe: usize) -> (usize, usize) {
    match pipe.checked_sub(1) {
        None => (room(slot) + CONTROL_DATA, PAGE),
        Some(index) => (room(slot) + DATA + index * PIECE, PIECE),
    }
}
