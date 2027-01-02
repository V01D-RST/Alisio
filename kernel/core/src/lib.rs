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
mod growing;
pub mod handles;
#[cfg(test)]
mod interleavings;
pub mod iommu;
pub mod keyboard_controller;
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
pub mod waits;
