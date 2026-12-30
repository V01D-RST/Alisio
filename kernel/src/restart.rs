//! Restarting the computer after a crash, so that the loader can save the report.

use alisio_arch::port::{CpuPorts, PortIo};
use alisio_kcore::acpi::ResetRegister;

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

/// Says how to restart after a crash.
pub fn prepare(restart: Restart) {
    RESTART.set(restart);
}

pub fn prepared() -> Option<&'static Restart> {
    RESTART.get()
}

impl Restart {
    /// Waits and restarts. Only returns if the computer did not obey.
    pub fn after_delay(&self) {
        self.clock.wait(self.delay_s);
        for value in self.reset.values() {
            // SAFETY: ring 0, and the firmware says that this is what this port is for.
            unsafe { CpuPorts::new() }.write_u8(self.reset.port, value);
            self.clock.wait(2);
        }
    }
}
