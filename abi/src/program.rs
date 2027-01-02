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
//! ends at [`STACK_END`]. It gets one handle, in `rsi`: a channel with a message that has its own process,
//! its own space, the `Machine`, which allows what nobody else can do, and a memory with the
//! [archive](crate::archive) of the other programs, that it can only read. They come in this order. Its bytes
//! are seven numbers: how many CPUs there are, the length of the archive, and the partition from which the
//! computer started, as [`to_numbers`](crate::boot::BootPartition::to_numbers) gives it.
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

/// The part of them where our own programs are, code and stacks included. That way, any of them can
/// run a program of another system below: see [`ENTER`]. The page tables have a single entry for it
/// in their root.
pub const UPPER_PART: Range<u64> = 0x7f80_0000_0000..ADDRESSES.end;

pub const STACK_SIZE: u64 = 64 * 1024;
pub const STACK_END: u64 = ADDRESSES.end;

/// Whole program: ends with the code that comes first, of 32 bits.
pub const EXIT: u64 = 1;
/// Machine [WRITE], address of a text in UTF-8, and its length. Writes a line in the log of the kernel. The
/// kernel of the tests also accepts 0, because the programs there have nobody else to tell.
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
/// Size, of up to 1 GiB, and a group. Gives a `Memory` full of zeros, which nobody sees yet.
///
/// In this call, and in the others that get a group, it is the one that will pay for what the call
/// gives: a handle [CONTROL], or 0 for that of this process.
pub const CREATE_MEMORY: u64 = 5;
/// Group. Gives a `Space` with nothing in it. The group also pays for what it will need.
pub const CREATE_SPACE: u64 = 6;
/// Space [CONTROL], address, memory [READ and those of the access], offset in it, size, access.
/// The access is some of READ, WRITE and EXECUTE. The first one must be there, and the other two
/// cannot be together. It can also have one of [`COPIED`], [`OMITTED`] and [`ZEROED`]: without them,
/// the copies of the space see the same memory.
pub const MAP: u64 = 7;
/// Space [CONTROL], address, size. Afterwards there is nothing there, even if there was not.
pub const UNMAP: u64 = 8;
/// Space [CONTROL], group. Gives a `Process` that will see it, and that has no handles nor threads. It
/// will always be in that group.
pub const CREATE_PROCESS: u64 = 9;
/// Process [CONTROL], address of its code, end of its stack, number for `rdi`, handle to give it
/// [SEND] or 0, and 0 for a thread that is as important as this one, or [`BACKGROUND`]. Gives a
/// `Thread`. The process gets another number for the handle, in `rsi`, and this one ends. If the
/// call fails, it does not.
pub const START_THREAD: u64 = 10;
/// This thread only. The program ends with its last one.
pub const EXIT_THREAD: u64 = 11;
/// Process or group [CONTROL]. Ends it, if it had not. For a group, this is to end all that it has inside,
/// and nothing more can start there.
pub const KILL: u64 = 12;
/// Process, thread or group [WAIT]. Gives its [`Status`].
pub const STATUS: u64 = 13;

/// Nanoseconds since the computer was turned on. It never goes back.
pub const TIME: u64 = 14;

// Some calls wait. The last thing that they get is a limit, which is an instant of [`TIME`] and not
// a duration, so that a wait can be repeated without making it longer: [`NOW`] is not to wait at
// all, and [`NEVER`] is no limit. [`INTERRUPT`] also ends them. In both cases nothing has changed,
// except for what [`CALL`] says.

/// 0, or [`MANUAL`]. Gives an `Event`, which is not active.
pub const CREATE_EVENT: u64 = 15;
/// Event [SIGNAL]. Makes it active. It goes back by itself when somebody has waited for it, unless
/// it is [`MANUAL`].
pub const SIGNAL: u64 = 16;
/// Event [SIGNAL]. It is not active any more.
pub const CLEAR: u64 = 17;

/// Gives the two sides of a `Channel`, one in each half of the value. What is sent in one arrives
/// at the other. A side is closed when nobody has it.
pub const CREATE_CHANNEL: u64 = 18;
/// Channel [WRITE], address of a [`Letter`]. Its handles [SEND] stop being of this program. If the
/// call fails, they do not. A channel cannot be sent through itself, nor if one would then be inside
/// itself, in messages that others carry: nobody could ever receive it. To know that, there cannot be
/// too many of them either: several hundred.
pub const SEND: u64 = 19;
/// Channel [READ], address for a [`Letter`], limit. Gives a `Reply` if the sender waits for an
/// answer, or 0. If there is no memory for the handles, the message stays in the channel, unless somebody
/// has sent the channel through one of them meanwhile.
pub const RECEIVE: u64 = 20;
/// Channel [WRITE], address of a [`Letter`], limit. The same as [`SEND`], but it waits for the
/// answer, which goes in the same place. Meanwhile, who has the message is as important as this
/// thread. If there is an error and the letter is empty, it was sent, and nobody knows whether it
/// did anything. Otherwise the letter is as it was, and its handles still are of this program.
pub const CALL: u64 = 21;
/// Reply [WRITE], address of a [`Letter`]. Afterwards, there is no reply any more. If the call fails
/// there still is, and the handles of the letter still are of this program.
pub const REPLY: u64 = 22;

/// [`ANY`] or [`ALL`], address of a list of [`Condition`], how many, limit. Gives the position of
/// what ended the wait: the first of the list, if there were several.
pub const WAIT: u64 = 23;
/// Address, how many, and who the others will wait for: 0 for nobody, a thread [WAIT], or
/// [`FIRST_WOKEN`]. Wakes up threads that wait for something to change there, in the order in which
/// they came, and gives how many. What counts is the memory and not the address, so they can be of
/// other programs.
pub const WAKE: u64 = 24;
/// Address, value, size of the value, how many, another address, and who those there will wait for,
/// as in [`WAKE`]. If the value is still there, wakes up as many threads as the lower half of the
/// fourth number says, and makes others wait for the other address, up to its upper half. Gives how
/// many of each, in the same way.
pub const REQUEUE: u64 = 25;
/// Thread [CONTROL]. Its wait ends with an error, or the program that it runs with [`ENTER`] stops. If
/// it is doing neither of them, the next one ends at once.
pub const INTERRUPT: u64 = 26;

// A program of another system cannot call this kernel. One of ours, its translator, runs it and does
// what it asks for. They take turns in the same thread.

/// Space [CONTROL], address of a [`Guest`] in [`UPPER_PART`]. This thread goes on with the program in
/// that space, which sees nothing else, from where the `Guest` says. When the program stops, the
/// `Guest` has how it is then, and the call gives a [`Reason`].
///
/// From then on, what this thread sees below [`UPPER_PART`] is that space, also in its own calls,
/// and nothing of its own. The registers for floating point, SSE and AVX stay as whoever used
/// them last left them, so a translator must not use them, or keep them somewhere.
pub const ENTER: u64 = 27;

/// Space [CONTROL], group. Gives another `Space`, which has the same: see [`COPIED`], [`OMITTED`] and
/// [`ZEROED`]. If somebody changes something at the same time, the new one can have it or not.
pub const CLONE: u64 = 28;

// All the processes are in some group. What they use counts for it, and also for those that contain it.

/// Group. Gives another `Group`, inside that one, without limits of its own. It ends, as if with [`KILL`],
/// when nobody has a handle to it.
pub const CREATE_GROUP: u64 = 29;
/// Group [CONTROL], [`MEMORY`] or [`THREADS`], how much it can have from here on, or [`NO_LIMIT`]. Nobody
/// loses what they already have.
pub const SET_LIMIT: u64 = 30;
/// Group [WAIT], or 0 for that of this process, [`MEMORY`] or [`THREADS`], and [`USED`] or [`LIMIT`].
pub const LOOK_AT_GROUP: u64 = 31;

// A program can drive a device (docs/adr/0014): use its registers, wait for its interrupts, and let it use
// memory. When the process ends, however it does, the kernel stops the device before anything else: until
// then nothing of what it had is closed, nor what it lent is free. It can take a second or more.

/// Machine [CONTROL], position. Gives the `Device` that is there: the list is always the same, and after the
/// last one there is [`Error::BAD_ARGUMENT`].
pub const FIND_DEVICE: u64 = 32;
/// Device [READ], offset. Gives 4 bytes of its configuration, which says what it is and what it can do. The
/// offset is a multiple of 4 below 4096.
pub const LOOK_AT_DEVICE: u64 = 33;
/// Device [CONTROL]. Turns it on, and from here on only this process can use the calls below with it. There
/// is no way back, except to end. It starts as if the computer had just been turned on, if it is one of
/// those that can.
///
/// Otherwise, it still has whatever its last driver left there, even half done. The first [`LISTEN`] or
/// [`LEND`] lets it use the RAM again, so before that this program has to be sure that it is doing nothing.
/// If not, it could write in a memory that now is of somebody else or, with an IOMMU, this program would end
/// for what the last one did.
///
/// With an IOMMU, a device only reaches what it was lent. If it tries anything else, it cannot, and this
/// process ends with [`Status::DEVICE_FAILED`]. If it cannot tell the device from others, there is
/// [`Error::NO_PERMISSION`].
pub const DRIVE: u64 = 34;
/// Device [CONTROL], and which of its zones of registers, below 6. In the lower half of the value, gives a
/// `Memory` that only can be in the space of this process, and as [`OMITTED`]. In the upper half, how many
/// pages it has. The kernel does not use it, so nothing for other calls can be there.
///
/// The zone starts where its address in the configuration says, within the first page: it can be smaller
/// than one. There is nothing in the pages with the table of its interrupts, and a zone that shares a page
/// with another device cannot be used.
pub const GET_REGISTERS: u64 = 35;
/// Device [CONTROL], and which of its interrupts, below [`MAX_INTERRUPTS`]. Gives an `Interrupt`, and there
/// cannot be another for the same one. To wait for it is as to wait for an event. It can end once without
/// any reason, and it says nothing of how many times the device has interrupted: those that come before the
/// program waits again are only one. When nobody has it, the device cannot send it.
///
/// The table of its interrupts is of the kernel. This program only can reach it if it shares a page with
/// other registers and an IOMMU looks at who sends each interrupt, and it must not change it.
pub const LISTEN: u64 = 36;
/// Device [CONTROL], memory [those of the access], offset in it, size, access, and address of a list with
/// 8 bytes for each page. Lets the device use that memory. The access is READ, WRITE or both. In the list,
/// leaves the address of each page for the device, which has nothing to do with any other, and can be another
/// in the next loan of the same page. Gives a `Loan`: until it is closed, the memory exists even if nobody has
/// it. Afterwards, those addresses are of nobody.
pub const LEND: u64 = 37;
/// Device [CONTROL], and which of its ports, as [`built_in::DATA`]. Gives the byte that is there.
pub const READ_PORT: u64 = 38;
/// Device [CONTROL], and which of its ports, byte. With [`Error::NO_PERMISSION`], that would change something
/// that is not of this device.
pub const WRITE_PORT: u64 = 39;

/// Machine [READ], position, address, size up to [`LOG_PIECE`]. Reads the log of the kernel, which only
/// remembers the last part. A position is how many bytes were written before. Gives in the lower 48 bits the
/// position of the first byte that is there now, which is another one if that part is lost, and in the
/// others, how many bytes there are. A character can be cut.
pub const READ_LOG: u64 = 40;

/// The most that [`READ_LOG`] gives, in bytes.
pub const LOG_PIECE: u64 = 1024;

/// Machine [READ], and [`ALL_MEMORY`] or [`FREE_MEMORY`]. Gives how much there is, in bytes.
pub const LOOK_AT_MACHINE: u64 = 41;

/// All that the firmware leaves for the system.
pub const ALL_MEMORY: u64 = 0;
/// What nobody uses now.
pub const FREE_MEMORY: u64 = 1;

/// The highest number.
pub const LAST_CALL: u64 = LOOK_AT_MACHINE;

/// What the first program ends with if the computer has to restart. With 0, there is nothing left to do, and
/// anything else is a failure. All that was running ends with it, so the devices have already stopped.
pub const RESTART: u32 = 1 << 16;

/// Devices that are not on PCI Express, after all the others. They cannot use the memory.
pub mod built_in {
    /// What [`LOOK_AT_DEVICE`](super::LOOK_AT_DEVICE) gives as the one who made them, as in the
    /// configuration of the others. There, nobody has this.
    pub const VENDOR: u16 = 0xffff;
    /// As the model: the screen as the firmware left it. Its first zone of registers has the colors, 4 bytes
    /// for each point. What is written there can be seen, but reading it is very slow. While it has no
    /// driver, and when the kernel fails, the kernel writes there.
    pub const SCREEN: u16 = 1;
    /// The controller of the keyboard that the first PCs had, if there is one. It has two ports and one
    /// interrupt, and it only accepts the commands that are about its two connectors.
    pub const KEYBOARD: u16 = 2;

    /// Where the configuration of the screen says how it is, in points: how many can be seen, and how many
    /// there are from one row to the next one. The last one is a [`PixelFormat`](crate::boot::PixelFormat).
    pub const WIDTH: u64 = 0x40;
    pub const HEIGHT: u64 = 0x44;
    pub const STRIDE: u64 = 0x48;
    pub const FORMAT: u64 = 0x4c;

    /// The ports of the keyboard controller: what comes from the keyboard, and what it is told.
    pub const DATA: u64 = 0;
    /// How the controller is, and what it has to do.
    pub const COMMAND: u64 = 1;
}

/// How many interrupts of a device can be used.
pub const MAX_INTERRUPTS: u64 = 64;

/// How many groups can contain one, besides that of the first program.
pub const MAX_DEPTH: usize = 8;
/// In bytes: what programs have, and what the kernel needs for them. With almost all of it in use, a call
/// can fail even if it needs less than what is left.
pub const MEMORY: u64 = 0;
pub const THREADS: u64 = 1;
/// Now.
pub const USED: u64 = 0;
/// That of the group itself. Those that contain it have others.
pub const LIMIT: u64 = 1;
pub const NO_LIMIT: u64 = u64::MAX;

/// For [`START_THREAD`]: work that nobody is waiting for.
pub const BACKGROUND: u64 = 1;
/// For [`MAP`]: what is written there is only for this space, and from [`CLONE`] on, each copy also
/// has its own. The memory does not change, so WRITE is not needed for it. While nobody writes in a
/// page, there is only one of it, and that is when it can still show what others write in the memory.
///
/// Without memory for another page, whoever writes there ends: see [`Status::OUT_OF_MEMORY`] and
/// [`Reason::MEMORY`].
pub const COPIED: u64 = 1 << 8;
/// For [`MAP`]: the copies of the space have nothing there.
pub const OMITTED: u64 = 2 << 8;
/// For [`MAP`]: the copies of the space have new memory there, full of zeros.
pub const ZEROED: u64 = 3 << 8;
/// For [`CREATE_EVENT`]: it is active until [`CLEAR`], so everybody can see it.
pub const MANUAL: u64 = 1;
/// For [`WAKE`]: the first thread that wakes up. It cannot be a handle.
pub const FIRST_WOKEN: u64 = 2;

pub const NOW: u64 = 0;
pub const NEVER: u64 = u64::MAX;

/// For [`WAIT`]: until something in the list is ready. Only that changes: an event that goes back by
/// itself does. With an empty list, there is only the limit.
pub const ANY: u64 = 0;
/// For [`WAIT`]: until everything is ready at the same instant. Before that, nothing changes. The
/// list cannot be empty, nor have addresses.
pub const ALL: u64 = 1;

/// The longest list for [`WAIT`].
pub const MAX_CONDITIONS: usize = 128;

/// Something to wait for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Condition {
    pub kind: ConditionKind,
    /// [WAIT]. With an address, the thread that makes this one wait, or 0. That one will be as
    /// important as this one, and also as the others that already waited there. It only can be
    /// said if this is the only condition.
    pub handle: Handle,
    /// 0 if there is no address.
    pub address: u64,
    pub value: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct ConditionKind(pub u32);

impl ConditionKind {
    /// Of an event or an interrupt.
    pub const ACTIVE: Self = Self(1);
    /// Of a process, a thread or a group. A group has ended when nothing is left in it.
    pub const ENDED: Self = Self(2);
    /// Of a channel: there is a message, or there will never be one.
    pub const MESSAGE: Self = Self(3);
    /// Of a channel: the other side has room for a message, or is closed.
    pub const ROOM: Self = Self(4);
    /// Of a channel, the other side. Of a reply, whoever called does not wait any more.
    pub const CLOSED: Self = Self(5);
    /// What there is at the address is not the value, or somebody uses [`WAKE`]. The size of the
    /// value is 1, 2, 4 or 8 bytes, and the address must be a multiple of it.
    pub const NOT_SAME_1: Self = Self(6);
    pub const NOT_SAME_2: Self = Self(7);
    pub const NOT_SAME_4: Self = Self(8);
    pub const NOT_SAME_8: Self = Self(9);
}

/// General registers of a program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Registers {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    /// A program only decides on some bits. The rest are ignored.
    pub rflags: u64,
    pub rsp: u64,
}

/// A program that [`ENTER`] runs, while it is stopped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Guest {
    /// After a call, as `SYSCALL` leaves them: it goes on after it.
    pub registers: Registers,
    /// Where the segments start. They must be valid addresses.
    pub fs_base: u64,
    pub gs_base: u64,
    /// What the CPU said of the last [`Reason::FAULT`]: its vector, its error code, and the address
    /// that could not be used, if that was the reason.
    pub vector: u64,
    pub error_code: u64,
    pub fault_address: u64,
}

/// Why a [`Guest`] has stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Reason(pub u64);

impl Reason {
    /// It asks for something with `SYSCALL`.
    pub const CALL: Self = Self(0);
    /// It made a mistake, or it wants its translator to know something.
    pub const FAULT: Self = Self(1);
    /// Somebody used [`INTERRUPT`]. The program had nothing to do with it.
    pub const INTERRUPT: Self = Self(2);
    /// It wanted to write where it can, in a page that it shares with a copy, and there is no memory for
    /// another one. It can go on once there is.
    pub const MEMORY: Self = Self(3);
}

/// Messages that fit in each direction of a channel.
pub const MAX_QUEUED: usize = 64;

/// A message, in the memory of a program. Large things go in a `Memory`.
#[derive(Clone)]
#[repr(C)]
pub struct Letter {
    /// How many bytes and handles it has. When it is received, the other handles are 0, and the
    /// other bytes do not change.
    pub len: u32,
    pub count: u32,
    pub handles: [Handle; Self::MAX_HANDLES],
    pub bytes: [u8; Self::MAX_LEN],
}

impl Letter {
    pub const MAX_LEN: usize = 4096;
    pub const MAX_HANDLES: usize = 16;

    pub const EMPTY: Self =
        Self { len: 0, count: 0, handles: [Handle(0); Self::MAX_HANDLES], bytes: [0; Self::MAX_LEN] };

    /// Changes what it says. It must fit.
    pub fn write(&mut self, bytes: &[u8], handles: &[Handle]) {
        self.bytes[..bytes.len()].copy_from_slice(bytes);
        self.handles[..handles.len()].copy_from_slice(handles);
        (self.len, self.count) = (bytes.len() as u32, handles.len() as u32);
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    pub fn handles(&self) -> &[Handle] {
        &self.handles[..self.count as usize]
    }
}

/// Names an object, but only in the program that received it. No object is 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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
    pub const THREAD: Rights = ANY.and(Rights::CONTROL).and(Rights::WAIT);
    pub const GROUP: Rights = ANY.and(Rights::CONTROL).and(Rights::WAIT);
    pub const EVENT: Rights = ANY.and(Rights::SIGNAL).and(Rights::WAIT);
    pub const CHANNEL: Rights = ANY.and(Rights::READ).and(Rights::WRITE).and(Rights::WAIT);
    pub const MACHINE: Rights = ANY.and(Rights::READ).and(Rights::WRITE).and(Rights::CONTROL);
    pub const DEVICE: Rights = ANY.and(Rights::READ).and(Rights::CONTROL);
    // What comes from a device is only for its driver.
    pub const REGISTERS: Rights = Rights::READ.and(Rights::WRITE);
    pub const INTERRUPT: Rights = Rights::WAIT;
    pub const LOAN: Rights = Rights::NONE;
    /// There can only be one.
    pub const REPLY: Rights = Rights::SEND.and(Rights::WRITE).and(Rights::WAIT);
}

/// How a process, a thread or a group is doing: why it ended in the upper half, and a detail in the lower.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Status(pub u64);

impl Status {
    pub const NOT_ENDED: Self = Self(0);
    /// Threads and groups never say anything else.
    pub const ENDED: Self = Self::exited(0);
    pub const KILLED: Self = Self(3 << 32);
    /// It wrote in a page that it shared with a copy, and there was no memory for another one.
    pub const OUT_OF_MEMORY: Self = Self(4 << 32);
    /// One of the devices that it drives tried something that it cannot do, as using a memory that it was
    /// not lent. See [`DRIVE`].
    pub const DEVICE_FAILED: Self = Self(5 << 32);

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
    /// There is none left for programs, or for the group, or this one has too many handles.
    pub const OUT_OF_MEMORY: Self = Self(7);
    /// The process or the group has ended, or is about to.
    pub const ENDED: Self = Self(8);
    /// It was not ready before the limit.
    pub const TIMED_OUT: Self = Self(9);
    /// Somebody interrupted this thread.
    pub const INTERRUPTED: Self = Self(10);
    /// There cannot be more: messages in the channel, threads in the group, or groups that contain it.
    pub const FULL: Self = Self(11);
    /// The other side of the channel is closed, or there will be no answer, or nobody wants it.
    pub const CLOSED: Self = Self(12);
    /// The value at the address is another one.
    pub const CHANGED: Self = Self(13);
    /// Another process drives the device, or did a moment ago, or there already is one for that interrupt.
    pub const IN_USE: Self = Self(14);
    /// The device does not answer.
    pub const GONE: Self = Self(15);
}
