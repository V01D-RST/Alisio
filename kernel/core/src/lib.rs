//! Hardware-independent kernel logic, unit-tested on the development machine.
#![no_std]
#![forbid(unsafe_code)]

pub mod acpi;
pub mod clock;
pub mod cmdline;
pub mod cpu;
pub mod exception;
pub mod font;
pub mod memory;
pub mod page_allocator;
pub mod terminal;
