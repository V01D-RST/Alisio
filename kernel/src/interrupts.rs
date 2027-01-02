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

//! Interrupts: how devices, and the timer of the CPU, ask for attention.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_arch::apic::{self, IoApic, LocalApic};
use alisio_arch::cpu;
use alisio_kcore::acpi::{Input, InterruptControllers, IoApicPlace, NmiInput};
use alisio_kcore::pci::Message;

use crate::console::println;
use crate::lock::Lock;
use crate::once::Once;
use crate::{devices, iommu, memory, space, threads, time};

/// Vector of the timer of each CPU.
pub const TIMER: u8 = 0xf0;
/// Another CPU has decided something about the threads of this one.
const WAKE: u8 = 0xf1;
/// Another CPU has removed memory from the space of the program that is here.
const FORGET: u8 = 0xf2;
/// An IOMMU has not let a device do something.
pub const BLOCKED: u8 = 0xf3;
/// Interrupts that went away before the CPU could ask which one they were.
const SPURIOUS: u8 = 0xff;

/// The one of the CPU that uses it: they are all reached in the same way.
static LOCAL_APIC: Once<LocalApic> = Once::new();

/// Whether the firmware attends to the thermal sensors by itself, as in some laptops.
static FIRMWARE_HAS_SENSORS: Once<bool> = Once::new();

/// Controllers that gather the interrupts of the devices. `None` until [`start`]. Whoever holds this lock does
/// not take any other.
pub static DEVICES: Lock<Option<DeviceControllers>> = Lock::new(None);

pub struct DeviceControllers {
    has_legacy_pair: bool,
    /// With their addresses.
    pub io_apics: Vec<(u64, IoApic)>,
}

impl DeviceControllers {
    /// Reaches those that the firmware says that there are.
    ///
    /// # Safety
    /// It must be true, and nothing else may use them.
    unsafe fn find(controllers: &InterruptControllers) -> Self {
        let io_apics = controllers.io_apics().filter_map(|IoApicPlace { address, .. }| {
            let registers = memory::map_device(address, 0x20);
            let registers =
                registers.inspect_err(|e| println!("interrupt controller at {address:#x} ignored: {e:?}"));
            // SAFETY: promised by the caller.
            Some((address, unsafe { IoApic::new(registers.ok()?) }))
        });
        Self { has_legacy_pair: controllers.has_legacy_pair, io_apics: io_apics.collect() }
    }

    pub fn silence(&mut self) {
        if self.has_legacy_pair {
            // SAFETY: they are there, and nothing else uses them, as promised to `find`.
            unsafe { apic::silence_legacy_pair() };
        }
        self.io_apics.iter_mut().for_each(|(_, controller)| controller.silence_all());
    }

    fn at(&mut self, input: &Input) -> Option<&mut IoApic> {
        self.io_apics.iter_mut().find(|(address, _)| *address == input.controller.address).map(|(_, it)| it)
    }
}

/// From here on, each change of that line sends `message`, whose vector must have a handler.
pub fn start_line(input: &Input, message: Message) {
    let entry = message.from_line(input.is_active_low);
    // SAFETY: promised by the caller.
    let start = |controller: &mut IoApic| unsafe { controller.start(input.number, entry) };
    if !DEVICES.lock().as_mut().and_then(|all| all.at(input)).is_some_and(start) {
        println!("the interrupt controller {:#x} has no input {}", input.controller.address, input.number);
    }
}

/// When this returns, that line does not send anything, or it does again. Something could still be on its way.
pub fn silence_line(input: &Input, is_silent: bool) {
    if let Some(controller) = DEVICES.lock().as_mut().and_then(|all| all.at(input)) {
        controller.silence(input.number, is_silent);
    }
}

/// Interrupts that nobody asked for.
pub static UNEXPECTED: AtomicU32 = AtomicU32::new(0);

/// Silences whatever the firmware left running, and lets interrupts through.
///
/// # Safety
/// Only once, after `crash::catch_exceptions` and `memory::take_over`. `controllers` must be
/// what the firmware says, and `is_x2apic` what `iommu::start` has chosen.
pub unsafe fn start(controllers: &InterruptControllers, is_x2apic: bool) -> &'static LocalApic {
    // SAFETY: the kernel does not use the registers in any other way. If they are needed in
    // memory, they are mapped for good.
    let apic = unsafe {
        if is_x2apic {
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
        prepare();
        receive(controllers.nmi_input(apic.id()));
        devices
    };
    #[cfg(feature = "qemu")]
    crate::selftest::use_thermal_sensor(apic);
    FIRMWARE_HAS_SENSORS.set(apic.firmware_has_thermal_sensor());
    println!(
        "interrupts: {}; CPUs: {}; controllers for devices: {}",
        if apic.is_x2apic() { "x2apic" } else { "xapic" },
        controllers.processors().count(),
        devices.io_apics.len()
    );
    *DEVICES.lock() = Some(devices);
    apic
}

/// Sets up the local APIC of this CPU, which from here on can also send messages to others.
///
/// # Safety
/// After `crash::catch_exceptions_here`, and the CPU must have the same features as the first
/// one, where this is a part of [`start`].
pub unsafe fn prepare() {
    let apic = LOCAL_APIC.get().expect("the first CPU has already started");
    // SAFETY: promised by the caller, and all vectors have a handler.
    unsafe {
        apic.start(SPURIOUS);
        // Only the other CPUs come here when this is known. They have lost it.
        if FIRMWARE_HAS_SENSORS.get() == Some(&true) {
            apic.leave_thermal_sensor_to_firmware();
        }
    }
}

/// Lets interrupts through on this CPU.
///
/// # Safety
/// After [`prepare`]. `nmi` must be what the firmware says about this CPU.
pub unsafe fn receive(nmi: Option<NmiInput>) {
    let apic = LOCAL_APIC.get().expect("the first CPU has already started");
    // SAFETY: promised by the caller, and all vectors have a handler.
    unsafe {
        if let Some(nmi) = nmi {
            apic.receive_nmi(nmi.number, nmi.active_low);
        }
        cpu::enable_interrupts();
    }
}

/// Tells the CPU `apic_id` to look at which thread it has to run.
pub fn wake(apic_id: u32) {
    if let Some(apic) = LOCAL_APIC.get() {
        // SAFETY: the vector has a handler, which can run at any time.
        unsafe { apic.send_interrupt(apic_id, WAKE) };
    }
}

/// Tells the CPU `apic_id` to forget what it remembers of its page tables.
pub fn forget_tables(apic_id: u32) {
    if let Some(apic) = LOCAL_APIC.get() {
        // SAFETY: as in `wake`.
        unsafe { apic.send_interrupt(apic_id, FORGET) };
    }
}

/// Interrupts the CPU `apic_id` whatever it is doing. During a crash, that makes it stop.
pub fn stop(apic_id: u32) {
    if let Some(apic) = LOCAL_APIC.get() {
        // SAFETY: every CPU that has started has a handler for this.
        unsafe { apic.send_nmi(apic_id) };
    }
}

/// The local APIC, once interrupts have started.
pub fn local_apic() -> Option<&'static LocalApic> {
    LOCAL_APIC.get()
}

/// The rest of the vectors are exceptions (Intel SDM vol. 3A, 7.2).
pub fn is_interrupt(vector: u64) -> bool {
    (32..256).contains(&vector)
}

/// Runs for every interrupt, with the rest of them off.
pub fn handle(vector: u8) {
    let apic = LOCAL_APIC.get().filter(|apic| apic.is_serving(vector));
    if let Some(apic) = apic {
        apic.end_of_interrupt();
    }
    match vector {
        TIMER => {
            time::on_timer();
            threads::on_interrupt(true);
        }
        WAKE => threads::on_interrupt(false),
        FORGET => space::forget_tables_here(),
        BLOCKED => iommu::on_interrupt(),
        SPURIOUS => (),
        _ if devices::arrive(vector) => (),
        _ => {
            if UNEXPECTED.fetch_add(1, Ordering::Relaxed) < 10 {
                println!("unexpected interrupt {vector}");
            }
        }
    }
}
