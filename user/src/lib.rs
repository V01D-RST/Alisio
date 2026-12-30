//! What programs use of the system. Only this knows how to talk to the kernel, so that both can
//! change together (docs/adr/0007).
//!
//! Programs are compiled like the kernel for now, without floating-point registers.
#![cfg_attr(not(test), no_std)]

use core::arch::asm;
use core::fmt;

use alisio_abi::program::{self, Error};

pub mod groups;
pub mod guests;
pub mod messages;
pub mod objects;
pub mod programs;
pub mod threads;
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

/// STUB: writes a line in the log of the kernel. There is nowhere else yet.
pub fn log(text: &str) -> Result<(), Error> {
    // SAFETY: the kernel only reads the text.
    unsafe { call(program::LOG, [text.as_ptr() as u64, text.len() as u64]) }.map(drop)
}

/// Like `println!`, with [`log`]. What does not fit in a line is lost.
#[macro_export]
macro_rules! log {
    ($($arguments:tt)*) => {
        $crate::log_line(::core::format_args!($($arguments)*))
    };
}

pub fn log_line(arguments: fmt::Arguments) {
    let mut line = Line { text: [0; LIMIT], len: 0 };
    // It only fails when the line is full.
    let _ = fmt::write(&mut line, arguments);
    // If the kernel does not want it, there is nobody else to tell.
    let _ = log(line.as_str());
}

const LIMIT: usize = program::LOG_LIMIT as usize;

struct Line {
    text: [u8; LIMIT],
    len: usize,
}

impl Line {
    fn as_str(&self) -> &str {
        str::from_utf8(&self.text[..self.len]).expect("it is only cut between characters")
    }
}

impl fmt::Write for Line {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let fits = text.floor_char_boundary(LIMIT - self.len);
        self.text[self.len..self.len + fits].copy_from_slice(&text.as_bytes()[..fits]);
        self.len += fits;
        if fits == text.len() { Ok(()) } else { Err(fmt::Error) }
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    log_line(format_args!("{info}"));
    exit(101)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::fmt::Write;

    #[test]
    fn a_line_that_is_too_long_is_cut_between_characters() {
        let mut line = Line { text: [0; LIMIT], len: 0 };
        write!(line, "{}", "a".repeat(LIMIT - 1)).unwrap();
        assert!(write!(line, "ñandú").is_err());
        assert_eq!(line.as_str(), "a".repeat(LIMIT - 1));
        write!(line, "b").unwrap();
        assert!(write!(line, "c").is_err());
        assert_eq!((line.as_str().len(), line.as_str().ends_with('b')), (LIMIT, true));
    }
}
