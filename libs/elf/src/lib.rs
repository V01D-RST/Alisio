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

//! Reader for statically linked x86_64 ELF executables.
//!
//! Layout from the System V ABI, "Object Files" (ELF-64), chapters "ELF Header" and
//! "Program Header". All input is untrusted: [`Elf::parse`] checks everything once,
//! so the accessors cannot fail.
#![no_std]
#![forbid(unsafe_code)]

pub mod image;

const FILE_HEADER_SIZE: usize = 64;
const PROGRAM_HEADER_SIZE: usize = 56;
const MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
/// 64-bit, little-endian, current version (`e_ident[4..7]`).
const CLASS64_LITTLE_ENDIAN_V1: [u8; 3] = [2, 1, 1];
const TYPE_EXECUTABLE: u16 = 2;
const MACHINE_X86_64: u16 = 62;
const SEGMENT_LOAD: u32 = 1;
const FLAG_EXECUTE: u32 = 1;
const FLAG_WRITE: u32 = 2;

fn field<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], ElfError> {
    let end = at.checked_add(N).ok_or(ElfError::Truncated)?;
    bytes.get(at..end).and_then(|b| b.try_into().ok()).ok_or(ElfError::Truncated)
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16, ElfError> {
    field(bytes, at).map(u16::from_le_bytes)
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, ElfError> {
    field(bytes, at).map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], at: usize) -> Result<u64, ElfError> {
    field(bytes, at).map(u64::from_le_bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    /// The file ends before a structure it announces.
    Truncated,
    /// Not an ELF file.
    BadMagic,
    /// ELF, but not a 64-bit little-endian x86_64 fixed-address executable.
    WrongKind,
    /// A program header contradicts itself.
    BadSegment,
}

/// One `PT_LOAD` segment. Memory past `data`, up to `mem_size`, must be zeroed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    pub vaddr: u64,
    pub mem_size: u64,
    pub data: &'a [u8],
    pub writable: bool,
    pub executable: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Elf<'a> {
    file: &'a [u8],
    entry: u64,
    table: usize,
    count: usize,
}

impl<'a> Elf<'a> {
    pub fn parse(file: &'a [u8]) -> Result<Self, ElfError> {
        if field(file, 0)? != MAGIC {
            return Err(ElfError::BadMagic);
        }
        if file.len() < FILE_HEADER_SIZE {
            return Err(ElfError::Truncated);
        }
        let ours = field(file, 4)? == CLASS64_LITTLE_ENDIAN_V1
            && u16_at(file, 16)? == TYPE_EXECUTABLE
            && u16_at(file, 18)? == MACHINE_X86_64
            && usize::from(u16_at(file, 54)?) == PROGRAM_HEADER_SIZE;
        if !ours {
            return Err(ElfError::WrongKind);
        }
        let entry = u64_at(file, 24)?;
        let table = usize::try_from(u64_at(file, 32)?).map_err(|_| ElfError::Truncated)?;
        let count = usize::from(u16_at(file, 56)?);
        let end = table.checked_add(count * PROGRAM_HEADER_SIZE).ok_or(ElfError::Truncated)?;
        if end > file.len() {
            return Err(ElfError::Truncated);
        }
        for i in 0..count {
            load_segment(file, table + i * PROGRAM_HEADER_SIZE)?;
        }
        Ok(Self { file, entry, table, count })
    }

    pub fn entry(&self) -> u64 {
        self.entry
    }

    /// Loadable segments, in file order.
    pub fn segments(&self) -> impl Iterator<Item = Segment<'a>> + use<'a> {
        let (file, table) = (self.file, self.table);
        // `parse` already proved that none of these is an error.
        (0..self.count)
            .filter_map(move |i| load_segment(file, table + i * PROGRAM_HEADER_SIZE).ok().flatten())
    }
}

/// Decodes the program header at `at`; `None` if it is not a loadable segment.
fn load_segment(file: &[u8], at: usize) -> Result<Option<Segment<'_>>, ElfError> {
    if u32_at(file, at)? != SEGMENT_LOAD {
        return Ok(None);
    }
    let flags = u32_at(file, at + 4)?;
    let offset = u64_at(file, at + 8)?;
    let vaddr = u64_at(file, at + 16)?;
    let file_size = u64_at(file, at + 32)?;
    let mem_size = u64_at(file, at + 40)?;
    if file_size > mem_size || vaddr.checked_add(mem_size).is_none() {
        return Err(ElfError::BadSegment);
    }
    let end = offset.checked_add(file_size).ok_or(ElfError::Truncated)?;
    let range = usize::try_from(offset).ok().zip(usize::try_from(end).ok());
    let data = range.and_then(|(start, end)| file.get(start..end)).ok_or(ElfError::Truncated)?;
    Ok(Some(Segment {
        vaddr,
        mem_size,
        data,
        writable: flags & FLAG_WRITE != 0,
        executable: flags & FLAG_EXECUTE != 0,
    }))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    /// A valid executable: a 4-byte RX segment and a data segment with 8 zeroed bytes.
    fn sample() -> Vec<u8> {
        let mut f = std::vec![0u8; 0x200];
        let mut put = |at: usize, bytes: &[u8]| f[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, &[0x7f, b'E', b'L', b'F', 2, 1, 1]);
        put(16, &2u16.to_le_bytes()); // ET_EXEC
        put(18, &62u16.to_le_bytes()); // EM_X86_64
        put(24, &0x40_1000u64.to_le_bytes()); // entry
        put(32, &64u64.to_le_bytes()); // program header offset
        put(54, &56u16.to_le_bytes()); // program header size
        put(56, &3u16.to_le_bytes()); // program header count
        let headers = [
            (1u32, 5u32, 0x100u64, 0x40_1000u64, 4u64, 4u64),
            (4, 4, 0, 0, 0, 0),
            (1, 6, 0x180, 0x40_2000, 2, 10),
        ];
        for (i, (kind, flags, offset, vaddr, file, mem)) in headers.into_iter().enumerate() {
            let at = 64 + i * 56;
            put(at, &kind.to_le_bytes());
            put(at + 4, &flags.to_le_bytes());
            put(at + 8, &offset.to_le_bytes());
            put(at + 16, &vaddr.to_le_bytes());
            put(at + 32, &file.to_le_bytes());
            put(at + 40, &mem.to_le_bytes());
        }
        put(0x100, &[1, 2, 3, 4]);
        put(0x180, &[9, 8]);
        f
    }

    fn patched(at: usize, bytes: &[u8]) -> Result<Vec<u64>, ElfError> {
        let mut f = sample();
        f[at..at + bytes.len()].copy_from_slice(bytes);
        Elf::parse(&f).map(|e| e.segments().map(|s| s.vaddr).collect())
    }

    #[test]
    fn reads_entry_and_loadable_segments_only() {
        let file = sample();
        let elf = Elf::parse(&file).unwrap();
        assert_eq!(elf.entry(), 0x40_1000);
        let segments: Vec<_> = elf.segments().collect();
        assert_eq!(
            segments,
            [
                Segment {
                    vaddr: 0x40_1000,
                    mem_size: 4,
                    data: &[1, 2, 3, 4],
                    writable: false,
                    executable: true
                },
                Segment { vaddr: 0x40_2000, mem_size: 10, data: &[9, 8], writable: true, executable: false },
            ]
        );
    }

    #[test]
    fn rejects_files_that_are_not_ours() {
        assert_eq!(patched(0, b"MZ"), Err(ElfError::BadMagic));
        assert_eq!(patched(4, &[1]), Err(ElfError::WrongKind)); // 32-bit
        assert_eq!(patched(16, &[3]), Err(ElfError::WrongKind)); // position independent
        assert_eq!(patched(18, &[183]), Err(ElfError::WrongKind)); // ARM64
        assert_eq!(patched(54, &[32]), Err(ElfError::WrongKind)); // odd header size
    }

    #[test]
    fn rejects_segments_that_point_outside_the_file_or_wrap_around() {
        assert_eq!(patched(64 + 8, &u64::MAX.to_le_bytes()), Err(ElfError::Truncated));
        assert_eq!(patched(64 + 32, &0x1000u64.to_le_bytes()), Err(ElfError::BadSegment)); // file > memory
        assert_eq!(patched(64 + 16, &u64::MAX.to_le_bytes()), Err(ElfError::BadSegment)); // address wraps
        assert_eq!(patched(32, &u64::MAX.to_le_bytes()), Err(ElfError::Truncated));
        assert_eq!(patched(56, &u16::MAX.to_le_bytes()), Err(ElfError::Truncated));
    }

    #[test]
    fn never_panics_on_truncated_or_corrupted_input() {
        let file = sample();
        for len in 0..file.len() {
            let _ = Elf::parse(&file[..len]).map(|e| e.segments().count());
        }
        for at in 0..64 + 3 * 56 {
            for value in [0u8, 1, 0x7f, 0x80, 0xff] {
                let mut f = file.clone();
                f[at] = value;
                let _ = Elf::parse(&f).map(|e| e.segments().count());
            }
        }
    }
}
