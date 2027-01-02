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

//! The service of the log: writes in that of the kernel what the other programs say, with the name of who
//! says it, and gives it to the console and to whoever saves it.
#![no_std]
#![no_main]

use alisio_abi::program::{ConditionKind, Handle};
use system::birth::{LOG_SERVICE, MACHINE, NEWS, receive_own};
use system::log::follow::Followed;
use system::log::{self, Destination, REFUSED, Request};
use system::names::Name;
use system::server::{Event, Server};
use system::waits::on;

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    static NAME: Name = LOG_SERVICE;
    let own = receive_own(channel).expect("whoever started this left them there");
    let machine = own.find(MACHINE).expect("without it there is nothing to do");
    log::write_to(Destination::Machine(machine, &NAME));
    let mut server = Server::new(channel);
    let news = own.find(NEWS).map(|event| on(ConditionKind::ACTIVE, event));
    let mut followed = Followed::default();
    loop {
        match server.wait_or(news) {
            Event::Request(client, reply) => {
                let is_right = match Request::read(&server.letter) {
                    Some(Request::Line(line)) => log::write(machine, &server.client(client), line).is_ok(),
                    Some(Request::Follow(from)) => followed.add(&server, client, from),
                    None => false,
                };
                server.answer(reply, if is_right { &[] } else { REFUSED });
            }
            Event::Opened(_) | Event::Closed(_) | Event::Own => (),
            Event::Finish => return 0,
        }
        followed.send(&server, machine);
    }
}
