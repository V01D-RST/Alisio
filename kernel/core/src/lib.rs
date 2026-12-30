//! Hardware-independent kernel logic, unit-tested on the development machine.
#![no_std]
#![deny(unsafe_code)]

extern crate alloc;

pub mod accounts;
pub mod acpi;
pub mod clock;
pub mod cmdline;
pub mod cpu;
pub mod exception;
pub mod font;
mod growing;
pub mod handles;
#[cfg(test)]
mod interleavings;
pub mod iommu;
pub mod locks;
pub mod log_codes;
pub mod memory;
pub mod page_allocator;
pub mod page_users;
pub mod pci;
pub mod protection;
pub mod qr;
#[cfg(test)]
mod random;
pub mod regions;
pub mod scheduler;
pub mod terminal;
pub mod waits;
