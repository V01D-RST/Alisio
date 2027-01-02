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

//! ACPI tables. Section numbers refer to ACPI 6.5.
//!
//! The tables come from the firmware: every length and address in them is checked before use.

mod dmar;
mod madt;
mod mcfg;

pub use dmar::{Remapping, Reserved, Scope, UnitPlace};
pub use madt::{Input, InterruptControllers, IoApicPlace, NmiInput, Processor};
pub use mcfg::ConfigurationSpace;

#[cfg(test)]
pub(crate) use dmar::tests as dmar_tests;

/// Clock of the power management timer, in Hz (4.8.3.3).
pub const TIMER_HZ: u32 = 3_579_545;

/// Writing `value` to I/O port `port` restarts the computer (4.8.3.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResetRegister {
    pub port: u16,
    pub value: u8,
}

impl ResetRegister {
    /// What to write, one after another until the computer restarts. If the firmware asks for a
    /// restart that turns the power off for a moment, first comes the one that does not: RAM only
    /// keeps the log while it has power.
    ///
    /// That is only known for the reset control register of PCs, in port 0xCF9: 0x0E restarts with
    /// a power cycle and 0x06 without it (Intel 600 Series Chipset Family PCH Datasheet, volume 1,
    /// 648364 rev. 005, 23.1.11, table 63).
    pub fn values(self) -> impl Iterator<Item = u8> {
        const PORT: u16 = 0xcf9;
        const WITH_POWER_CYCLE: u8 = 0x0e;
        const WITHOUT_POWER_CYCLE: u8 = 0x06;
        let turns_off = self.port == PORT && self.value & WITH_POWER_CYCLE == WITH_POWER_CYCLE;
        turns_off.then_some(WITHOUT_POWER_CYCLE).into_iter().chain([self.value])
    }
}

/// The power management timer: a 32-bit I/O port that counts at [`TIMER_HZ`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timer {
    pub port: u16,
    /// Counts 32 bits instead of 24.
    pub wide: bool,
}

impl Timer {
    /// Ticks from one reading to the next, if they are less than a full turn apart: at
    /// least 4.6 seconds.
    pub fn ticks_between(&self, earlier: u32, later: u32) -> u32 {
        later.wrapping_sub(earlier) & if self.wide { u32::MAX } else { 0xff_ffff }
    }
}

/// What the kernel uses of the fixed description table, FADT (5.2.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedDescription {
    pub reset: Option<ResetRegister>,
    pub timer: Option<Timer>,
    /// There is a controller for a keyboard, and maybe a mouse, as that of the first PCs: see
    /// [`crate::keyboard_controller`].
    pub has_keyboard_controller: bool,
}

/// Reads the fixed description table, starting from the root pointer at physical address
/// `root`. `memory` returns the bytes at a physical address, if they are RAM.
pub fn fixed_description<'a>(
    root: u64,
    memory: impl Fn(u64, usize) -> Option<&'a [u8]>,
) -> Option<FixedDescription> {
    find_table(root, b"FACP", memory).map(FixedDescription::parse)
}

/// Reads the list of interrupt controllers, as [`fixed_description`].
pub fn interrupt_controllers<'a>(
    root: u64,
    memory: impl Fn(u64, usize) -> Option<&'a [u8]>,
) -> Option<InterruptControllers<'a>> {
    find_table(root, b"APIC", memory).map(InterruptControllers::parse)
}

/// Where the configuration of the devices is, as [`fixed_description`].
pub fn configuration_spaces<'a>(
    root: u64,
    memory: impl Fn(u64, usize) -> Option<&'a [u8]>,
) -> impl Iterator<Item = ConfigurationSpace> {
    find_table(root, b"MCFG", memory).into_iter().flat_map(mcfg::parse)
}

/// What there is about the IOMMUs, as [`fixed_description`].
pub fn remapping<'a>(root: u64, memory: impl Fn(u64, usize) -> Option<&'a [u8]>) -> Option<Remapping<'a>> {
    find_table(root, b"DMAR", memory).map(Remapping::parse)
}

/// The signatures of all the intact tables in the list, as [`fixed_description`].
pub fn signatures<'a>(
    root: u64,
    memory: impl Fn(u64, usize) -> Option<&'a [u8]>,
) -> impl Iterator<Item = &'a [u8; 4]> {
    all_tables(root, memory).filter_map(|table| table.first_chunk())
}

impl FixedDescription {
    /// Offsets from table 5.9; flags from table 5.10. Fields that the table is too short
    /// to have read as zero, which always means "not supported".
    fn parse(table: &[u8]) -> Self {
        const TMR_VAL_EXT: u32 = 1 << 8;
        const RESET_REG_SUP: u32 = 1 << 10;
        const HW_REDUCED_ACPI: u32 = 1 << 20;
        /// Of the flags about the first PCs (table 5.11).
        const KEYBOARD_CONTROLLER: u16 = 1 << 1;
        let flags = u32_at(table, 112);
        let reset = port_register(table, 116, 8)
            .filter(|_| flags & RESET_REG_SUP != 0 && table.len() > 128)
            .map(|port| ResetRegister { port, value: table[128] });
        let legacy_port = || {
            let port = u16::try_from(u32_at(table, 76)).ok()?;
            (port != 0 && table.get(91) == Some(&4)).then_some(port)
        };
        let timer = port_register(table, 208, 32)
            .or_else(legacy_port)
            .filter(|_| flags & HW_REDUCED_ACPI == 0)
            .map(|port| Timer { port, wide: flags & TMR_VAL_EXT != 0 });
        let has_keyboard_controller = u16_at(table, 109) & KEYBOARD_CONTROLLER != 0;
        Self { reset, timer, has_keyboard_controller }
    }
}

/// Port of the register that the generic address structure at `at` describes (5.2.3.2),
/// if it is an I/O port and exactly `bits` wide.
fn port_register(table: &[u8], at: usize, bits: u8) -> Option<u16> {
    const SYSTEM_IO: u8 = 1;
    let structure = table.get(at..at + 12)?;
    let port = u16::try_from(u64_at(structure, 4)).ok()?;
    (structure[..3] == [SYSTEM_IO, bits, 0] && port != 0).then_some(port)
}

/// Finds a table by its signature.
fn find_table<'a>(
    root: u64,
    signature: &[u8; 4],
    memory: impl Fn(u64, usize) -> Option<&'a [u8]>,
) -> Option<&'a [u8]> {
    all_tables(root, memory).find(|table| &table[..4] == signature)
}

/// The intact tables in the extended list, XSDT (5.2.8). None at all if the list is not intact.
fn all_tables<'a>(
    root: u64,
    memory: impl Fn(u64, usize) -> Option<&'a [u8]>,
) -> impl Iterator<Item = &'a [u8]> {
    let entries = table_list(root, &memory).map_or(&[][..], |list| list[HEADER_LEN..].as_chunks().0);
    entries.iter().filter_map(move |entry| table_at(u64::from_le_bytes(*entry), &memory))
}

fn table_list<'a>(root: u64, memory: impl Fn(u64, usize) -> Option<&'a [u8]>) -> Option<&'a [u8]> {
    /// Up to the extended checksum (5.2.5.3). Revision 0 has no extended list.
    const ROOT_LEN: usize = 36;
    let pointer = memory(root, ROOT_LEN)?;
    if &pointer[..8] != b"RSD PTR " || pointer[15] < 2 || u32_at(pointer, 20) as usize != ROOT_LEN {
        return None;
    }
    let list = Some(pointer).filter(|p| sums_to_zero(p)).and_then(|p| table_at(u64_at(p, 24), &memory))?;
    (&list[..4] == b"XSDT").then_some(list)
}

/// Length of the header that every table has (5.2.6).
const HEADER_LEN: usize = 36;

/// The whole table at `address`, if it is intact.
fn table_at<'a>(address: u64, memory: impl Fn(u64, usize) -> Option<&'a [u8]>) -> Option<&'a [u8]> {
    let len = u32_at(memory(address, HEADER_LEN)?, 4) as usize;
    memory(address, len).filter(|table| len >= HEADER_LEN && sums_to_zero(table))
}

fn sums_to_zero(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) == 0
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    bytes.get(at..at + 2).map_or(0, |b| u16::from_le_bytes(b.try_into().expect("2 bytes")))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    bytes.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().expect("4 bytes")))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    bytes.get(at..at + 8).map_or(0, |b| u64::from_le_bytes(b.try_into().expect("8 bytes")))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    use std::{format, vec};

    const ROOT: usize = 0x20;
    const LIST: usize = 0x100;
    const OTHER: usize = 0x201; // tables need not be aligned
    const FADT: usize = 0x300;
    const SIZE: usize = 0x500;
    const MADT_LEN: usize = 44 + 8 + 12 + 6;

    #[test]
    fn a_restart_keeps_the_memory_powered_if_there_is_a_way() {
        let values = |port, value| ResetRegister { port, value }.values().collect::<Vec<_>>();
        // What the firmware asks for would turn everything off for a moment.
        assert_eq!(values(0xcf9, 0x0e), [0x06, 0x0e]);
        assert_eq!(values(0xcf9, 0x0f), [0x06, 0x0f]);
        // It already does what we need, or something else.
        assert_eq!(values(0xcf9, 0x06), [0x06]);
        assert_eq!(values(0xcf9, 0x01), [0x01]);
        // Another register, with its own values.
        assert_eq!(values(0xb2, 0x0e), [0x0e]);
    }

    /// Sums to zero over `[start, start + len)` by changing the byte at `at`.
    fn fix_checksum(ram: &mut [u8], start: usize, len: usize, at: usize) {
        ram[start + at] = 0;
        let sum = ram[start..start + len].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        ram[start + at] = sum.wrapping_neg();
    }

    fn put(ram: &mut [u8], at: usize, bytes: &[u8]) {
        ram[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn table(ram: &mut [u8], at: usize, signature: &[u8; 4], len: usize) {
        put(ram, at, signature);
        put(ram, at + 4, &(len as u32).to_le_bytes());
        fix_checksum(ram, at, len, 9);
    }

    /// A computer like QEMU's: reset through port 0xcf9 and a 24-bit timer.
    fn computer(change: impl Fn(&mut [u8])) -> Vec<u8> {
        let mut ram = vec![0; SIZE];
        put(&mut ram, FADT + 76, &0x608u32.to_le_bytes()); // PM_TMR_BLK
        ram[FADT + 91] = 4; // PM_TMR_LEN
        put(&mut ram, FADT + 112, &(1u32 << 10).to_le_bytes()); // RESET_REG_SUP
        put(&mut ram, FADT + 116, &[1, 8, 0, 1, 0xf9, 0x0c, 0, 0, 0, 0, 0, 0]); // RESET_REG
        ram[FADT + 128] = 0x0f; // RESET_VALUE
        change(&mut ram[FADT..FADT + 276]);
        table(&mut ram, FADT, b"FACP", 276);
        ram[OTHER + 40] = 1; // PCAT_COMPAT
        put(&mut ram, OTHER + 44, &[0, 8, 0, 0, 1, 0, 0, 0]);
        put(&mut ram, OTHER + 52, &[1, 12, 0, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0]);
        put(&mut ram, OTHER + 64, &[4, 6, 0xff, 0, 0, 1]);
        table(&mut ram, OTHER, b"APIC", MADT_LEN);
        put(&mut ram, LIST + 36, &(OTHER as u64).to_le_bytes());
        put(&mut ram, LIST + 44, &(FADT as u64).to_le_bytes());
        table(&mut ram, LIST, b"XSDT", 52);
        put(&mut ram, ROOT, b"RSD PTR ");
        ram[ROOT + 15] = 2;
        put(&mut ram, ROOT + 20, &36u32.to_le_bytes());
        put(&mut ram, ROOT + 24, &(LIST as u64).to_le_bytes());
        fix_checksum(&mut ram, ROOT, 20, 8);
        fix_checksum(&mut ram, ROOT, 36, 32);
        ram
    }

    fn reader<'a>(ram: &'a [u8]) -> impl Fn(u64, usize) -> Option<&'a [u8]> {
        |at, len| {
            let at = usize::try_from(at).ok()?;
            ram.get(at..at.checked_add(len)?)
        }
    }

    fn parse(ram: &[u8]) -> Option<FixedDescription> {
        fixed_description(ROOT as u64, reader(ram))
    }

    #[test]
    fn finds_the_interrupt_controllers() {
        let mut ram = computer(|_| ());
        let controllers = interrupt_controllers(ROOT as u64, reader(&ram)).unwrap();
        assert_eq!(controllers.io_apics().map(|place| place.address).collect::<Vec<_>>(), [0xfec0_0000]);
        ram[OTHER + 50] ^= 1;
        assert!(interrupt_controllers(ROOT as u64, reader(&ram)).is_none());
    }

    #[test]
    fn says_which_tables_there_are() {
        let names = |ram: &[u8]| signatures(ROOT as u64, reader(ram)).copied().collect::<Vec<_>>();
        let mut ram = computer(|_| ());
        assert_eq!(names(&ram), [*b"APIC", *b"FACP"]);
        ram[OTHER + 50] ^= 1; // damaged
        assert_eq!(names(&ram), [*b"FACP"]);
        ram[ROOT] ^= 1;
        assert!(names(&ram).is_empty());
    }

    #[test]
    fn finds_how_to_restart_and_how_to_measure_time() {
        let expected = FixedDescription {
            reset: Some(ResetRegister { port: 0xcf9, value: 0x0f }),
            timer: Some(Timer { port: 0x608, wide: false }),
            has_keyboard_controller: false,
        };
        assert_eq!(parse(&computer(|_| ())), Some(expected));
    }

    #[test]
    fn says_whether_there_is_a_keyboard_controller() {
        let has_it = |flags: [u8; 2]| {
            let ram = computer(|t| t[109..111].copy_from_slice(&flags));
            fixed_description(ROOT as u64, reader(&ram)).unwrap().has_keyboard_controller
        };
        assert_eq!([[0, 0], [2, 0], [0xfd, 0xff], [0xff, 0xff]].map(has_it), [false, true, false, true]);
    }

    #[test]
    fn a_reset_register_we_cannot_use_is_left_alone() {
        let reset = |change: &dyn Fn(&mut [u8])| parse(&computer(change)).unwrap().reset;
        assert_eq!(reset(&|t| t[113] = 0), None); // not supported
        assert_eq!(reset(&|t| t[116] = 0), None); // in memory
        assert_eq!(reset(&|t| t[116] = 2), None); // in PCI configuration space
        assert_eq!(reset(&|t| t[117] = 16), None); // not 8 bits
        assert_eq!(reset(&|t| t[118] = 1), None); // shifted
        assert_eq!(reset(&|t| t[122] = 1), None); // beyond the last port
        assert_eq!(reset(&|t| t[120..122].fill(0)), None); // no address
    }

    #[test]
    fn the_extended_timer_address_wins() {
        let timer = |change: &dyn Fn(&mut [u8])| parse(&computer(change)).unwrap().timer;
        let extended = |space: u8, port: u16| {
            move |t: &mut [u8]| {
                put(t, 208, &[space, 32, 0, 3]);
                put(t, 212, &u64::from(port).to_le_bytes());
            }
        };
        assert_eq!(timer(&extended(1, 0x1808)), Some(Timer { port: 0x1808, wide: false }));
        assert_eq!(timer(&extended(0, 0x1808)), Some(Timer { port: 0x608, wide: false }));
        assert_eq!(timer(&|t| t[113] |= 1), Some(Timer { port: 0x608, wide: true })); // TMR_VAL_EXT
        assert_eq!(timer(&|t| t[91] = 0), None);
        assert_eq!(timer(&|t| t[76..80].fill(0)), None);
        assert_eq!(timer(&|t| t[78] = 1), None); // beyond the last port
        assert_eq!(timer(&|t| t[114] |= 1 << 4), None); // HW_REDUCED_ACPI
    }

    #[test]
    fn a_short_table_from_an_old_version_is_enough() {
        let mut ram = computer(|_| ());
        table(&mut ram, FADT, b"FACP", 132);
        assert_eq!(parse(&ram).unwrap().timer, Some(Timer { port: 0x608, wide: false }));
        table(&mut ram, FADT, b"FACP", 116);
        assert_eq!(parse(&ram).unwrap().reset, None);
        assert!(parse(&ram).unwrap().timer.is_some());
    }

    #[test]
    fn damaged_tables_are_not_trusted() {
        let good = computer(|_| ());
        assert!(parse(&good).is_some());
        for (what, at) in [("root", ROOT + 24), ("list", LIST + 44), ("table", FADT + 120)] {
            let mut ram = good.clone();
            ram[at] ^= 1;
            assert_eq!(parse(&ram), None, "{what}");
        }
        for (at, start, len, checksum) in [(ROOT, ROOT, 36, 32), (LIST, LIST, 52, 9), (FADT, FADT, 276, 9)] {
            let mut ram = good.clone();
            ram[at] ^= 1; // wrong signature, right checksum
            fix_checksum(&mut ram, start, len, checksum);
            assert_eq!(parse(&ram), None, "signature at {at:#x}");
        }
        for (at, len) in [(ROOT + 20, 0u32), (ROOT + 20, u32::MAX), (LIST + 4, 0), (LIST + 4, u32::MAX)] {
            let mut ram = good.clone();
            put(&mut ram, at, &len.to_le_bytes());
            assert_eq!(parse(&ram), None, "length {len} at {at:#x}");
        }
        assert_eq!(parse(&good[..FADT + 100]), None);
        assert_eq!(parse(&[]), None);
        assert_eq!(fixed_description(u64::MAX, |_, _| None), None);
    }

    #[test]
    fn garbage_never_panics() {
        let good = computer(|_| ());
        let mut seed = 1u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize
        };
        for round in 0..20_000 {
            let mut ram = good.clone();
            for _ in 0..1 + random() % 4 {
                ram[random() % SIZE] = random() as u8;
            }
            // Valid checksums let the damage reach further in.
            fix_checksum(&mut ram, FADT, 276, 9);
            fix_checksum(&mut ram, LIST, 52, 9);
            fix_checksum(&mut ram, OTHER, MADT_LEN, 9);
            let _ = format!("{round} {:?}", parse(&ram));
            if let Some(controllers) = interrupt_controllers(ROOT as u64, reader(&ram)) {
                assert!(controllers.processors().count() + controllers.io_apics().count() < 20);
                let _ = controllers.nmi_input(0);
            }
        }
    }

    #[test]
    fn the_timer_may_wrap_between_readings() {
        let narrow = Timer { port: 0, wide: false };
        assert_eq!(narrow.ticks_between(100, 250), 150);
        assert_eq!(narrow.ticks_between(0xff_fff0, 0x10), 0x20);
        assert_eq!(narrow.ticks_between(0xabff_fff0, 0x10), 0x20); // reserved bits are ignored
        assert_eq!(Timer { port: 0, wide: true }.ticks_between(0xffff_fff0, 0x10), 0x20);
    }
}
