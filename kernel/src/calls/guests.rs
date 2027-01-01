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

//! Programs of other systems, and those that translate them.

use core::slice;

use alisio_abi::program::*;
use alisio_arch::cpu::can_exist;
use alisio_arch::gateway::{self, Stop};
use alisio_kcore::exception::{PAGE_FAULT, is_write_to_protected};

use super::{Answer, Caller};
use crate::interrupts;
use crate::space::Space;

impl Caller<'_> {
    pub(super) fn enter(&mut self, space: u64, address: u64) -> Answer {
        // Below that, it would not see it any more.
        if address < UPPER_PART.start {
            return Err(Error::BAD_ADDRESS);
        }
        let space = self.object::<Space>(space, Rights::CONTROL)?;
        self.view.check_writable(address, size_of::<Guest>())?;
        let mut guest = Guest::default();
        // SAFETY: it only has numbers of 64 bits, and nothing else uses it meanwhile.
        let bytes = unsafe { slice::from_raw_parts_mut((&raw mut guest).cast(), size_of::<Guest>()) };
        self.view.read(address, bytes)?;
        if !can_exist(guest.fs_base) || !can_exist(guest.gs_base) {
            return Err(Error::BAD_ARGUMENT);
        }
        self.view.look_at(space)?;

        let Self { process, view, thread } = self;
        let mut bases = [guest.fs_base, guest.gs_base];
        let reason = view.run_guest(&mut bases, |space, resume| {
            loop {
                if process.is_ending() || thread.waiter.take_interruption() {
                    return Reason::INTERRUPT;
                }
                let (Stop { vector, error_code }, fault_address) = resume(&mut guest.registers);
                match vector {
                    gateway::CALL => return Reason::CALL,
                    vector if interrupts::is_interrupt(vector) => (),
                    vector => {
                        if vector == PAGE_FAULT && is_write_to_protected(error_code) {
                            match space.allow_write(fault_address) {
                                Ok(()) => continue,
                                Err(Error::OUT_OF_MEMORY) => return Reason::MEMORY,
                                Err(_) => (),
                            }
                        }
                        // Otherwise it is from before, perhaps of another program.
                        let fault_address = if vector == PAGE_FAULT { fault_address } else { 0 };
                        (guest.vector, guest.error_code, guest.fault_address) =
                            (vector, error_code, fault_address);
                        return Reason::FAULT;
                    }
                }
            }
        });
        [guest.fs_base, guest.gs_base] = bases;
        // SAFETY: as above.
        let bytes = unsafe { slice::from_raw_parts((&raw const guest).cast(), size_of::<Guest>()) };
        self.view.write(address, bytes)?;
        Ok(reason.0)
    }
}
