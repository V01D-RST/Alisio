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

//! The partitions of a disk (UEFI, sections 5.2 and 5.3).
//!
//! This only believes in a table that is right in all that can be checked: writing where somebody else has
//! something is worse than not writing. For the same reason, if the first table is wrong nobody looks at the
//! second one, at the end of the disk.

use core::array;
use core::ops::RangeInclusive;

use super::SECTOR;

/// How many a disk can have. Each one needs two doors: see [`super::service`].
pub const MOST_PARTITIONS: usize = 15;

/// A number that nobody else should have, as it is on the disk.
pub type Guid = [u8; 16];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partition {
    /// Its place in the table, from 1.
    pub number: u32,
    /// What it is for.
    pub kind: Guid,
    /// Which one it is.
    pub id: Guid,
    /// Its first sector, and how many it has.
    pub start: u64,
    pub count: u64,
}

pub type Partitions = [Option<Partition>; MOST_PARTITIONS];

/// Why there are none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrong<P> {
    /// The disk cannot be read.
    Disk(P),
    /// There is no table, or it is of the kind that this does not know.
    NoTable,
    /// There is one, but something in it cannot be so.
    BadTable,
    /// This has no room for all of them.
    TooMany,
}

impl<P: core::fmt::Display> core::fmt::Display for Wrong<P> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Self::Disk(problem) => problem.fmt(f),
            Self::NoTable => write!(f, "it has no GPT"),
            Self::BadTable => write!(f, "its partition table is wrong"),
            Self::TooMany => write!(f, "it has more than {MOST_PARTITIONS} partitions"),
        }
    }
}

/// What is needed from the header.
struct Header {
    /// Where the entries start, how many there are, and how big each one is.
    entries: u64,
    count: usize,
    size: usize,
    /// Of all of them.
    sum: u32,
    usable: RangeInclusive<u64>,
}

/// Looks for them in a disk with that many sectors. `read` gives one of them.
pub fn find<P>(
    sectors: u64,
    mut read: impl FnMut(u64) -> Result<[u8; SECTOR], P>,
) -> Result<Partitions, Wrong<P>> {
    let mut get = |sector: u64| {
        if sector < sectors { read(sector).map_err(Wrong::Disk) } else { Err(Wrong::BadTable) }
    };
    if !is_protective(&get(0)?) {
        return Err(Wrong::NoTable);
    }
    let header = &get(1)?;
    if !header.starts_with(b"EFI PART") {
        return Err(Wrong::NoTable);
    }
    let Header { entries, count, size, sum, usable } = read_header(header, sectors).ok_or(Wrong::BadTable)?;
    let len = count * size;
    let mut all = [None; MOST_PARTITIONS];
    let mut places = all.iter_mut();
    let mut check = Sum::new();
    for offset in (0..len).step_by(SECTOR) {
        let sector = get(entries + (offset / SECTOR) as u64)?;
        let sector = &sector[..SECTOR.min(len - offset)];
        check.add(sector);
        // Of those that take several sectors, all that matters is in the first one.
        for at in (0..sector.len()).step_by(size).filter(|at| (offset + at).is_multiple_of(size)) {
            let number = (offset + at) / size + 1;
            let Some(partition) = read_entry(&sector[at..], number as u32) else { continue };
            let partition = partition.filter(|one| is_there(one, &usable)).ok_or(Wrong::BadTable)?;
            *places.next().ok_or(Wrong::TooMany)? = Some(partition);
        }
    }
    if check.get() != sum || overlap(&all) {
        return Err(Wrong::BadTable);
    }
    Ok(all)
}

/// Whether the first sector says that the disk has a GPT (table 5.3). If not, somebody has divided it in the old
/// way afterwards, and what there is of the GPT is not true any more.
fn is_protective(sector: &[u8; SECTOR]) -> bool {
    const RECORDS: usize = 446;
    const RECORD: usize = 16;
    const KIND: usize = 4;
    const PROTECTIVE: u8 = 0xee;
    let mut kinds = (0..4).map(|index| sector[RECORDS + index * RECORD + KIND]);
    sector[510..] == [0x55, 0xaa] && kinds.any(|kind| kind == PROTECTIVE)
}

fn long(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(array::from_fn(|index| bytes[at + index]))
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(array::from_fn(|index| bytes[at + index]))
}

/// Table 5.5, and what has to be checked after it.
fn read_header(sector: &[u8; SECTOR], sectors: u64) -> Option<Header> {
    const REVISION: u32 = 0x0001_0000;
    const LEAST: usize = 92;
    const SUM: usize = 16;
    const ENTRY: usize = 128;
    /// More than any that is known, and it takes a moment to read them.
    const MOST_BYTES: usize = 1 << 16;
    let size = word(sector, 12) as usize;
    if word(sector, 8) != REVISION || !(LEAST..=SECTOR).contains(&size) || long(sector, 24) != 1 {
        return None;
    }
    let mut check = Sum::new();
    // Its own place counts as zeros.
    [&sector[..SUM], &[0; 4], &sector[SUM + 4..size]].into_iter().for_each(|part| check.add(part));
    if check.get() != word(sector, SUM) {
        return None;
    }
    let usable = long(sector, 40)..=long(sector, 48);
    let (entries, count, size) = (long(sector, 72), word(sector, 80) as usize, word(sector, 84) as usize);
    let is_right = size.is_power_of_two()
        && size >= ENTRY
        && count > 0
        && count.checked_mul(size).is_some_and(|all| all <= MOST_BYTES)
        && *usable.end() < sectors;
    // Neither the header nor the entries can be where the partitions are.
    let end = entries.checked_add((count.checked_mul(size)?.div_ceil(SECTOR)) as u64)?;
    let is_before = entries > 1 && end <= *usable.start();
    (is_right && is_before).then_some(Header { entries, count, size, sum: word(sector, 88), usable })
}

/// Table 5.6. Gives `None` if it is not used, and nothing inside if it ends before it starts.
fn read_entry(bytes: &[u8], number: u32) -> Option<Option<Partition>> {
    let [kind, id] = [0, 16].map(|at| array::from_fn(|index| bytes[at + index]));
    if kind == [0; 16] {
        return None;
    }
    let (start, last) = (long(bytes, 32), long(bytes, 40));
    let count = last.checked_sub(start).and_then(|count| count.checked_add(1));
    Some(count.map(|count| Partition { number, kind, id, start, count }))
}

fn is_there(partition: &Partition, usable: &RangeInclusive<u64>) -> bool {
    let last = partition.start + (partition.count - 1);
    usable.contains(&partition.start) && usable.contains(&last)
}

fn overlap(all: &Partitions) -> bool {
    all.iter().flatten().enumerate().any(|(index, one)| {
        all.iter()
            .flatten()
            .skip(index + 1)
            .any(|other| one.start < other.start + other.count && other.start < one.start + one.count)
    })
}

/// CRC-32, with the polynomial 0x04C11DB7 and its bits in the other order.
struct Sum(u32);

impl Sum {
    fn new() -> Self {
        Self(!0)
    }

    fn add(&mut self, bytes: &[u8]) {
        let step = |sum: u32| if sum & 1 == 1 { sum >> 1 ^ 0xedb8_8320 } else { sum >> 1 };
        for byte in bytes {
            self.0 = (0..8).fold(self.0 ^ u32::from(*byte), |sum, _| step(sum));
        }
    }

    fn get(&self) -> u32 {
        !self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECTORS: u64 = 1000;
    const KIND: Guid = [7; 16];

    fn sum(bytes: &[u8]) -> u32 {
        let mut sum = Sum::new();
        sum.add(bytes);
        sum.get()
    }

    /// A disk with a table. What is in it can be changed before the sums are calculated.
    struct Example {
        header: [u8; SECTOR],
        entries: Vec<u8>,
        first: [u8; SECTOR],
    }

    impl Example {
        fn new(count: usize, size: usize, partitions: &[(u64, u64)]) -> Self {
            let mut entries = vec![0; (count * size).next_multiple_of(SECTOR)];
            for (index, (start, last)) in partitions.iter().enumerate() {
                let entry = &mut entries[2 * index * size..];
                entry[..16].copy_from_slice(&KIND);
                entry[16..32].fill(index as u8 + 1);
                entry[32..40].copy_from_slice(&start.to_le_bytes());
                entry[40..48].copy_from_slice(&last.to_le_bytes());
            }
            let mut header = [0; SECTOR];
            header[..8].copy_from_slice(b"EFI PART");
            header[8..12].copy_from_slice(&[0, 0, 1, 0]);
            header[12] = 92;
            header[24] = 1;
            header[32..40].copy_from_slice(&(SECTORS - 1).to_le_bytes());
            header[40..48].copy_from_slice(&(2 + (entries.len() / SECTOR) as u64).to_le_bytes());
            header[48..56].copy_from_slice(&900_u64.to_le_bytes());
            header[72] = 2;
            header[80..84].copy_from_slice(&(count as u32).to_le_bytes());
            header[84..88].copy_from_slice(&(size as u32).to_le_bytes());
            let mut first = [0; SECTOR];
            first[446 + 4] = 0xee;
            first[510..].copy_from_slice(&[0x55, 0xaa]);
            let mut example = Self { header, entries, first };
            example.sign(count * size);
            example
        }

        fn sign(&mut self, len: usize) {
            self.header[88..92].copy_from_slice(&sum(&self.entries[..len]).to_le_bytes());
            self.sign_header();
        }

        fn sign_header(&mut self) {
            self.header[16..20].fill(0);
            let size = usize::from(self.header[12]) + 256 * usize::from(self.header[13]);
            let sum = sum(&self.header[..size.min(SECTOR)]);
            self.header[16..20].copy_from_slice(&sum.to_le_bytes());
        }

        fn find(&self) -> Result<Partitions, Wrong<u64>> {
            find(SECTORS, |sector| match sector {
                0 => Ok(self.first),
                1 => Ok(self.header),
                _ => {
                    let start = (sector as usize - 2) * SECTOR;
                    let entries = self.entries.get(start..start + SECTOR).ok_or(sector)?;
                    Ok(entries.try_into().unwrap())
                }
            })
        }
    }

    const TWO: [(u64, u64); 2] = [(200, 299), (100, 199)];

    #[test]
    fn the_sum_is_the_one_that_everybody_uses() {
        assert_eq!(sum(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn partitions_are_found_wherever_they_are_in_the_table() {
        for (count, size) in [(128, 128), (4, 128), (5, 128), (3, 256), (8, 512), (4, 1024), (4, 4096)] {
            let all = Example::new(count, size, &TWO).find().expect("it is right");
            let expected =
                |number, id, start| Some(Partition { number, kind: KIND, id: [id; 16], start, count: 100 });
            assert_eq!(all[..3], [expected(1, 1, 200), expected(3, 2, 100), None], "{count} of {size}");
        }
        let limits = Example::new(128, 128, &[(34, 34), (35, 900)]);
        let sizes = limits.find().unwrap().map(|one| one.map(|one| one.count));
        assert_eq!(sizes[..2], [Some(1), Some(866)]);
        assert_eq!(Example::new(128, 128, &[]).find(), Ok([None; _]));
    }

    #[test]
    fn a_table_that_has_been_changed_is_not_believed() {
        let right = Example::new(128, 128, &TWO);
        for byte in (0..92).chain([87, 91]) {
            let mut example = Example { entries: right.entries.clone(), ..right };
            example.header[byte] ^= 0x10;
            let expected = if byte < 8 { Wrong::NoTable } else { Wrong::BadTable };
            assert_eq!(example.find(), Err(expected), "byte {byte} of the header");
        }
        for byte in [0, 31, 40, 300, right.entries.len() - 1] {
            let mut example = Example { entries: right.entries.clone(), ..right };
            example.entries[byte] ^= 1;
            assert_eq!(example.find(), Err(Wrong::BadTable), "byte {byte} of the entries");
        }
        // Nobody looks at what is after the header.
        let mut example = Example { entries: right.entries.clone(), ..right };
        example.header[92] = 1;
        assert!(example.find().is_ok());
    }

    #[test]
    fn a_disk_that_was_divided_in_the_old_way_has_no_table() {
        let right = Example::new(128, 128, &TWO);
        let with = |change: fn(&mut [u8; SECTOR])| {
            let mut example = Example { entries: right.entries.clone(), ..right };
            change(&mut example.first);
            example.find().map(drop)
        };
        assert_eq!(with(|first| first[450] = 0x0c), Err(Wrong::NoTable));
        assert_eq!(with(|first| first[511] = 0), Err(Wrong::NoTable));
        assert_eq!(with(|first| (first[450], first[498]) = (0, 0xee)), Ok(()));
    }

    #[test]
    fn what_cannot_be_is_not_believed_even_if_its_sums_are_right() {
        let with = |partitions: &[(u64, u64)], change: &dyn Fn(&mut Example)| {
            let mut example = Example::new(128, 128, partitions);
            change(&mut example);
            example.sign_header();
            example.find().map(drop)
        };
        let table = |partitions| with(partitions, &|_| ());
        let header = |at: usize, value: u64, len: usize| {
            with(&TWO, &|example| {
                example.header[at..at + len].copy_from_slice(&value.to_le_bytes()[..len]);
            })
        };
        assert_eq!(table(&TWO), Ok(()));
        for wrong in [
            &[(33, 50)][..],
            &[(100, 901)],
            &[(901, 901)],
            &[(100, 99)],
            &[(100, 98)],
            &[(0, u64::MAX)],
            &[(100, 200), (200, 300)],
            &[(100, 300), (200, 210)],
            &[(200, 210), (100, 300)],
        ] {
            assert_eq!(table(wrong), Err(Wrong::BadTable), "{wrong:?}");
        }
        for (at, value, len) in [
            (8, 0x0002_0000, 4),
            (12, 91, 4),
            (12, 513, 4),
            (24, 2, 8),
            // Its entries are where the partitions are, or where the header is, or nowhere.
            (40, 33, 8),
            (72, 1, 8),
            (72, 0, 8),
            (72, 3, 8),
            (72, u64::MAX, 8),
            // It says that the disk is bigger than what it is.
            (48, SECTORS, 8),
            (80, 0, 4),
            (80, 0xffff_ffff, 4),
            (84, 0, 4),
            (84, 64, 4),
            (84, 192, 4),
            (84, 0x8000_0000, 4),
        ] {
            assert_eq!(header(at, value, len), Err(Wrong::BadTable), "{value:#x} at {at}");
        }
        assert_eq!(header(48, SECTORS - 1, 8), Ok(()));
    }

    #[test]
    fn it_does_not_forget_any_partition() {
        let some = |count: u64| (0..count).map(|index| (100 + index, 100 + index)).collect::<Vec<_>>();
        let most = MOST_PARTITIONS as u64;
        let count = |found: Partitions| found.iter().flatten().count();
        assert_eq!(Example::new(128, 128, &some(most)).find().map(count), Ok(MOST_PARTITIONS));
        assert_eq!(Example::new(128, 128, &some(most + 1)).find(), Err(Wrong::TooMany));
    }

    #[test]
    fn a_disk_that_cannot_be_read_has_nothing() {
        let example = Example::new(128, 128, &TWO);
        for bad in [0, 1, 2, 33] {
            let read = |sector| match sector {
                _ if sector == bad => Err("no"),
                0 => Ok(example.first),
                1 => Ok(example.header),
                _ => Ok(example.entries[(sector as usize - 2) * SECTOR..][..SECTOR].try_into().unwrap()),
            };
            assert_eq!(find(SECTORS, read), Err(Wrong::Disk("no")));
        }
        assert_eq!(find::<()>(0, |_| unreachable!()), Err(Wrong::BadTable), "it has no sectors");
        assert_eq!(find::<()>(1, |_| Ok(example.first)), Err(Wrong::BadTable));
    }
}
