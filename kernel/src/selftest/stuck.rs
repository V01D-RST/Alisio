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

//! What the computer was doing, for when a test ends because nothing happens any more. Whoever watches the test
//! leaves a note and sends an NMI, and then the report also has this: each CPU and each thread, with the functions
//! that led there.

use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_arch::cpu;
use alisio_arch::exceptions::Frame;
use alisio_arch::port::CpuPorts;
use alisio_arch::serial::{COM1, Uart};

use crate::console::println;
use crate::cpus::{self, PerCpu};
use crate::memory::{direct_map, kernel_root};
use crate::{threads, time};

/// In the serial port. `xtask/src/qemu.rs` leaves it there before the NMI, because others can come.
const NOTE: u8 = 0x57;

/// Whether somebody wants to know it.
static IS_ASKED: AtomicBool = AtomicBool::new(false);

/// Keeps what this CPU was doing when it was interrupted for good.
pub fn remember(frame: &Frame) {
    const NMI: u64 = 2;
    let now = [frame.rip, frame.rbp, time::timer_here()];
    cpus::current()
        .interrupted
        .iter()
        .zip(now)
        .for_each(|(place, value)| place.store(value, Ordering::Relaxed));
    // SAFETY: ring 0, and reading this has no effects.
    let serial = Uart::new(COM1, unsafe { CpuPorts::new() });
    IS_ASKED.fetch_or(frame.vector == NMI && serial.note() == NOTE, Ordering::Relaxed);
}

/// If somebody has asked for it.
///
/// # Safety
/// The other CPUs must have stopped, and this one must not go on afterwards.
pub unsafe fn tell() {
    if !IS_ASKED.load(Ordering::Relaxed) {
        return;
    }
    let now = cpu::timestamp();
    for cpu in cpus::all() {
        let PerCpu { number, forget_asked, forget_done, interrupted, .. } = cpu;
        let [place, frame, timer] = interrupted.each_ref().map(|it| it.load(Ordering::Relaxed));
        let [asked, done] = [forget_asked, forget_done].map(|count| count.load(Ordering::Relaxed));
        println!("CPU {number}, asked to forget {asked} times, done {done}:{}", Trace { place, frame });
        // SAFETY: promised by the caller.
        unsafe {
            threads::tell(*number, |alarm| {
                let left = alarm.map(|alarm| (alarm > now, time::microseconds(alarm.abs_diff(now))));
                println!("  its timer says {timer:#x}, and it is {now:#x}");
                match left {
                    None => println!("  without an alarm"),
                    Some((true, left)) => println!("  with an alarm in {left} us"),
                    Some((false, late)) => println!("  with an alarm {late} us ago"),
                }
            });
        }
    }
}

/// The functions that led to a place, from the last one.
pub struct Trace {
    pub place: u64,
    /// Where there is the one of whoever called that function, and then where it goes on.
    pub frame: u64,
}

impl fmt::Display for Trace {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        const MOST: usize = 24;
        write!(f, " {:016x}", self.place)?;
        let next = |frame: &u64| read(*frame);
        for frame in core::iter::successors(Some(self.frame), next).take(MOST) {
            let Some(place) = frame.checked_add(8).and_then(read) else { break };
            write!(f, " {place:016x}")?;
        }
        Ok(())
    }
}

/// What the kernel has there, if it can be read.
pub fn read(address: u64) -> Option<u64> {
    const KERNEL: u64 = 1 << 63;
    if address < KERNEL || !address.is_multiple_of(8) {
        return None;
    }
    // SAFETY: these tables are always there, and nobody is running who could change them.
    let page = unsafe { alisio_paging::find(kernel_root(), direct_map, address) }?;
    // SAFETY: it is there, and it is enough room for this, because the address is aligned.
    (page.size >= PAGE_SIZE).then(|| unsafe { (address as *const u64).read_volatile() })
}
