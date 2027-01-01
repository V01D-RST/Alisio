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

//! The first program. It starts the others, watches over them and gives each one what it can use. It does
//! nothing else: if it fails, the whole system stops.
#![no_std]
#![no_main]

use alisio_abi::program::{Handle, RESTART};
use system::birth::receive_first;
use system::manager::Outcome;
use system::names::Name;
use system::programs::{ARCHIVE_ADDRESS, PLACE, Starter};
use system::{log, manager, services};

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    static NAME: Name = Name::new("init");
    let first = receive_first(channel, &NAME).expect("the kernel left them there");
    log!("hello from outside the kernel");
    let outcome = match Starter::new(&first.own, ARCHIVE_ADDRESS, PLACE) {
        Ok(starter) => manager::run(services::TABLE, starter, &first),
        Err(error) => {
            log!("the other programs cannot start: {error}");
            return 1;
        }
    };
    log!("everything has ended");
    match outcome {
        Outcome::Done => 0,
        Outcome::Restart => RESTART,
    }
}
