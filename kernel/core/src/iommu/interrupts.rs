//! Interrupts of devices that go through the units: each device can only send its own (5.1).

use super::Memory;
use crate::pci::Message;

/// What the messages of the devices mean. All the units share it, because each interrupt has the number of
/// its vector.
#[derive(Debug)]
pub struct Interrupts {
    /// Of the table, which takes a page.
    pub(super) address: u64,
    /// Whether the CPUs have identifiers of 32 bits, as in x2APIC mode. Otherwise they have 8.
    pub(super) is_wide: bool,
}

impl Interrupts {
    /// How many entries there are, as a power of 2: one for each vector.
    pub(super) const BITS: u64 = 8;

    /// Nobody can send any. `None` without memory.
    pub fn new(is_wide: bool, memory: &mut impl Memory) -> Option<Self> {
        Some(Self { address: memory.take_table()?, is_wide })
    }

    fn place_of(&self, vector: u8) -> u64 {
        self.address + u64::from(vector) * 16
    }

    /// From when the units forget what there was, that device can interrupt that CPU. Returns what it has to
    /// send.
    pub fn set(&mut self, vector: u8, source: u16, cpu: u32, memory: &mut impl Memory) -> Message {
        // Figure 9-9. The rest of the bits are 0: a normal interrupt, once for each message, for one CPU.
        const PRESENT: u64 = 1 << 0;
        const ONLY_FROM_SOURCE: u64 = 0b01 << 18;
        let destination = if self.is_wide { u64::from(cpu) << 32 } else { u64::from(cpu & 0xff) << 40 };
        self.clear(vector, memory);
        memory.show(self.place_of(vector) + 8, ONLY_FROM_SOURCE | u64::from(source));
        memory.show(self.place_of(vector), destination | u64::from(vector) << 16 | PRESENT);
        // Table 13: the number of the entry, and that this is one.
        const ADDRESSES: u32 = 0xfee0_0000;
        const THROUGH_UNIT: u32 = 1 << 4;
        Message { address: ADDRESSES | u32::from(vector) << 5 | THROUGH_UNIT, data: 0 }
    }

    /// From when the units forget it, nobody can send it.
    pub fn clear(&mut self, vector: u8, memory: &mut impl Memory) {
        memory.show(self.place_of(vector), 0);
    }
}
