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

//! Disks: how to talk to those that are connected through USB, and what partitions there are (docs/adr/0019).
//!
//! In all of this, "BOT" is the "Universal Serial Bus Mass Storage Class, Bulk-Only Transport", revision 1.0, of
//! September 1999; "SCSI", the "SCSI Commands Reference Manual" of Seagate, 100293068, revision J, and "UEFI", the
//! "Unified Extensible Firmware Interface Specification", 2.10.

pub mod bulk_only;
pub mod disk;
pub mod door;
pub mod gpt;
pub mod sectors;
pub mod service;

/// How big what a disk reads or writes at once is, in bytes. There are others, but this only knows these.
pub const SECTOR: usize = 512;

/// Which way data goes, for this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    In,
    Out,
}

/// A part of something that the device can use: see [`crate::usb::door::Part`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub loan: u8,
    pub offset: u32,
    pub len: u32,
}

#[cfg(test)]
mod tests;
