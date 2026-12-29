//! Hardware-independent kernel logic, unit-tested on the development machine.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod acpi;
pub mod clock;
pub mod cmdline;
pub mod cpu;
pub mod exception;
pub mod font;
pub mod memory;
pub mod page_allocator;
pub mod protection;
pub mod scheduler;
pub mod terminal;
