//! Interrupt controllers: the local APIC that each CPU has, with its timer, and the ones
//! that gather the interrupts of the devices.
//!
//! Section, table and figure numbers are from the Intel SDM vol. 3A, order number 325462-093
//! (all volumes), unless they say otherwise.

use core::arch::asm;

use crate::msr;
use crate::port::{CpuPorts, PortIo};

/// `IA32_APIC_BASE` (13.4.4 and 13.12.1).
const BASE: u32 = 0x1b;
const BASE_X2APIC: u64 = 1 << 10;
const BASE_ENABLED: u64 = 1 << 11;
const BASE_ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// `IA32_TSC_DEADLINE` (13.5.4.1).
const DEADLINE: u32 = 0x6e0;

/// Offsets in memory. As MSRs, they start at 0x800 and are 16 times closer (table 13-6).
const ID: u32 = 0x20;
const TASK_PRIORITY: u32 = 0x80;
const END_OF_INTERRUPT: u32 = 0xb0;
const SPURIOUS: u32 = 0xf0;
/// First of eight registers with one bit for each vector.
const IN_SERVICE: u32 = 0x100;
const LVT_TIMER: u32 = 0x320;
const LVT_LINT0: u32 = 0x350;
const LVT_LINT1: u32 = 0x360;
const LVT_ERROR: u32 = 0x370;
const INITIAL_COUNT: u32 = 0x380;
const CURRENT_COUNT: u32 = 0x390;
const DIVIDE: u32 = 0x3e0;

/// Fields of the local vector table (figure 13-8).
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
    /// Switches the local APIC of this CPU to x2APIC mode.
    ///
    /// # Safety
    /// The CPU must have this mode, and from here on nothing may use the registers in memory.
    pub unsafe fn x2apic() -> Self {
        // SAFETY: every 64-bit CPU has this register. The mode is only changed if it is
        // another one, and in the order that the CPU accepts (13.12.5.1).
        unsafe {
            let base = msr::read(BASE);
            if base & BASE_ENABLED == 0 {
                msr::write(BASE, base | BASE_ENABLED);
            }
            if base & BASE_X2APIC == 0 {
                msr::write(BASE, base | BASE_ENABLED | BASE_X2APIC);
            }
        }
        Self { memory: 0 }
    }

    /// Physical address of the page with the registers, for CPUs without x2APIC mode.
    pub fn physical_address() -> u64 {
        // SAFETY: every 64-bit CPU has this register, and reading it has no effects.
        unsafe { msr::read(BASE) & BASE_ADDRESS }
    }

    /// # Safety
    /// The CPU must not have x2APIC mode, and the page at [`Self::physical_address`] must be
    /// mapped at `registers`, uncached, for good.
    pub unsafe fn in_memory(registers: *mut u32) -> Self {
        // SAFETY: every 64-bit CPU has this register, and without x2APIC this is the only mode.
        unsafe { msr::write(BASE, msr::read(BASE) | BASE_ENABLED) };
        Self { memory: registers.expose_provenance() }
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

    /// How the other interrupt controllers call this CPU.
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

    /// Masks every input, except those that the firmware uses for itself.
    pub fn silence(&mut self) {
        const VERSION: u32 = 1;
        const DELIVERY: u32 = 0b111 << 8;
        const DELIVER_TO_FIRMWARE: u32 = 0b010 << 8; // SMI
        let last = self.read(VERSION) >> 16 & 0xff;
        for entry in (0..=last).map(|input| 0x10 + 2 * input) {
            let settings = self.read(entry);
            if settings & DELIVERY != DELIVER_TO_FIRMWARE {
                // SAFETY: as in `select`. This only makes the input stop.
                unsafe { self.select(entry).write_volatile(settings | MASKED) };
            }
        }
    }

    /// Makes an input interrupt the CPU with APIC identifier 0, as the firmware might have.
    ///
    /// # Safety
    /// The vector must have a handler.
    #[cfg(feature = "qemu")]
    pub unsafe fn unmask(&mut self, input: u32, vector: u8) {
        // SAFETY: promised by the caller.
        unsafe {
            self.select(0x11 + 2 * input).write_volatile(0);
            self.select(0x10 + 2 * input).write_volatile(vector.into());
        }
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
