//! Contract between test kernels and the `xtask` runner, over QEMU's `isa-debug-exit` device.
//!
//! Writing `v` to the port ends QEMU with process status `(v << 1) | 1`, so a
//! kernel verdict can never be confused with status 0 (reset or normal quit).

pub const EXIT_PORT: u16 = 0xf4;
pub const EXIT_SUCCESS: u32 = 0x10;
pub const EXIT_FAILURE: u32 = 0x11;

/// Process status QEMU ends with after the kernel writes `value` to [`EXIT_PORT`].
pub const fn process_status(value: u32) -> i32 {
    ((value << 1) | 1) as i32
}
