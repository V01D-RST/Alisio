//! Kernel log output: the serial port and the screen, whichever exist, and a copy in RAM
//! that survives a restart.

use core::fmt::{self, Write};

use alisio_abi::boot::{DIRECT_MAP_BASE, FRAMEBUFFER_BASE, Framebuffer, PhysSlice};
use alisio_abi::crash_log::{CrashLog, Reason};
use alisio_arch::cpu;
use alisio_arch::port::CpuPorts;
use alisio_arch::serial::{COM1, Uart};
use alisio_kcore::terminal::{Canvas, Cell, Color, Style, Terminal};

use crate::lock::Lock;

/// Held during a whole message, so that those of different CPUs do not mix.
pub static CONSOLE: Lock<Console> = Lock::new(Console { serial: None, saved_log: None, screen: None });

/// Where messages go: those of these that exist.
pub struct Console {
    serial: Option<Uart<CpuPorts>>,
    /// The copy for the loader.
    saved_log: Option<CrashLog<'static>>,
    screen: Option<Terminal<'static, Screen>>,
}

pub fn init() {
    // SAFETY: the kernel runs in ring 0 and nothing else drives COM1.
    let serial = Uart::new(COM1, unsafe { CpuPorts::new() });
    // The target laptops have no serial port; they only get the screen.
    CONSOLE.lock().serial = serial.init().is_ok().then_some(serial);
}

/// Keeps a copy of the log there from now on.
///
/// # Safety
/// Must be called only once, with the memory that the loader reserved for this.
pub unsafe fn save_log_in(memory: PhysSlice) {
    if memory.len > 0 {
        let start = (DIRECT_MAP_BASE + memory.addr) as *mut u8;
        // SAFETY: RAM in the direct map, for this use only, and this runs once.
        let memory = unsafe { core::slice::from_raw_parts_mut(start, memory.len as usize) };
        CONSOLE.lock().saved_log = CrashLog::new(memory);
    }
}

/// Closes the copy of the log, for the loader to save it. Returns whether there was one.
pub fn seal_log(reason: Reason) -> bool {
    let Some(log) = CONSOLE.lock().saved_log.take() else { return false };
    log.seal(reason);
    cpu::write_back_caches();
    true
}

/// Clears the screen and shows the log there from now on.
///
/// # Safety
/// Must be called only once, with the framebuffer that the loader mapped.
pub unsafe fn attach_screen(framebuffer: Framebuffer) {
    /// Room for 106 columns of 27-pixel letters on a 4K screen turned sideways.
    static mut CELLS: [Cell; 16 * 1024] = [Cell::UNUSED; 16 * 1024];
    if framebuffer.is_usable() {
        let cells = &raw mut CELLS;
        // SAFETY: this runs once, so there is no other reference.
        CONSOLE.lock().screen = Terminal::new(Screen(framebuffer), unsafe { &mut *cells });
    }
}

/// Makes the last messages possible even if the log was being written, in the style that they need.
///
/// # Safety
/// What was running, on any CPU, must never continue.
pub unsafe fn begin_report(style: Style) {
    // SAFETY: promised by the caller. A half-finished write leaves, at worst, a wrong
    // character on screen: indices are checked on every use.
    // `CrashLog` only counts what is completely written.
    if unsafe { CONSOLE.break_open() } {
        println!(); // after a message that was cut
    }
    if let Some(screen) = &mut CONSOLE.lock().screen {
        screen.set_style(style);
    }
}

/// The framebuffer, already mapped at [`FRAMEBUFFER_BASE`].
pub struct Screen(Framebuffer);

impl Canvas for Screen {
    fn size(&self) -> (usize, usize) {
        (self.0.width as usize, self.0.height as usize)
    }

    fn write_row(&mut self, x: usize, y: usize, pixels: &[Color]) {
        let (width, height) = self.size();
        assert!(y < height && x + pixels.len() <= width);
        let row = (FRAMEBUFFER_BASE as *mut u32).wrapping_add(y * self.0.stride as usize + x);
        for (i, &Color(color)) in pixels.iter().enumerate() {
            // SAFETY: inside the framebuffer, as checked above, which is mapped for good
            // and only accessed here. Volatile because the display reads it.
            unsafe { row.add(i).write_volatile(self.0.format.encode(color)) };
        }
    }
}

impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if let Some(serial) = &self.serial {
            for byte in text.bytes() {
                if byte == b'\n' {
                    serial.send(b'\r');
                }
                serial.send(byte);
            }
        }
        if let Some(log) = &mut self.saved_log {
            log.append(text.as_bytes());
        }
        self.screen.as_mut().map_or(Ok(()), |screen| screen.write_str(text))
    }
}

/// What is shown must not print anything by itself: it would wait for itself.
pub fn print(args: fmt::Arguments) {
    let _ = CONSOLE.lock().write_fmt(args); // never fails
}

macro_rules! println {
    () => { $crate::console::print(format_args!("\n")) };
    ($($arg:tt)*) => { $crate::console::print(format_args!("{}\n", format_args!($($arg)*))) };
}
pub(crate) use println;
