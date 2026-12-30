//! The service of the log: writes in that of the kernel what the other programs say, with the name of who
//! says it. It is not saved anywhere else yet.
#![no_std]
#![no_main]

use alisio_abi::program::Handle;
use system::birth::{LOG_SERVICE, MACHINE, receive_own};
use system::log::{self, Destination, REFUSED};
use system::names::Name;
use system::server::{Event, Server};

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    static NAME: Name = LOG_SERVICE;
    let own = receive_own(channel).expect("whoever started this left them there");
    let machine = own.find(MACHINE).expect("without it there is nothing to do");
    log::write_to(Destination::Machine(machine, &NAME));
    let mut server = Server::new(channel);
    loop {
        match server.wait() {
            Event::Request(client, reply) => {
                let is_written = log::read(&server.letter)
                    .is_some_and(|line| log::write(machine, &server.client(client), line).is_ok());
                server.answer(reply, if is_written { &[] } else { REFUSED });
            }
            Event::Opened(_) | Event::Closed(_) => (),
            Event::Finish => return 0,
        }
    }
}
