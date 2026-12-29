//! The first program. For now it only shows that programs work.
#![no_std]
#![no_main]

use alisio_abi::program::Handle;
use system::messages::receive_own;

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    let [_process, _space] = receive_own(channel).expect("the kernel left them there");
    system::log!("hello from outside the kernel");
    0
}
