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

//! What a driver and a controller say to each other through a ring: blocks of 16 bytes, which xHCI calls
//! "Transfer Request Blocks" (section 6.4).

use core::fmt;

use super::memory::split;

/// One of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Block(pub [u32; 4]);

// Bits that several kinds have.
/// Whoever writes in the ring changes it each time that it goes round: see [`super::rings`].
pub const CYCLE: u32 = 1 << 0;
/// The next one is at the start of the ring, and the cycle changes.
const TOGGLES: u32 = 1 << 1;
/// If less data comes than what fits, the controller says so.
const TELLS_IF_SHORT: u32 = 1 << 2;
/// What it is part of goes on in the next one.
const GOES_ON: u32 = 1 << 4;
/// The controller says when it has finished with it.
const TELLS: u32 = 1 << 5;
/// What to send is in the block itself.
const IS_INSIDE: u32 = 1 << 6;
/// The data goes from the device to the RAM.
const IS_IN: u32 = 1 << 16;

/// Table 6-91.
mod kinds {
    pub const NORMAL: u32 = 1;
    pub const SETUP: u32 = 2;
    pub const DATA: u32 = 3;
    pub const STATUS: u32 = 4;
    pub const LINK: u32 = 6;
    pub const ENABLE_SLOT: u32 = 9;
    pub const DISABLE_SLOT: u32 = 10;
    pub const ADDRESS_DEVICE: u32 = 11;
    pub const CONFIGURE_ENDPOINTS: u32 = 12;
    pub const EVALUATE_CONTEXT: u32 = 13;
    pub const RESET_ENDPOINT: u32 = 14;
    pub const STOP_ENDPOINT: u32 = 15;
    pub const SET_DEQUEUE: u32 = 16;
    pub const TRANSFER_EVENT: u32 = 32;
    pub const COMMAND_EVENT: u32 = 33;
    pub const PORT_EVENT: u32 = 34;
}

impl Block {
    fn new(kind: u32, parameter: u64, status: u32, control: u32) -> Self {
        let [low, high] = split(parameter);
        Self([low, high, status, kind << 10 | control])
    }

    /// The end of a ring (section 6.4.4.1).
    pub fn link(start: u64) -> Self {
        Self::new(kinds::LINK, start, 0, TOGGLES)
    }

    /// Data for or from any endpoint that is not of control (section 6.4.1.1).
    pub fn normal(address: u64, len: u32) -> Self {
        Self::new(kinds::NORMAL, address, len, TELLS | TELLS_IF_SHORT)
    }

    /// The same, when after it there is more to move at once: that many packets, as section 4.11.2.4 counts
    /// them.
    pub fn part(address: u64, len: u32, packets: u32) -> Self {
        // There is no room for more.
        let packets = packets.min(31);
        Self::new(kinds::NORMAL, address, len | packets << 17, GOES_ON | TELLS_IF_SHORT)
    }

    /// The three parts of a control transfer (section 6.4.1.2). The second one is not there if there is no
    /// data.
    pub fn control(setup: Setup, address: u64) -> [Option<Self>; 3] {
        let (len, is_in) = (setup.len(), setup.is_in());
        // Which way the data goes: none, out or in.
        let direction = if len == 0 { 0 } else { 2 | u32::from(is_in) };
        let first = Self::new(kinds::SETUP, u64::from_le_bytes(setup.0), 8, IS_INSIDE | direction << 16);
        let way = |is_in| if is_in { IS_IN } else { 0 };
        let data = Self::new(kinds::DATA, address, len.into(), TELLS_IF_SHORT | way(is_in));
        // The last one goes in the opposite direction to the data, or in if there is none (table 4-7).
        let status = Self::new(kinds::STATUS, 0, 0, TELLS | way(len == 0 || !is_in));
        [Some(first), (len > 0).then_some(data), Some(status)]
    }

    pub fn kind(self) -> u32 {
        self.0[3] >> 10 & 0x3f
    }

    fn pointer(self) -> u64 {
        u64::from(self.0[0]) | u64::from(self.0[1]) << 32
    }
}

/// What to ask a device through its control endpoint: 8 bytes (USB 2.0, table 9-2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup(pub [u8; 8]);

impl Setup {
    /// `kind` says who has to answer, and which way the data goes.
    pub const fn new(kind: u8, request: u8, value: u16, index: u16, len: u16) -> Self {
        let ([a, b], [c, d], [e, f]) = (value.to_le_bytes(), index.to_le_bytes(), len.to_le_bytes());
        Self([kind, request, a, b, c, d, e, f])
    }

    pub fn len(self) -> u16 {
        u16::from_le_bytes([self.0[6], self.0[7]])
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Whether the data comes from the device.
    pub fn is_in(self) -> bool {
        self.0[0] & 0x80 != 0
    }
}

/// One of the devices that the controller knows, from 1.
pub type Slot = u8;

/// What the controller can be told to do (section 6.4.3). `input` is the address of an input context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The kind of slot is that of the port.
    EnableSlot(u8),
    DisableSlot(Slot),
    AddressDevice {
        slot: Slot,
        input: u64,
    },
    ConfigureEndpoints {
        slot: Slot,
        input: u64,
    },
    EvaluateContext {
        slot: Slot,
        input: u64,
    },
    ResetEndpoint {
        slot: Slot,
        endpoint: u8,
    },
    StopEndpoint {
        slot: Slot,
        endpoint: u8,
    },
    /// The endpoint goes on from that address, where the cycle is that one.
    SetDequeue {
        slot: Slot,
        endpoint: u8,
        address: u64,
        cycle: bool,
    },
}

impl Command {
    pub fn block(self) -> Block {
        let of = |slot: Slot| u32::from(slot) << 24;
        let at = |slot, endpoint: u8| of(slot) | u32::from(endpoint) << 16;
        match self {
            Self::EnableSlot(kind) => Block::new(kinds::ENABLE_SLOT, 0, 0, u32::from(kind) << 16),
            Self::DisableSlot(slot) => Block::new(kinds::DISABLE_SLOT, 0, 0, of(slot)),
            Self::AddressDevice { slot, input } => Block::new(kinds::ADDRESS_DEVICE, input, 0, of(slot)),
            Self::ConfigureEndpoints { slot, input } => {
                Block::new(kinds::CONFIGURE_ENDPOINTS, input, 0, of(slot))
            }
            Self::EvaluateContext { slot, input } => Block::new(kinds::EVALUATE_CONTEXT, input, 0, of(slot)),
            Self::ResetEndpoint { slot, endpoint } => {
                Block::new(kinds::RESET_ENDPOINT, 0, 0, at(slot, endpoint))
            }
            Self::StopEndpoint { slot, endpoint } => {
                Block::new(kinds::STOP_ENDPOINT, 0, 0, at(slot, endpoint))
            }
            Self::SetDequeue { slot, endpoint, address, cycle } => {
                Block::new(kinds::SET_DEQUEUE, address | u64::from(cycle), 0, at(slot, endpoint))
            }
        }
    }
}

/// What the controller says (section 6.4.2). `block` is the address of the one that it talks about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Transfer {
        slot: Slot,
        endpoint: u8,
        block: u64,
        code: Code,
        /// How many bytes were not used.
        left: u32,
    },
    Command {
        slot: Slot,
        block: u64,
        code: Code,
    },
    /// Something has changed in that port, from 1.
    Port(u8),
    Other {
        kind: u32,
        code: Code,
    },
}

impl Event {
    pub fn read(block: Block) -> Self {
        let Block([first, _, status, control]) = block;
        let (code, slot) = (Code((status >> 24) as u8), (control >> 24) as u8);
        match block.kind() {
            kinds::TRANSFER_EVENT => Self::Transfer {
                slot,
                endpoint: (control >> 16 & 0x1f) as u8,
                block: block.pointer(),
                code,
                left: status & 0xff_ffff,
            },
            kinds::COMMAND_EVENT => Self::Command { slot, block: block.pointer() & !0xf, code },
            kinds::PORT_EVENT => Self::Port((first >> 24) as u8),
            kind => Self::Other { kind, code },
        }
    }
}

/// How something has ended (table 6-90).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Code(pub u8);

impl Code {
    pub const SUCCESS: Self = Self(1);
    pub const BABBLE: Self = Self(3);
    pub const TRANSACTION: Self = Self(4);
    pub const STALL: Self = Self(6);
    pub const RESOURCE: Self = Self(7);
    pub const BANDWIDTH: Self = Self(8);
    pub const NO_SLOTS: Self = Self(9);
    pub const SHORT: Self = Self(13);
    pub const CONTEXT_STATE: Self = Self(19);
    pub const RING_STOPPED: Self = Self(24);
    pub const ABORTED: Self = Self(25);
    pub const STOPPED: Self = Self(26);
    pub const STOPPED_LENGTH: Self = Self(27);
    pub const STOPPED_SHORT: Self = Self(28);
    pub const SECONDARY_BANDWIDTH: Self = Self(35);

    /// Those from 224 are of each maker, and are not errors.
    pub fn is_right(self) -> bool {
        self == Self::SUCCESS || self.0 >= 224
    }

    /// It ended because the driver stopped the endpoint.
    pub fn is_stop(self) -> bool {
        [Self::STOPPED, Self::STOPPED_LENGTH, Self::STOPPED_SHORT].contains(&self)
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "code {}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Get Descriptor" of the device, 18 bytes: figure 4-18 has the same three parts.
    const ASK: Setup = Setup::new(0x80, 6, 0x0100, 0, 18);

    #[test]
    fn a_control_transfer_has_the_parts_that_the_manual_says() {
        let [setup, data, status] = Block::control(ASK, 0x12_3456_7000);
        assert_eq!(setup, Some(Block([0x0100_0680, 0x0012_0000, 8, 2 << 10 | 1 << 6 | 3 << 16])));
        assert_eq!(data, Some(Block([0x3456_7000, 0x12, 18, 3 << 10 | 1 << 2 | 1 << 16])));
        assert_eq!(status, Some(Block([0, 0, 0, 4 << 10 | 1 << 5])), "out, because the data came in");
        let [setup, data, status] = Block::control(Setup::new(0x21, 9, 0x200, 0, 1), 0x7000);
        assert_eq!(setup.map(|setup| setup.0[3]), Some(2 << 10 | 1 << 6 | 2 << 16));
        assert_eq!(data, Some(Block([0x7000, 0, 1, 3 << 10 | 1 << 2])));
        assert_eq!(status, Some(Block([0, 0, 0, 4 << 10 | 1 << 5 | 1 << 16])));
        let [setup, data, status] = Block::control(Setup::new(0, 9, 1, 0, 0), 0x7000);
        assert_eq!(setup, Some(Block([0x0001_0900, 0, 8, 2 << 10 | 1 << 6])));
        assert_eq!((data, status), (None, Some(Block([0, 0, 0, 4 << 10 | 1 << 5 | 1 << 16]))));
    }

    #[test]
    fn a_request_knows_its_data() {
        assert_eq!((ASK.len(), ASK.is_in(), ASK.is_empty()), (18, true, false));
        assert!(!Setup::new(0x21, 9, 0, 0, 0x102).is_in());
        assert_eq!(Setup::new(0x21, 9, 0, 0, 0x102).0, [0x21, 9, 0, 0, 0, 0, 2, 1]);
    }

    #[test]
    fn the_rest_of_the_blocks_are_as_in_the_manual() {
        assert_eq!(Block::link(0x12_3456_7000), Block([0x3456_7000, 0x12, 0, 6 << 10 | 2]));
        assert_eq!(Block::normal(0x7000, 8), Block([0x7000, 0, 8, 1 << 10 | 1 << 5 | 1 << 2]));
        let part = Block([0x3456_7000, 0x12, 4096 | 5 << 17, 1 << 10 | 1 << 4 | 1 << 2]);
        assert_eq!(Block::part(0x12_3456_7000, 4096, 5), part);
        assert_eq!(Block::part(0, 0x1000, 32).0[2], 0x1000 | 31 << 17, "there is no room for more");
        let input = 0x12_3456_7000;
        for (command, expected) in [
            (Command::EnableSlot(3), [0, 0, 0, 9 << 10 | 3 << 16]),
            (Command::DisableSlot(5), [0, 0, 0, 10 << 10 | 5 << 24]),
            (Command::AddressDevice { slot: 5, input }, [0x3456_7000, 0x12, 0, 11 << 10 | 5 << 24]),
            (Command::ConfigureEndpoints { slot: 5, input }, [0x3456_7000, 0x12, 0, 12 << 10 | 5 << 24]),
            (Command::EvaluateContext { slot: 5, input }, [0x3456_7000, 0x12, 0, 13 << 10 | 5 << 24]),
            (Command::ResetEndpoint { slot: 5, endpoint: 3 }, [0, 0, 0, 14 << 10 | 3 << 16 | 5 << 24]),
            (Command::StopEndpoint { slot: 5, endpoint: 3 }, [0, 0, 0, 15 << 10 | 3 << 16 | 5 << 24]),
            (
                Command::SetDequeue { slot: 5, endpoint: 1, address: 0x7010, cycle: true },
                [0x7011, 0, 0, 16 << 10 | 1 << 16 | 5 << 24],
            ),
        ] {
            assert_eq!(command.block(), Block(expected), "{command:?}");
        }
    }

    #[test]
    fn what_the_controller_says_is_understood() {
        let transfer = Event::read(Block([0x7010, 0x12, 13 << 24 | 3, 32 << 10 | 5 << 24 | 3 << 16 | 1]));
        let (block, code) = (0x12_0000_7010, Code::SHORT);
        assert_eq!(transfer, Event::Transfer { slot: 5, endpoint: 3, block, code, left: 3 });
        let command = Event::read(Block([0x7010, 0x12, 1 << 24, 33 << 10 | 5 << 24 | 1]));
        assert_eq!(command, Event::Command { slot: 5, block, code: Code::SUCCESS });
        assert_eq!(Event::read(Block([7 << 24, 0, 1 << 24, 34 << 10])), Event::Port(7));
        let other = Event::Other { kind: 37, code: Code(21) };
        assert_eq!(Event::read(Block([0, 0, 21 << 24, 37 << 10])), other);
    }

    #[test]
    fn only_some_codes_are_right() {
        assert!(Code::SUCCESS.is_right() && Code(224).is_right() && Code(255).is_right());
        assert!(!Code(0).is_right() && !Code::SHORT.is_right() && !Code(192).is_right());
        assert!([26, 27, 28].iter().all(|code| Code(*code).is_stop()));
        assert!(!Code(25).is_stop() && !Code(29).is_stop());
    }
}
