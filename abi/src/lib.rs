//! Types shared by separately built parts of Alisio. No dependencies, no logic beyond validation and
//! the format of what they exchange.
#![no_std]
#![forbid(unsafe_code)]

pub mod archive;
pub mod boot;
pub mod crash_log;
pub mod probe;
pub mod program;
pub mod qemu;
