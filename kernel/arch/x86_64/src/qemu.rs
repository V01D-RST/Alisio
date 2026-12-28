//! Ending the virtual machine from a test kernel.

/// Ends QEMU with a verdict, if this is a test build running inside QEMU; returns otherwise.
///
/// Both conditions are required because the exit port may belong to a real device
/// on a laptop: the build feature keeps the code out of release images, and the
/// hypervisor check covers a test image booted on real hardware by mistake.
pub fn exit(value: u32) {
    #[cfg(feature = "qemu")]
    if running_in_qemu() {
        // SAFETY: under QEMU this port is the debug exit device given by `xtask`, or unassigned.
        unsafe {
            core::arch::asm!("out dx, eax", in("dx") alisio_abi::qemu::EXIT_PORT, in("eax") value,
                options(nomem, nostack, preserves_flags));
        }
    }
    let _ = value;
}

/// Hypervisors set CPUID.1:ECX[31] and identify themselves in leaf 0x4000_0000
/// (Linux `Documentation/virt/kvm/x86/cpuid.rst`; QEMU answers for TCG).
#[cfg(feature = "qemu")]
fn running_in_qemu() -> bool {
    use core::arch::x86_64::__cpuid;
    if __cpuid(1).ecx >> 31 == 0 {
        return false;
    }
    let id = __cpuid(0x4000_0000);
    let name = [id.ebx, id.ecx, id.edx].map(u32::to_le_bytes);
    matches!(name.as_flattened(), b"TCGTCGTCGTCG" | b"KVMKVMKVM\0\0\0")
}
