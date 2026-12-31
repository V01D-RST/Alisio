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
use system::waits::on;

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    static mut MEMORY: Memory<Waiting> = Memory::EMPTY;
    let own = receive_own(channel).expect("whoever started this left them there");
    let memory = &raw mut MEMORY;
    // SAFETY: this runs once, so there is no other reference.
    let Some(mut desk) = service::open(&own, unsafe { &mut *memory }) else { return 1 };
    let mut log = Follower::new(own.find(LOG_SERVICE).expect("it is in the table"));
    let mut server = Server::new(channel);
    loop {
        desk.show();
        let more = log.channel().map(|channel| on(ConditionKind::MESSAGE, channel));
        match server.wait_or(more) {
            Event::Own => log.read(|text| desk.write_log(text)),
            Event::Request(client, reply) => service::attend(&mut desk, &mut server, client, reply),
            Event::Closed(client) => desk.close(client.number()),
            Event::Opened(_) => (),
            Event::Finish => return 0,
        }
    }
}
