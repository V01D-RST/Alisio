//! The first program. It starts the others, watches over them and gives each one what it can use. It does
//! nothing else: if it fails, the whole system stops.
#![no_std]
#![no_main]

use alisio_abi::program::{Handle, RESTART};
use system::birth::receive_first;
use system::manager::Outcome;
use system::names::Name;
use system::programs::Starter;
use system::{log, manager, services};

system::entry!(main);

/// Addresses that nothing else uses.
const ARCHIVE: u64 = 0x1_0000_0000;
const PLACE: u64 = 0x2_0000_0000;

fn main(_: u64, channel: Handle) -> u32 {
    static NAME: Name = Name::new("init");
    let first = receive_first(channel, &NAME).expect("the kernel left them there");
    log!("hello from outside the kernel");
    let outcome = match Starter::new(&first.own, ARCHIVE, PLACE) {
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
