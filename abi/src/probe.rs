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

//! Contract between the tests of the kernel and `user/src/bin/probe.rs`, the program that they
//! run instead of the first one: what it does depends on the number that it starts with. The
//! lowest [`DETAIL_SHIFT`] bits choose, and the rest are a detail.

use core::ops::Range;

pub const DETAIL_SHIFT: u32 = 8;

/// Says hello, and ends with the detail as its code.
pub const HELLO: u64 = 0;
/// Makes calls with mistakes, and checks what the kernel answers. Ends with 0 if all is right,
/// like those below.
pub const CALLS: u64 = 1;
/// Checks for a while that its registers do not change by themselves. The detail makes them
/// different from those of other programs.
pub const REGISTERS: u64 = 2;
/// Lets the kernel in while its stack pointer is not that of a stack.
pub const STACKS: u64 = 3;
/// Asks for something from outside the machine, and never ends.
pub const HARDWARE: u64 = 4;
/// Uses objects well and badly, by itself and with other processes.
pub const OBJECTS: u64 = 5;
/// Makes thousands of calls with numbers that are right, almost right or anything, and checks
/// that each one only does what it can. The detail is the seed.
pub const RANDOM: u64 = 6;
/// Keeps all the memory that it can get. The detail is how many do the same at once: each one
/// adds 1 to the number at [`HOARDERS`], which they share, when it is ready to start and when it
/// has finished.
pub const HOARD: u64 = 7;
pub const HOARDERS: u64 = 0x1234_5000;
/// Several threads make calls with the same objects at once, until somebody ends it. The detail
/// is the seed.
pub const STORM: u64 = 9;
/// Has as many handles as it can, and still nothing is lost.
pub const FULL: u64 = 10;
/// A thread uses memory at [`REMOVED`] while another one removes it, so it must end in a page
/// fault. If it ends with a code, the thread could still use it.
/// With a detail that is not 0, what is there is of a program that the first thread runs.
pub const REMOVE: u64 = 8;
pub const REMOVED: u64 = 0x1234_5000;

/// Waits for events, for words of memory, and for others to end.
pub const WAITS: u64 = 11;
/// Sends messages to itself and to other processes, and answers them.
pub const MESSAGES: u64 = 12;
/// Many threads wait for each other in every way. If any of them is not told about something, it
/// waits until it gives up, and that is a mistake. The detail is the seed.
pub const LOAD: u64 = 13;
/// Checks who has the CPU while something important waits for something that is not. The detail is
/// how many CPUs it has to keep busy.
pub const LOANS: u64 = 14;
/// Waits until somebody ends it: for nothing, if the detail is 0, or for an answer.
pub const WAIT_FOR_EVER: u64 = 15;

/// Starts other programs, which fail in every way while they answer it, and puts others in their
/// place. The detail is the seed. If it is 0, it only starts some and leaves them alone.
pub const FAILURES: u64 = 16;

/// Runs programs of another system, with code that only knows how to do a few things.
pub const GUESTS: u64 = 17;
/// Makes copies of a space, and checks what each one has.
pub const CLONES: u64 = 18;

/// Starts programs in groups, some of which want everything, and closes them.
pub const GROUPS: u64 = 19;

/// Starts services that fail and clients that lie, and looks after them. With 1 as detail, those that fail
/// are so many that another one has too much to look at. With 2, those that fail are not there at the end.
/// With 3, they are those of the console, and somebody has to type. With 4, those fail too.
/// With 5, some of them start others. With 6, one asks `init` for things. With 7, one finds devices. With 8,
/// one drives a USB keyboard, and somebody has to type. With 9, one drives a USB disk. With 10, only this one
/// says something.
pub const SERVICES: u64 = 20;

/// Starts drivers that fail in every way, one after another, for the same devices. With 1 as detail, one
/// of those devices does not stop when it has to. With 2, they are services, and others use them. With 3,
/// those drivers do anything, from many threads at once.
/// With 4, their devices try what they cannot do, and with 5, that happens to services: both need an IOMMU.
/// With 6, one of those devices does not stop, but an IOMMU contains it. With 7, one of them always needs
/// [`NEEDED_BY_DEVICE`]. With 8, the IOMMU cannot tell one from others. With 9, they are the screen and the
/// keyboard, and somebody has to type. With 10, a program draws until the kernel fails.
pub const DEVICES: u64 = 21;

/// Memory of the firmware of a PC, that in QEMU can be read.
pub const NEEDED_BY_DEVICE: Range<u64> = 0xe_0000..0xf_0000;

/// From here on, what the program does when it is a child of itself.
pub const CHILDREN: u64 = 100;
