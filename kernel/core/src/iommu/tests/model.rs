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

//! A unit that does all that the manual allows to one, to find what the kernel does not do well: it takes
//! its time, and it never forgets anything until it is told to.

use super::*;

/// Of the memory that the firmware told it to protect (11.4.8).
pub const PROTECTED: u64 = 0x66_6000;

/// What those of the graphics card of a laptop say, and those of the rest of it (one of the 8th generation).
pub const GRAPHICS: Capabilities = Capabilities { basic: 0x01c0_000c_4066_0462, extended: 0x019e_2ff0_505e };
pub const REST: Capabilities = Capabilities { basic: 0x00d2_008c_4066_0462, extended: 0x00f0_50da };
/// That of QEMU.
pub const EMULATED: Capabilities = Capabilities { basic: 0x00d2_008c_2226_0206, extended: 0x00f0_005a };

/// How many times it has to be asked before it has done something.
const DELAY: u32 = 3;

#[derive(Clone)]
pub struct Model {
    pub ram: Ram,
    pub capabilities: Rc<RefCell<Capabilities>>,
    state: Rc<RefCell<State>>,
}

#[derive(Default)]
struct State {
    status: u32,
    /// What it will be when it has done what it was told, and how many times it has to be asked for that.
    next: Option<(u32, u32)>,
    root_register: u64,
    root: u64,
    interrupts_register: u64,
    interrupts: u64,
    queue: u64,
    head: u64,
    tail: u64,
    /// What it has to write when it is asked enough: where, what, and how many times are left.
    promised: Option<(u64, u32, u32)>,
    protects: bool,
    fault_status: u32,
    fault_control: u32,
    fault_message: [u32; 3],
    /// As they are in the registers, with room for some.
    faults: Vec<[u64; 2]>,
    next_fault: usize,
    sent: Vec<(u64, u32)>,
    /// What it remembers of each device, of each page of a domain, and of each interrupt.
    contexts: BTreeMap<u16, Result<Context, u8>>,
    pages: BTreeMap<(u16, u64), Option<(u64, Access)>>,
    entries: BTreeMap<u64, [u64; 2]>,
    is_deaf: bool,
    /// It does not understand what it is told.
    is_confused: bool,
    /// It says that there are faults, and there are none.
    is_liar: bool,
    must_reach: Option<(u16, u64)>,
}

#[derive(Clone, Copy)]
struct Context {
    domain: u16,
    /// `None` if it sees everything.
    tables: Option<(u64, u32)>,
    is_ignored: bool,
}

// Bits of the global status (11.4.4.2).
const TRANSLATES: u32 = 1 << 31;
const HAS_ROOT: u32 = 1 << 30;
const HAS_QUEUE: u32 = 1 << 26;
const CHECKS: u32 = 1 << 25;
const HAS_INTERRUPTS: u32 = 1 << 24;
const LETS_OLD: u32 = 1 << 23;
const FAULTS_AT: u32 = 0x200;

impl Model {
    /// One of each kind.
    pub fn all() -> Vec<Self> {
        // Of tables too.
        let several = Capabilities { basic: REST.basic | 7 << 40 | 1 << 9, ..REST };
        let remembers_nothing = Capabilities { basic: EMULATED.basic | 1 << 7, ..EMULATED };
        // This also sees what the CPUs have not written, but only when it is told something.
        let needs_flush = Capabilities { basic: REST.basic | 1 << 4, extended: REST.extended | 1 };
        [several, GRAPHICS, EMULATED, remembers_nothing, needs_flush].map(Self::new).into()
    }

    fn new(mut capabilities: Capabilities) -> Self {
        // Where these have their faults: from 0x200.
        capabilities.basic = capabilities.basic & !(0x3ff << 24) | u64::from(FAULTS_AT / 16) << 24;
        let ram = Ram::new(capabilities.extended & 1 != 0, 1000);
        ram.0.borrow_mut().is_late = capabilities.basic & 1 << 4 != 0;
        let state = State { fault_control: 1 << 31, ..State::default() };
        let model = Self {
            ram,
            capabilities: Rc::new(RefCell::new(capabilities)),
            state: Rc::new(RefCell::new(state)),
        };
        model.state.borrow_mut().faults = [[0; 2]].repeat(model.fault_count());
        model
    }

    pub fn fault_count(&self) -> usize {
        (self.capabilities.borrow().basic >> 40 & 0xff) as usize + 1
    }

    pub fn checks_interrupts(&self) -> bool {
        self.capabilities.borrow().extended & 1 << 3 != 0
    }

    fn can_protect(&self) -> bool {
        self.capabilities.borrow().basic & 0b11 << 5 != 0
    }

    /// Turned on, with its own tables and queue, where it still has things to do, and with faults that nobody
    /// looked at. It remembers that a device sees everything.
    pub fn leave_as_firmware(&self) {
        let mut ram = self.ram.clone();
        let [root, queue, interrupts] = [(); 3].map(|()| ram.take_table().unwrap());
        ram.see_all();
        let mut state = self.state.borrow_mut();
        state.status = TRANSLATES | HAS_ROOT | HAS_QUEUE | CHECKS | HAS_INTERRUPTS | LETS_OLD;
        (state.root_register, state.root) = (root, root);
        (state.interrupts_register, state.interrupts) = (interrupts, interrupts);
        (state.queue, state.head, state.tail) = (queue, 0x20, 0x200);
        state.protects = self.can_protect();
        (state.fault_control, state.fault_message) = (0, [0x20, 0xfee0_0000, 0]);
        drop(state);
        for _ in 0..3 {
            assert_eq!(self.write(0x4444, 0x1000), None);
        }
        let mut state = self.state.borrow_mut();
        state.sent.clear();
        state.fault_status |= 0b111 << 4;
        state.contexts.insert(OTHER, Ok(Context { domain: 5, tables: None, is_ignored: false }));
    }

    pub fn stop_answering(&self) {
        self.state.borrow_mut().is_deaf = true;
    }

    pub fn stop_understanding(&self) {
        self.state.borrow_mut().is_confused = true;
    }

    pub fn start_lying(&self) {
        self.state.borrow_mut().is_liar = true;
    }

    /// Checks it from here on, every time that something changes.
    pub fn must_always_reach(&self, source: u16, address: u64) {
        self.state.borrow_mut().must_reach = Some((source, address));
    }

    pub fn interrupts(&self) -> Vec<(u64, u32)> {
        self.state.borrow().sent.clone()
    }

    /// Where a write of a device ends, if it does.
    pub fn write(&self, source: u16, address: u64) -> Option<u64> {
        self.reach(source, address, true)
    }

    pub fn read(&self, source: u16, address: u64) -> Option<u64> {
        self.reach(source, address, false)
    }

    fn reach(&self, source: u16, address: u64, is_write: bool) -> Option<u64> {
        let status = self.state.borrow().status;
        let end =
            if status & TRANSLATES == 0 { Ok(address) } else { self.translate(source, address, is_write) };
        let is_protected = self.state.borrow().protects && end == Ok(PROTECTED);
        match end {
            Ok(end) => (!is_protected).then_some(end),
            Err(None) => None,
            Err(Some(reason)) => {
                let kind = if is_write { 0 } else { 1 << 62 };
                // The lowest bits mean nothing.
                self.fail([address | 0xabc, 1 << 63 | kind | u64::from(reason) << 32 | u64::from(source)]);
                None
            }
        }
    }

    /// The reason why it cannot, or `None` if nobody wants to know it.
    fn translate(&self, source: u16, address: u64, is_write: bool) -> Result<u64, Option<u8>> {
        let remembers_nothing = self.capabilities.borrow().basic & 1 << 7 != 0;
        let known = self.state.borrow().contexts.get(&source).copied();
        let found = known.unwrap_or_else(|| self.look_for_context(source));
        // Without that mode, it only remembers what is there.
        if found.is_ok() || remembers_nothing {
            self.state.borrow_mut().contexts.insert(source, found);
        }
        let context = found.map_err(|reason| (reason != 0).then_some(reason))?;
        let Some((root, levels)) = context.tables else { return Ok(address) };
        let page = (context.domain, address >> 12);
        let known = self.state.borrow().pages.get(&page).copied();
        let found = known.unwrap_or_else(|| translate(&self.ram, root, levels, address & !0xfff));
        if found.is_some() || remembers_nothing {
            self.state.borrow_mut().pages.insert(page, found);
        }
        let can = |access: &(u64, Access)| if is_write { access.1.write } else { access.1.read };
        let reason = if address >> (12 + 9 * levels) != 0 {
            4
        } else if is_write {
            5
        } else {
            6
        };
        let end = found.filter(can).ok_or((!context.is_ignored).then_some(reason))?;
        Ok(end.0 | address & 0xfff)
    }

    /// 9.1 and 9.3. The reason is 0 if it says that nobody wants to know it.
    fn look_for_context(&self, source: u16) -> Result<Context, u8> {
        let root = self.state.borrow().root;
        let at = root + u64::from(source >> 8) * 16;
        let (table, rest) = (self.ram.seen(at), self.ram.seen(at + 8));
        if table & 1 == 0 {
            return Err(1);
        }
        assert_eq!((table & 0xffe, rest), (0, 0), "reserved bits in the root table");
        let at = (table & !0xfff) + u64::from(source & 0xff) * 16;
        let [low, high] = [self.ram.seen(at), self.ram.seen(at + 8)];
        let is_ignored = low & 2 != 0;
        if low & 1 == 0 {
            return Err(if is_ignored { 0 } else { 2 });
        }
        let (kind, width, domain) = (low >> 2 & 3, high & 0b111, (high >> 8) as u16);
        let can = *self.capabilities.borrow();
        assert_eq!((low & 0xff0, high & !0xff_ffff & !0x7f), (0, 0), "reserved bits in a context");
        assert!(can.basic >> (8 + width) & 1 != 0, "it does not have those levels");
        assert!(domain != 0 && u32::from(domain) < 16 << (2 * (can.basic & 0b111)), "domain {domain}");
        let tables = match kind {
            0 => Some((low & !0xfff, width as u32 + 2)),
            2 => {
                assert_ne!(can.extended & 1 << 6, 0, "it cannot let everything through");
                assert_eq!(can.basic >> (9 + width) & 0x1f >> (width + 1), 0, "it must be the most");
                None
            }
            _ => panic!("kind {kind}"),
        };
        Ok(Context { domain, tables, is_ignored })
    }

    /// The CPU and the vector where an interrupt of a device arrives, if it does (5.1.4).
    pub fn interrupt(&self, source: u16, message: Message) -> Option<(u32, u8)> {
        assert_eq!(message.address >> 20, 0xfee);
        let (status, register) = {
            let state = self.state.borrow();
            (state.status, state.interrupts)
        };
        let is_wide = register & 1 << 11 != 0;
        let is_old = message.address & 1 << 4 == 0;
        if status & CHECKS == 0 || is_old && status & LETS_OLD != 0 && !is_wide {
            return Some((message.address >> 12 & 0xff, message.data as u8));
        }
        let index = u64::from(message.address >> 5 & 0x7fff | (message.address >> 2 & 1) << 15);
        let fail = |reason: u64| {
            self.fail([index << 48, 1 << 63 | reason << 32 | u64::from(source)]);
            None
        };
        if is_old {
            return fail(0x25);
        }
        assert_eq!((message.address & 0b1011, message.data), (0, 0), "{message:x?}");
        if index >= 2 << (register & 0xf) {
            return fail(0x21);
        }
        let known = self.state.borrow().entries.get(&index).copied();
        let entry = known.unwrap_or_else(|| {
            let at = (register & !0xfff) + index * 16;
            [self.ram.seen(at), self.ram.seen(at + 8)]
        });
        if entry[0] & 1 != 0 || self.capabilities.borrow().basic & 1 << 7 != 0 {
            self.state.borrow_mut().entries.insert(index, entry);
        }
        let [low, high] = entry;
        if low & 1 == 0 {
            return fail(0x22);
        }
        // Figure 9-9: a normal interrupt for one CPU, and only from that device.
        assert_eq!((low & 0xff00_fffe, high >> 16), (0, 0b01 << 2), "{entry:x?}");
        if high as u16 != source {
            return fail(0x26);
        }
        let to = (low >> 32) as u32;
        let cpu = if is_wide {
            to
        } else {
            assert_eq!(to & !0xff00, 0, "there are only 8 bits for the CPU");
            to >> 8
        };
        Some((cpu, (low >> 16) as u8))
    }

    /// 7.2 and 7.3.
    fn fail(&self, record: [u64; 2]) {
        let mut state = self.state.borrow_mut();
        let was_quiet = state.fault_status & 0b11 == 0;
        let index = state.next_fault;
        if state.fault_status & 1 != 0 {
            return;
        }
        if state.faults[index][1] >> 63 != 0 {
            state.fault_status |= 1;
        } else {
            state.faults[index] = record;
            state.next_fault = (index + 1) % state.faults.len();
            if state.fault_status & 2 == 0 {
                state.fault_status = state.fault_status & !0xff00 | 2 | (index as u32) << 8;
            }
        }
        if was_quiet {
            state.fault_control |= 1 << 30;
            state.send();
        }
    }

    /// After each thing that it can see.
    fn check(&self) {
        let must_reach = self.state.borrow().must_reach;
        if let Some((source, address)) = must_reach {
            assert_eq!(self.write(source, address), Some(address), "it stopped reaching that");
        }
    }

    fn obey(&self, command: u32) {
        /// Those that only make it do something once (11.4.4.1).
        const ONCE: u32 = HAS_ROOT | HAS_INTERRUPTS;
        let mut state = self.state.borrow_mut();
        assert!(state.next.is_none(), "it has not finished the previous command");
        let before = state.status & !ONCE & !(1 << 27);
        let changes = command ^ before;
        assert_eq!(changes.count_ones(), 1, "only one thing each time: {before:#x} {command:#x}");
        assert_eq!(changes & !(TRANSLATES | ONCE | HAS_QUEUE | CHECKS | LETS_OLD), 0);
        match changes {
            HAS_ROOT => {
                assert_eq!(state.root_register & 0xfff, 0);
                state.root = state.root_register;
            }
            HAS_INTERRUPTS => {
                assert_eq!(state.interrupts_register & 0x7f0, 0);
                let is_wide = state.interrupts_register & 1 << 11 != 0;
                assert!(!is_wide || self.capabilities.borrow().extended & 1 << 4 != 0);
                state.interrupts = state.interrupts_register;
            }
            HAS_QUEUE if command & HAS_QUEUE != 0 => {
                assert_eq!((state.tail, state.queue & 0xfff), (0, 0), "a queue of one page");
                state.head = 0;
            }
            HAS_QUEUE => {
                assert_eq!((state.head, state.promised), (state.tail, None), "it had things to do");
                state.head = 0;
            }
            CHECKS if command & CHECKS != 0 => {
                assert_ne!(state.status & HAS_INTERRUPTS, 0);
                assert!(state.entries.is_empty(), "it remembers those of before");
            }
            TRANSLATES if command & TRANSLATES != 0 => {
                assert_ne!(state.status & HAS_ROOT, 0);
                assert!(state.contexts.is_empty() && state.pages.is_empty(), "it remembers those of before");
            }
            _ => (),
        }
        let done = if changes & ONCE != 0 {
            state.status &= !changes;
            state.status | changes
        } else {
            state.status ^ changes
        };
        state.next = Some((done, DELAY));
    }

    /// 6.5.2.
    fn work(&self, tail: u64) {
        let mut state = self.state.borrow_mut();
        assert!(state.status & HAS_QUEUE != 0 && state.promised.is_none());
        state.tail = tail;
        if state.is_confused {
            state.fault_status |= 1 << 4;
            return;
        }
        self.ram.see_all();
        while state.head != tail && !state.is_deaf {
            let at = state.queue + state.head;
            let [low, high] = [self.ram.seen(at), self.ram.seen(at + 8)];
            let (kind, amount, domain) = (low & 0xf | low >> 5 & 0x70, low >> 4 & 0b11, (low >> 16) as u16);
            match (kind, amount) {
                (1, 0b01) => {
                    assert_eq!((low & !0x1f, high), (0, 0));
                    state.contexts.clear();
                }
                (2, 0b01 | 0b10) => {
                    let can = self.capabilities.borrow().basic >> 54;
                    assert_eq!(
                        low >> 6 & 0b11,
                        can & 0b11,
                        "it must wait for what was on its way, if it can"
                    );
                    assert_eq!(high, 0);
                    assert!(amount == 0b10 || domain == 0);
                    // What it remembers of a device goes before (6.5.3.3).
                    state.pages.retain(|(of, _), _| amount == 0b10 && *of != domain);
                }
                (4, 0) => {
                    assert_eq!((low, high), (4, 0));
                    state.entries.clear();
                }
                (5, 0b10) => {
                    assert_eq!(low & 0xffff_ff40, 0);
                    assert!(high.is_multiple_of(4) && self.ram.is_a_page(high & !0xfff));
                    state.promised = Some((high, (low >> 32) as u32, DELAY));
                }
                _ => panic!("it does not know what {low:#x} {high:#x} is"),
            }
            state.head = (state.head + 16) % 4096;
        }
        assert!(state.promised.is_some() || state.is_deaf, "nobody knows when it has finished");
    }

    /// Somebody has asked for something.
    fn pass(&self) {
        let mut state = self.state.borrow_mut();
        if state.is_deaf {
            return;
        }
        if state.head != state.tail && !state.is_confused {
            // Only with what the firmware told it: the rest is done at once.
            state.head += 16;
        }
        if let Some((done, left)) = state.next {
            state.next = (left > 0).then_some((done, left.wrapping_sub(1)));
            if left == 0 {
                state.status = done;
            }
        }
        if let Some((place, value, left)) = state.promised {
            state.promised = (left > 0).then_some((place, value, left.wrapping_sub(1)));
            if left == 0 {
                // The other half of the word stays as it was.
                let other = self.ram.read(place & !7) & if place & 4 == 0 { !0 << 32 } else { !0 >> 32 };
                self.ram.write_as_unit(place & !7, other | u64::from(value) << (place % 8 * 8));
            }
        }
    }
}

impl State {
    fn send(&mut self) {
        if self.fault_control >> 30 == 0b01 {
            self.fault_control &= !(1 << 30);
            let [data, low, high] = self.fault_message;
            assert_ne!(low, 0, "nobody said where");
            self.sent.push((u64::from(high) << 32 | u64::from(low), data));
        }
    }
}

impl Registers for Model {
    fn read(&self, offset: u32) -> u32 {
        self.pass();
        let state = self.state.borrow();
        match offset {
            0x00 => 0x10,
            0x1c => state.status,
            0x34 => state.fault_status | if state.is_liar { 0b10 } else { 0 },
            0x38 => state.fault_control,
            0x64 if self.can_protect() => {
                if state.protects {
                    1 << 31 | 1
                } else {
                    0
                }
            }
            FAULTS_AT.. => {
                let offset = (offset - FAULTS_AT) as usize;
                let word = state.faults[offset / 16][offset / 8 % 2];
                (word >> (offset % 8 * 8)) as u32
            }
            _ => panic!("nobody needs to read {offset:#x}"),
        }
    }

    fn write(&self, offset: u32, value: u32) {
        match offset {
            0x18 => self.obey(value),
            0x34 => {
                // Only what is written as 1 changes, and the second bit follows the registers (11.4.7.1).
                assert_eq!(value & !0b111_0001, 0);
                self.state.borrow_mut().fault_status &= !value;
            }
            0x38 => {
                let mut state = self.state.borrow_mut();
                assert_eq!((value ^ state.fault_control) & 0x3fff_ffff, 0, "reserved bits");
                state.fault_control = state.fault_control & !(1 << 31) | value & 1 << 31;
                state.send();
            }
            0x3c => self.state.borrow_mut().fault_message[0] = value,
            0x40 => self.state.borrow_mut().fault_message[1] = value,
            0x44 => self.state.borrow_mut().fault_message[2] = value,
            0x64 if self.can_protect() => {
                assert_eq!(value, 0);
                self.state.borrow_mut().protects = false;
            }
            FAULTS_AT.. => {
                assert_eq!((offset % 16, value), (12, 1 << 31), "the rest cannot change");
                let mut state = self.state.borrow_mut();
                let index = ((offset - FAULTS_AT) / 16) as usize;
                state.faults[index][1] &= !(1 << 63);
                let len = state.faults.len();
                let next = (0..len).map(|step| (index + step) % len).find(|i| state.faults[*i][1] >> 63 != 0);
                state.fault_status =
                    state.fault_status & !0xff02 | next.map_or(0, |next| 2 | (next as u32) << 8);
                if state.fault_status & 0b11 == 0 {
                    state.fault_control &= !(1 << 30);
                }
            }
            _ => panic!("nobody needs to write {offset:#x}"),
        }
        self.check();
    }

    fn read_wide(&self, offset: u32) -> u64 {
        self.pass();
        let state = self.state.borrow();
        match offset {
            0x08 => self.capabilities.borrow().basic,
            0x10 => self.capabilities.borrow().extended,
            0x80 => state.head,
            0x88 => state.tail,
            _ => panic!("nobody needs to read {offset:#x}"),
        }
    }

    fn write_wide(&self, offset: u32, value: u64) {
        match offset {
            0x20 => self.state.borrow_mut().root_register = value,
            0x88 if self.state.borrow().status & HAS_QUEUE != 0 => self.work(value),
            0x88 => self.state.borrow_mut().tail = value,
            0x90 => {
                let mut state = self.state.borrow_mut();
                assert_eq!(state.status & HAS_QUEUE, 0, "it is using another");
                state.queue = value;
            }
            0xb8 => self.state.borrow_mut().interrupts_register = value,
            _ => panic!("nobody needs to write {offset:#x}"),
        }
        self.check();
    }
}
