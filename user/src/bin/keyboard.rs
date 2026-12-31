//! The driver of the keyboard that is not connected through USB, which many laptops still have inside.
#![no_std]
#![no_main]

use alisio_abi::program::*;
use system::birth::{DEVICE, receive_own};
use system::console::CONSOLE;
use system::devices::Device;
use system::keyboard::controller::Problem;
use system::keyboard::driver::{Pc, run};
use system::log;

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    let own = receive_own(channel).expect("whoever started this left them there");
    let [device, console] = [DEVICE, CONSOLE].map(|name| own.find(name).expect("it is in the table"));
    let device = Device::drive(device).map_err(Problem::from);
    match device.and_then(|device| run(Pc(&device), &device, console, channel)) {
        Ok(()) => 0,
        Err(problem) => {
            log!("the keyboard does not work: {problem}");
            1
        }
    }
}
