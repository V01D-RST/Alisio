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

//! The end of the road: says what went wrong and stops, or restarts for the loader to save the log.

use core::fmt;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alisio_abi::crash_log::Reason;
use alisio_abi::qemu::EXIT_FAILURE;
use alisio_arch::exceptions::{Frame, Handler, Idt};
use alisio_arch::gateway::Gateway;
use alisio_arch::machine_check;
use alisio_arch::{cpu, qemu};
use alisio_kcore::exception::Exception;
use alisio_text::terminal::Style;

use crate::console::{self, println};
use crate::cpus::{self, PerCpu};
use crate::interrupts;
use crate::once::Once;
use crate::process::Ending;
use crate::restart::{self, Restart};
use crate::stack::Stacks;
use crate::{COMMIT, NAME, VERSION};

/// The CPU that is reporting a crash, or [`NOBODY`].
static REPORTER: AtomicUsize = AtomicUsize::new(NOBODY);
const NOBODY: usize = usize::MAX;
/// All that is left to do is for the user: the loader can already save the log.
static LOG_IS_SAFE: AtomicBool = AtomicBool::new(false);

/// From here on, a CPU exception ends in a report instead of a silent reset.
///
/// # Safety
/// Must be called only once, by the first CPU, on its stack, before anything else.
pub unsafe fn catch_exceptions() {
    static mut GATEWAY: Gateway = Gateway::EMPTY;
    static FIRST_CPU: Once<PerCpu> = Once::new();
    let gateway = &raw mut GATEWAY;
    // SAFETY: this runs once, so this is the only reference to the gateway.
    unsafe {
        let first = FIRST_CPU.set(PerCpu::new(0, 0, Stacks::of_first_cpu()));
        catch_exceptions_here(first, &mut *gateway);
    }
}

static IDT: Once<Idt> = Once::new();

/// Prepares the CPU that calls it for exceptions, and gives it its own data.
///
/// # Safety
/// Only once in each CPU, before anything else. `cpu` must be for this one only, and its
/// stacks must be mapped.
pub unsafe fn catch_exceptions_here(cpu: &'static PerCpu, gateway: &'static mut Gateway) {
    let idt = IDT.get().unwrap_or_else(|| IDT.set(Idt::new::<Report>()));
    cpu.gateway.store((&raw const *gateway) as u64, Ordering::Relaxed);
    // SAFETY: promised by the caller. The data of the CPU is there for good.
    unsafe {
        gateway.load((&raw const *cpu) as u64, cpu.stacks.emergency_tops());
        idt.load();
    }
}

/// The page that says where the entry points are.
pub fn interrupt_descriptors() -> u64 {
    IDT.get().map_or(0, |idt| (&raw const *idt) as u64)
}

struct Report;

impl Handler for Report {
    fn exception(frame: &Frame, fault_address: u64) -> ! {
        let &Frame { vector, error_code, .. } = frame;
        let stack_guard = cpus::current().stack_guard();
        let cause = Exception { vector, error_code, fault_address, stack_guard };
        #[cfg(feature = "qemu")]
        crate::selftest::stuck::remember(frame);
        let place = if frame.is_from_program() { ", while a program was running" } else { "" };
        crash(KERNEL, format_args!("{cause}{place}\n{HardwareErrors}{frame}"))
    }

    fn interrupt(vector: u8) {
        interrupts::handle(vector);
    }
}

/// What the hardware itself has found wrong: it may explain other failures too.
struct HardwareErrors;

impl fmt::Display for HardwareErrors {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let this = cpus::current().number;
        let all = || machine_check::errors().map(|error| (this, error)).chain(cpus::hardware_errors());
        for (i, (cpu, error)) in all().enumerate() {
            // Several cores can see the same one.
            if !all().take(i).any(|(_, earlier)| earlier == error) {
                writeln!(f, "hardware error on CPU {cpu}: {error}")?;
            }
        }
        Ok(())
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    crash(KERNEL, format_args!("{info}"))
}

/// Without the first program there is nobody to start others or to look after them, so this is as serious
/// as a failure of the kernel (docs/adr/0013).
pub fn first_program_ended(ending: &Ending) -> ! {
    crash("ALISIO CANNOT GO ON", format_args!("its first program {ending}"))
}

const KERNEL: &str = "KERNEL PANIC";

fn crash(what: &str, report: fmt::Arguments) -> ! {
    stop(|| {
        // SAFETY: neither this function nor the others that were running continue.
        unsafe { console::begin_report(Style::Alert) };
        println!("{what}: {report}");
        // A photo may only have this.
        println!("on CPU {}, in {NAME} {VERSION} ({COMMIT})", cpus::current().number);
        #[cfg(feature = "qemu")]
        // SAFETY: as above.
        unsafe {
            crate::selftest::stuck::tell();
        }
        // What follows is for the user, not for the report.
        let restart = finish_log(Reason::Crash, 20);
        println!("Take a photo of this screen to report the problem.");
        restart
    })
}

/// Ends as after a crash, so that the user gets the log.
pub fn end_with_log(reason: Reason) -> ! {
    stop(|| {
        // SAFETY: as above.
        unsafe { console::begin_report(Style::Normal) };
        finish_log(reason, 10)
    })
}

/// Shows the log as QR codes, below the last `rows` that it had, and leaves it for the loader. Returns
/// how to restart, if the loader can save it.
fn finish_log(reason: Reason, rows: usize) -> Option<&'static Restart> {
    let saved = console::seal_log(reason);
    LOG_IS_SAFE.store(saved, Ordering::Relaxed);
    if console::show_codes(rows) {
        println!("The codes below have the whole log: scan each one with a phone.");
    }
    restart::prepared().filter(|_| saved)
}

/// Whether the other CPUs have been told to stop. What they were doing stays half done.
pub fn is_being_reported() -> bool {
    REPORTER.load(Ordering::Relaxed) != NOBODY
}

/// Stops all the CPUs, lets `tell` say why, and restarts the computer if it returns how.
fn stop(tell: impl FnOnce() -> Option<&'static Restart>) -> ! {
    cpu::disable_interrupts();
    let this = cpus::current().number;
    match REPORTER.compare_exchange(NOBODY, this, Ordering::SeqCst, Ordering::SeqCst) {
        Ok(_) => {
            cpus::stop_others();
            end(tell());
        }
        // This is also how the others obey: they receive an NMI.
        Err(reporter) if reporter != this => cpus::stand_aside(),
        // A second failure, and it would happen again if this did the same again.
        Err(_) if LOG_IS_SAFE.swap(false, Ordering::Relaxed) => {
            // SAFETY: what was running on this CPU does not continue, and the others have stopped.
            unsafe { console::begin_report(Style::Alert) };
            println!("The rest of the report failed too.");
            end(restart::prepared());
        }
        Err(_) => (),
    }
    qemu::exit(EXIT_FAILURE);
    cpu::halt_forever()
}

fn end(restart: Option<&Restart>) {
    if let Some(restart) = restart {
        // The firmware may prefer another disk, and we do not write its variables.
        println!("The computer restarts in {} s.", restart.delay_s);
        println!("Start it from the USB drive again, and this will be saved there.");
        qemu::exit(EXIT_FAILURE);
        restart.after_delay();
        println!("It did not restart.");
    }
    println!("Hold the power button for 10 seconds to turn the computer off.");
}
