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

//! Rules that an executable must follow before it is mapped, be it the kernel or a program.

use core::ops::Range;

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::{ADDRESSES, Rights, STACK_END, STACK_SIZE};

use crate::Elf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    NoSegments,
    /// Outside the addresses that it may use, not page-aligned, or out of order.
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

/// `allowed` are the addresses that the segments may take.
pub fn check(elf: &Elf, allowed: Range<u64>) -> Result<Span, ImageError> {
    let mut span: Option<Span> = None;
    let mut entry_is_code = false;
    for segment in elf.segments().filter(|s| s.mem_size > 0) {
        if segment.writable && segment.executable {
            return Err(ImageError::WritableCode);
        }
        let end = segment.vaddr + segment.mem_size; // cannot wrap: checked by the parser
        let end_page = end.checked_next_multiple_of(PAGE_SIZE).ok_or(ImageError::BadLayout)?;
        let floor = span.map_or(allowed.start, |s| s.end);
        if segment.vaddr < floor || end_page > allowed.end || !segment.vaddr.is_multiple_of(PAGE_SIZE) {
            return Err(ImageError::BadLayout);
        }
        entry_is_code |= segment.executable && (segment.vaddr..end).contains(&elf.entry());
        span = Some(Span { start: span.map_or(segment.vaddr, |s| s.start), end: end_page });
    }
    let span = span.ok_or(ImageError::NoSegments)?;
    if entry_is_code { Ok(span) } else { Err(ImageError::BadEntry) }
}

/// Something that a program has in its memory when it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part<'a> {
    /// Whole pages.
    pub addresses: Range<u64>,
    /// What goes at the beginning. The rest are zeros.
    pub contents: &'a [u8],
    pub rights: Rights,
}

/// Checks a program, and gives all that it needs: its segments and its stack.
pub fn parts<'a>(elf: &Elf<'a>) -> Result<impl Iterator<Item = Part<'a>> + use<'a>, ImageError> {
    let stack = STACK_END - STACK_SIZE..STACK_END;
    // With a page in between that is never mapped.
    check(elf, ADDRESSES.start..stack.start - PAGE_SIZE)?;
    let data = Rights::READ.and(Rights::WRITE);
    let segments = elf.segments().filter(|s| s.mem_size > 0).map(move |segment| Part {
        // It cannot wrap: `check` has seen where it ends.
        addresses: segment.vaddr..(segment.vaddr + segment.mem_size).next_multiple_of(PAGE_SIZE),
        contents: segment.data,
        rights: match (segment.writable, segment.executable) {
            (true, _) => data,
            (false, true) => Rights::READ.and(Rights::EXECUTE),
            (false, false) => Rights::READ,
        },
    });
    Ok(segments.chain([Part { addresses: stack, contents: &[], rights: data }]))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use alisio_abi::boot::KERNEL_BASE;
    use std::vec;
    use std::vec::Vec;

    /// `(flags, vaddr, mem_size)` per segment.
    fn check_image(entry: u64, segments: &[(u32, u64, u64)]) -> Result<Span, ImageError> {
        check_within(KERNEL_BASE..u64::MAX, entry, segments)
    }

    fn check_within(
        allowed: Range<u64>,
        entry: u64,
        segments: &[(u32, u64, u64)],
    ) -> Result<Span, ImageError> {
        check(&Elf::parse(&file(entry, segments)).unwrap(), allowed)
    }

    fn file(entry: u64, segments: &[(u32, u64, u64)]) -> Vec<u8> {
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
        f
    }

    const RX: u32 = 5;
    const RW: u32 = 6;

    #[test]
    fn accepts_a_well_formed_kernel() {
        let span = check_image(KERNEL_BASE + 8, &[(RX, KERNEL_BASE, 0x1234), (RW, KERNEL_BASE + 0x3000, 1)]);
        assert_eq!(span, Ok(Span { start: KERNEL_BASE, end: KERNEL_BASE + 0x4000 }));
    }

    #[test]
    fn a_program_cannot_reach_beyond_its_addresses() {
        let check = |start, size| check_within(0x1_0000..0x8_0000, start, &[(RX, start, size)]);
        assert_eq!(check(0x1_0000, 0x7_0000), Ok(Span { start: 0x1_0000, end: 0x8_0000 }));
        assert_eq!(check(0x1_0000, 0x7_0001), Err(ImageError::BadLayout));
        assert_eq!(check(0x8_0000, 1), Err(ImageError::BadLayout));
        assert_eq!(check(0, 1), Err(ImageError::BadLayout));
        assert_eq!(check(KERNEL_BASE, 1), Err(ImageError::BadLayout));
    }

    #[test]
    fn a_program_starts_with_its_segments_and_a_stack() {
        let rights = |rights: &[Rights]| rights.iter().fold(Rights::NONE, |all, right| all.and(*right));
        let start = 0x40_0000;
        let file = file(start + 8, &[(RX, start, 0x1234), (4, start + 0x2000, 0), (RW, start + 0x3000, 1)]);
        let elf = Elf::parse(&file).unwrap();
        let all: Vec<_> = parts(&elf).unwrap().map(|p| (p.addresses, p.contents.len(), p.rights)).collect();
        let rx = rights(&[Rights::READ, Rights::EXECUTE]);
        let rw = rights(&[Rights::READ, Rights::WRITE]);
        assert_eq!(
            all,
            [
                (start..start + 0x2000, 0, rx),
                (start + 0x3000..start + 0x4000, 0, rw),
                (STACK_END - STACK_SIZE..STACK_END, 0, rw)
            ]
        );
    }

    #[test]
    fn a_program_cannot_be_next_to_its_stack() {
        let last = STACK_END - STACK_SIZE - PAGE_SIZE;
        let refused = |entry, segments: &[_]| parts(&Elf::parse(&file(entry, segments)).unwrap()).err();
        assert_eq!(refused(last - PAGE_SIZE, &[(RX, last - PAGE_SIZE, PAGE_SIZE)]), None);
        assert_eq!(refused(last, &[(RX, last, 1)]), Some(ImageError::BadLayout));
        assert_eq!(refused(0x1000, &[(RX, 0x1000, 1)]), Some(ImageError::BadLayout));
        assert_eq!(refused(0x40_0000, &[(7, 0x40_0000, 1)]), Some(ImageError::WritableCode));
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
