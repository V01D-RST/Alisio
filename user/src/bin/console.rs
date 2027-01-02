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

//! The service of the console: the only one that draws on the screen, and the one that turns keys into lines
//! of text. If the kernel fails, it draws there without asking.
#![no_std]
#![no_main]

use alisio_abi::program::*;
use system::birth::{LOG_SERVICE, receive_own};
use system::console::desk::Memory;
use system::console::service::{self, Waiting};
use system::log::follow::Follower;
use system::server::{Event, Server};
use system::waits::{after, on};

system::entry!(main);

/// If the log is not there by then, the console has to work all the same.
const LONGEST_WAIT: u64 = 1_000_000_000;

fn main(_: u64, channel: Handle) -> u32 {
    static mut MEMORY: Memory<Waiting> = Memory::EMPTY;
    let own = receive_own(channel).expect("whoever started this left them there");
    let memory = &raw mut MEMORY;
    // SAFETY: this runs once, so there is no other reference.
    let Some(mut desk) = service::open(&own, unsafe { &mut *memory }) else { return 1 };
    let mut log = Follower::new(own.find(LOG_SERVICE).expect("it is in the table"));
    let mut server = Server::new(channel);
    // What there is from before goes first. After it, nobody could see what programs say at the start.
    log.catch_up(after(LONGEST_WAIT), |text| desk.write_log(text));
    loop {
        desk.show();
        let more = log.channel().map(|channel| on(ConditionKind::MESSAGE, channel));
        match server.wait_or(more) {
            Event::Own => _ = log.read(|text| desk.write_log(text)),
            Event::Request(client, reply) => service::attend(&mut desk, &mut server, client, reply),
            Event::Closed(client) => desk.close(client.number()),
            Event::Opened(_) => (),
            Event::Finish => return 0,
        }
    }
}
