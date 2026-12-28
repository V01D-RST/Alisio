//! Rules a kernel image must follow before we map it.

use alisio_abi::boot::{KERNEL_BASE, PAGE_SIZE};
use alisio_elf::Elf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    NoSegments,
    /// Outside the top 2 GiB, not page-aligned, or out of order.
    BadLayout,
    /// Some memory would be both writable and executable.
    WritableCode,
    /// The entry point is not inside executable code.
    BadEntry,
}

/// Page-aligned virtual range covering every segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: u64,
    pub end: u64,
}

pub fn check(elf: &Elf) -> Result<Span, ImageError> {
    let mut span: Option<Span> = None;
    let mut entry_is_code = false;
    for segment in elf.segments().filter(|s| s.mem_size > 0) {
        if segment.writable && segment.executable {
            return Err(ImageError::WritableCode);
        }
        let end = segment.vaddr + segment.mem_size; // cannot wrap: checked by the parser
        let end_page = end.checked_next_multiple_of(PAGE_SIZE).ok_or(ImageError::BadLayout)?;
        let floor = span.map_or(KERNEL_BASE, |s| s.end);
        if segment.vaddr < floor || !segment.vaddr.is_multiple_of(PAGE_SIZE) {
            return Err(ImageError::BadLayout);
        }
        entry_is_code |= segment.executable && (segment.vaddr..end).contains(&elf.entry());
        span = Some(Span { start: span.map_or(segment.vaddr, |s| s.start), end: end_page });
    }
    let span = span.ok_or(ImageError::NoSegments)?;
    if entry_is_code { Ok(span) } else { Err(ImageError::BadEntry) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(flags, vaddr, mem_size)` per segment.
    fn check_image(entry: u64, segments: &[(u32, u64, u64)]) -> Result<Span, ImageError> {
        let mut f = vec![0u8; 64 + 56 * segments.len()];
        f[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
        f[16] = 2;
        f[18] = 62;
        f[24..32].copy_from_slice(&entry.to_le_bytes());
        f[32] = 64;
        f[54] = 56;
        f[56] = segments.len() as u8;
        for (i, (flags, vaddr, mem)) in segments.iter().enumerate() {
            let header = &mut f[64 + 56 * i..][..56];
            header[0] = 1;
            header[4..8].copy_from_slice(&flags.to_le_bytes());
            header[16..24].copy_from_slice(&vaddr.to_le_bytes());
            header[40..48].copy_from_slice(&mem.to_le_bytes());
        }
        check(&Elf::parse(&f).unwrap())
    }

    const RX: u32 = 5;
    const RW: u32 = 6;

    #[test]
    fn accepts_a_well_formed_kernel() {
        let span = check_image(KERNEL_BASE + 8, &[(RX, KERNEL_BASE, 0x1234), (RW, KERNEL_BASE + 0x3000, 1)]);
        assert_eq!(span, Ok(Span { start: KERNEL_BASE, end: KERNEL_BASE + 0x4000 }));
    }

    #[test]
    fn rejects_images_that_break_a_rule() {
        let k = KERNEL_BASE;
        assert_eq!(check_image(k, &[]), Err(ImageError::NoSegments));
        assert_eq!(check_image(k, &[(7, k, 0x1000)]), Err(ImageError::WritableCode));
        assert_eq!(check_image(0x1000, &[(RX, 0x1000, 0x1000)]), Err(ImageError::BadLayout)); // low half
        assert_eq!(check_image(k + 8, &[(RX, k + 8, 0x1000)]), Err(ImageError::BadLayout)); // unaligned
        // Two segments on the same page could not have different permissions.
        assert_eq!(check_image(k, &[(RX, k, 0x1001), (RW, k + 0x1000, 1)]), Err(ImageError::BadLayout));
        assert_eq!(check_image(k + 0x1000, &[(RX, k, 0x1000)]), Err(ImageError::BadEntry));
        assert_eq!(check_image(k, &[(RW, k, 0x1000)]), Err(ImageError::BadEntry)); // entry in data
        // Rounding up the last page must not wrap to address zero.
        assert_eq!(
            check_image(u64::MAX - 0xfff, &[(RX, u64::MAX - 0xfff, 0xfff)]),
            Err(ImageError::BadLayout)
        );
    }
}
