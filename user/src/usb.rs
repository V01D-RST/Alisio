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

//! USB: the driver of a controller, with all that is connected to it (docs/adr/0018).
//!
//! The controller is an xHCI. In all of this, "xHCI" is the "eXtensible Host Controller Interface for Universal
//! Serial Bus (xHCI) Requirements Specification", 1.2, May 2019; "USB 2.0", the "Universal Serial Bus
//! Specification", 2.0, April 2000, and "USB 3.2", the "Universal Serial Bus 3.2 Specification", 1.1, June 2022.

pub mod blocks;
pub mod bus;
pub mod contexts;
pub mod descriptors;
pub mod devices;
pub mod door;
pub mod hubs;
pub mod loans;
pub mod memory;
pub mod ports;
pub mod registers;
pub mod rings;
pub mod service;
pub mod start;
pub mod turns;

/// How fast a device talks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    /// 1.5 Mb/s.
    Low,
    /// 12 Mb/s.
    Full,
    /// 480 Mb/s.
    High,
    /// 5 Gb/s or more.
    Super,
}

impl Speed {
    /// The numbers that they have for a controller that does not say anything else (xHCI, table 7-13).
    const USUAL_OF_USB_2: [(u8, Self); 3] = [(1, Self::Full), (2, Self::Low), (3, Self::High)];

    pub fn usual_number(self) -> u8 {
        let is_it = |(_, speed): &&(u8, Self)| *speed == self;
        Self::USUAL_OF_USB_2.iter().find(is_it).map_or(4, |(number, _)| *number)
    }

    /// How often to look at an endpoint of a device of this speed, from what it says (xHCI, table 6-12).
    fn interval(self, wanted: u8) -> u8 {
        match self {
            // It is in ms, and the controller wants 125 µs, twice for each unit. The nearest one below.
            Self::Low | Self::Full => 3 + wanted.max(1).ilog2() as u8,
            // It already is as the controller wants, from 1.
            Self::High | Self::Super => wanted.clamp(1, 16) - 1,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
