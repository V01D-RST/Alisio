//! Kernel log output. Only the serial port for now.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use alisio_arch::port::CpuPorts;
use alisio_arch::serial::{COM1, Uart};

static SERIAL_PRESENT: AtomicBool = AtomicBool::new(false);

fn serial() -> Uart<CpuPorts> {
    // SAFETY: the kernel runs in ring 0 and nothing else drives COM1.
    Uart::new(COM1, unsafe { CpuPorts::new() })
}

pub fn init() {
    // The target laptops have no serial port; the log is then dropped.
    SERIAL_PRESENT.store(serial().init().is_ok(), Ordering::Relaxed);
}

struct Console;

impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if SERIAL_PRESENT.load(Ordering::Relaxed) {
            let serial = serial();
            for byte in text.bytes() {
                if byte == b'\n' {
                    serial.send(b'\r');
                }
                serial.send(byte);
            }
        }
        Ok(())
    }
}

pub fn print(args: fmt::Arguments) {
    let _ = Console.write_fmt(args); // never fails
}

macro_rules! println {
    ($($arg:tt)*) => { $crate::console::print(format_args!("{}\n", format_args!($($arg)*))) };
}
pub(crate) use println;
