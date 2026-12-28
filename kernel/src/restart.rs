//! Restarting the computer after a crash, so that the loader can save the report.

use core::hint::spin_loop;

use alisio_abi::boot::{DIRECT_MAP_BASE, MemoryRegion};
use alisio_arch::port::{CpuPorts, PortIo};
use alisio_kcore::acpi::{self, ResetRegister, TIMER_HZ, Timer};
use alisio_kcore::memory;

use crate::lock::Lock;

static RESTART: Lock<Option<Restart>> = Lock::new(None);

/// How this computer restarts, and how long to wait before.
#[derive(Clone, Copy)]
pub struct Restart {
    reset: ResetRegister,
    timer: Timer,
    pub delay_s: u32,
}

/// Looks for what a restart needs. Returns whether it is there.
///
/// # Safety
/// `regions` must be the loader's memory map, already checked, and `acpi_root` the address
/// that came with it.
pub unsafe fn prepare(acpi_root: u64, regions: &[MemoryRegion], delay_s: u32) -> bool {
    let memory = |address: u64, len: usize| {
        // SAFETY: RAM is in the direct map, and nobody writes to the firmware's tables.
        memory::is_ram(regions, address, len as u64)
            .then(|| unsafe { core::slice::from_raw_parts((DIRECT_MAP_BASE + address) as *const u8, len) })
    };
    let restart = acpi::fixed_description(acpi_root, memory)
        .and_then(|d| Some(Restart { reset: d.reset?, timer: d.timer?, delay_s }))
        .filter(Restart::timer_works);
    if let Some(mut slot) = RESTART.try_lock() {
        *slot = restart;
    }
    restart.is_some()
}

pub fn prepared() -> Option<Restart> {
    *RESTART.try_lock()?
}

impl Restart {
    /// Waits and restarts. Only returns if the computer did not obey.
    pub fn after_delay(&self) {
        self.wait(self.delay_s);
        // SAFETY: ring 0, and the firmware says that this is what this port is for.
        unsafe { CpuPorts::new() }.write_u8(self.reset.port, self.reset.value);
        self.wait(2);
    }

    fn read_timer(&self) -> u32 {
        // SAFETY: ring 0, and reading the timer has no side effects (ACPI 6.5, 4.8.3.3).
        unsafe { CpuPorts::new() }.read_u32(self.timer.port)
    }

    /// Some computers describe a timer that is turned off; waiting for it would never end.
    fn timer_works(&self) -> bool {
        // It advances every 0.3 microseconds, and a read takes longer than that.
        let first = self.read_timer();
        (0..1000).any(|_| self.timer.ticks_between(first, self.read_timer()) != 0)
    }

    fn wait(&self, seconds: u32) {
        let mut left = u64::from(seconds) * u64::from(TIMER_HZ);
        let mut last = self.read_timer();
        while left > 0 {
            spin_loop();
            let now = self.read_timer();
            left = left.saturating_sub(u64::from(self.timer.ticks_between(last, now)));
            last = now;
        }
    }
}
