//! The end of the road: says what went wrong and stops.

use core::fmt;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use alisio_abi::qemu::EXIT_FAILURE;
use alisio_arch::exceptions::{Frame, Handler, Idt};
use alisio_arch::segments::CpuTables;
use alisio_arch::{cpu, qemu};
use alisio_kcore::exception::Exception;

use crate::console::{self, println};
use crate::stack;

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
    fn handle(frame: &Frame, fault_address: u64) -> ! {
        let &Frame { vector, error_code, .. } = frame;
        let cause = Exception { vector, error_code, fault_address, stack_guard: stack::guard_page() };
        stop(format_args!("{cause}\n{frame}"))
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    stop(format_args!("{info}"))
}

fn stop(report: fmt::Arguments) -> ! {
    static REPORTING: AtomicBool = AtomicBool::new(false);
    // A second failure while reporting the first one must not recurse.
    if !REPORTING.swap(true, Ordering::Relaxed) {
        // SAFETY: this function does not return, so the interrupted code never continues.
        unsafe { console::begin_report() };
        println!("KERNEL PANIC: {report}");
        println!("Take a photo of this screen to report the problem.");
        println!("Hold the power button for 10 seconds to turn the computer off.");
    }
    qemu::exit(EXIT_FAILURE);
    cpu::halt_forever()
}
