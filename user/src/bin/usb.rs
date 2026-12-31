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
