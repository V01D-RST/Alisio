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

//! The driver of a USB controller and of its hubs. Each of the other things that are connected has a program of
//! its own.
#![no_std]
#![no_main]

use alisio_abi::program::*;
use system::birth::receive_own;
use system::log;
use system::usb::service::{Statics, run};

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    static mut STATICS: Statics = Statics::EMPTY;
    let own = receive_own(channel).expect("whoever started this left them there");
    let statics = &raw mut STATICS;
    // SAFETY: this runs once, so there is no other reference.
    match run(&own, channel, unsafe { &mut *statics }) {
        Ok(()) => 0,
        Err(problem) => {
            log!("the controller does not work: {problem}");
            1
        }
    }
}
