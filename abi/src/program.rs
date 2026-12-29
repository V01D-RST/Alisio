//! What a program finds when it starts, and how it asks the kernel for something
//! (docs/adr/0007).
//!
//! Nothing here is stable: kernel and programs are built together for now, and later the
//! system library, which travels with the kernel, will be the only one that knows it.
//!
//! A program is a process: what it has are its handles, and what it sees is a space. Each of its
//! threads starts where [`START_THREAD`] says. The rest of the registers start at 0, and those
//! for floating point as after `FNINIT`, with every exception masked. `FS` and `GS` are for the
//! program, with `WRFSBASE` and `WRGSBASE`.
//!
//! The kernel only starts the first program, at the entry point of its file and with a stack that
//! ends at [`STACK_END`]. Until there are channels, it also gets a handle to its own process in
//! `rsi`, and to its own space in `rdx`.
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

/// Whole program: ends with the code that comes first, of 32 bits.
pub const EXIT: u64 = 1;
/// STUB: writes a line of the kernel's log. First, the address of a text in UTF-8, and then its
/// length. Any program can do it until there are channels to ask somebody else.
pub const LOG: u64 = 2;

/// The longest text that [`LOG`] takes, in bytes.
pub const LOG_LIMIT: u64 = 256;

// What follows works with objects. A program names them with a [`Handle`], and each handle has
// some [`Rights`]. Those that a call needs are in brackets.

/// Forgets a handle. The object goes on while somebody needs it.
pub const CLOSE: u64 = 3;
/// Handle [COPY], rights. Gives another handle to the same object with those rights, which the
/// first one must have.
pub const COPY: u64 = 4;
/// Size, of up to 1 GiB. Gives a `Memory` full of zeros, which nobody sees yet.
pub const CREATE_MEMORY: u64 = 5;
/// Gives a `Space` with nothing in it.
pub const CREATE_SPACE: u64 = 6;
/// Space [CONTROL], address, memory [READ and those of the access], offset in it, size, access.
/// The access is some of READ, WRITE and EXECUTE. The first one must be there, and the other two
/// cannot be together.
pub const MAP: u64 = 7;
/// Space [CONTROL], address, size. Afterwards there is nothing there, even if there was not.
pub const UNMAP: u64 = 8;
/// Space [CONTROL]. Gives a `Process` that will see it, and that has no handles nor threads.
pub const CREATE_PROCESS: u64 = 9;
/// Process [CONTROL], address of its code, end of its stack, number for `rdi`, handle to give it
/// [SEND] or 0. Gives a `Thread`. The process gets another number for the handle, in `rsi`, and
/// this one ends. If the call fails, it does not.
pub const START_THREAD: u64 = 10;
/// This thread only. The program ends with its last one.
pub const EXIT_THREAD: u64 = 11;
/// Process [CONTROL]. Ends it, if it had not.
pub const KILL: u64 = 12;
/// Process or thread [WAIT]. Gives its [`Status`].
pub const STATUS: u64 = 13;

/// Names an object, but only in the program that received it. No object is 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Handle(pub u32);

/// What can be done with an object through a handle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct Rights(pub u32);

impl Rights {
    pub const NONE: Self = Self(0);
    pub const READ: Self = Self(1 << 0);
    pub const WRITE: Self = Self(1 << 1);
    pub const EXECUTE: Self = Self(1 << 2);
    /// For events, which do not exist yet.
    pub const SIGNAL: Self = Self(1 << 3);
    pub const WAIT: Self = Self(1 << 4);
    pub const COPY: Self = Self(1 << 5);
    pub const SEND: Self = Self(1 << 6);
    pub const CONTROL: Self = Self(1 << 7);
    pub const ALL: Self = Self((1 << 8) - 1);

    pub const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub const fn include(self, other: Self) -> bool {
        other.0 & !self.0 == 0
    }
}

/// What the first handle of each object allows. It never grows.
pub mod first_rights {
    use super::Rights;

    const ANY: Rights = Rights::COPY.and(Rights::SEND);
    pub const MEMORY: Rights = ANY.and(Rights::READ).and(Rights::WRITE).and(Rights::EXECUTE);
    pub const SPACE: Rights = ANY.and(Rights::CONTROL);
    pub const PROCESS: Rights = ANY.and(Rights::CONTROL).and(Rights::WAIT);
    pub const THREAD: Rights = ANY.and(Rights::WAIT);
}

/// How a process or a thread is doing: why it ended in the upper half, and a detail in the lower.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Status(pub u64);

impl Status {
    pub const NOT_ENDED: Self = Self(0);
    /// A thread never says anything else.
    pub const ENDED: Self = Self::exited(0);
    pub const KILLED: Self = Self(3 << 32);

    pub const fn exited(code: u32) -> Self {
        Self(1 << 32 | code as u64)
    }

    /// Because of an exception of the CPU, with this vector.
    pub const fn failed(vector: u8) -> Self {
        Self(2 << 32 | vector as u64)
    }
}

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
    /// It is closed, or it never was of this program.
    pub const BAD_HANDLE: Self = Self(4);
    /// The object is of another kind.
    pub const WRONG_OBJECT: Self = Self(5);
    /// The handle does not allow it.
    pub const NO_PERMISSION: Self = Self(6);
    /// There is none left for programs, or this one has too many handles.
    pub const OUT_OF_MEMORY: Self = Self(7);
    /// The process has ended, or is about to.
    pub const ENDED: Self = Self(8);
}
