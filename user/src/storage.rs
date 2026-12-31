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
