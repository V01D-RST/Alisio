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

//! What programs use of the system. Only this knows how to talk to the kernel, so that both can
//! change together (docs/adr/0007).
//!
//! Programs are compiled like the kernel for now, without floating-point registers.
#![cfg_attr(not(test), no_std)]

use core::arch::asm;

use alisio_abi::program::{self, Error};

pub mod birth;
pub mod children;
pub mod console;
pub mod devices;
pub mod doors;
pub mod groups;
pub mod guests;
pub mod keyboard;
pub mod log;
pub mod manager;
pub mod messages;
pub mod names;
pub mod objects;
pub mod programs;
pub mod server;
pub mod services;
pub mod shell;
pub mod storage;
pub mod text;
pub mod threads;
pub mod usb;
pub mod waits;

/// Defines where the program starts: a function that takes the number and the handle that it was
/// given, and returns the code that it ends with, of 32 bits.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        /// The stack is empty, and the ABI wants it like that just before a call.
        #[unsafe(naked)]
        #[unsafe(no_mangle)]
        unsafe extern "sysv64" fn _start() -> ! {
            extern "sysv64" fn start(number: u64, given: u64) -> ! {
                $crate::exit($main(number, $crate::objects::to_handle(given)))
            }
            ::core::arch::naked_asm!("xor ebp, ebp", "call {}", "ud2", sym start)
        }
    };
}

/// Asks the kernel for something.
///
/// # Safety
/// It must not change memory that something else is using.
pub unsafe fn call<const N: usize>(number: u64, arguments: [u64; N]) -> Result<u64, Error> {
    const { assert!(N <= 6, "there are no more registers") };
    let mut all = [0; 6];
    all[..N].copy_from_slice(&arguments);
    let [a, b, c, d, e, f] = all;
    let (error, value);
    // SAFETY: promised by the caller. The rest of the registers stay as they were.
    unsafe {
        asm!("syscall", inout("rax") number => error, in("rdi") a, in("rsi") b, inout("rdx") c => value,
            in("r10") d, in("r8") e, in("r9") f, out("rcx") _, out("r11") _, options(nostack));
    }
    if error == Error::NONE.0 { Ok(value) } else { Err(Error(error)) }
}

/// Ends the program.
pub fn exit(code: u32) -> ! {
    // SAFETY: nothing continues after this.
    let result = unsafe { call(program::EXIT, [code.into()]) };
    unreachable!("the kernel did not end the program: {result:?}")
}

#[cfg(not(test))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    log::write_line(format_args!("{info}"));
    exit(101)
}
