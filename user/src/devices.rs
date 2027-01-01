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

//! Devices, and what a program needs to drive one (docs/adr/0014).
//!
//! The only right addresses for a device are those of [`Device::lend`], and only until that loan is closed.
//! With any other one, this program ends if there is an IOMMU, and if not it damages the memory of anybody.
//!
//! The order matters when a driver starts: [`Device::drive`], [`Device::registers`], make the device stop
//! whatever the last driver had left half done, and only then [`Device::listen`] and [`Device::lend`], which
//! let it use the RAM. See [`DRIVE`].

use core::fmt;

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::*;

use crate::call;
use crate::objects::{Owned, map_as, to_handle};

/// To what a device is connected. The same numbers mean other things in the other one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    /// PCI Express, or what the kernel gives as if it were there.
    Pci,
    /// What has an identity here is one of the interfaces of the device.
    Usb,
}

/// What a device is, as in the lists that everybody uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub connection: Connection,
    pub vendor: u16,
    pub model: u16,
    /// What it is for, in three bytes: its class, its subclass and how to use it.
    pub class: u32,
}

impl Identity {
    /// From its configuration.
    pub fn of(device: Handle) -> Result<Self, Error> {
        let [identity, class] = [0, 8].map(|offset| look_at(device, offset));
        let (vendor, model) = (identity? as u16, (identity? >> 16) as u16);
        Ok(Self { connection: Connection::Pci, vendor, model, class: class? >> 8 })
    }
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:04x}:{:04x}", self.vendor, self.model)
    }
}

/// Which devices a program knows how to drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    /// This one, on PCI.
    Model { vendor: u16, model: u16 },
    /// All those on PCI that are used in the same way: see [`Identity::class`].
    Class(u32),
    /// The same for the interfaces of what is on USB.
    Interface(u32),
    /// It is not a device: it is the partition from which the computer started. It is the only one that can be
    /// written, and only by this program: see [`crate::manager::boot`].
    BootPartition,
}

impl Which {
    pub fn includes(self, identity: Identity) -> bool {
        let (connection, is_it) = match self {
            Self::Model { vendor, model } => {
                (Connection::Pci, (vendor, model) == (identity.vendor, identity.model))
            }
            Self::Class(class) => (Connection::Pci, class == identity.class),
            Self::Interface(class) => (Connection::Usb, class == identity.class),
            Self::BootPartition => return false,
        };
        is_it && identity.connection == connection
    }
}

/// The device at that position, or `None` after the last one. `machine` must allow it.
pub fn find(machine: Handle, position: u64) -> Result<Option<Owned>, Error> {
    // SAFETY: nothing changes.
    match unsafe { call(FIND_DEVICE, [machine.0.into(), position]) } {
        Ok(device) => Ok(Some(Owned::new(to_handle(device)))),
        Err(Error::BAD_ARGUMENT) => Ok(None),
        Err(error) => Err(error),
    }
}

/// 4 bytes of its configuration.
pub fn look_at(device: Handle, offset: u64) -> Result<u32, Error> {
    // SAFETY: nothing changes.
    unsafe { call(LOOK_AT_DEVICE, [device.0.into(), offset]) }.map(|value| value as u32)
}

/// One that this program drives, until it ends.
#[derive(Debug)]
pub struct Device(Handle);

impl Device {
    /// See [`DRIVE`]. The handle must stay open.
    pub fn drive(device: Handle) -> Result<Self, Error> {
        // SAFETY: the device cannot do anything until this program says so.
        unsafe { call(DRIVE, [device.0.into()]) }.map(|_| Self(device))
    }

    /// Puts one of its zones of registers at that address of this space, where there must be room for it.
    /// It stays there.
    pub fn registers(&self, zone: u32, space: Handle, address: u64) -> Result<Registers, Error> {
        // SAFETY: nobody sees them yet.
        let value = unsafe { call(GET_REGISTERS, [self.0.0.into(), zone.into()]) }?;
        let (memory, size) = (Owned::new(Handle(value as u32)), (value >> 32) * PAGE_SIZE);
        let access = Rights::READ.and(Rights::WRITE);
        map_as(OMITTED, space, address, memory.get(), 0, size, access)?;
        let start = look_at(self.0, 0x10 + 4 * u64::from(zone))? as u64 & (PAGE_SIZE - 1) & !0xf;
        Ok(Registers { start: address + start, len: size - start })
    }

    /// Gives something to wait for with [`ConditionKind::ACTIVE`]. The device must be doing nothing by then.
    pub fn listen(&self, number: u64) -> Result<Owned, Error> {
        // SAFETY: at most, the program wakes up.
        unsafe { call(LISTEN, [self.0.0.into(), number]) }.map(|handle| Owned::new(to_handle(handle)))
    }

    /// What there is in one of its ports: see [`built_in`].
    pub fn read_port(&self, port: u64) -> Result<u8, Error> {
        // SAFETY: at most, the device believes that this program has seen what there was.
        unsafe { call(READ_PORT, [self.0.0.into(), port]) }.map(|value| value as u8)
    }

    pub fn write_port(&self, port: u64, value: u8) -> Result<(), Error> {
        // SAFETY: those that have ports cannot change any memory, and the kernel does not let this program
        // change anything else.
        unsafe { call(WRITE_PORT, [self.0.0.into(), port, value.into()]) }.map(|_| ())
    }

    /// Lets the device use a part of a memory until what this gives is closed. Leaves in `addresses` where
    /// the device has to look for each page: there must be as many as pages.
    ///
    /// # Safety
    /// Whatever sees that memory must be ready for what the device does with it, and the device must not have
    /// anything half done from its last driver.
    pub unsafe fn lend(
        &self,
        memory: Handle,
        offset: u64,
        access: Rights,
        addresses: &mut [u64],
    ) -> Result<Owned, Error> {
        let size = addresses.len() as u64 * PAGE_SIZE;
        let list = addresses.as_mut_ptr() as u64;
        let arguments = [self.0.0.into(), memory.0.into(), offset, size, access.0.into(), list];
        // SAFETY: promised by the caller.
        unsafe { call(LEND, arguments) }.map(|loan| Owned::new(to_handle(loan)))
    }
}

/// Some registers of a device, in the space of this program. Any use of one reaches the device, once and in
/// order.
#[derive(Clone, Copy, Debug)]
pub struct Registers {
    start: u64,
    len: u64,
}

impl Registers {
    fn at<T>(&self, offset: u64) -> *mut T {
        let size = size_of::<T>() as u64;
        assert!(
            offset.is_multiple_of(size) && offset + size <= self.len,
            "there is no register at {offset:#x}"
        );
        (self.start + offset) as *mut T
    }

    /// How many bytes there are.
    pub fn size(&self) -> u64 {
        self.len
    }

    pub fn read(&self, offset: u64) -> u32 {
        // SAFETY: they are there, and nothing else in the program is. If that page is not, the program ends.
        unsafe { self.at::<u32>(offset).read_volatile() }
    }

    /// # Safety
    /// What the device does with that must be right, above all if it is an address.
    pub unsafe fn write(&self, offset: u64, value: u32) {
        // SAFETY: as above, and promised by the caller.
        unsafe { self.at::<u32>(offset).write_volatile(value) };
    }

    /// # Safety
    /// As in [`Self::write`].
    pub unsafe fn write_long(&self, offset: u64, value: u64) {
        // SAFETY: as above.
        unsafe { self.at::<u64>(offset).write_volatile(value) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_knows_which_devices_are_for_it() {
        let (vendor, model, class) = (0x8086, 0x51ed, 0x0c_0330);
        let identity = Identity { connection: Connection::Pci, vendor, model, class };
        assert!(Which::Model { vendor: 0x8086, model: 0x51ed }.includes(identity));
        assert!(!Which::Model { vendor: 0x8086, model: 0x51ee }.includes(identity));
        assert!(!Which::Model { vendor: 0x8087, model: 0x51ed }.includes(identity));
        assert!(Which::Class(0x0c_0330).includes(identity));
        assert!(!Which::Class(0x0c_0320).includes(identity));
        assert!(!Which::Interface(0x0c_0330).includes(identity));
        // The same numbers, and they mean something else.
        let identity = Identity { connection: Connection::Usb, ..identity };
        assert!(Which::Interface(0x0c_0330).includes(identity));
        assert!(!Which::Interface(0x0c_0320).includes(identity));
        assert!(!Which::Class(0x0c_0330).includes(identity));
        assert!(!Which::Model { vendor: 0x8086, model: 0x51ed }.includes(identity));
    }
}
