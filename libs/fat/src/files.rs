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

//! New files, which only can grow.

use crate::volume::{ENTRIES, FIRST_CLUSTER, Place, RECORD, is_free, word};
use crate::{Directory, Disk, Name, PIECE, Problem, SECTOR, Volume};

/// It has changed since somebody made a copy of it.
const ARCHIVE: u8 = 0x20;
const LAST_CLUSTER: u32 = 0x0fff_ffff;
/// The first of January of 1980 (FAT32, "Date and Time Formats"): nothing knows yet what day it is.
const DATE: u16 = 1 << 5 | 1;

/// One that this has made.
#[derive(Clone, Debug)]
pub struct NewFile {
    name: Name,
    place: Place,
    /// All its clusters are together, and there is room for this many bytes.
    pub(crate) first: u32,
    most: u32,
    len: u32,
    /// What there is in its last sector, if it is not full.
    tail: [u8; SECTOR],
}

impl NewFile {
    pub fn name(&self) -> Name {
        self.name
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// How many bytes more there can be.
    pub fn room(&self) -> u32 {
        self.most - self.len
    }

    fn tail(&self) -> &[u8] {
        &self.tail[..self.len as usize % SECTOR]
    }
}

impl<D: Disk> Volume<D> {
    /// Prepares a file with room for `most` bytes, if as many as `spare` would still be free. There is nothing on
    /// the disk until something is written in it, and nobody else can write meanwhile.
    ///
    /// It takes whole sectors of the table that are not of anybody. So the ones where the other files are never
    /// have to be written again.
    pub fn create(
        &mut self,
        directory: Directory,
        name: Name,
        most: u32,
        spare: u64,
    ) -> Result<NewFile, Problem<D::Error>> {
        let place = self.free_place(directory, name)?;
        let first = self.find_room(most, spare)?.ok_or(Problem::Full)?;
        Ok(NewFile { name, place, first, most, len: 0, tail: [0; SECTOR] })
    }

    /// The first cluster of as many as it takes to have that many bytes.
    fn find_room(&mut self, most: u32, spare: u64) -> Result<Option<u32>, Problem<D::Error>> {
        let wanted = u64::from(self.clusters_for(most).div_ceil(ENTRIES));
        // Those of which all entries are of a cluster that there is.
        let whole = 1..u64::from((FIRST_CLUSTER + self.clusters) / ENTRIES);
        let used = u64::from((FIRST_CLUSTER + self.clusters).div_ceil(ENTRIES));
        let enough = (spare + u64::from(most)).div_ceil(self.cluster_bytes().into());
        let (mut free, mut together, mut found) = (0u64, 0, None);
        for start in (0..used).step_by(PIECE / SECTOR) {
            let count = (used - start).min((PIECE / SECTOR) as u64);
            // What both have, if there are two: a sector is of nobody only if they agree.
            let (mut first, mut all) = ([0; PIECE], [0; PIECE]);
            for copy in 0..self.copies {
                let mut bytes = [0; PIECE];
                let bytes = &mut bytes[..count as usize * SECTOR];
                self.disk.read(self.table + copy * self.table_len + start, bytes)?;
                if copy == 0 {
                    first[..bytes.len()].copy_from_slice(bytes);
                }
                all.iter_mut().zip(bytes).for_each(|(all, byte)| *all |= *byte);
            }
            for (sector, (first, all)) in
                (start..start + count).zip(first.chunks(SECTOR).zip(all.chunks(SECTOR)))
            {
                // The first two entries are of no cluster, and maybe some at the end.
                let clusters = sector as u32 * ENTRIES..(sector as u32 + 1) * ENTRIES;
                let there = FIRST_CLUSTER..FIRST_CLUSTER + self.clusters;
                let entries = clusters.zip((0..SECTOR).step_by(4).map(|at| word(first, at)));
                free += entries.filter(|(cluster, entry)| there.contains(cluster) && is_free(*entry)).count()
                    as u64;
                let is_free = whole.contains(&sector) && all.iter().all(|byte| *byte == 0);
                together = if is_free { together + 1 } else { 0 };
                if together == wanted && found.is_none() {
                    found = Some((sector + 1 - wanted) as u32 * ENTRIES);
                }
            }
            if found.is_some() && free >= enough {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// Writes something more, and does not come back until it is safe. If it fails, what was safe before still is,
    /// and nobody knows whether the rest is there. The same can be tried again, also with something else after it.
    pub fn append(&mut self, file: &mut NewFile, bytes: &[u8]) -> Result<(), Problem<D::Error>> {
        let len = u32::try_from(bytes.len()).ok().filter(|len| *len <= file.room()).ok_or(Problem::Full)?;
        if len == 0 {
            return Ok(());
        }
        self.forget_count_of_free()?;
        self.write_contents(file, bytes)?;
        let len = file.len + len;
        self.write_table(file, len)?;
        self.disk.sync()?;
        // Only now, whoever reads the file can get there.
        self.write_record(file, len)?;
        self.disk.sync()?;

        let end = [file.tail(), bytes].map(<[u8]>::len).iter().sum::<usize>();
        let kept = end % SECTOR;
        let mut tail = [0; SECTOR];
        let old = kept.saturating_sub(bytes.len());
        tail[..old].copy_from_slice(&file.tail()[..old]);
        tail[old..kept].copy_from_slice(&bytes[bytes.len() - (kept - old)..]);
        (file.tail, file.len) = (tail, len);
        Ok(())
    }

    /// The first sector could already have something, which is written again.
    fn write_contents(&mut self, file: &NewFile, bytes: &[u8]) -> Result<(), D::Error> {
        let mut sector = self.sector_of(file.first) + u64::from(file.len) / SECTOR as u64;
        let mut piece = [0; PIECE];
        let mut filled = file.tail().len();
        piece[..filled].copy_from_slice(file.tail());
        let mut rest = bytes;
        while !rest.is_empty() {
            let (now, later) = rest.split_at(rest.len().min(PIECE - filled));
            piece[filled..filled + now.len()].copy_from_slice(now);
            let end = (filled + now.len()).next_multiple_of(SECTOR);
            piece[filled + now.len()..end].fill(0);
            self.disk.write(sector, &piece[..end])?;
            sector += (end / SECTOR) as u64;
            (rest, filled) = (later, 0);
        }
        Ok(())
    }

    /// Gives clusters to a file for it to have that many bytes. All the entries of those sectors are of this file.
    fn write_table(&mut self, file: &NewFile, len: u32) -> Result<(), D::Error> {
        let [old, new] = [file.len, len].map(|len| self.clusters_for(len));
        if old == new {
            return Ok(());
        }
        // The last one that it has leads to the first new one.
        let last = file.first + new - 1;
        let sectors = (file.first + old.saturating_sub(1)) / ENTRIES..=last / ENTRIES;
        // The end goes first: nothing leads to a cluster that seems to be of nobody.
        for sector in sectors.clone().rev() {
            let mut bytes = [0; SECTOR];
            for (cluster, entry) in (sector * ENTRIES..).zip(bytes.as_chunks_mut().0) {
                *entry = match cluster {
                    cluster if cluster > last => 0,
                    cluster if cluster == last => LAST_CLUSTER,
                    cluster => cluster + 1,
                }
                .to_le_bytes();
            }
            for copy in 0..self.copies {
                self.disk.write(self.table + copy * self.table_len + u64::from(sector), &bytes)?;
            }
            if sector != *sectors.start() {
                self.disk.sync()?;
            }
        }
        Ok(())
    }

    /// FAT32, "FAT 32 Byte Directory Entry Structure".
    fn write_record(&mut self, file: &NewFile, len: u32) -> Result<(), D::Error> {
        let mut record = [0; RECORD];
        record[..Name::LEN].copy_from_slice(&file.name.0);
        record[11] = ARCHIVE;
        let [low, high] = [file.first as u16, (file.first >> 16) as u16];
        for (at, field) in [(20, high), (24, DATE), (26, low)] {
            record[at..at + 2].copy_from_slice(&field.to_le_bytes());
        }
        record[28..].copy_from_slice(&len.to_le_bytes());
        // The others there are of other new files.
        let Place { sector, offset } = file.place;
        let mut bytes = [0; SECTOR];
        self.disk.read(sector, &mut bytes)?;
        bytes[offset..offset + RECORD].copy_from_slice(&record);
        self.disk.write(sector, &bytes)
    }

    /// Says that somebody has to count what is free, if there is a number that is going to be wrong.
    /// FAT32, "FAT32 FSInfo Sector Structure and Backup Boot Sector".
    fn forget_count_of_free(&mut self) -> Result<(), D::Error> {
        const UNKNOWN: u32 = !0;
        const COUNT: usize = 488;
        let Some(sector) = self.count_of_free else { return Ok(()) };
        let mut bytes = [0; SECTOR];
        self.disk.read(sector, &mut bytes)?;
        let marks = [(0, 0x4161_5252), (484, 0x6141_7272), (508, 0xaa55_0000)];
        let is_right = marks.iter().all(|(at, mark)| word(&bytes, *at) == *mark);
        if is_right && word(&bytes, COUNT) != UNKNOWN {
            bytes[COUNT..COUNT + 4].copy_from_slice(&UNKNOWN.to_le_bytes());
            self.disk.write(sector, &bytes)?;
            self.disk.sync()?;
        }
        self.count_of_free = None;
        Ok(())
    }

    fn cluster_bytes(&self) -> u32 {
        self.cluster_len * SECTOR as u32
    }

    fn clusters_for(&self, len: u32) -> u32 {
        len.div_ceil(self.cluster_bytes())
    }
}
