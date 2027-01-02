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

//! Interrupt controllers: the local APIC that each CPU has, with its timer, and the ones
//! that gather the interrupts of the devices.
//!
//! Section, table and figure numbers are from the Intel SDM vol. 3A, order number 325462-093
//! (all volumes), unless they say otherwise.

use core::arch::asm;

use crate::port::{CpuPorts, PortIo};
use crate::{cpu, msr};

/// `IA32_APIC_BASE` (13.4.4 and 13.12.1).
const BASE: u32 = 0x1b;
const BASE_X2APIC: u64 = 1 << 10;
const BASE_ENABLED: u64 = 1 << 11;
const BASE_ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// `IA32_TSC_DEADLINE` (13.5.4.1).
const DEADLINE: u32 = 0x6e0;

/// Offsets in memory. As MSRs, they start at 0x800 and are 16 times closer (table 13-6).
const ID: u32 = 0x20;
const VERSION: u32 = 0x30;
const TASK_PRIORITY: u32 = 0x80;
const END_OF_INTERRUPT: u32 = 0xb0;
const SPURIOUS: u32 = 0xf0;
/// First of eight registers with one bit for each vector.
const IN_SERVICE: u32 = 0x100;
const COMMAND: u32 = 0x300;
const COMMAND_DESTINATION: u32 = 0x310;
const LVT_TIMER: u32 = 0x320;
const LVT_THERMAL: u32 = 0x330;
const LVT_LINT0: u32 = 0x350;
const LVT_LINT1: u32 = 0x360;
const LVT_ERROR: u32 = 0x370;
const INITIAL_COUNT: u32 = 0x380;
const CURRENT_COUNT: u32 = 0x390;
const DIVIDE: u32 = 0x3e0;

/// Fields of the local vector table (figure 13-8).
const DELIVERY: u32 = 0b111 << 8;
/// To the firmware, whatever the kernel is doing: this is an SMI.
const DELIVER_TO_FIRMWARE: u32 = 0b010 << 8;
const DELIVER_NMI: u32 = 0b100 << 8;
const ACTIVE_LOW: u32 = 1 << 13;
const MASKED: u32 = 1 << 16;
const TIMER_ONE_SHOT: u32 = 0b00 << 17;
const TIMER_DEADLINE: u32 = 0b10 << 17;

/// The local APIC of whichever CPU uses this: each one only reaches its own.
#[derive(Clone, Copy, Debug)]
pub struct LocalApic {
    /// Where its registers are, or 0 if they are MSRs: that is x2APIC mode (13.12).
    memory: usize,
}

impl LocalApic {
    /// For CPUs with x2APIC mode.
    ///
    /// # Safety
    /// All CPUs must have this mode, and nothing may use the registers in memory after
    /// [`Self::start`].
    pub unsafe fn x2apic() -> Self {
        Self { memory: 0 }
    }

    /// Whether the firmware left this CPU in that mode.
    pub fn is_in_x2apic() -> bool {
        // SAFETY: as below.
        unsafe { msr::read(BASE) & BASE_X2APIC != 0 }
    }

    /// Physical address of the page with the registers, for the other mode.
    pub fn physical_address() -> u64 {
        // SAFETY: every 64-bit CPU has this register, and reading it has no effects.
        unsafe { msr::read(BASE) & BASE_ADDRESS }
    }

    /// # Safety
    /// The CPUs must not be in x2APIC mode, and the page at [`Self::physical_address`], the
    /// same one in all of them, must be mapped at `registers`, uncached, for good.
    pub unsafe fn in_memory(registers: *mut u32) -> Self {
        Self { memory: registers.expose_provenance() }
    }

    /// Switches the APIC of this CPU to the right mode.
    fn enter_mode(&self) {
        // SAFETY: every 64-bit CPU has this register, and whoever created `self` promised
        // that the CPU has the mode. It is only changed if it is another one, and in the
        // order that the CPU accepts (13.12.5.1).
        unsafe {
            let base = msr::read(BASE);
            if base & BASE_ENABLED == 0 {
                msr::write(BASE, base | BASE_ENABLED);
            }
            if self.is_x2apic() && base & BASE_X2APIC == 0 {
                msr::write(BASE, base | BASE_ENABLED | BASE_X2APIC);
            }
        }
    }

    pub fn is_x2apic(&self) -> bool {
        self.memory == 0
    }

    fn read(&self, register: u32) -> u32 {
        // SAFETY: whoever created `self` promised that the registers are there. Reading the
        // ones above has no effects.
        unsafe {
            match self.memory {
                0 => msr::read(0x800 + register / 16) as u32,
                memory => {
                    core::ptr::with_exposed_provenance::<u32>(memory + register as usize).read_volatile()
                }
            }
        }
    }

    /// # Safety
    /// `value` must be valid for the register, and the kernel must be ready for the
    /// consequences.
    unsafe fn write(&self, register: u32, value: u32) {
        // SAFETY: promised by the caller, and as in `read`.
        unsafe {
            match self.memory {
                0 => msr::write(0x800 + register / 16, value.into()),
                memory => core::ptr::with_exposed_provenance_mut::<u32>(memory + register as usize)
                    .write_volatile(value),
            }
        }
    }

    /// How the other interrupt controllers call this CPU. Only after [`Self::start`].
    pub fn id(&self) -> u32 {
        // Figure 13-6: only 8 bits, and at the top, unless this is x2APIC mode.
        if self.is_x2apic() { self.read(ID) } else { self.read(ID) >> 24 }
    }

    /// Starts to receive interrupts, but only those that nobody can turn off here and those
    /// that the kernel asks for later. The firmware may use the thermal sensor's for itself,
    /// so that one stays as it is.
    ///
    /// # Safety
    /// There must be handlers for all vectors. The one for `spurious`, which must end in
    /// binary ones, must not call [`Self::end_of_interrupt`] (13.9).
    pub unsafe fn start(&self, spurious: u8) {
        const SOFTWARE_ENABLE: u32 = 1 << 8;
        self.enter_mode();
        // SAFETY: promised by the caller. The inputs are masked without changing the rest of
        // each register, because some vectors are errors even if masked (13.5.2).
        unsafe {
            self.write(SPURIOUS, SOFTWARE_ENABLE | u32::from(spurious));
            for input in [LVT_TIMER, LVT_LINT0, LVT_LINT1, LVT_ERROR] {
                self.write(input, self.read(input) | MASKED);
            }
            self.write(TASK_PRIORITY, 0); // accept everything
        }
    }

    /// Lets the chipset announce serious problems, as NMIs, through input 0 or 1.
    ///
    /// # Safety
    /// NMIs must have a handler, and they must be what is connected there.
    pub unsafe fn receive_nmi(&self, input: u8, active_low: bool) {
        let register = if input == 0 { LVT_LINT0 } else { LVT_LINT1 };
        let polarity = if active_low { ACTIVE_LOW } else { 0 };
        // SAFETY: promised by the caller.
        unsafe { self.write(register, DELIVER_NMI | polarity) };
    }

    /// Whether the firmware attends to the thermal sensor of this CPU by itself.
    pub fn firmware_has_thermal_sensor(&self) -> bool {
        // Very old CPUs do not have that register, and fewer than these (13.4.8).
        let registers = (self.read(VERSION) >> 16 & 0xff) + 1;
        registers >= 6 && self.read(LVT_THERMAL) & (DELIVERY | MASKED) == DELIVER_TO_FIRMWARE
    }

    /// Gives it back to the firmware: a reset of the CPU takes it away (13.4.7.3).
    ///
    /// # Safety
    /// The firmware must be ready: it must have the sensor of another CPU.
    pub unsafe fn leave_thermal_sensor_to_firmware(&self) {
        // SAFETY: promised by the caller.
        unsafe { self.write(LVT_THERMAL, DELIVER_TO_FIRMWARE) };
    }

    /// Whether the interrupt being handled came through here. Then it needs
    /// [`Self::end_of_interrupt`], or nothing of the same or lower priority comes again.
    pub fn is_serving(&self, vector: u8) -> bool {
        let register = IN_SERVICE + u32::from(vector / 32) * 16;
        self.read(register) >> (vector % 32) & 1 != 0
    }

    pub fn end_of_interrupt(&self) {
        // SAFETY: 0 is the only value for this register (table 13-6).
        unsafe { self.write(END_OF_INTERRUPT, 0) };
    }

    /// Whether the CPU `id` can receive messages. The largest number means all of them.
    pub fn reaches(&self, id: u32) -> bool {
        id < if self.is_x2apic() { u32::MAX } else { 0xff }
    }

    /// Sends a message to the CPU `to` (13.6.1 and 13.12.9).
    ///
    /// # Safety
    /// That CPU must be ready for it.
    unsafe fn send(&self, to: u32, message: u32) {
        const PENDING: u32 = 1 << 12;
        const ASSERT: u32 = 1 << 14; // always, for these messages
        let message = message | ASSERT;
        // SAFETY: promised by the caller.
        unsafe {
            if self.is_x2apic() {
                // What was written before must be visible for that CPU (13.12.3).
                asm!("mfence", "lfence", options(nostack, preserves_flags));
                msr::write(0x800 + COMMAND / 16, u64::from(to) << 32 | u64::from(message));
                return;
            }
            // There are two registers, and an interrupt could use them in between.
            let interrupts_were_on = cpu::disable_interrupts();
            // The previous message leaves at once. If it does not, waiting would not help.
            let _ = (0..1_000_000).find(|_| self.read(COMMAND) & PENDING == 0);
            self.write(COMMAND_DESTINATION, to << 24);
            self.write(COMMAND, message);
            if interrupts_were_on {
                cpu::enable_interrupts();
            }
        }
    }

    /// Interrupts another CPU.
    ///
    /// # Safety
    /// The CPU must receive interrupts, and `vector` have a handler.
    pub unsafe fn send_interrupt(&self, to: u32, vector: u8) {
        // SAFETY: promised by the caller.
        unsafe { self.send(to, vector.into()) };
    }

    /// Interrupts another CPU even if it has interrupts off.
    ///
    /// # Safety
    /// NMIs must have a handler in that CPU.
    pub unsafe fn send_nmi(&self, to: u32) {
        // SAFETY: promised by the caller.
        unsafe { self.send(to, DELIVER_NMI) };
    }

    /// Resets another CPU, which then waits for [`Self::send_startup`].
    ///
    /// # Safety
    /// Whatever it was doing must not matter.
    pub unsafe fn send_init(&self, to: u32) {
        const DELIVER_INIT: u32 = 0b101 << 8;
        // SAFETY: promised by the caller.
        unsafe { self.send(to, DELIVER_INIT) };
    }

    /// Makes a CPU that has just been reset start on the page at that physical address. If it
    /// is not waiting for this, it ignores it.
    ///
    /// # Safety
    /// The page must be below 1 MiB and have code for this.
    pub unsafe fn send_startup(&self, to: u32, page: u32) {
        const DELIVER_STARTUP: u32 = 0b110 << 8;
        // SAFETY: promised by the caller.
        unsafe { self.send(to, DELIVER_STARTUP | page >> 12) };
    }

    /// From here on, the timer follows the time-stamp counter: see [`set_deadline`].
    ///
    /// # Safety
    /// `vector` must have a handler, and the CPU must have this mode.
    pub unsafe fn use_deadlines(&self, vector: u8) {
        // SAFETY: promised by the caller. In memory, the fence makes sure that the mode is
        // set before the first deadline (13.5.4.1).
        unsafe {
            self.write(LVT_TIMER, u32::from(vector) | TIMER_DEADLINE);
            asm!("mfence", options(nostack, preserves_flags));
        }
    }

    /// From here on, the timer counts down from [`Self::set_countdown`].
    ///
    /// # Safety
    /// `vector` must have a handler.
    pub unsafe fn use_countdown(&self, vector: u8) {
        const DIVIDE_BY_1: u32 = 0b1011; // figure 13-10
        // SAFETY: promised by the caller.
        unsafe {
            self.write(DIVIDE, DIVIDE_BY_1);
            self.write(LVT_TIMER, u32::from(vector) | TIMER_ONE_SHOT);
        }
    }

    /// Asks for one interrupt when `ticks` have passed, and forgets the previous request.
    /// With 0, there is none.
    pub fn set_countdown(&self, ticks: u32) {
        // SAFETY: `use_countdown` has already chosen a vector with a handler; without it, the
        // timer is masked.
        unsafe { self.write(INITIAL_COUNT, ticks) };
    }

    /// Ticks left.
    pub fn countdown(&self) -> u32 {
        self.read(CURRENT_COUNT)
    }
}

/// Asks for one interrupt when the time-stamp counter reaches `time`, or right now if it is
/// past, and forgets the previous request. With 0, there is none (13.5.4.1).
///
/// # Safety
/// The CPU must have this mode.
pub unsafe fn set_deadline(time: u64) {
    // SAFETY: promised by the caller. In other modes, the CPU ignores it.
    unsafe { msr::write(DEADLINE, time) };
}

/// The time that [`set_deadline`] asked for, or 0 once the interrupt has been sent (13.5.4.1).
///
/// # Safety
/// The CPU must have this mode.
pub unsafe fn deadline() -> u64 {
    // SAFETY: promised by the caller.
    unsafe { msr::read(DEADLINE) }
}

/// Controller that devices are connected to. Its registers are described in the datasheet of
/// the chipsets of the 7th and 8th generation (Intel 334659, vol. 2, chapter 27).
#[derive(Debug)]
pub struct IoApic(usize);

impl IoApic {
    /// # Safety
    /// Its registers must be mapped there, uncached, for good, and nothing else may use them.
    pub unsafe fn new(registers: *mut u32) -> Self {
        Self(registers.expose_provenance())
    }

    /// The registers are reached through two others: one chooses, the other has the data.
    fn select(&self, register: u32) -> *mut u32 {
        // SAFETY: promised to `new`.
        unsafe { core::ptr::with_exposed_provenance_mut::<u32>(self.0).write_volatile(register) };
        core::ptr::with_exposed_provenance_mut(self.0 + 0x10)
    }

    fn read(&mut self, register: u32) -> u32 {
        // SAFETY: as in `select`. Reading has no effects.
        unsafe { self.select(register).read_volatile() }
    }

    /// # Safety
    /// `value` must be valid for the register, and the kernel ready for the consequences.
    unsafe fn write(&mut self, register: u32, value: u32) {
        // SAFETY: as in `select`, and promised by the caller.
        unsafe { self.select(register).write_volatile(value) };
    }

    fn count(&mut self) -> u32 {
        const VERSION: u32 = 1;
        (self.read(VERSION) >> 16 & 0xff) + 1
    }

    /// The first of the two registers of an input.
    fn register(input: u32) -> u32 {
        0x10 + 2 * input
    }

    /// Masks every input, except those that the firmware uses for itself.
    pub fn silence_all(&mut self) {
        for entry in (0..self.count()).map(Self::register) {
            let settings = self.read(entry);
            if settings & DELIVERY != DELIVER_TO_FIRMWARE {
                // SAFETY: this only makes the input stop.
                unsafe { self.write(entry, settings | MASKED) };
            }
        }
    }

    /// From here on, an input does what `entry` says, which has the bits of both of its registers. Returns
    /// whether there is one with that number.
    ///
    /// # Safety
    /// The vector must have a handler.
    pub unsafe fn start(&mut self, input: u32, entry: u64) -> bool {
        let exists = input < self.count();
        if exists {
            let register = Self::register(input);
            // SAFETY: promised by the caller. It must not be used while it changes.
            unsafe {
                self.write(register, MASKED);
                self.write(register + 1, (entry >> 32) as u32);
                self.write(register, entry as u32);
            }
        }
        exists
    }

    /// The input must have started.
    pub fn silence(&mut self, input: u32, is_silent: bool) {
        let register = Self::register(input);
        let settings = self.read(register) & !MASKED;
        // SAFETY: that has already started, with a handler. When reading it returns, the controller knows it.
        unsafe { self.write(register, if is_silent { settings | MASKED } else { settings }) };
        self.read(register);
    }
}

/// Masks the two 8259 controllers of the original PC (Intel 334659, vol. 2, 32.1.7 and
/// 32.1.14).
///
/// # Safety
/// The computer must have them, and nothing else may use them.
pub unsafe fn silence_legacy_pair() {
    // SAFETY: ring 0, and the rest is promised by the caller.
    let ports = unsafe { CpuPorts::new() };
    ports.write_u8(0xa1, 0xff);
    ports.write_u8(0x21, 0xff);
}
