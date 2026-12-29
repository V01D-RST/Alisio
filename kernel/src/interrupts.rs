//! Interrupts: how devices, and the timer of the CPU, ask for attention.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_arch::apic::{self, IoApic, LocalApic};
use alisio_arch::cpu;
use alisio_kcore::acpi::InterruptControllers;
use alisio_kcore::cpu::{Cpu, Feature};

use crate::console::println;
use crate::lock::Lock;
use crate::memory;
use crate::once::Once;
use crate::time;

/// Vector of the timer of each CPU.
pub const TIMER: u8 = 0xf0;
/// Interrupts that went away before the CPU could ask which one they were.
const SPURIOUS: u8 = 0xff;

static LOCAL_APIC: Once<LocalApic> = Once::new();

/// Controllers that gather the interrupts of the devices. `None` until [`start`].
pub static DEVICES: Lock<Option<DeviceControllers>> = Lock::new(None);

pub struct DeviceControllers {
    has_legacy_pair: bool,
    pub io_apics: Vec<IoApic>,
}

impl DeviceControllers {
    /// Reaches those that the firmware says that there are.
    ///
    /// # Safety
    /// It must be true, and nothing else may use them.
    unsafe fn find(controllers: &InterruptControllers) -> Self {
        let registers = controllers.io_apics().filter_map(|address| {
            let registers = memory::map_device(address, 0x20);
            registers.inspect_err(|e| println!("interrupt controller at {address:#x} ignored: {e:?}")).ok()
        });
        // SAFETY: promised by the caller.
        let io_apics = registers.map(|registers| unsafe { IoApic::new(registers) }).collect();
        Self { has_legacy_pair: controllers.has_legacy_pair, io_apics }
    }

    pub fn silence(&mut self) {
        if self.has_legacy_pair {
            // SAFETY: they are there, and nothing else uses them, as promised to `find`.
            unsafe { apic::silence_legacy_pair() };
        }
        self.io_apics.iter_mut().for_each(IoApic::silence);
    }
}

/// Interrupts that nobody asked for.
pub static UNEXPECTED: AtomicU32 = AtomicU32::new(0);

/// Silences whatever the firmware left running, and lets interrupts through.
///
/// # Safety
/// Only once, after `crash::catch_exceptions` and `memory::take_over`. `controllers` must be
/// what the firmware says.
pub unsafe fn start(controllers: &InterruptControllers, processor: &Cpu) -> &'static LocalApic {
    // SAFETY: the kernel does not use the registers in any other way. If they are needed in
    // memory, they are mapped for good.
    let apic = unsafe {
        if processor.has(Feature::X2apic) {
            LocalApic::x2apic()
        } else {
            let registers = memory::map_device(LocalApic::physical_address(), PAGE_SIZE);
            LocalApic::in_memory(registers.expect("the registers of the APIC must be reachable"))
        }
    };
    let apic = LOCAL_APIC.set(apic);
    // SAFETY: the firmware says what there is, and all vectors have a handler.
    let devices = unsafe {
        let mut devices = DeviceControllers::find(controllers);
        devices.silence();
        apic.start(SPURIOUS);
        if let Some(nmi) = controllers.nmi_input(apic.id()) {
            apic.receive_nmi(nmi.number, nmi.active_low);
        }
        cpu::enable_interrupts();
        devices
    };
    println!(
        "interrupts: {}; CPUs: {}; controllers for devices: {}",
        if apic.is_x2apic() { "x2apic" } else { "xapic" },
        controllers.processors().count(),
        devices.io_apics.len()
    );
    *DEVICES.try_lock().expect("nobody uses it yet") = Some(devices);
    apic
}

/// Runs for every interrupt, with the rest of them off.
pub fn handle(vector: u8) {
    let apic = LOCAL_APIC.get().filter(|apic| apic.is_serving(vector));
    if let Some(apic) = apic {
        apic.end_of_interrupt();
    }
    match vector {
        TIMER => time::on_timer(),
        SPURIOUS => (),
        _ => {
            if UNEXPECTED.fetch_add(1, Ordering::Relaxed) < 10 {
                println!("unexpected interrupt {vector}");
            }
        }
    }
}
