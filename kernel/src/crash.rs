//! The end of the road: says what went wrong and stops.

use core::fmt;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use alisio_abi::qemu::EXIT_FAILURE;
use alisio_arch::exceptions::{Frame, Handler, Idt};
use alisio_arch::machine_check;
use alisio_arch::segments::CpuTables;
use alisio_arch::{cpu, qemu};
use alisio_kcore::exception::Exception;

use crate::console::{self, println};
use crate::{interrupts, restart, stack};

/// From here on, a CPU exception ends in a report instead of a silent reset.
///
/// # Safety
/// Must be called only once, by the boot CPU, on the boot stack.
pub unsafe fn catch_exceptions() {
    static mut TABLES: CpuTables = CpuTables::EMPTY;
    static mut IDT: Idt = Idt::EMPTY;
    let (tables, idt) = (&raw mut TABLES, &raw mut IDT);
    // SAFETY: this runs once, so these are the only references. The stacks come from the
    // linker script and have no other use.
    unsafe {
        (*tables).load(stack::emergency_tops());
        (*idt).load::<Report>();
    }
}

struct Report;

impl Handler for Report {
    fn exception(frame: &Frame, fault_address: u64) -> ! {
        let &Frame { vector, error_code, .. } = frame;
        let cause = Exception { vector, error_code, fault_address, stack_guard: stack::guard_page() };
        stop(format_args!("{cause}\n{HardwareErrors}{frame}"))
    }

    fn interrupt(vector: u8) {
        interrupts::handle(vector);
    }
}

/// What the hardware itself has found wrong: it may explain other failures too.
struct HardwareErrors;

impl fmt::Display for HardwareErrors {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        machine_check::errors().try_for_each(|error| writeln!(f, "hardware error: {error}"))
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    stop(format_args!("{info}"))
}

fn stop(report: fmt::Arguments) -> ! {
    static REPORTING: AtomicBool = AtomicBool::new(false);
    cpu::disable_interrupts();
    // A second failure while reporting the first one must not recurse.
    if !REPORTING.swap(true, Ordering::Relaxed) {
        // SAFETY: this function does not return, so the interrupted code never continues.
        unsafe { console::begin_report() };
        println!("KERNEL PANIC: {report}");
        // What follows is for the user, not for the report.
        let sealed = console::seal_log();
        println!("Take a photo of this screen to report the problem.");
        if let Some(restart) = restart::prepared().filter(|_| sealed) {
            // The firmware may prefer another disk, and we do not write its variables.
            println!("The computer restarts in {} s.", restart.delay_s);
            println!("Start it from the USB drive again, and this report will be saved there.");
            qemu::exit(EXIT_FAILURE);
            restart.after_delay();
            println!("It did not restart.");
        }
        println!("Hold the power button for 10 seconds to turn the computer off.");
    }
    qemu::exit(EXIT_FAILURE);
    cpu::halt_forever()
}
