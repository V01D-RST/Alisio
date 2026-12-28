//! Kernel log output: the serial port and the screen, whichever exist, and a copy in RAM
//! that survives a restart.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use alisio_abi::boot::{DIRECT_MAP_BASE, FRAMEBUFFER_BASE, Framebuffer, PhysSlice};
use alisio_abi::crash_log::CrashLog;
use alisio_arch::cpu;
use alisio_arch::port::CpuPorts;
use alisio_arch::serial::{COM1, Uart};
use alisio_kcore::terminal::{Canvas, Cell, Color, Style, Terminal};

use crate::lock::Lock;

static SERIAL_PRESENT: AtomicBool = AtomicBool::new(false);
pub static SCREEN: Lock<Option<Terminal<'static, Screen>>> = Lock::new(None);

/// The copy for the loader.
static SAVED_LOG: Lock<Option<CrashLog<'static>>> = Lock::new(None);

fn serial() -> Uart<CpuPorts> {
    // SAFETY: the kernel runs in ring 0 and nothing else drives COM1.
    Uart::new(COM1, unsafe { CpuPorts::new() })
}

pub fn init() {
    // The target laptops have no serial port; they only get the screen.
    SERIAL_PRESENT.store(serial().init().is_ok(), Ordering::Relaxed);
}

/// Keeps a copy of the log there from now on.
///
/// # Safety
/// Must be called only once, with the memory that the loader reserved for this.
pub unsafe fn save_log_in(memory: PhysSlice) {
    if memory.len > 0
        && let Some(mut log) = SAVED_LOG.try_lock()
    {
        let start = (DIRECT_MAP_BASE + memory.addr) as *mut u8;
        // SAFETY: RAM in the direct map, for this use only, and this runs once.
        *log = CrashLog::new(unsafe { core::slice::from_raw_parts_mut(start, memory.len as usize) });
    }
}

/// Closes the copy of the log, as the report of a crash. Returns whether there was one.
pub fn seal_log() -> bool {
    let Some(log) = SAVED_LOG.try_lock().and_then(|mut log| log.take()) else { return false };
    log.seal();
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
        let terminal = Terminal::new(Screen(framebuffer), unsafe { &mut *cells });
        if let Some(mut screen) = SCREEN.try_lock() {
            *screen = terminal;
        }
    }
}

/// Makes what follows stand out, and possible even if the log was being written.
///
/// # Safety
/// What was running must never continue.
pub unsafe fn begin_report() {
    // SAFETY: promised by the caller. A half-finished write leaves, at worst, a wrong
    // character on screen: indices are checked on every use.
    // `CrashLog` only counts what is completely written.
    unsafe {
        SCREEN.break_open();
        SAVED_LOG.break_open();
    }
    if let Some(screen) = &mut *SCREEN.try_lock().expect("just opened") {
        screen.set_style(Style::Alert);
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
        if let Some(mut log) = SAVED_LOG.try_lock()
            && let Some(log) = &mut *log
        {
            log.append(text.as_bytes());
        }
        // Busy only if this interrupted another message; then the serial port has to do.
        if let Some(mut screen) = SCREEN.try_lock()
            && let Some(terminal) = &mut *screen
        {
            terminal.write_str(text)?;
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
