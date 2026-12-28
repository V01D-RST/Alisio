//! Loader logic that does not need firmware, unit-tested on the development machine.
#![cfg_attr(not(test), no_std)]

pub mod device_path;
pub mod image;
pub mod memory_map;
pub mod paging;
