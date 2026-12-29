//! What programs can ask the kernel for: see `alisio_abi::program`.

use core::fmt::{self, Write};

use alisio_abi::program::{EXIT, Error, LOG, LOG_LIMIT};

use crate::console::println;
use crate::program::{Ending, Program};
use crate::space::BadAddress;

impl From<BadAddress> for Error {
    fn from(_: BadAddress) -> Self {
        Self::BAD_ADDRESS
    }
}

/// Does what the program asks for, and leaves the answer in its registers. Returns how it ends,
/// if this was the last thing.
pub fn answer(program: &mut Program) -> Option<Ending> {
    let registers = &program.registers;
    let result = match registers.rax {
        EXIT => return Some(Ending::Exit(registers.rdi)),
        LOG => log(program, registers.rdi, registers.rsi),
        _ => Err(Error::UNKNOWN_CALL),
    };
    let (error, value) = match result {
        Ok(value) => (Error::NONE, value),
        Err(error) => (error, 0),
    };
    (program.registers.rax, program.registers.rdx) = (error.0, value);
    None
}

/// STUB: see `alisio_abi::program::LOG`.
fn log(program: &Program, address: u64, len: u64) -> Result<u64, Error> {
    if len > LOG_LIMIT {
        return Err(Error::BAD_ARGUMENT);
    }
    let mut text = [0; LOG_LIMIT as usize];
    let text = &mut text[..len as usize];
    program.space.read(address, text)?;
    let text = str::from_utf8(text).map_err(|_| Error::BAD_ARGUMENT)?;
    println!("{}: {}", program.name, OneLine(text));
    Ok(0)
}

/// So that a program cannot write what looks like lines of the kernel.
struct OneLine<'a>(&'a str);

impl fmt::Display for OneLine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.chars().try_for_each(|c| f.write_char(if c.is_control() { ' ' } else { c }))
    }
}
