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

//! What a UEFI device path says about a drive (UEFI 2.10, 10.3).

use alisio_abi::boot::BootPartition;

/// Type of the nodes that end a path (table 10.2).
pub const END_TYPE: u8 = 0x7f;

/// Whether the drive hangs from a USB port, given the type and sub-type of each node of
/// its device path. Anything unclear counts as "no": an internal disk is never written.
pub fn is_usb_drive(nodes: impl IntoIterator<Item = (u8, u8)>) -> bool {
    /// Messaging, USB (table 10.19).
    const USB: (u8, u8) = (3, 5);
    /// Another sub-type would start a second path, to another device.
    const END_OF_ALL: u8 = 0xff;
    let mut usb = false;
    for node in nodes {
        match node {
            (END_TYPE, sub_type) => return usb && sub_type == END_OF_ALL,
            node => usb |= node == USB,
        }
    }
    false
}

/// The partition that a node of the path of a drive is about, given its type, its sub-type and what comes after
/// its header. Only if it is of a GUID partition table: the others have no number of their own.
pub fn partition(kind: (u8, u8), data: &[u8]) -> Option<BootPartition> {
    /// Media, hard drive (table 10.54), whose length is 42 with its header.
    const HARD_DRIVE: (u8, u8) = (4, 1);
    /// The last two fields: a GUID partition table, and a signature that is a GUID.
    const GPT: [u8; 2] = [2, 2];
    let data: &[u8; 38] = data.try_into().ok().filter(|_| kind == HARD_DRIVE)?;
    let (number, rest) = data.split_first_chunk()?;
    let (start, rest) = rest.split_first_chunk()?;
    let (count, rest) = rest.split_first_chunk()?;
    let (id, rest) = rest.split_first_chunk()?;
    let [start, count] = [start, count].map(|field| u64::from_le_bytes(*field));
    // Number 0 is the whole disk.
    let number = Some(u32::from_le_bytes(*number)).filter(|number| *number != 0 && rest == GPT)?;
    Some(BootPartition::new(number, *id, start, count))
}

#[cfg(test)]
mod tests {
    use super::{BootPartition, is_usb_drive, partition};

    const ACPI_ROOT: (u8, u8) = (2, 1);
    const PCI: (u8, u8) = (1, 1);
    const USB: (u8, u8) = (3, 5);
    const USB_UNIT: (u8, u8) = (3, 17);
    const PARTITION: (u8, u8) = (4, 1);
    const END: (u8, u8) = (0x7f, 0xff);
    const NEXT_INSTANCE: (u8, u8) = (0x7f, 0x01);

    #[test]
    fn usb_drives_are_recognized_also_behind_hubs() {
        assert!(is_usb_drive([ACPI_ROOT, PCI, USB, PARTITION, END]));
        assert!(is_usb_drive([ACPI_ROOT, PCI, PCI, USB, USB, USB_UNIT, PARTITION, END]));
    }

    #[test]
    fn internal_disks_are_not_usb_drives() {
        for bus in [(3, 1), (3, 2), (3, 10), (3, 18), (3, 23), (3, 26), (3, 29), (5, 1), (2, 5), (4, 5)] {
            assert!(!is_usb_drive([ACPI_ROOT, PCI, bus, PARTITION, END]), "{bus:?}");
        }
        assert!(!is_usb_drive([ACPI_ROOT, PCI, PARTITION, END]));
    }

    #[test]
    fn unclear_paths_are_not_usb_drives() {
        assert!(!is_usb_drive([]));
        assert!(!is_usb_drive([END]));
        assert!(!is_usb_drive([END, USB, END]));
        assert!(!is_usb_drive([PCI, USB, PARTITION])); // cut short
        assert!(!is_usb_drive([PCI, USB, NEXT_INSTANCE, PCI, (3, 23), END])); // two drives
    }

    #[test]
    fn a_partition_is_what_its_node_says() {
        let id = [0xa1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mut node = [&[2, 0, 0, 0][..], &2048u64.to_le_bytes(), &0x1_0000_0001u64.to_le_bytes()].concat();
        node.extend(id);
        node.extend([2, 2]);
        assert_eq!(partition(PARTITION, &node), Some(BootPartition::new(2, id, 2048, 0x1_0000_0001)));
        assert_eq!(partition((4, 2), &node), None, "something else");
        assert_eq!(partition(PARTITION, &node[..37]), None);
        assert_eq!(partition(PARTITION, &[&node[..], &[0]].concat()), None);
        for (place, value) in [(0, 0), (36, 1), (37, 1), (37, 0)] {
            let mut other = node.clone();
            other[place] = value;
            assert_eq!(partition(PARTITION, &other), None, "{place}");
        }
    }
}
