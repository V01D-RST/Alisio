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

//! Where the configuration of the PCI Express devices is, from the MCFG table (PCI Firmware
//! Specification 3.0, 4.1.2, which ACPI refers to).

use core::ops::RangeInclusive;

use super::{HEADER_LEN, u16_at, u64_at};

/// The configuration of the devices of some buses, one after another in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigurationSpace {
    /// Physical address for bus 0, even if it is not one of these.
    pub address: u64,
    /// Computers with too many devices have several groups, each one with its own buses.
    pub segment: u16,
    pub buses: RangeInclusive<u8>,
}

pub(super) fn parse(table: &[u8]) -> impl Iterator<Item = ConfigurationSpace> {
    const RESERVED: usize = 8;
    let entries = table.get(HEADER_LEN + RESERVED..).unwrap_or_default().as_chunks::<16>().0;
    entries.iter().map(|entry| ConfigurationSpace {
        address: u64_at(entry, 0),
        segment: u16_at(entry, 8),
        buses: entry[10]..=entry[11],
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn table(entries: &[[u8; 16]]) -> Vec<u8> {
        let mut table = vec![0xff; HEADER_LEN + 8];
        table.extend(entries.concat());
        table
    }

    /// That of QEMU: 256 buses at 0xb000_0000.
    const QEMU: [u8; 16] = [0, 0, 0, 0xb0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0, 0, 0, 0];

    #[test]
    fn says_where_each_group_of_buses_is() {
        let other = [0, 0, 0, 0, 0x40, 0, 0, 0, 1, 2, 0x80, 0x9f, 0xff, 0xff, 0xff, 0xff];
        let found: Vec<_> = parse(&table(&[QEMU, other])).collect();
        let first = ConfigurationSpace { address: 0xb000_0000, segment: 0, buses: 0..=0xff };
        let second = ConfigurationSpace { address: 0x40_0000_0000, segment: 0x201, buses: 0x80..=0x9f };
        assert_eq!(found, [first, second]);
    }

    #[test]
    fn what_is_not_whole_is_ignored() {
        let whole = table(&[QEMU]);
        for len in 0..whole.len() {
            assert_eq!(parse(&whole[..len]).count(), 0, "{len}");
        }
        assert_eq!(parse(&[&whole[..], &[0; 15]].concat()).count(), 1);
    }
}
