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

//! A controller that is not there. It does what xHCI 1.2 says, in some order that is different each time, and
//! it is stricter than the real ones: whatever the driver must not do ends the test.
//!
//! It does not use anything of the driver to understand it, so that a mistake cannot be on both sides.

use std::cell::{RefCell, RefMut};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

use super::super::Speed;
use super::super::registers::Machine;
use super::gadgets::{Answer, Gadget, THINK_TIME, TIME_TO_POWER};

pub const MS: u64 = 1_000_000;
const PAGE: u64 = 4096;

// Where the registers are.
const OPERATIONAL: u64 = 0x40;
const PORTS: u64 = OPERATIONAL + 0x400;
const RUNTIME: u64 = 0x2000;
const DOORBELLS: u64 = 0x3000;
const EXTENDED: u64 = 0x8000;
const SIZE: u64 = 0x1_0000;

/// What each controller can do in its own way.
#[derive(Clone, Copy, Debug)]
pub struct Traits {
    pub slots: u8,
    pub spares: u32,
    pub has_big_contexts: bool,
    pub controls_power: bool,
    pub reaches_all: bool,
    /// Which sizes of pages it knows, as it says it (section 5.4.3).
    pub page_sizes: u32,
    /// It cannot end a command that takes too long.
    pub never_aborts: bool,
    pub firmware: Firmware,
    /// It has its own numbers for the speeds.
    pub names_speeds: bool,
    /// Those of USB 2 are the first ones, and those of USB 3 are the next ones. After them there is another
    /// one, and nobody knows what it is for.
    pub old_ports: u8,
    pub super_ports: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firmware {
    /// The controller does not even say how to ask for it.
    Absent,
    Leaves,
    Stays,
}

impl Default for Traits {
    fn default() -> Self {
        Self {
            slots: 64,
            spares: 3,
            has_big_contexts: false,
            controls_power: false,
            reaches_all: true,
            page_sizes: 1,
            never_aborts: false,
            firmware: Firmware::Leaves,
            names_speeds: false,
            old_ports: 4,
            super_ports: 2,
        }
    }
}

impl Traits {
    fn number(&self, speed: Speed) -> u32 {
        match speed {
            Speed::Full => 1 + 4 * u32::from(self.names_speeds),
            Speed::Low => 2 + 4 * u32::from(self.names_speeds),
            Speed::High => 3 + 4 * u32::from(self.names_speeds),
            Speed::Super => 4 + 4 * u32::from(self.names_speeds),
        }
    }
}

pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, end: u64) -> u64 {
        (self.next() >> 8) % end
    }
}

/// A port: which device it is of, and its number. 0 is the controller.
pub type Place = (usize, u8);

// What changes in a port, as the controller says it (section 5.4.8).
const CONNECTION: u32 = 1 << 17;
const WARM_RESET: u32 = 1 << 19;
const RESET: u32 = 1 << 21;
const LINK: u32 = 1 << 22;

#[derive(Clone, Debug, Default)]
struct Socket {
    is_super: bool,
    /// What has been put there.
    device: Option<usize>,
    is_powered: bool,
    is_connected: bool,
    is_enabled: bool,
    is_stuck: bool,
    /// Which reset is going on.
    resetting: Option<u64>,
    changes: u32,
    since: u64,
    /// When the driver has said that it knows it.
    known: u64,
}

/// What a device is ready for (USB 2.0, section 9.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Off,
    Default,
    Addressed(u8),
    Configured(u8),
}

struct Node {
    place: Place,
    is_there: bool,
    gadget: Gadget,
    sockets: Vec<Socket>,
    state: State,
    /// Before that, nobody can ask it for anything.
    ready_at: u64,
    /// It is another one after each reset.
    life: u64,
    /// The next packet of each endpoint, and those that have halted: a bit for each context.
    toggles: u32,
    halted: u32,
    depth: Option<u16>,
    /// What has changed in the hub itself, if it is one: a bit for each thing.
    changes: u8,
    /// How many times it has been reset.
    resets: usize,
}

/// Something that an endpoint is doing.
struct Going {
    id: u64,
    /// The device will never answer to this.
    is_silent: bool,
    /// Where its data goes, in order, and the first block. In a request, there is at most one piece, which is not
    /// in the first block. Otherwise, there is one in each block.
    data: Vec<(u64, u32)>,
    block: u64,
    /// What it is going to say, in order: block, code and what is left.
    steps: VecDeque<(u64, u8, u32)>,
    after: (u64, bool),
}

#[derive(Default)]
struct Pipe {
    /// As in table 6-8: 0 disabled, 1 running, 2 halted, 3 stopped.
    state: u8,
    next: (u64, bool),
    toggle: bool,
    max_packet: u32,
    going: Option<Going>,
}

#[derive(Default)]
struct Slot {
    /// As in table 6-7, but 1 is that it is enabled: 0 disabled, 2 addressed, 3 configured.
    state: u8,
    node: Option<(usize, u64)>,
    pipes: Vec<Pipe>,
    /// Where its context is, and what the controller wrote there.
    output: Option<(u64, Vec<u32>)>,
    is_hub: bool,
}

struct Doing {
    id: u64,
    block: u64,
    words: [u32; 4],
    /// The input, when it began.
    input: Vec<u32>,
    never_ends: bool,
    since: u64,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Awake,
    FirmwareLeaves,
    Halted,
    Powered(Place),
    Connect(Place, usize),
    Reset(Place, u64, bool),
    Interrupt,
    Command,
    CommandEnds(u64),
    RingStops,
    /// The endpoint looks at what there is.
    Look(u8, usize),
    /// It says the next thing.
    Step(u8, usize, u64),
}

pub struct World(RefCell<Inner>);

struct Inner {
    traits: Traits,
    is_traced: bool,
    now: u64,
    random: Random,
    ids: u64,
    actions: Vec<(u64, u64, Action)>,
    /// What it can use: the words of each page.
    pages: HashMap<u64, &'static [AtomicU32]>,
    /// See [`World::new_page`].
    given: HashSet<u64>,
    /// What the controller has written in its own pages, and where.
    spares: Vec<(u64, u32)>,

    is_awake: bool,
    legacy: [u32; 2],
    command: u32,
    status: u32,
    configure: u32,
    devices: u64,
    commands: (u64, bool),
    command_runs: bool,
    command_waits: bool,
    is_stopping: bool,
    doing: Option<Doing>,

    interrupter: u32,
    segments: u32,
    first_event: u64,
    table: u64,
    /// Where the events are, how many fit, which one is the next one, and its cycle.
    events: (u64, u32),
    event: (u32, bool),
    /// The next one that the driver will read, as it says.
    read: u32,
    is_busy: bool,
    allowed: u64,
    is_interrupt_due: bool,
    message: bool,

    nodes: Vec<Node>,
    slots: Vec<Slot>,
    /// The next command of that kind ends with that code and that slot, and does nothing.
    mistake: Option<(u32, (u32, u32))>,
    /// When the driver has said that it wants the controller.
    asked_firmware: Option<u64>,
}

/// Of the endpoint that has that context (section 4.5.1).
fn endpoint_address(context: usize) -> u8 {
    (context / 2 + 0x80 * (context % 2)) as u8
}

const RUN: u32 = 1 << 0;
const INTERRUPTS: u32 = 1 << 2;
const HALTED: u32 = 1 << 0;

impl World {
    /// As the firmware leaves it.
    pub fn new(traits: Traits, seed: u64) -> Self {
        let socket = |port| Socket { is_super: port >= traits.old_ports, ..Socket::default() };
        let sockets = (0..traits.old_ports + traits.super_ports).map(socket).collect();
        let root = Node::new((0, 0), Gadget::new(Speed::Super, 0, 0, &[]), sockets);
        let is_absent = traits.firmware == Firmware::Absent;
        let mut inner = Inner {
            traits,
            is_traced: std::env::var_os("USB_TRACE").is_some(),
            now: 1_000_000,
            random: Random(seed | 1 << 40),
            ids: 0,
            actions: Vec::new(),
            pages: HashMap::new(),
            given: HashSet::new(),
            spares: Vec::new(),
            is_awake: false,
            legacy: if is_absent { [0; 2] } else { [1 << 16 | 1, 0xe000 | 1 << 4 | 1 | 0x000a_0a00] },
            command: RUN | INTERRUPTS,
            status: 0,
            configure: 8,
            devices: 0x1000,
            commands: (0x2000, true),
            command_runs: false,
            command_waits: false,
            is_stopping: false,
            doing: None,
            interrupter: 0,
            segments: 0,
            first_event: 0,
            table: 0,
            events: (0, 0),
            event: (0, true),
            read: 0,
            is_busy: false,
            allowed: 0,
            is_interrupt_due: false,
            message: false,
            nodes: vec![root],
            slots: Vec::new(),
            mistake: None,
            asked_firmware: None,
        };
        inner.after(5 * MS, Action::Awake);
        Self(RefCell::new(inner))
    }

    fn inner(&self) -> RefMut<'_, Inner> {
        self.0.borrow_mut()
    }

    /// Gives it memory.
    pub fn lend(&self, words: &'static [AtomicU32], pages: &[u64]) {
        let mut inner = self.inner();
        for (page, words) in pages.iter().zip(words.chunks(PAGE as usize / 4)) {
            assert!(inner.pages.insert(*page, words).is_none(), "it already has {page:#x}");
        }
    }

    /// Where a page that nobody has used can be.
    pub fn new_page(&self) -> u64 {
        let mut inner = self.inner();
        loop {
            let page = 0x40_0000_0000 + inner.random.below(1 << 20) * PAGE;
            if !inner.pages.contains_key(&page) && inner.given.insert(page) {
                return page;
            }
        }
    }

    /// It cannot use those any more.
    pub fn end_loan(&self, pages: &[u64]) {
        let mut inner = self.inner();
        pages.iter().for_each(|page| assert!(inner.pages.remove(page).is_some()));
        let all = inner.slots.iter().flat_map(|slot| &slot.pipes).filter_map(|pipe| pipe.going.as_ref());
        for (address, _) in all.flat_map(|going| &going.data) {
            assert!(inner.pages.contains_key(&(address & !(PAGE - 1))), "it is using {address:#x}");
        }
    }

    /// The driver has finished, and that memory is of somebody else. Then every device has something to say, and
    /// time goes by. The manual says that the controller can do anything if it stops while it waits for one
    /// (section 5.4.1): the one of QEMU still writes what that says.
    pub fn take_back(&self) {
        let mut inner = self.inner();
        assert_eq!(inner.status & HALTED, HALTED, "it uses the memory");
        inner.pages.clear();
        for slot in 0..inner.slots.len() {
            let waits = |index: &usize| inner.slots[slot].pipes[*index].going.is_some();
            let waiting: Vec<_> = (2..inner.slots[slot].pipes.len()).filter(waits).collect();
            let Some((node, _)) = inner.slots[slot].node else { continue };
            let node_there = &mut inner.nodes[node];
            for index in waiting {
                node_there.gadget.data.push_back((endpoint_address(index), Answer::Data(vec![0])));
            }
            node_there.sockets.iter_mut().for_each(|socket| socket.changes |= CONNECTION);
            inner.wake(node);
        }
        drop(inner);
        self.rest(1000 * MS);
    }

    /// Puts something in a port. `is_stuck` is that the two sides do not understand each other at first.
    pub fn plug(&self, place: Place, gadget: Gadget, is_stuck: bool) -> usize {
        self.inner().plug(place, gadget, is_stuck)
    }

    pub fn unplug(&self, place: Place) {
        self.inner().unplug(place);
    }

    /// For somebody who looks at a device or changes it.
    pub fn with<T>(&self, node: usize, job: impl FnOnce(&mut Gadget) -> T) -> T {
        job(&mut self.inner().nodes[node].gadget)
    }

    /// The device has something to say through that endpoint.
    pub fn send(&self, node: usize, address: u8, what: Answer) {
        let mut inner = self.inner();
        inner.nodes[node].gadget.data.push_back((address, what));
        inner.wake(node);
    }

    pub fn random(&self, end: u64) -> u64 {
        self.inner().random.below(end)
    }

    /// Something bad has happened to the controller.
    pub fn break_down(&self) {
        let mut inner = self.inner();
        inner.status |= 1 << 2;
        inner.message = true;
    }

    /// The next command of that kind goes wrong: it ends with that code and that slot.
    pub fn mistake(&self, kind: u32, code: u32, slot: u32) {
        self.inner().mistake = Some((kind, (code, slot)));
    }

    /// The power of a hub has changed, as those bits say.
    pub fn change_hub(&self, hub: usize, changes: u8) {
        let mut inner = self.inner();
        inner.nodes[hub].changes |= changes;
        inner.wake(hub);
    }

    /// What nobody has seen yet of that.
    pub fn changes_of_hub(&self, hub: usize) -> u8 {
        self.inner().nodes[hub].changes
    }

    pub fn resets(&self, node: usize) -> usize {
        self.inner().nodes[node].resets
    }

    /// It had nowhere to write something, and says so in the place that it keeps for that (section 4.9.4).
    pub fn lose_an_event(&self) {
        self.inner().say([0, 0, 21 << 24, 37 << 10]);
    }

    /// How many devices it knows.
    pub fn slots(&self) -> usize {
        self.inner().slots.iter().filter(|slot| slot.state != 0).count()
    }

    /// Whether the firmware would still be called, or has the controller.
    pub fn is_free(&self) -> bool {
        let [owner, calls] = self.inner().legacy;
        owner & 1 << 16 == 0 && calls & (0xe000 | 1 << 4 | 1) == 0 && calls & 0x000a_0a00 == 0x000a_0a00
            || self.inner().traits.firmware == Firmware::Absent
    }

    /// Lets time go by until the controller interrupts, or until then.
    pub fn sleep(&self, limit: u64) {
        let mut inner = self.inner();
        inner.check_nothing_is_lost();
        while !inner.message {
            if !inner.act(limit) {
                inner.now = inner.now.max(limit);
                return;
            }
        }
        inner.message = false;
    }
}

impl Machine for &World {
    fn size(&self) -> u64 {
        SIZE
    }

    fn read(&self, offset: u64) -> u32 {
        let mut inner = self.inner();
        inner.pass();
        inner.read(offset)
    }

    fn write(&self, offset: u64, value: u32) {
        let mut inner = self.inner();
        inner.pass();
        inner.write(offset, value.into(), false);
    }

    fn write_long(&self, offset: u64, value: u64) {
        let mut inner = self.inner();
        inner.pass();
        inner.write(offset, value, true);
    }

    fn now(&self) -> u64 {
        self.inner().now
    }

    fn rest(&self, nanoseconds: u64) {
        let mut inner = self.inner();
        let limit = inner.now + nanoseconds;
        while inner.act(limit) {}
        inner.now = limit;
    }
}

impl Node {
    fn new(place: Place, gadget: Gadget, sockets: Vec<Socket>) -> Self {
        Self {
            place,
            is_there: true,
            gadget,
            sockets,
            state: State::Off,
            ready_at: 0,
            life: 0,
            toggles: 0,
            halted: 0,
            depth: None,
            changes: 0,
            resets: 0,
        }
    }

    fn begin(&mut self, now: u64, recovery: u64) {
        self.state = State::Default;
        self.life += 1;
        self.ready_at = now + recovery;
        (self.toggles, self.halted, self.depth) = (0, 0, None);
        // A hub that starts again does not know anything of what it has.
        for socket in &mut self.sockets {
            *socket = Socket { is_super: socket.is_super, device: socket.device, ..Socket::default() };
        }
    }
}

/// Time, and what the driver sees.
impl Inner {
    /// What has happened, for whoever looks for a mistake: `USB_TRACE=1 cargo test`.
    fn note(&self, what: fmt::Arguments) {
        if self.is_traced {
            println!("{:>8} us: {what}", self.now / 1000);
        }
    }

    fn after(&mut self, most: u64, action: Action) {
        let at = self.now + 1 + self.random.below(most);
        self.at(at, action);
    }

    fn at(&mut self, at: u64, action: Action) {
        self.ids += 1;
        self.actions.push((at, self.ids, action));
    }

    /// The next thing that happens, if it is not after that. Returns whether there was one.
    fn act(&mut self, limit: u64) -> bool {
        let next = self.actions.iter().enumerate().min_by_key(|(_, (at, id, _))| (*at, *id));
        let Some((index, &(at, _, action))) = next.filter(|(_, (at, ..))| *at <= limit) else { return false };
        self.actions.swap_remove(index);
        self.now = self.now.max(at);
        self.run(action);
        true
    }

    /// Each use of a register takes some time.
    fn pass(&mut self) {
        let limit = self.now + 100 + self.random.below(1500);
        while self.act(limit) {}
        self.now = limit;
    }

    fn check_nothing_is_lost(&self) {
        let is_empty = self.event.0 == self.read;
        let will_wake = self.message || self.is_interrupt_due;
        let runs = self.command & RUN != 0;
        assert!(is_empty || will_wake || !runs, "there is something to read, and nothing will say so");
    }

    fn read(&mut self, offset: u64) -> u32 {
        assert!(offset.is_multiple_of(4) && offset < SIZE);
        let traits = self.traits;
        // Some have one more, and they do not say what it is.
        let ports = traits.old_ports + traits.super_ports + u8::from(!traits.controls_power);
        match offset {
            0x00 => 0x0120_0000 | OPERATIONAL as u32,
            0x04 => u32::from(traits.slots) | 8 << 8 | u32::from(ports) << 24,
            0x08 => (traits.spares >> 5) << 21 | (traits.spares & 0x1f) << 27 | 0xf << 4,
            0x10 => {
                let flags =
                    [(traits.reaches_all, 0), (traits.has_big_contexts, 2), (traits.controls_power, 3)];
                let flags =
                    flags.iter().filter(|(is_set, _)| *is_set).fold(0, |all, (_, bit)| all | 1 << bit);
                flags | (EXTENDED as u32 / 4) << 16
            }
            0x14 => DOORBELLS as u32,
            0x18 => RUNTIME as u32,
            0x0c | 0x1c => 0,
            EXTENDED.. => self.read_extended(offset - EXTENDED),
            _ if offset >= PORTS && offset < PORTS + 0x10 * u64::from(ports) => {
                assert_eq!((offset - PORTS) % 0x10, 0, "the driver does not need the others");
                self.read_port(((offset - PORTS) / 0x10) as usize)
            }
            _ if offset == OPERATIONAL => self.command,
            _ if offset == OPERATIONAL + 0x04 => self.status | u32::from(!self.is_awake) << 11,
            _ if offset == OPERATIONAL + 0x08 => traits.page_sizes,
            _ if offset == OPERATIONAL + 0x18 => u32::from(self.command_runs) << 3,
            _ if offset == OPERATIONAL + 0x1c => 0,
            _ if offset == RUNTIME + 0x20 => self.interrupter,
            _ if offset == RUNTIME + 0x38 => u32::from(self.is_busy) << 3,
            _ => panic!("why does it read {offset:#x}?"),
        }
    }

    /// Two protocols and, in the middle, what the firmware uses.
    fn read_extended(&self, offset: u64) -> u32 {
        let Traits { old_ports, super_ports, names_speeds, firmware, .. } = self.traits;
        let count = if names_speeds { 3 } else { 0 };
        let name = u32::from_le_bytes(*b"USB ");
        let legacy = if firmware == Firmware::Absent { 77 } else { 1 };
        let bits = |mantissa: u32, exponent: u32, number: u32| mantissa << 16 | exponent << 4 | number;
        match offset {
            0x00 => 0x0200_0002 | 0x40 << 8,
            0x04 | 0x204 => name,
            0x08 => 1 | u32::from(old_ports) << 8 | count << 28,
            0x0c | 0x20c => 0,
            0x10 if names_speeds => bits(12, 2, self.traits.number(Speed::Full)),
            0x14 if names_speeds => bits(1500, 1, self.traits.number(Speed::Low)),
            0x18 if names_speeds => bits(480, 2, self.traits.number(Speed::High)),
            0x100 => self.legacy[0] & !0xffff | legacy | 0x40 << 8,
            0x104 => self.legacy[1],
            0x200 => 0x0310_0002,
            0x208 => (u32::from(old_ports) + 1) | u32::from(super_ports) << 8 | count.min(2) << 28,
            0x210 if names_speeds => bits(5, 3, self.traits.number(Speed::Super)),
            0x214 if names_speeds => bits(10, 3, self.traits.number(Speed::Super) + 1),
            _ => panic!("why does it read {offset:#x} there?"),
        }
    }

    fn read_port(&self, index: usize) -> u32 {
        let socket = &self.nodes[0].sockets[index];
        let has_power = socket.is_powered || !self.traits.controls_power;
        let link = match socket {
            Socket { is_stuck: true, .. } => 6,
            Socket { is_enabled: true, .. } => 0,
            Socket { is_connected: true, .. } => 7,
            _ => 5,
        };
        let device = socket.device.filter(|_| socket.is_enabled);
        let speed = device.map_or(0, |device| self.traits.number(self.nodes[device].gadget.speed));
        u32::from(socket.is_connected && !socket.is_stuck)
            | u32::from(socket.is_enabled) << 1
            | u32::from(socket.resetting.is_some()) << 4
            | link << 5
            | u32::from(has_power) << 9
            | speed << 10
            | 1 << 14
            | socket.changes
            | 1 << 25
    }

    fn write(&mut self, offset: u64, value: u64, is_long: bool) {
        let low = value as u32;
        let is_extended = offset >= EXTENDED;
        assert!(self.is_awake || is_extended || offset == OPERATIONAL + 4, "it is not ready");
        let is_halted = self.status & HALTED != 0;
        let ports = PORTS..PORTS + 0x10 * u64::from(self.traits.old_ports + self.traits.super_ports);
        assert_eq!(
            is_long,
            [0x18, 0x30].map(|o| OPERATIONAL + o).contains(&offset)
                || [0x30, 0x38].map(|o| RUNTIME + o).contains(&offset),
            "the size at {offset:#x}"
        );
        match offset {
            _ if offset == EXTENDED + 0x100 => {
                assert_ne!(self.traits.firmware, Firmware::Absent);
                let is_free = self.legacy[0] & 1 << 16 == 0;
                let asked = *self.asked_firmware.get_or_insert(self.now);
                let is_forced = low & 1 << 16 == 0 && !is_free;
                // Section 4.22.1 says for how long it can take.
                assert!(!is_forced || self.now >= asked + 1000 * MS, "the firmware needs more time");
                assert!(
                    !is_forced || self.traits.firmware == Firmware::Stays,
                    "nobody has asked the firmware"
                );
                self.legacy[0] = low;
                if low & 1 << 24 != 0 && low & 1 << 16 != 0 && self.traits.firmware == Firmware::Leaves {
                    self.after(300 * MS, Action::FirmwareLeaves);
                }
            }
            _ if offset == EXTENDED + 0x104 => self.legacy[1] = low & !(7 << 29),
            _ if ports.contains(&offset) => self.write_port(((offset - PORTS) / 0x10) as usize, low),
            _ if offset == OPERATIONAL => self.write_command(low),
            _ if offset == OPERATIONAL + 0x04 => self.status &= !(low & 0x41c),
            _ if offset == OPERATIONAL + 0x18 => self.write_command_ring(value),
            _ if offset == OPERATIONAL + 0x30 => {
                assert!(is_halted && value.is_multiple_of(64));
                self.devices = value;
            }
            _ if offset == OPERATIONAL + 0x38 => {
                assert!(is_halted && low > 0 && low <= u32::from(self.traits.slots));
                self.configure = low;
            }
            _ if offset == RUNTIME + 0x20 => {
                self.interrupter = low & 2 | self.interrupter & !low & 1;
                if self.interrupter == 3 && self.command & INTERRUPTS != 0 {
                    self.message = true;
                }
            }
            _ if offset == RUNTIME + 0x28 => {
                assert!(is_halted && low == 1);
                self.segments = low;
            }
            _ if offset == RUNTIME + 0x30 => {
                assert!(is_halted && value.is_multiple_of(64) && self.segments == 1);
                self.table = value;
                let [low, high, size, zero] = self.fetch(value);
                assert!(low.is_multiple_of(64) && (16..=4096).contains(&size) && zero == 0);
                let start = u64::from(low) | u64::from(high) << 32;
                self.check_page(start, size * 16);
                assert_eq!(self.first_event, start, "it has to know before where they start");
                self.events = (start, size);
                (self.event, self.read) = ((0, true), 0);
                (0..size).for_each(|index| assert_eq!(self.fetch(start + 16 * u64::from(index)), [0; 4]));
            }
            _ if offset == RUNTIME + 0x38 => self.write_event_dequeue(value),
            _ if offset >= DOORBELLS && offset <= DOORBELLS + 4 * u64::from(self.traits.slots) => {
                self.ring(((offset - DOORBELLS) / 4) as u8, low);
            }
            _ => panic!("why does it write {value:#x} in {offset:#x}?"),
        }
    }

    fn write_command(&mut self, value: u32) {
        let is_halted = self.status & HALTED != 0;
        assert_eq!(value & !(RUN | INTERRUPTS | 2), 0);
        if value & 2 != 0 {
            assert!(is_halted && value & RUN == 0, "a reset while it runs");
            self.reset();
            return;
        }
        if value & RUN != 0 && self.command & RUN == 0 {
            assert!(is_halted, "it has not stopped yet");
            self.begin();
        }
        if value & RUN == 0 && self.command & RUN != 0 {
            self.after(10 * MS, Action::Halted);
        }
        self.command = value;
    }

    fn reset(&mut self) {
        self.is_awake = false;
        self.actions.clear();
        (self.command, self.status) = (0, HALTED);
        (self.configure, self.devices, self.commands) = (0, 0, (0, false));
        (self.command_runs, self.command_waits, self.is_stopping, self.doing) = (false, false, false, None);
        (self.interrupter, self.segments, self.first_event, self.table) = (0, 0, 0, 0);
        (self.is_busy, self.message, self.is_interrupt_due) = (false, false, false);
        self.slots.clear();
        self.after(20 * MS, Action::Awake);
        let power = !self.traits.controls_power;
        for port in 1..=self.nodes[0].sockets.len() as u8 {
            let socket = self.socket(&(0, port));
            *socket = Socket { is_super: socket.is_super, device: socket.device, ..Socket::default() };
            if power {
                self.after(30 * MS, Action::Powered((0, port)));
            }
        }
    }

    /// From here on, it uses the memory.
    fn begin(&mut self) {
        assert!(self.configure > 0 && self.devices != 0 && self.commands.0 != 0 && self.events.1 > 0);
        self.status &= !HALTED;
        self.slots = (0..=self.configure).map(|_| Slot::default()).collect();
        self.check_page(self.devices, 8 * (self.configure + 1));
        assert!((1..=self.configure).all(|slot| self.long(self.devices + 8 * u64::from(slot)) == 0));
        self.spares.clear();
        for index in 0..u64::from(self.traits.spares) {
            let list = self.long(self.devices);
            let page = self.long(list + 8 * index);
            assert!(page.is_multiple_of(PAGE) && self.spares.iter().all(|(other, _)| *other != page));
            assert!((0..PAGE / 4).all(|word| self.word(page + 4 * word).load(Ordering::Relaxed) == 0));
            let value = self.random.next() as u32 | 1;
            (0..PAGE / 4).for_each(|word| self.word(page + 4 * word).store(value, Ordering::Relaxed));
            self.spares.push((page, value));
        }
        // What has changed before has not been said.
        for port in 1..=self.nodes[0].sockets.len() as u8 {
            if self.socket(&(0, port)).changes != 0 {
                self.say_port(port);
            }
        }
    }

    fn check_spares(&self) {
        for (page, value) in &self.spares {
            let is_right =
                (0..PAGE / 4).all(|word| self.word(page + 4 * word).load(Ordering::Relaxed) == *value);
            assert!(is_right, "somebody has written in the pages of the controller");
        }
    }

    fn run(&mut self, action: Action) {
        match action {
            Action::Awake => self.is_awake = true,
            Action::FirmwareLeaves => self.legacy[0] &= !(1 << 16),
            Action::Halted => {
                self.status |= HALTED;
                self.check_spares();
            }
            Action::Powered(place) => {
                self.socket(&place).is_powered = true;
                if let Some(node) = self.socket(&place).device {
                    self.after(10 * MS, Action::Connect(place, node));
                }
            }
            Action::Connect(place, node) => self.connect(place, node),
            Action::Reset(place, id, is_warm) => self.end_reset(place, id, is_warm),
            Action::Interrupt => {
                self.is_interrupt_due = false;
                self.interrupt();
            }
            Action::Command => self.next_command(),
            Action::CommandEnds(id) => self.end_command(id),
            Action::RingStops => self.stop_ring(),
            Action::Look(slot, pipe) => self.look(slot, pipe),
            Action::Step(slot, pipe, id) => self.step(slot, pipe, id),
        }
    }
}

/// Memory, and what the controller writes to say what happens.
impl Inner {
    fn word(&self, address: u64) -> &'static AtomicU32 {
        assert!(address.is_multiple_of(4), "{address:#x}");
        let page = self.pages.get(&(address & !(PAGE - 1)));
        let page = page.unwrap_or_else(|| panic!("{address:#x} is not for the controller"));
        &page[(address % PAGE / 4) as usize]
    }

    fn check_page(&self, address: u64, size: u32) {
        assert!(
            size > 0 && address % PAGE + u64::from(size) <= PAGE,
            "it goes to the next page: {address:#x}"
        );
        self.word(address & !3);
    }

    fn long(&self, address: u64) -> u64 {
        let [low, high] = [0, 4].map(|offset| self.word(address + offset).load(Ordering::Acquire));
        u64::from(low) | u64::from(high) << 32
    }

    fn fetch(&self, address: u64) -> [u32; 4] {
        [0, 4, 8, 12].map(|offset| self.word(address + offset).load(Ordering::Acquire))
    }

    fn write_event_dequeue(&mut self, value: u64) {
        let (start, size) = self.events;
        if self.table == 0 {
            // The first one goes before the table (section 4.9.4).
            assert!(self.status & HALTED != 0);
            self.first_event = value;
            return;
        }
        let index = (value & !0xf).checked_sub(start).map(|offset| offset / 16);
        let index = index.filter(|index| *index < size.into()).expect("it is not one of the events") as u32;
        let distance = |from: u32, to: u32| (to + size - from) % size;
        let is_right = distance(self.read, index) <= distance(self.read, self.event.0);
        assert!(is_right, "it says that it has read what is not there");
        self.read = index;
        if value & 8 != 0 {
            self.is_busy = false;
        }
        self.interrupt();
    }

    fn say(&mut self, [a, b, c, d]: [u32; 4]) {
        if self.status & HALTED != 0 {
            return;
        }
        let ((start, size), (next, cycle)) = (self.events, self.event);
        assert_ne!((next + 1) % size, self.read, "there is no room for more events");
        let address = start + 16 * u64::from(next);
        for (offset, word) in [(0, a), (4, b), (8, c), (12, d & !1 | u32::from(cycle))] {
            self.word(address + offset).store(word, Ordering::Release);
        }
        self.event = if next + 1 == size { (0, !cycle) } else { (next + 1, cycle) };
        self.interrupt();
    }

    fn say_port(&mut self, port: u8) {
        self.say([u32::from(port) << 24, 0, 1 << 24, 34 << 10]);
    }

    /// Section 4.17.2.
    fn interrupt(&mut self) {
        if self.event.0 == self.read || self.is_busy {
            return;
        }
        if self.now < self.allowed {
            if !self.is_interrupt_due {
                self.is_interrupt_due = true;
                self.at(self.allowed, Action::Interrupt);
            }
            return;
        }
        self.is_busy = true;
        self.allowed = self.now + MS;
        self.status |= 1 << 3;
        if self.interrupter & 2 != 0 && self.command & INTERRUPTS != 0 {
            self.message = true;
        } else {
            self.interrupter |= 1;
        }
    }
}

/// Ports.
impl Inner {
    fn socket(&mut self, (node, port): &Place) -> &mut Socket {
        &mut self.nodes[*node].sockets[usize::from(*port) - 1]
    }

    fn plug(&mut self, place: Place, gadget: Gadget, is_stuck: bool) -> usize {
        self.note(format_args!("plug {place:?}, {:?}, {is_stuck}", gadget.speed));
        let is_super = gadget.speed == Speed::Super;
        let sockets = vec![Socket { is_super, ..Socket::default() }; gadget.ports.into()];
        let node = self.nodes.len();
        self.nodes.push(Node::new(place, gadget, sockets));
        let socket = self.socket(&place);
        assert!(socket.is_super == is_super && socket.device.is_none(), "it does not fit there");
        socket.device = Some(node);
        if socket.is_powered {
            if is_stuck {
                socket.is_stuck = true;
                self.change(place, LINK);
            } else {
                self.after(MS, Action::Connect(place, node));
            }
        }
        node
    }

    fn connect(&mut self, place: Place, node: usize) {
        self.note(format_args!("{node} appears in {place:?}"));
        let now = self.now;
        let socket = self.socket(&place);
        if socket.device != Some(node) || socket.is_connected || !socket.is_powered {
            return;
        }
        (socket.is_connected, socket.since, socket.known) = (true, now, u64::MAX);
        if socket.is_super {
            socket.is_enabled = true;
            self.nodes[node].begin(now, 0);
        }
        self.change(place, CONNECTION);
    }

    fn unplug(&mut self, place: Place) {
        self.note(format_args!("unplug {place:?}"));
        let socket = self.socket(&place);
        let Some(node) = socket.device.take() else { return };
        let was_seen = socket.is_connected || socket.is_stuck;
        (socket.is_connected, socket.is_enabled, socket.is_stuck, socket.resetting) =
            (false, false, false, None);
        self.lose(node);
        if was_seen {
            self.change(place, CONNECTION);
        }
    }

    /// Neither that nor anything behind it is there.
    fn lose(&mut self, node: usize) {
        self.nodes[node].is_there = false;
        for slot in 0..self.slots.len() {
            if self.slots[slot].node.is_some_and(|(other, _)| other == node) {
                self.fail_all(slot as u8);
            }
        }
        let behind: Vec<_> = self.nodes[node].sockets.iter().filter_map(|socket| socket.device).collect();
        behind.into_iter().for_each(|node| self.lose(node));
    }

    /// What was going on with it ends, or not: the manual lets both happen.
    fn fail_all(&mut self, slot: u8) {
        for pipe in 0..self.slots[usize::from(slot)].pipes.len() {
            if self.random.below(2) == 0 {
                self.after(3 * MS, Action::Look(slot, pipe));
            }
        }
    }

    fn change(&mut self, place: Place, what: u32) {
        let socket = self.socket(&place);
        let is_new = socket.changes == 0;
        socket.changes |= what;
        match place {
            (0, port) if is_new && self.status & HALTED == 0 => self.say_port(port),
            (0, _) => (),
            (hub, _) => self.wake(hub),
        }
    }

    fn clear_changes(&mut self, place: Place, which: u32) {
        self.note(format_args!("the driver knows {which:#x} of {place:?}"));
        let now = self.now;
        let socket = self.socket(&place);
        if socket.changes & which & CONNECTION != 0 {
            socket.known = now;
        }
        socket.changes &= !which;
    }

    fn write_port(&mut self, index: usize, value: u32) {
        let place = (0, index as u8 + 1);
        let controls_power = self.traits.controls_power;
        let old = self.read_port(index);
        assert_eq!(value & 7 << 25, old & 7 << 25, "what wakes the computer up");
        assert_eq!(value & 1 << 16, 0, "nobody wants to change the link");
        self.clear_changes(place, value);
        let socket = self.socket(&place);
        if controls_power && value & 1 << 9 != 0 && !socket.is_powered {
            self.after(20 * MS, Action::Powered(place));
        } else {
            assert_ne!(value & 1 << 9, 0, "the port has no power");
        }
        let (is_reset, is_warm) = (value & 1 << 4 != 0, value & 1 << 31 != 0);
        assert!(value & 2 == 0 || !is_reset && !is_warm, "both things at once");
        if value & 2 != 0 {
            self.disable(place);
        }
        if is_reset || is_warm {
            self.begin_reset(place, is_warm);
        }
    }

    fn disable(&mut self, place: Place) {
        self.note(format_args!("disable {place:?}"));
        let socket = self.socket(&place);
        socket.is_enabled = false;
        if let Some(node) = socket.device {
            self.nodes[node].state = State::Off;
            self.nodes[node].life += 1;
        }
    }

    fn begin_reset(&mut self, place: Place, is_warm: bool) {
        self.note(format_args!("the reset of {place:?} begins"));
        self.ids += 1;
        let (id, now) = (self.ids, self.now);
        let socket = self.socket(&place);
        assert!(socket.is_super || !is_warm, "there are no warm resets there");
        // It can have gone just before.
        let Some(node) = socket.device.filter(|_| socket.is_connected || socket.is_stuck) else { return };
        // Until the driver knows that there is something new, it could be for what was there before.
        let is_for_another = now < socket.known.saturating_add(50 * MS);
        let is_quiet = now >= socket.since + 100 * MS;
        assert!(socket.is_stuck || is_quiet || is_for_another, "it could still be moving");
        assert!(socket.resetting.is_none() && (is_warm || !socket.is_stuck));
        socket.resetting = Some(id);
        socket.is_enabled = false;
        self.nodes[node].state = State::Off;
        self.nodes[node].life += 1;
        self.after(60 * MS, Action::Reset(place, id, is_warm));
    }

    fn end_reset(&mut self, place: Place, id: u64, is_warm: bool) {
        self.note(format_args!("the reset of {place:?} ends"));
        let now = self.now;
        let is_there = self.nodes[place.0].is_there;
        let socket = self.socket(&place);
        if socket.resetting != Some(id) || !is_there {
            return;
        }
        socket.resetting = None;
        (socket.is_enabled, socket.is_connected, socket.is_stuck) = (true, true, false);
        let node = socket.device.expect("the reset would have ended");
        self.nodes[node].begin(now, 10 * MS);
        self.nodes[node].resets += 1;
        if self.nodes[node].gadget.speed != Speed::Super {
            let is_new = |(index, node): &(usize, &Node)| {
                node.gadget.speed != Speed::Super && node.state == State::Default && self.is_alive(*index)
            };
            // Its hub could have been disabled meanwhile, and then it is not there.
            let new: Vec<_> = self.nodes.iter().enumerate().skip(1).filter(is_new).collect();
            let places: Vec<_> = new.iter().map(|(_, node)| (node.place, node.ready_at)).collect();
            assert!(new.len() <= 1, "several devices have the address 0: {places:?}, now {now}");
        }
        self.change(place, if is_warm { RESET | WARM_RESET } else { RESET });
    }

    /// Whether the controller can talk to it.
    fn is_alive(&self, node: usize) -> bool {
        let one = &self.nodes[node];
        let (hub, port) = one.place;
        let is_enabled = one.is_there && self.nodes[hub].sockets[usize::from(port) - 1].is_enabled;
        is_enabled && (hub == 0 || self.is_alive(hub))
    }

    /// What is there, as one gets there from a port of the controller.
    fn find(&self, port: u32, route: u32) -> Option<usize> {
        let mut node = self.nodes[0].sockets.get(port as usize - 1)?.device?;
        let mut route = route;
        while route != 0 {
            node = self.nodes[node].sockets.get((route & 0xf) as usize - 1)?.device?;
            route >>= 4;
        }
        Some(node).filter(|node| self.is_alive(*node))
    }
}

/// Commands.
impl Inner {
    fn write_command_ring(&mut self, value: u64) {
        if self.command_runs {
            assert_eq!(value & 6, 4, "it is running");
            // The driver counts from a bit before.
            let is_late = |doing: &Doing| self.now >= doing.since + 4999 * MS;
            assert!(self.doing.as_ref().is_some_and(is_late), "it can still end");
            assert!(!self.is_stopping);
            self.is_stopping = true;
            if self.traits.never_aborts {
                return;
            }
            match self.doing.take_if(|doing| doing.never_ends) {
                Some(Doing { block, words, .. }) => {
                    self.say_command(block, 25, words[3] >> 24);
                    self.after(5 * MS, Action::RingStops);
                }
                None if self.doing.is_none() => self.after(5 * MS, Action::RingStops),
                // Whatever is not blocked ends first.
                None => (),
            }
            return;
        }
        assert_eq!(value & 0x3e, 0);
        self.commands = (value & !0x3f, value & 1 != 0);
    }

    fn stop_ring(&mut self) {
        let at = self.commands.0;
        (self.command_runs, self.is_stopping, self.command_waits) = (false, false, false);
        self.say_command(at, 24, 0);
    }

    fn say_command(&mut self, block: u64, code: u32, slot: u32) {
        self.say([block as u32, (block >> 32) as u32, code << 24, 33 << 10 | slot << 24]);
    }

    fn ring(&mut self, slot: u8, value: u32) {
        assert_eq!(self.status & HALTED, 0);
        if slot == 0 {
            assert!(value == 0 && !self.is_stopping);
            self.command_runs = true;
            if !self.command_waits && self.doing.is_none() {
                self.command_waits = true;
                self.after(MS / 50, Action::Command);
            }
            return;
        }
        let pipe = value as usize;
        let state = self.slots[usize::from(slot)].pipes.get(pipe).map_or(0, |pipe| pipe.state);
        assert!(state == 1 || state == 3, "{slot}:{pipe} cannot do anything: {state}");
        self.slots[usize::from(slot)].pipes[pipe].state = 1;
        self.write_output(slot.into(), pipe, &[1]);
        self.after(MS / 20, Action::Look(slot, pipe));
    }

    /// The next block of a ring, where the ring goes on.
    fn next_block(&self, next: &mut (u64, bool)) -> Option<(u64, [u32; 4])> {
        loop {
            let (address, cycle) = *next;
            let words = self.fetch(address);
            if (words[3] & 1 != 0) != cycle {
                return None;
            }
            if words[3] >> 10 & 0x3f == 6 {
                assert_eq!((words[0] & 0xf, words[2], words[3] & 0x3fc), (0, 0, 0));
                let to = u64::from(words[0]) | u64::from(words[1]) << 32;
                *next = (to, cycle ^ (words[3] & 2 != 0));
                continue;
            }
            self.check_page(address, 16);
            next.0 += 16;
            return Some((address, words));
        }
    }

    fn next_command(&mut self) {
        self.command_waits = false;
        if self.is_stopping || !self.command_runs || self.doing.is_some() {
            return;
        }
        let mut next = self.commands;
        let Some((block, words)) = self.next_block(&mut next) else { return };
        self.commands = next;
        self.ids += 1;
        let (id, kind) = (self.ids, words[3] >> 10 & 0x3f);
        let input = if (11..=13).contains(&kind) { self.read_input(&words) } else { Vec::new() };
        let mut never_ends = false;
        if kind == 11 {
            let size = self.context_size();
            let (route, port) = (input[size] & 0xf_ffff, input[size + 1] >> 16 & 0xff);
            let node = self.find(port, route);
            let first = node.and_then(|node| self.nodes[node].gadget.at_address.front().cloned());
            never_ends = first == Some(Answer::Silence);
        }
        self.doing = Some(Doing { id, block, words, input, never_ends, since: self.now });
        if never_ends {
            let node = self.find_input();
            self.nodes[node].gadget.at_address.pop_front();
        } else {
            self.after(if kind == 11 { 2 * MS } else { MS / 10 }, Action::CommandEnds(id));
        }
    }

    fn find_input(&self) -> usize {
        let size = self.context_size();
        let input = &self.doing.as_ref().expect("it is doing it").input;
        self.find(input[size + 1] >> 16 & 0xff, input[size] & 0xf_ffff).expect("it was there")
    }

    fn context_size(&self) -> usize {
        if self.traits.has_big_contexts { 16 } else { 8 }
    }

    fn read_input(&self, words: &[u32; 4]) -> Vec<u32> {
        let address = u64::from(words[0]) | u64::from(words[1]) << 32;
        let count = 33 * self.context_size() as u64;
        assert!(address.is_multiple_of(64));
        self.check_page(address, 4 * count as u32);
        (0..count).map(|word| self.word(address + 4 * word).load(Ordering::Acquire)).collect()
    }

    fn end_command(&mut self, id: u64) {
        let Some(doing) = self.doing.take_if(|doing| doing.id == id) else { return };
        let (kind, slot, pipe) =
            (doing.words[3] >> 10 & 0x3f, doing.words[3] >> 24, doing.words[3] >> 16 & 0x1f);
        if !doing.input.is_empty() {
            assert_eq!(doing.input, self.read_input(&doing.words), "it has changed while it was being read");
        }
        if kind != 9 {
            assert!(slot >= 1 && slot <= self.configure);
            assert_ne!(self.slots[slot as usize].state, 0, "nobody has asked for that slot");
            self.check_output(slot as usize);
        }
        let (code, slot) = match kind {
            _ if let Some((_, answer)) = self.mistake.take_if(|(wrong, _)| *wrong == kind) => answer,
            9 => self.enable_slot(doing.words[3] >> 16 & 0x1f),
            10 => (self.disable_slot(slot as usize), slot),
            11 => (self.address(slot as usize, &doing.input), slot),
            12 => (self.configure(slot as usize, &doing.input, doing.words[3]), slot),
            13 => (self.evaluate(slot as usize, &doing.input), slot),
            14..=16 => (self.change_pipe(kind, slot as usize, pipe as usize, &doing.words), slot),
            _ => panic!("it is not a command: {kind}"),
        };
        self.say_command(doing.block, code, slot);
        if self.is_stopping {
            self.after(5 * MS, Action::RingStops);
        } else {
            self.command_waits = true;
            self.after(MS / 50, Action::Command);
        }
    }

    fn enable_slot(&mut self, kind: u32) -> (u32, u32) {
        assert_eq!(kind, 0);
        let is_free = |(index, slot): &(usize, &Slot)| *index > 0 && slot.state == 0;
        let free: Vec<_> = self.slots.iter().enumerate().filter(is_free).map(|(index, _)| index).collect();
        if free.is_empty() {
            return (9, 0);
        }
        // Nothing says in which order it gives them.
        let slot = free[self.random.below(free.len() as u64) as usize];
        assert_eq!(self.long(self.devices + 8 * slot as u64), 0, "somebody left it there");
        self.slots[slot] = Slot { state: 1, ..Slot::default() };
        (1, slot as u32)
    }

    fn disable_slot(&mut self, slot: usize) -> u32 {
        self.note(format_args!("no more slot {slot}"));
        let is_busy = self.slots[slot].pipes.iter().any(|pipe| pipe.state == 1 && pipe.going.is_some());
        assert!(!is_busy, "it is still doing something");
        // The manual does not say this, but the controller needs the hub to stop talking to the others.
        let translator = |other: &Slot| other.output.as_ref().map(|(_, words)| words[2] as usize & 0xff);
        assert!(!self.slots.iter().any(|other| translator(other) == Some(slot)), "others need that hub");
        self.slots[slot] = Slot::default();
        1
    }

    /// Nobody else can write there.
    fn check_output(&self, slot: usize) {
        if let Some((address, words)) = &self.slots[slot].output {
            assert_eq!(self.long(self.devices + 8 * slot as u64), *address);
            for (index, word) in words.iter().enumerate() {
                assert_eq!(self.word(address + 4 * index as u64).load(Ordering::Relaxed), *word);
            }
        }
    }

    fn write_output(&mut self, slot: usize, context: usize, values: &[u32]) {
        let size = self.context_size();
        let (address, words) = self.slots[slot].output.as_mut().expect("it has one");
        let (address, start) = (*address, context * size);
        words[start..start + values.len()].copy_from_slice(values);
        for (index, value) in values.iter().enumerate() {
            self.word(address + 4 * (start + index) as u64).store(*value, Ordering::Release);
        }
    }

    /// The translator of slow devices, and the speed.
    fn check_slot_context(&self, node: usize, input: &[u32]) {
        let words = &input[self.context_size()..];
        let speed = self.nodes[node].gadget.speed;
        assert_eq!(words[0] >> 20 & 0xf, self.traits.number(speed), "the speed");
        assert_eq!(words[0] & 1 << 25, 0, "it has not asked for several translators");
        let mut expected = 0;
        let (mut hub, mut port) = self.nodes[node].place;
        while matches!(speed, Speed::Low | Speed::Full) && hub != 0 {
            if self.nodes[hub].gadget.speed == Speed::High {
                let is_it = |slot: &Slot| slot.node == Some((hub, self.nodes[hub].life)) && slot.is_hub;
                let slot = self.slots.iter().position(is_it).expect("the controller does not know that hub");
                expected = slot as u32 | u32::from(port) << 8;
                break;
            }
            (hub, port) = self.nodes[hub].place;
        }
        assert_eq!(words[2] & 0xffff, expected, "who translates for it");
        assert_eq!(words[3], 0);
    }

    fn address(&mut self, slot: usize, input: &[u32]) -> u32 {
        self.note(format_args!("an address for the slot {slot}"));
        let size = self.context_size();
        assert_eq!((self.slots[slot].state, input[0], input[1]), (1, 0, 3));
        let words = &input[size..];
        assert_eq!((words[0] >> 27, words[0] >> 26 & 1), (1, 0));
        let output = self.long(self.devices + 8 * slot as u64);
        assert!(output.is_multiple_of(64) && output != 0);
        self.check_page(output, 32 * 4 * size as u32);
        for index in 0..32 * size as u64 {
            assert_eq!(self.word(output + 4 * index).load(Ordering::Relaxed), 0, "the output is not empty");
        }
        let Some(node) = self.find(words[1] >> 16 & 0xff, words[0] & 0xf_ffff) else { return 4 };
        self.check_slot_context(node, input);
        if self.nodes[node].state != State::Default && self.nodes[node].gadget.speed == Speed::Super {
            // The driver has given an address to another one that was there before, and this one had just come.
            return 4;
        }
        assert_eq!(self.nodes[node].state, State::Default);
        assert!(self.now >= self.nodes[node].ready_at, "it needs more time after its reset");
        match self.nodes[node].gadget.at_address.pop_front() {
            Some(Answer::Stall) => return 6,
            Some(Answer::Broken) => return 4,
            _ => (),
        }
        let used = |address: u8| {
            let has = |node: &Node| matches!(node.state, State::Addressed(a) | State::Configured(a) if a == address);
            self.slots
                .iter()
                .filter_map(|slot| slot.node)
                .any(|(node, life)| has(&self.nodes[node]) && self.nodes[node].life == life)
        };
        let address = (1..128).find(|address| !used(*address)).expect("there are many");
        let is_twice = |(index, other): (usize, &Node)| {
            let has = matches!(other.state, State::Addressed(a) | State::Configured(a) if a == address);
            has && index != node && other.gadget.speed != Speed::Super && self.is_alive(index)
        };
        assert!(!self.nodes.iter().enumerate().any(is_twice), "somebody else has that address");
        let max_packet = match self.nodes[node].gadget.speed {
            Speed::Low | Speed::Full => 8,
            Speed::High => 64,
            Speed::Super => 512,
        };
        let control = &input[2 * size..];
        assert_eq!((control[0], control[1]), (0, 3 << 1 | 4 << 3 | max_packet << 16));
        assert_eq!((control[2] & 0xf, control[4]), (1, 8));
        let next = (u64::from(control[2] & !0xf) | u64::from(control[3]) << 32, true);
        self.nodes[node].state = State::Addressed(address);
        // USB 2.0, section 9.2.6.3.
        self.nodes[node].ready_at = self.now + 2 * MS;
        let mut pipes: Vec<_> = (0..32).map(|_| Pipe::default()).collect();
        pipes[1] = Pipe { state: 1, next, max_packet, ..Pipe::default() };
        let life = self.nodes[node].life;
        let output = Some((output, vec![0; 32 * size]));
        self.slots[slot] = Slot { state: 2, node: Some((node, life)), pipes, output, is_hub: false };
        let slot_words = [words[0], words[1], words[2], 2 << 27 | u32::from(address)];
        self.write_output(slot, 0, &slot_words);
        self.write_output(slot, 1, &[1, control[1], control[2], control[3], control[4]]);
        1
    }

    fn evaluate(&mut self, slot: usize, input: &[u32]) -> u32 {
        let size = self.context_size();
        assert!(self.slots[slot].state >= 2);
        assert_eq!((input[0], input[1] & !1), (0, 2), "only the control endpoint");
        let max_packet = input[2 * size + 1] >> 16;
        self.slots[slot].pipes[1].max_packet = max_packet;
        let start = size + 1;
        let word = self.slots[slot].output.as_ref().expect("it has one").1[start] & 0xffff | max_packet << 16;
        self.write_output(slot, 1, &[1, word]);
        1
    }

    fn configure(&mut self, slot: usize, input: &[u32], control: u32) -> u32 {
        let size = self.context_size();
        let state = self.slots[slot].state;
        assert!(state >= 2 && control & 1 << 9 == 0);
        let (added, words) = (input[1], &input[size..]);
        let dropped = input[0];
        assert_eq!((dropped & 3, added & 3), (0, 1), "the slot");
        assert_eq!(dropped & !added, 0, "nobody needs them only to leave");
        for pipe in (2..32).filter(|pipe| dropped & 1 << pipe != 0) {
            let old = std::mem::take(&mut self.slots[slot].pipes[pipe]);
            assert!(old.state == 3 || old.state == 1 && old.going.is_none(), "it is in state {}", old.state);
        }
        let (node, life) = self.slots[slot].node.expect("it is addressed");
        if self.nodes[node].life == life && self.is_alive(node) {
            self.check_slot_context(node, input);
        }
        let last =
            (2..32).filter(|pipe| added & 1 << pipe != 0 || self.slots[slot].pipes[*pipe].state != 0).max();
        assert_eq!(words[0] >> 27, last.unwrap_or(1) as u32, "the last of the contexts");
        let gadget = &self.nodes[node].gadget;
        let is_hub = words[0] & 1 << 26 != 0;
        if is_hub {
            let think_time = if gadget.speed == Speed::High { u32::from(THINK_TIME) } else { 0 };
            assert_eq!((words[1] >> 24, words[2] >> 16 & 3), (gadget.ports.into(), think_time));
        }
        let (endpoints, speed, lies) = (gadget.endpoints(), gadget.speed, gadget.lies);
        let mut seen = 0;
        for pipe in (2..32).filter(|pipe| added & 1 << pipe != 0) {
            assert_eq!(self.slots[slot].pipes[pipe].state, 0, "it is there already");
            let context = &input[(1 + pipe) * size..][..5];
            let address = endpoint_address(pipe);
            let Some(&(_, kind, max_packet, interval)) =
                endpoints.iter().find(|(other, ..)| *other == address)
            else {
                assert!(lies, "the device does not have that endpoint");
                return 17;
            };
            if lies {
                return 17;
            }
            assert_eq!(context[1] >> 16, u32::from(max_packet & 0x7ff));
            assert_eq!(context[1] >> 3 & 7, u32::from(kind) | u32::from(address >> 7) << 2);
            assert_eq!(context[1] >> 1 & 3, 3);
            let period = context[0] >> 16 & 0xff;
            match (kind, speed) {
                (3, Speed::Low | Speed::Full) => {
                    let wanted = 8 * u32::from(interval);
                    assert!(1 << period <= wanted && 2 << period > wanted, "{period} for {interval}");
                }
                (3, _) => assert_eq!(period + 1, interval.min(16).into()),
                _ => assert_eq!(period, 0),
            }
            assert_eq!(context[4] >> 16 != 0, kind == 3, "how much comes each time");
            assert_ne!(context[4] & 0xffff, 0);
            assert_eq!(context[2] & 0xf, 1);
            let next = (u64::from(context[2] & !0xf) | u64::from(context[3]) << 32, true);
            self.check_page(next.0, 16);
            let max_packet = max_packet.into();
            self.slots[slot].pipes[pipe] = Pipe { state: 1, next, max_packet, ..Pipe::default() };
            let context = [1, context[1], context[2], context[3], context[4]];
            self.write_output(slot, pipe, &context);
            seen += 1;
        }
        assert!(seen > 0 || is_hub, "for nothing");
        self.slots[slot].is_hub |= is_hub;
        self.slots[slot].state = 3;
        let address = self.slots[slot].output.as_ref().expect("it has one").1[3] & 0xff;
        self.write_output(slot, 0, &[words[0], words[1], words[2], 3 << 27 | address]);
        1
    }

    fn change_pipe(&mut self, kind: u32, slot: usize, index: usize, words: &[u32; 4]) -> u32 {
        const WRONG_STATE: u32 = 19;
        let pipe = &mut self.slots[slot].pipes[index];
        match (kind, pipe.state) {
            (14, 2) => {
                assert_eq!(words[3] & 1 << 9, 0, "it wants to go on where it was");
                (pipe.state, pipe.toggle, pipe.going) = (3, false, None);
            }
            (15, 1) => {
                pipe.state = 3;
                if let Some(Going { block, data, .. }) = pipe.going.take() {
                    self.say_transfer(slot as u8, index, block, 26, data.first().map_or(0, |(_, len)| *len));
                }
            }
            (16, 3) => {
                let next = u64::from(words[0]) | u64::from(words[1]) << 32;
                assert!(next & 0xe == 0 && words[2] == 0);
                pipe.next = (next & !0xf, next & 1 != 0);
                let mut place = pipe.next;
                assert!(self.next_block(&mut place).is_none(), "it would do something old");
            }
            (14..=16, _) => return WRONG_STATE,
            _ => unreachable!(),
        }
        let state = self.slots[slot].pipes[index].state;
        self.write_output(slot, index, &[state.into()]);
        1
    }
}

/// What the endpoints do.
impl Inner {
    fn say_transfer(&mut self, slot: u8, pipe: usize, block: u64, code: u32, left: u32) {
        let control = 32 << 10 | (pipe as u32) << 16 | u32::from(slot) << 24;
        self.say([block as u32, (block >> 32) as u32, code << 24 | left, control]);
    }

    /// Some device has something to say.
    fn wake(&mut self, node: usize) {
        let is_it = |slot: &Slot| slot.node.is_some_and(|(other, _)| other == node);
        let Some(slot) = self.slots.iter().position(is_it) else { return };
        for pipe in 2..32 {
            if self.slots[slot].pipes[pipe].going.is_some() {
                self.after(MS, Action::Look(slot as u8, pipe));
            }
        }
    }

    fn look(&mut self, slot: u8, index: usize) {
        let Some(pipe) = self.slots[usize::from(slot)].pipes.get_mut(index) else { return };
        // A block that comes after it has stopped is for later.
        if pipe.state != 1 {
            return;
        }
        if pipe.going.is_none() {
            let mut next = pipe.next;
            let max_packet = pipe.max_packet;
            let Some(first) = self.next_block(&mut next) else { return };
            self.ids += 1;
            let new = if index == 1 {
                self.read_control(first, next)
            } else {
                self.read_normal(max_packet, first, next)
            };
            let pipe = &mut self.slots[usize::from(slot)].pipes[index];
            pipe.going = Some(new);
        }
        let going = self.slots[usize::from(slot)].pipes[index].going.as_ref().expect("it is there");
        let id = going.id;
        if !going.steps.is_empty() || going.is_silent {
            return;
        }
        let steps = if index == 1 { self.do_control(slot) } else { self.do_data(slot, index) };
        if !steps.is_empty() {
            let going = self.slots[usize::from(slot)].pipes[index].going.as_mut().expect("it is there");
            // Only what it has to say is left: it does not need the memory any more.
            (going.steps, going.data) = (steps, Vec::new());
            self.after(MS, Action::Step(slot, index, id));
        }
    }

    /// All the blocks of something that moves at once (sections 4.11.2.4 and 4.11.7.1).
    fn read_normal(&self, max_packet: u32, first: (u64, [u32; 4]), mut after: (u64, bool)) -> Going {
        const GOES_ON: u32 = 1 << 4;
        const TELLS: u32 = 1 << 5;
        const TELLS_IF_SHORT: u32 = 1 << 2;
        let (block, mut words) = first;
        let mut all = vec![];
        loop {
            assert_eq!(words[3] >> 10, 1, "a normal block");
            let address = u64::from(words[0]) | u64::from(words[1]) << 32;
            let len = words[2] & 0x1_ffff;
            self.check_page(address, len);
            all.push(((address, len), words[2] >> 17 & 0x1f));
            assert_eq!(words[2] >> 22, 0, "for the first interrupter");
            if words[3] & GOES_ON == 0 {
                assert_eq!(words[3] & 0x3fe & !TELLS_IF_SHORT, TELLS, "nobody would know when it ends");
                break;
            }
            assert_eq!(words[3] & 0x3fe, GOES_ON | TELLS_IF_SHORT, "nobody would know that less has come");
            let place = after.0;
            (_, words) = self.next_block(&mut after).expect("a part of it");
            assert_eq!(after.0, place + 16, "it is at both sides of a link");
        }
        let size: u32 = all.iter().map(|((_, len), _)| len).sum();
        let mut before = 0;
        for (number, ((_, len), packets)) in all.iter().enumerate() {
            before += len;
            let left = size.div_ceil(max_packet) - before / max_packet;
            let expected = if number + 1 == all.len() { 0 } else { left.min(31) };
            assert_eq!(*packets, expected, "how many packets are left after {before} of {size}");
        }
        let data = all.into_iter().map(|(data, _)| data).collect();
        Going { id: self.ids, is_silent: false, data, block, steps: VecDeque::new(), after }
    }

    fn read_control(&self, (block, words): (u64, [u32; 4]), mut next: (u64, bool)) -> Going {
        assert_eq!((words[3] >> 10 & 0x3f, words[3] & 0x3fe, words[2]), (2, 1 << 6, 8));
        let setup = [words[0].to_le_bytes(), words[1].to_le_bytes()].concat();
        let len = u32::from(u16::from_le_bytes([setup[6], setup[7]]));
        let is_in = setup[0] & 0x80 != 0;
        let direction = if len == 0 { 0 } else { 2 + u32::from(is_in) };
        assert_eq!(words[3] >> 16, direction);
        let mut data = Vec::new();
        if len > 0 {
            let (_, words) = self.next_block(&mut next).expect("a half of it");
            assert_eq!((words[3] >> 10 & 0x3f, words[3] >> 16, words[2]), (3, is_in.into(), len));
            assert_eq!(words[3] & 0x3fe, 1 << 2);
            let address = u64::from(words[0]) | u64::from(words[1]) << 32;
            self.check_page(address, len);
            data.push((address, len));
        }
        let (_, words) = self.next_block(&mut next).expect("a half of it");
        assert_eq!((words[3] >> 10 & 0x3f, words[3] >> 16), (4, u32::from(len == 0 || !is_in)));
        assert_eq!((words[0], words[1], words[2], words[3] & 0x3fe), (0, 0, 0, 1 << 5));
        Going { id: self.ids, is_silent: false, data, block, steps: VecDeque::new(), after: next }
    }

    /// The device of that slot, if it is there.
    fn device_of(&self, slot: u8) -> Option<usize> {
        let (node, life) = self.slots[usize::from(slot)].node.expect("it has an address");
        (self.nodes[node].life == life && self.is_alive(node)).then_some(node)
    }

    fn do_control(&mut self, slot: u8) -> VecDeque<(u64, u8, u32)> {
        const LOST: u8 = 4;
        const STALLED: u8 = 6;
        let pipe = &self.slots[usize::from(slot)].pipes[1];
        let (max_packet, going) = (pipe.max_packet, pipe.going.as_ref().expect("it is there"));
        let (block, after) = (going.block, going.after.0);
        let (address, len) = going.data.first().copied().unwrap_or_default();
        // They could be at the two sides of a link.
        let mut next = (block, self.fetch(block)[3] & 1 != 0);
        let mut blocks = Vec::new();
        while next.0 != after && blocks.len() < 3 {
            blocks.extend(self.next_block(&mut next).map(|(address, _)| address));
        }
        let last = *blocks.last().expect("there is one");
        let Some(node) = self.device_of(slot) else {
            return if self.random.below(2) == 0 { [(block, LOST, 8)].into() } else { VecDeque::new() };
        };
        let words = self.fetch(block);
        let setup: [u8; 8] = [words[0].to_le_bytes(), words[1].to_le_bytes()].concat().try_into().expect("8");
        let is_in = setup[0] & 0x80 != 0;
        let sent = if is_in { Vec::new() } else { self.read_bytes(address, len) };
        match self.ask(node, setup, &sent) {
            Answer::Data(mut data) => {
                assert!(is_in);
                data.truncate(len as usize);
                if data.len() as u32 > max_packet && max_packet < self.max_packet_of(node) {
                    return [(blocks[1], 3, len)].into();
                }
                self.write_bytes(address, &data);
                let left = len - data.len() as u32;
                let short = (left > 0).then_some((blocks[1], 13, left));
                short.into_iter().chain([(last, 1, 0)]).collect()
            }
            Answer::Done if !is_in || len == 0 => [(last, 1, 0)].into(),
            // Nothing comes, and it is right.
            Answer::Done => [(blocks[1], 13, len), (last, 1, 0)].into(),
            Answer::Stall => [(blocks[blocks.len().min(2) - 1], STALLED, len)].into(),
            Answer::Broken => [(block, LOST, 8)].into(),
            Answer::Silence => {
                let going = self.slots[usize::from(slot)].pipes[1].going.as_mut();
                going.expect("it is there").is_silent = true;
                VecDeque::new()
            }
        }
    }

    fn max_packet_of(&self, node: usize) -> u32 {
        let Gadget { device, speed, .. } = &self.nodes[node].gadget;
        if *speed == Speed::Super { 512 } else { device[7].into() }
    }

    fn read_bytes(&self, address: u64, len: u32) -> Vec<u8> {
        let byte = |at: u64| self.word(at & !3).load(Ordering::Acquire).to_le_bytes()[(at % 4) as usize];
        (address..address + u64::from(len)).map(byte).collect()
    }

    fn write_bytes(&self, address: u64, bytes: &[u8]) {
        for (index, byte) in bytes.iter().enumerate() {
            let at = address + index as u64;
            let word = self.word(at & !3);
            let mut old = word.load(Ordering::Relaxed).to_le_bytes();
            old[(at % 4) as usize] = *byte;
            word.store(u32::from_le_bytes(old), Ordering::Release);
        }
    }

    fn do_data(&mut self, slot: u8, index: usize) -> VecDeque<(u64, u8, u32)> {
        let pipe = &self.slots[usize::from(slot)].pipes[index];
        let going = pipe.going.as_ref().expect("it is there");
        let (toggle, max_packet, block, data) =
            (pipe.toggle, pipe.max_packet, going.block, going.data.clone());
        let place = |piece: usize| block + 16 * piece as u64;
        let size: u32 = data.iter().map(|(_, len)| len).sum();
        let Some(node) = self.device_of(slot) else { return [(block, 4, data[0].1)].into() };
        assert!(matches!(self.nodes[node].state, State::Configured(_)), "it does not have that endpoint yet");
        // What fails can fail in any of its parts.
        let piece = if data.len() == 1 { 0 } else { self.random.below(data.len() as u64) as usize };
        let fail = |code| [(place(piece), code, data[piece].1)].into();
        if self.nodes[node].halted & 1 << index != 0 {
            return fail(6);
        }
        let endpoint = endpoint_address(index);
        let is_in = endpoint & 0x80 != 0;
        let sent = || data.iter().flat_map(|(address, len)| self.read_bytes(*address, *len)).collect();
        let sent = if is_in { None } else { Some(sent()) };
        let answer = self.nodes[node].gadget.move_data(endpoint, sent);
        let answer = answer.or_else(|| self.hub_report(node));
        let moved = match &answer {
            Some(Answer::Data(given)) if is_in => given.len() as u32,
            Some(Answer::Done) if !is_in => size,
            Some(Answer::Stall) => {
                self.nodes[node].halted |= 1 << index;
                return fail(6);
            }
            Some(Answer::Broken) => return fail(4),
            None => return VecDeque::new(),
            Some(Answer::Silence) => {
                let going = self.slots[usize::from(slot)].pipes[index].going.as_mut();
                going.expect("it is there").is_silent = true;
                return VecDeque::new();
            }
            _ => panic!("the device does not know which way it goes: {answer:?}"),
        };
        assert_eq!(self.nodes[node].toggles & 1 << index != 0, toggle, "they do not count the same");
        // If less has come, the last one says so by not being full.
        let packets = if moved < size { moved / max_packet + 1 } else { size.div_ceil(max_packet) };
        if packets % 2 == 1 {
            self.nodes[node].toggles ^= 1 << index;
            self.slots[usize::from(slot)].pipes[index].toggle ^= true;
        }
        if moved > size {
            return [(place(data.len() - 1), 3, 0)].into();
        }
        let mut before = 0;
        let mut steps = VecDeque::new();
        for (piece, (address, len)) in data.iter().enumerate() {
            let here = (moved - before).min(*len);
            if let Some(Answer::Data(given)) = &answer {
                self.write_bytes(*address, &given[before as usize..][..here as usize]);
            }
            before += here;
            let is_last = piece + 1 == data.len();
            if here < *len {
                steps.push_back((place(piece), 13, len - here));
                // The manual says that it is said again at the end, and not all of them do it (section 4.10.1.1.2).
                if !is_last && self.random.below(2) == 0 {
                    steps.push_back((place(data.len() - 1), 13, len - here));
                }
                break;
            }
            if is_last {
                steps.push_back((place(piece), 1, 0));
            }
        }
        steps
    }

    fn step(&mut self, slot: u8, index: usize, id: u64) {
        let Some(pipe) = self.slots[usize::from(slot)].pipes.get_mut(index) else { return };
        let Some(going) = pipe.going.as_mut().filter(|going| going.id == id) else { return };
        let (block, code, left) = going.steps.pop_front().expect("there is something to say");
        let is_last = going.steps.is_empty();
        if code != 1 && code != 13 {
            (pipe.state, pipe.going) = (2, None);
            self.write_output(slot.into(), index, &[2]);
        } else if is_last {
            pipe.next = going.after;
            pipe.going = None;
            self.after(MS / 20, Action::Look(slot, index));
        } else {
            self.after(MS, Action::Step(slot, index, id));
        }
        self.say_transfer(slot, index, block, code.into(), left);
    }
}

/// What the devices do.
impl Inner {
    fn ask(&mut self, index: usize, setup: [u8; 8], sent: &[u8]) -> Answer {
        let now = self.now;
        let node = &mut self.nodes[index];
        assert!(now >= node.ready_at, "it needs more time");
        if let Some(place) = node.gadget.faults.iter().position(|(request, _)| *request == setup[1]) {
            return node.gadget.faults.remove(place).1;
        }
        let [kind, request, value, high, low_index, ..] = setup;
        let is_configured = matches!(node.state, State::Configured(_));
        match (kind, request) {
            (0x80, 6) if value == 0 => match high {
                1 => Answer::Data(node.gadget.device.clone()),
                2 => Answer::Data(node.gadget.configuration.clone()),
                // Nobody needs its serial number.
                _ => panic!("it asks for {high}"),
            },
            (0x00, 9) => {
                assert_eq!(value, node.gadget.configuration[5]);
                let (State::Addressed(address) | State::Configured(address)) = node.state else { panic!() };
                node.state = State::Configured(address);
                (node.toggles, node.halted) = (0, 0);
                Answer::Done
            }
            (0x02, 1) => {
                assert!(is_configured && value == 0);
                let pipe = 1 << (2 * (low_index & 0xf) + (low_index >> 7));
                node.toggles &= !pipe;
                node.halted &= !pipe;
                Answer::Done
            }
            _ => {
                assert!(is_configured, "it cannot do that yet");
                if node.gadget.ports > 0 {
                    return self.ask_hub(index, setup);
                }
                node.gadget.asked.push((setup, sent.to_vec()));
                let answer = node.gadget.answers.iter().find(|(other, _)| *other == setup);
                let nothing = if kind & 0x80 == 0 { Answer::Done } else { Answer::Stall };
                answer.map_or(nothing, |(_, answer)| answer.clone())
            }
        }
    }

    fn hub_report(&self, node: usize) -> Option<Answer> {
        let sockets = &self.nodes[node].sockets;
        let changed = sockets.iter().zip(1..).filter(|(socket, _)| socket.changes != 0);
        let bits: u32 = changed.map(|(_, port)| 1 << port).sum();
        let bits = bits | u32::from(self.nodes[node].changes != 0);
        let len = if self.nodes[node].gadget.speed == Speed::Super { 2 } else { sockets.len() / 8 + 1 };
        (bits != 0).then(|| Answer::Data(bits.to_le_bytes()[..len].to_vec()))
    }

    fn ask_hub(&mut self, index: usize, setup: [u8; 8]) -> Answer {
        let [kind, request, value, high, port, _, len, _] = setup;
        let is_super = self.nodes[index].gadget.speed == Speed::Super;
        let place = (index, port);
        if kind & 0x1f == 3 {
            assert!((1..=self.nodes[index].sockets.len() as u8).contains(&port), "it has no port {port}");
            assert!(!is_super || self.nodes[index].depth.is_some(), "it does not know where it is");
        }
        match (kind, request, value) {
            (0xa0, 6, 0) => {
                assert_eq!(high, if is_super { 0x2a } else { 0x29 });
                Answer::Data(self.nodes[index].gadget.hub_descriptor())
            }
            (0xa0, 0, 0) => Answer::Data(vec![0, 0, self.nodes[index].changes, 0]),
            (0x20, 1, 0 | 1) => {
                self.nodes[index].changes &= !(1 << value);
                Answer::Done
            }
            (0x20, 12, _) if is_super => {
                let mut depth = 0;
                let mut hub = self.nodes[index].place.0;
                while hub != 0 {
                    (hub, depth) = (self.nodes[hub].place.0, depth + 1);
                }
                assert_eq!(u16::from(value), depth);
                self.nodes[index].depth = Some(depth);
                Answer::Done
            }
            (0xa3, 0, 0) => {
                assert_eq!(len, 4);
                Answer::Data(self.hub_port(place).to_vec())
            }
            (0x23, 3, 8) => {
                if !self.socket(&place).is_powered {
                    self.at(self.now + 2 * MS * u64::from(TIME_TO_POWER), Action::Powered(place));
                }
                Answer::Done
            }
            (0x23, 3, 4) => self.reset_in_hub(place, false),
            (0x23, 3, 28) if is_super => self.reset_in_hub(place, true),
            (0x23, 1, 1) if !is_super => {
                self.disable(place);
                Answer::Done
            }
            (0x23, 1, 16..=20 | 25 | 26 | 29) => {
                let bit = match value {
                    16 => 17,
                    17 => 18,
                    19 => 20,
                    20 => 21,
                    25 => 22,
                    26 => 23,
                    29 => 19,
                    _ => 31,
                };
                self.clear_changes(place, 1 << bit);
                Answer::Done
            }
            _ => panic!("a hub does not know {setup:x?}"),
        }
    }

    fn reset_in_hub(&mut self, place: Place, is_warm: bool) -> Answer {
        assert!(self.socket(&place).is_powered);
        self.begin_reset(place, is_warm);
        Answer::Done
    }

    fn hub_port(&mut self, place: Place) -> [u8; 4] {
        let socket = self.socket(&place).clone();
        let device = socket.device.filter(|_| socket.is_connected);
        let speed = device.map(|device| self.nodes[device].gadget.speed);
        let has = |bit: u32| socket.changes & bit != 0;
        let mut status = u16::from(socket.is_connected && !socket.is_stuck)
            | u16::from(socket.is_enabled) << 1
            | u16::from(socket.resetting.is_some()) << 4;
        let mut changes = u16::from(has(CONNECTION)) | u16::from(has(RESET)) << 4;
        if socket.is_super {
            let link = if socket.is_stuck {
                6
            } else if socket.is_enabled {
                0
            } else {
                5
            };
            status |= link << 5 | u16::from(socket.is_powered) << 9;
            changes |= u16::from(has(WARM_RESET)) << 5 | u16::from(has(LINK)) << 6;
        } else {
            let slow =
                u16::from(speed == Some(Speed::Low)) << 9 | u16::from(speed == Some(Speed::High)) << 10;
            status |= u16::from(socket.is_powered) << 8 | slow;
        }
        let [[a, b], [c, d]] = [status, changes].map(u16::to_le_bytes);
        [a, b, c, d]
    }
}
