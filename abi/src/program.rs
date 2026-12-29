//! What a program finds when it starts, and how it asks the kernel for something
//! (docs/adr/0007).
//!
//! Nothing here is stable: kernel and programs are built together for now, and later the
//! system library, which travels with the kernel, will be the only one that knows it.
//!
//! A program starts at the entry point of its file, with a number for it in `rdi`, an empty
//! stack that ends at [`STACK_END`], and the rest of the registers at 0. Its floating-point
//! registers are as after `FNINIT`, with every exception masked. `FS` and `GS` are for the
//! program, with `WRFSBASE` and `WRGSBASE`.
//!
//! A call is the instruction `SYSCALL`, with its number in `rax` and up to six arguments in
//! `rdi`, `rsi`, `rdx`, `r10`, `r8` and `r9`. It leaves an [`Error`] in `rax`, which is 0 if
//! there was none, and a value in `rdx`. The CPU changes `rcx` and `r11`. Everything else stays
//! as it was.

use core::ops::Range;

/// Addresses that programs can use. The lowest ones are never mapped, so that mistakes with
/// null pointers fail. Neither is the last page: a `SYSCALL` at its end would have to return to
/// an address that does not exist.
pub const ADDRESSES: Range<u64> = 0x1_0000..0x7fff_ffff_f000;

pub const STACK_SIZE: u64 = 64 * 1024;
pub const STACK_END: u64 = ADDRESSES.end;

/// Ends the program with the code that comes first.
pub const EXIT: u64 = 1;
/// STUB: writes a line of the kernel's log. First, the address of a text in UTF-8, and then its
/// length. Any program can do it until calls need permission.
pub const LOG: u64 = 2;

/// The longest text that [`LOG`] takes, in bytes.
pub const LOG_LIMIT: u64 = 256;

/// Why a call did nothing. A newtype for the same reason as `boot::MemoryKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Error(pub u64);

impl Error {
    pub const NONE: Self = Self(0);
    pub const UNKNOWN_CALL: Self = Self(1);
    /// Something that the call does not accept.
    pub const BAD_ARGUMENT: Self = Self(2);
    /// Memory that the program cannot use in that way.
    pub const BAD_ADDRESS: Self = Self(3);
}
