//! The driver of one keyboard that is connected through USB.
#![no_std]
#![no_main]

use alisio_abi::program::*;
use system::birth::receive_own;
use system::keyboard::usb::{Problem, run};
use system::log;
use system::usb::door::Failure;

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    let own = receive_own(channel).expect("whoever started this left them there");
    match run(&own, channel) {
        // Somebody has disconnected it.
        Ok(()) | Err(Problem::Usb(Failure::Gone)) => 0,
        Err(problem) => {
            log!("the keyboard does not work: {problem}");
            1
        }
    }
}
