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

//! Adds up the numbers that it gets, until nobody can ask it any more. Without a number it fails, so that
//! we can see that the others go on. While nobody asks for anything, it says so. Only the tests start it.
#![no_std]
#![no_main]

use core::arch::asm;

use alisio_abi::program::{Error, Handle, Letter};
use system::birth::receive_own;
use system::log;
use system::messages::{answer, receive};
use system::waits::after;

system::entry!(main);

fn main(_: u64, channel: Handle) -> u32 {
    receive_own(channel).expect("whoever started this left them there");
    const A_WHILE: u64 = 500_000_000;
    let mut letter = Letter::EMPTY;
    let mut total = 0u64;
    loop {
        let reply = match receive(channel, &mut letter, after(A_WHILE)) {
            Ok(reply) => reply,
            Err(Error::TIMED_OUT) => {
                log!("nobody asks for anything");
                continue;
            }
            Err(Error::CLOSED) => return 0,
            Err(error) => panic!("the channel does not work: {error:?}"),
        };
        match letter.bytes().try_into() {
            Ok(number) => total = total.wrapping_add(u64::from_le_bytes(number)),
            Err(_) => fail(),
        }
        letter.write(&total.to_le_bytes(), &[]);
        // Whoever asked may have ended.
        _ = reply.map(|reply| answer(reply, &letter));
    }
}

fn fail() -> ! {
    log!("failing on purpose, to see that only this program ends");
    // SAFETY: there never is anything there, so nothing changes and nothing continues after this.
    unsafe { asm!("mov byte ptr [0], 1", "ud2", options(noreturn)) }
}
