//! I/O port access.

use core::arch::asm;

/// Port access behind a trait, so that device logic can be tested without the device.
pub trait PortIo {
    fn read_u8(&self, port: u16) -> u8;
    fn write_u8(&self, port: u16, value: u8);
}

/// The real thing.
#[derive(Debug)]
pub struct CpuPorts(());

impl CpuPorts {
    /// # Safety
    /// The caller must run in ring 0 and only touch ports of devices it owns:
    /// a port write can reconfigure hardware, including DMA engines.
    pub const unsafe fn new() -> Self {
        Self(())
    }

    pub fn read_u32(&self, port: u16) -> u32 {
        let value;
        // SAFETY: as in `read_u8`.
        unsafe {
            asm!("in eax, dx", in("dx") port, out("eax") value, options(nomem, nostack, preserves_flags))
        };
        value
    }
}

impl PortIo for CpuPorts {
    fn read_u8(&self, port: u16) -> u8 {
        let value;
        // SAFETY: `new` made the caller vouch for ring 0 and for owning the device.
        // `in` does not touch memory or flags (Intel SDM vol. 2A, "IN").
        unsafe {
            asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags))
        };
        value
    }

    fn write_u8(&self, port: u16, value: u8) {
        // SAFETY: as in `read_u8` (Intel SDM vol. 2B, "OUT").
        unsafe {
            asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags))
        };
    }
}
