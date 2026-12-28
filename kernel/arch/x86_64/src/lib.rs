//! x86_64 hardware access: the only place, with the loader, where CPU instructions are issued.
#![no_std]

pub mod cpu;
pub mod exceptions;
pub mod port;
pub mod qemu;
pub mod segments;
pub mod serial;
