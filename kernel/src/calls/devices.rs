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

//! Devices, and what their drivers need.

use alloc::sync::Arc;

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::*;

use super::{Answer, Caller, find_room, to_rights};
use crate::devices::{self, Device, check_loan};
use crate::process::Object;
use crate::space::Memory;

impl Caller<'_> {
    pub(super) fn find_device(&self, machine: u64, position: u64) -> Answer {
        self.check_machine(machine, Rights::CONTROL)?;
        let device = devices::get(position).ok_or(Error::BAD_ARGUMENT)?;
        let _room = find_room()?;
        self.give(Object::Device(device), first_rights::DEVICE)
    }

    pub(super) fn look_at_device(&self, device: u64, offset: u64) -> Answer {
        self.object::<Device>(device, Rights::READ)?.read(offset).map(u64::from)
    }

    pub(super) fn drive(&self, device: u64) -> Answer {
        let device = self.object::<Device>(device, Rights::CONTROL)?;
        let _room = find_room()?;
        device.start(self.process.id, Arc::downgrade(self.process))?;
        // There are few, and there is room. The process cannot end before this thread does.
        self.process.devices.lock().push(device);
        Ok(0)
    }

    pub(super) fn get_registers(&self, device: u64, zone: u64) -> Answer {
        let device = self.object::<Device>(device, Rights::CONTROL)?;
        let _room = find_room()?;
        let memory = device.registers(self.process.id, zone)?;
        let count = memory.size() / PAGE_SIZE;
        let handle = self.give(Object::Memory(Arc::new(memory)), first_rights::REGISTERS)?;
        Ok(handle | count << 32)
    }

    pub(super) fn listen(&self, device: u64, number: u64) -> Answer {
        let device = self.object::<Device>(device, Rights::CONTROL)?;
        let _room = find_room()?;
        let interrupt = device.listen(self.process.id, number)?;
        self.give(Object::Interrupt(Arc::new(interrupt)), first_rights::INTERRUPT)
    }

    pub(super) fn read_port(&self, device: u64, port: u64) -> Answer {
        let device = self.object::<Device>(device, Rights::CONTROL)?;
        device.read_port(self.process.id, port).map(u64::from)
    }

    pub(super) fn write_port(&self, device: u64, port: u64, value: u64) -> Answer {
        let device = self.object::<Device>(device, Rights::CONTROL)?;
        device.write_port(self.process.id, port, value).map(|()| 0)
    }

    pub(super) fn lend(&self, [device, memory, offset, size, access, list]: [u64; 6]) -> Answer {
        let access = to_rights(access)?;
        check_loan(access)?;
        if size == 0 || !(offset | size).is_multiple_of(PAGE_SIZE) {
            return Err(Error::BAD_ARGUMENT);
        }
        let device = self.object::<Device>(device, Rights::CONTROL)?;
        let memory = self.object::<Memory>(memory, access)?;
        let is_within = offset.checked_add(size).is_some_and(|end| end <= memory.size());
        // One device cannot use the registers of another.
        if !is_within || memory.is_of_device() {
            return Err(Error::BAD_ARGUMENT);
        }
        let _room = find_room()?;
        let loan = device.lend(self.process.id, memory, [offset, size], access)?;
        const AT_ONCE: usize = 64;
        let (mut addresses, mut place) = (loan.addresses(), list);
        loop {
            let mut part = [0; AT_ONCE * 8];
            let mut len = 0;
            for (bytes, address) in part.as_chunks_mut().0.iter_mut().zip(&mut addresses) {
                *bytes = address.to_le_bytes();
                len += bytes.len();
            }
            if len == 0 {
                break;
            }
            self.view.write(place, &part[..len])?;
            place = place.checked_add(len as u64).ok_or(Error::BAD_ADDRESS)?;
        }
        drop(addresses);
        self.give(Object::Loan(Arc::new(loan)), first_rights::LOAN)
    }
}
