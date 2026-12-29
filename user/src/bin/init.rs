//! The first program. For now it only shows that programs work.
#![no_std]
#![no_main]

system::entry!(main);

fn main(_: u64) -> u64 {
    system::log!("hello from outside the kernel");
    0
}
