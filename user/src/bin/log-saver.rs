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

//! Saves what every program says in the disk from which this computer started.
#![no_std]
#![no_main]

use alisio_abi::program::Handle;
use system::birth::receive_own;
use system::log;
use system::log::saver::{WAITING, run};
use system::storage::door::Failure;

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    static mut MEMORY: [u8; WAITING] = [0; _];
    let own = receive_own(channel).expect("whoever started this left them there");
    let memory = &raw mut MEMORY;
    // SAFETY: this runs once, so there is no other reference.
    match run(&own, channel, unsafe { &mut *memory }) {
        // Somebody has disconnected the disk.
        Ok(()) | Err(Failure::Gone) => 0,
        Err(failure) => {
            log!("the log cannot be saved: {failure}");
            1
        }
    }
}
