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

//! Kernel log output: the serial port and the screen, whichever exist, and a copy in RAM. That one
//! survives a restart, if the firmware does not mind, and goes to the screen as QR codes, in case it
//! does.

use core::fmt::{self, Write};
use core::ops::Range;

use alisio_abi::boot::{DIRECT_MAP_BASE, FRAMEBUFFER_BASE, Framebuffer, PhysSlice};
use alisio_abi::crash_log::{self, COPIES, CrashLog, Reason, SIZE};
use alisio_arch::cpu;
use alisio_arch::port::CpuPorts;
use alisio_arch::serial::{COM1, Uart};
use alisio_kcore::log_codes;
use alisio_kcore::qr::Code;
use alisio_text::terminal::{Canvas, Cell, Color, Style, Terminal};

use crate::lock::Lock;

/// Held during a whole message, so that those of different CPUs do not mix.
pub static CONSOLE: Lock<Console> = Lock::new(Console {
    serial: None,
    log: None,
    sealed: None,
    places: [PhysSlice::EMPTY; COPIES],
    screen: None,
});

/// Where messages go: those of these that exist.
pub struct Console {
    serial: Option<Uart<CpuPorts>>,
    log: Option<CrashLog<'static>>,
    /// The same after it ends.
    sealed: Option<&'static [u8]>,
    /// Where the loader looks for the log.
    places: [PhysSlice; COPIES],
    screen: Option<Terminal<'static, Screen>>,
}

pub fn init() {
    // SAFETY: the kernel runs in ring 0 and nothing else drives COM1.
    let serial = Uart::new(COM1, unsafe { CpuPorts::new() });
    // The target laptops have no serial port; they only get the screen.
    CONSOLE.lock().serial = serial.init().is_ok().then_some(serial);
}

/// Keeps a copy of the log from now on, which will end in those places.
///
/// # Safety
/// Must be called only once, with the memory that the loader reserved for this.
pub unsafe fn keep_log(places: [PhysSlice; COPIES]) {
    static mut LOG: [u8; SIZE] = [0; SIZE];
    let memory = &raw mut LOG;
    let mut console = CONSOLE.lock();
    // SAFETY: this runs once, so there is no other reference.
    console.log = CrashLog::new(unsafe { &mut *memory });
    console.places = places;
}

/// See [`CrashLog::read`]. After [`seal_log`] there is nothing.
pub fn read_log(from: u64, place: &mut [u8]) -> Range<u64> {
    CONSOLE.lock().log.as_ref().map_or(0..0, |log| log.read(from, place))
}

/// Closes the copy of the log, for the loader to save it. Returns whether it will find it, if the
/// memory survives.
pub fn seal_log(reason: Reason) -> bool {
    let mut console = CONSOLE.lock();
    let Some(log) = console.log.take() else { return false };
    let log = log.seal(reason);
    console.sealed = Some(log);
    let places = console.places.iter().filter(|place| place.len as usize >= log.len());
    let copies = places.map(|place| {
        let start = (DIRECT_MAP_BASE + place.addr) as *mut u8;
        // SAFETY: RAM in the direct map that the loader reserved for this, with room.
        unsafe { core::ptr::copy_nonoverlapping(log.as_ptr(), start, log.len()) };
    });
    let saved = copies.count() > 0;
    cpu::write_back_caches();
    saved
}

/// Fills the screen with the whole log as QR codes, after [`seal_log`], except the last messages in the
/// current style, `rows` at most. Returns whether there is room for any.
pub fn show_codes(rows: usize) -> bool {
    /// What the user has to know after this.
    const ROWS_FOR_MORE: usize = 6;
    /// Large for a stack.
    static CODE: Lock<Code> = Lock::new(Code::EMPTY);
    let mut console = CONSOLE.lock();
    let Some(log) = console.sealed.and_then(crash_log::sealed) else { return false };
    let Some(screen) = &mut console.screen else { return false };
    #[cfg(feature = "qemu")]
    crate::selftest::break_codes();
    let top = screen.make_room(screen.rows_in_style().min(rows), ROWS_FOR_MORE);
    log_codes::show(screen.canvas(), top, log.text, &mut CODE.lock())
}

/// Clears the screen and shows the log there from now on.
///
/// # Safety
/// Must be called only once, with the framebuffer that the loader mapped.
pub unsafe fn attach_screen(framebuffer: Framebuffer) {
    /// Room for 106 columns of 27-pixel letters on a 4K screen turned sideways.
    static mut CELLS: [Cell; 2 * 16 * 1024] = [Cell::UNUSED; 2 * 16 * 1024];
    if framebuffer.is_usable() {
        let cells = &raw mut CELLS;
        // SAFETY: this runs once, so there is no other reference.
        CONSOLE.lock().screen = Terminal::new(Screen(framebuffer), unsafe { &mut *cells });
    }
}

/// A program draws there from here on. What the kernel says goes only to the other places, though it can be
/// seen after [`take_screen_back`].
pub fn leave_screen() {
    if let Some(screen) = &mut CONSOLE.lock().screen {
        screen.hide();
    }
}

/// Nobody else draws there any more.
pub fn take_screen_back() {
    if let Some(screen) = &mut CONSOLE.lock().screen {
        screen.show();
    }
}

/// Makes the last messages possible even if the log was being written, in the style that they need, and
/// whoever has the screen.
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
        screen.show();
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
        if let Some(log) = &mut self.log {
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
