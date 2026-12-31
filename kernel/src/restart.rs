//! Restarting the computer: because somebody asks for it, or so that the loader can save the log.

use alisio_arch::port::{CpuPorts, PortIo};
use alisio_kcore::acpi::ResetRegister;

use crate::console::println;
use crate::once::Once;
use crate::time::AcpiClock;

static RESTART: Once<Restart> = Once::new();

/// How this computer restarts, and how long to wait before.
#[derive(Clone, Copy)]
pub struct Restart {
    pub reset: ResetRegister,
    pub clock: AcpiClock,
    pub delay_s: u32,
}

/// Says how to restart when the time comes.
pub fn prepare(restart: Restart) {
    RESTART.set(restart);
}

pub fn prepared() -> Option<&'static Restart> {
    RESTART.get()
}

/// Nothing can be running. Only returns if the computer cannot do it, or if it does not obey.
pub fn now() {
    match prepared() {
        Some(restart) => {
            restart.obey();
            println!("The computer did not restart.");
        }
        None => println!("This computer cannot restart itself."),
    }
}

impl Restart {
    /// Waits and restarts. Only returns if the computer did not obey.
    pub fn after_delay(&self) {
        self.clock.wait(self.delay_s);
        self.obey();
    }

    fn obey(&self) {
        for value in self.reset.values() {
            // SAFETY: ring 0, and the firmware says that this is what this port is for.
            unsafe { CpuPorts::new() }.write_u8(self.reset.port, value);
            self.clock.wait(2);
        }
    }
}
