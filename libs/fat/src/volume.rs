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

//! Where everything is in a volume, and what is in its directories.

use crate::{Disk, Name, PIECE, Problem, SECTOR};

/// Clusters are the pieces in which the contents of the files are divided. These are not of any.
pub(crate) const FIRST_CLUSTER: u32 = 2;
/// How many entries of the table there are in each of its sectors.
pub(crate) const ENTRIES: u32 = (SECTOR / 4) as u32;
/// The other bits of an entry of the table are not of anybody (FAT32, "FAT Type Determination").
const OF_ENTRY: u32 = 0x0fff_ffff;
/// Whatever is from here on is the last one of a file, or of a directory.
const LAST: u32 = 0x0fff_fff8;
/// The size of what a directory has for each file.
pub(crate) const RECORD: usize = 32;
/// How long a directory can be: more than what any system lets it have.
const MOST_RECORDS: u32 = 1 << 16;

pub(crate) const DIRECTORY: u8 = 0x10;
/// The name of the volume, or a part of a long name.
const NOT_A_FILE: u8 = 0x08;
/// The first byte of a record that is of no file, and of those after the last one.
const DELETED: u8 = 0xe5;
const NEVER_USED: u8 = 0;

pub(crate) fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn half(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

/// A volume in which this can write. Nobody else can be writing in it.
#[derive(Debug)]
pub struct Volume<D> {
    pub(crate) disk: D,
    /// The first sector of the table, how long it is, and how many there are, one after the other.
    pub(crate) table: u64,
    pub(crate) table_len: u64,
    pub(crate) copies: u64,
    /// The sector where the first cluster is, how many sectors each one has, and how many there are.
    pub(crate) data: u64,
    pub(crate) cluster_len: u32,
    pub(crate) clusters: u32,
    root: Directory,
    /// The sector that says how much is free, until this has said that nobody knows.
    pub(crate) count_of_free: Option<u64>,
}

/// By its first cluster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Directory(pub(crate) u32);

/// What a directory says of something that it has.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Record<'a>(pub &'a [u8; RECORD]);

impl Record<'_> {
    fn is_last(&self) -> bool {
        self.0[0] == NEVER_USED
    }

    fn is_free(&self) -> bool {
        [NEVER_USED, DELETED].contains(&self.0[0])
    }

    fn attributes(&self) -> u8 {
        self.0[11]
    }

    /// If it is of a file or of a directory.
    fn name(&self) -> Option<Name> {
        let is_other = self.is_free() || self.attributes() & NOT_A_FILE != 0;
        let (name, _) = self.0.split_first_chunk().expect("it is longer than a name");
        (!is_other).then_some(Name(*name))
    }

    fn first(&self) -> u32 {
        u32::from(half(self.0, 20)) << 16 | u32::from(half(self.0, 26))
    }
}

/// Where a record is: its sector, and its place there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub sector: u64,
    pub offset: usize,
}

impl<D: Disk> Volume<D> {
    /// Looks at what there is. FAT32, "Boot Sector and BPB" and "FAT Type Determination".
    pub fn open(mut disk: D) -> Result<Self, Problem<D::Error>> {
        let mut boot = [0; SECTOR];
        disk.read(0, &mut boot)?;
        let is_known = boot[510..] == [0x55, 0xaa]
            && usize::from(half(&boot, 11)) == SECTOR
            // There are only these in the other kinds of FAT, or in both.
            && [17, 19, 22].iter().all(|at| half(&boot, *at) == 0)
            // The version, and whether only one of the tables is up to date.
            && half(&boot, 42) == 0
            && half(&boot, 40) & 0x80 == 0;
        // More than 64 sectors of 512 bytes "do not work properly".
        let cluster_len = boot[13];
        if !is_known || !cluster_len.is_power_of_two() || cluster_len > 64 {
            return Err(Problem::Unknown);
        }
        let reserved = u64::from(half(&boot, 14));
        let copies = u64::from(boot[16]);
        let [count, table_len, root] = [32, 36, 44].map(|at| u64::from(word(&boot, at)));
        // The last one can be greater than what fits in an entry, but it is of no use then.
        let data = reserved + copies * table_len;
        let clusters = count.checked_sub(data).ok_or(Problem::Damaged)? / u64::from(cluster_len);
        // With fewer than this it is of another kind, whatever it says.
        if clusters < 65525 {
            return Err(Problem::Unknown);
        }
        let end = clusters + u64::from(FIRST_CLUSTER);
        let makes_sense = reserved > 0
            && (1..=2).contains(&copies)
            && count <= disk.count()
            && end <= u64::from(OF_ENTRY - 15)
            && end <= table_len * u64::from(ENTRIES)
            && (u64::from(FIRST_CLUSTER)..end).contains(&root);
        if !makes_sense {
            return Err(Problem::Damaged);
        }
        let count_of_free = Some(u64::from(half(&boot, 48))).filter(|at| (1..reserved).contains(at));
        Ok(Self {
            disk,
            table: reserved,
            table_len,
            copies,
            data,
            cluster_len: cluster_len.into(),
            clusters: clusters as u32,
            root: Directory(root as u32),
            count_of_free,
        })
    }

    /// The directory at the end of that path from the root.
    pub fn directory(&mut self, path: &[Name]) -> Result<Directory, Problem<D::Error>> {
        path.iter().try_fold(self.root, |directory, wanted| {
            let found = self.search(directory, |record, _| {
                let is_it = record.name() == Some(*wanted);
                is_it.then(|| (record.attributes() & DIRECTORY != 0).then_some(record.first()))
            });
            let first = found?.flatten().ok_or(Problem::Missing)?;
            if self.has(first) { Ok(Directory(first)) } else { Err(Problem::Damaged) }
        })
    }

    /// Tells the name of each thing that there is in a directory.
    pub fn names(
        &mut self,
        directory: Directory,
        mut tell: impl FnMut(Name),
    ) -> Result<(), Problem<D::Error>> {
        let nothing = self.search(directory, |record, _| {
            record.name().into_iter().for_each(&mut tell);
            None::<()>
        });
        nothing.map(|_| ())
    }

    /// A place for another file in a directory. This looks at the whole directory: if there was something after
    /// what seems to be the end, it would appear when the end moves.
    pub(crate) fn free_place(
        &mut self,
        directory: Directory,
        name: Name,
    ) -> Result<Place, Problem<D::Error>> {
        let (mut place, mut has_ended) = (None, false);
        let mistake = self.go_over(directory, |record, at| {
            has_ended |= record.is_last();
            if record.is_free() && place.is_none() {
                place = Some(at);
            }
            match record.name() {
                _ if has_ended && !record.is_last() => Some(Problem::Damaged),
                Some(other) if other == name => Some(Problem::Repeated),
                _ => None,
            }
        })?;
        mistake.map_or(place.ok_or(Problem::Full), Err)
    }

    /// Until the last one, or until `look` gives something.
    fn search<T>(
        &mut self,
        directory: Directory,
        mut look: impl FnMut(Record, Place) -> Option<T>,
    ) -> Result<Option<T>, Problem<D::Error>> {
        let found = self.go_over(directory, |record, place| {
            if record.is_last() { Some(None) } else { look(record, place).map(Some) }
        });
        found.map(Option::flatten)
    }

    /// Looks at each record, also those that are free, until `look` gives something.
    fn go_over<T>(
        &mut self,
        Directory(first): Directory,
        mut look: impl FnMut(Record, Place) -> Option<T>,
    ) -> Result<Option<T>, Problem<D::Error>> {
        let mut known = Known { sector: None, bytes: [0; SECTOR] };
        let mut cluster = first;
        // If the clusters go round in circles, this ends.
        let mut left = MOST_RECORDS.div_ceil(self.cluster_len * (SECTOR / RECORD) as u32);
        while left > 0 {
            let (count, next) = self.together(cluster, &mut known)?;
            let start = self.sector_of(cluster);
            let end = start + u64::from(count * self.cluster_len);
            for start in (start..end).step_by(PIECE / SECTOR) {
                let mut bytes = [0; PIECE];
                let bytes = &mut bytes[..PIECE.min((end - start) as usize * SECTOR)];
                self.disk.read(start, bytes)?;
                for (index, record) in bytes.as_chunks().0.iter().enumerate() {
                    let at = index * RECORD;
                    let place = Place { sector: start + (at / SECTOR) as u64, offset: at % SECTOR };
                    if let Some(found) = look(Record(record), place) {
                        return Ok(Some(found));
                    }
                }
            }
            let Some(next) = next else { return Ok(None) };
            cluster = next;
            left = left.saturating_sub(count);
        }
        Err(Problem::Damaged)
    }

    /// How many clusters there are from that one that follow one another, of those that can be read at once, and
    /// the one that comes after them.
    fn together(&mut self, first: u32, known: &mut Known) -> Result<(u32, Option<u32>), Problem<D::Error>> {
        let most = (PIECE / SECTOR) as u32 / self.cluster_len;
        let mut count = 1;
        loop {
            let next = self.next(first + count - 1, known)?;
            if count >= most || next != Some(first + count) {
                return Ok((count, next));
            }
            count += 1;
        }
    }

    /// The cluster that follows, if there is one. FAT32, "FAT Data Structure".
    fn next(&mut self, cluster: u32, known: &mut Known) -> Result<Option<u32>, Problem<D::Error>> {
        let sector = self.table + u64::from(cluster / ENTRIES);
        if known.sector != Some(sector) {
            self.disk.read(sector, &mut known.bytes)?;
            known.sector = Some(sector);
        }
        match word(&known.bytes, (cluster % ENTRIES) as usize * 4) & OF_ENTRY {
            LAST.. => Ok(None),
            next if self.has(next) => Ok(Some(next)),
            _ => Err(Problem::Damaged),
        }
    }

    fn has(&self, cluster: u32) -> bool {
        (FIRST_CLUSTER..FIRST_CLUSTER + self.clusters).contains(&cluster)
    }

    pub(crate) fn sector_of(&self, cluster: u32) -> u64 {
        self.data + u64::from(cluster - FIRST_CLUSTER) * u64::from(self.cluster_len)
    }
}

/// A sector of the table that has just been read, because the next one that is needed will be the same.
struct Known {
    sector: Option<u64>,
    bytes: [u8; SECTOR],
}

/// Whether nobody has that cluster.
pub(crate) fn is_free(entry: u32) -> bool {
    entry & OF_ENTRY == 0
}
