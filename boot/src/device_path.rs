//! What a UEFI device path says about a drive (UEFI 2.10, 10.3).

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

#[cfg(test)]
mod tests {
    use super::is_usb_drive;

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
}
