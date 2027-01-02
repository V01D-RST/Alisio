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

//! With volumes that other programs have made, and a disk that can fail and lose the power at any moment.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

/// Numbers that are always the same for the same seed (xorshift64).
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn one_of<const N: usize>(&mut self, all: [u64; N]) -> u64 {
        all[self.below(N as u64) as usize]
    }

    /// Each limit as often as the others.
    fn below_one_of<const N: usize>(&mut self, limits: [u64; N]) -> u64 {
        let limit = self.one_of(limits);
        self.below(limit)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % limit
    }
}

type Sector = [u8; SECTOR];

/// What a disk has, as changes over an image that many of them have, of which only what is not zero is here.
#[derive(Clone)]
struct Contents {
    image: Rc<HashMap<u64, Sector>>,
    count: u64,
    changes: HashMap<u64, Sector>,
}

impl Contents {
    fn load(path: &Path) -> Self {
        const PIECE: usize = 256 * SECTOR;
        let mut file = File::open(path).expect("it is there");
        let count = file.metadata().expect("it is there").len() / SECTOR as u64;
        let (mut image, mut piece, zeros) = (HashMap::new(), vec![0; PIECE], vec![0; PIECE]);
        for start in (0..count).step_by(PIECE / SECTOR) {
            let len = PIECE.min((count - start) as usize * SECTOR);
            file.read_exact(&mut piece[..len]).expect("it is there");
            if piece[..len] != zeros[..len] {
                let sectors = (start..).zip(piece[..len].as_chunks().0);
                image.extend(
                    sectors.filter(|(_, bytes)| **bytes != [0; SECTOR]).map(|(at, bytes)| (at, *bytes)),
                );
            }
        }
        Self { image: Rc::new(image), count, changes: HashMap::new() }
    }

    fn save(&self, path: &Path) {
        let mut file = File::create(path).expect("there is room");
        file.set_len(self.count * SECTOR as u64).expect("there is room");
        for sector in self.image.keys().chain(self.changes.keys()) {
            file.seek(SeekFrom::Start(sector * SECTOR as u64)).expect("it is there");
            file.write_all(&self.sector(*sector)).expect("there is room");
        }
    }

    fn sector(&self, sector: u64) -> Sector {
        assert!(sector < self.count, "it reads outside");
        *self.changes.get(&sector).or_else(|| self.image.get(&sector)).unwrap_or(&[0; SECTOR])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wrong {
    /// There is no power any more.
    Off,
    /// Only this time.
    Failed,
    /// Something written since the last time that all was safe is not there.
    Lost,
}

/// A disk that keeps for later what is written.
struct Fragile {
    safe: Contents,
    /// Since the last time that all was safe.
    pending: Vec<(u64, Sector)>,
    random: Random,
    /// How many things more it does until the power goes away.
    left: u64,
    /// One of each of these times something fails, or never with 0.
    fails: u64,
    reads: u64,
    writes: u64,
}

impl Fragile {
    fn new(safe: Contents, seed: u64) -> Self {
        let random = Random::new(seed);
        Self { safe, pending: Vec::new(), random, left: u64::MAX, fails: 0, reads: 0, writes: 0 }
    }

    fn step(&mut self) -> Result<(), Wrong> {
        self.left = self.left.checked_sub(1).ok_or(Wrong::Off)?;
        if self.fails > 0 && self.random.below(self.fails) == 0 { Err(Wrong::Failed) } else { Ok(()) }
    }

    /// What is there after the power has gone away: of what was not safe, anything.
    fn after_cut(&mut self) -> Contents {
        let mut contents = self.safe.clone();
        for (sector, bytes) in std::mem::take(&mut self.pending) {
            if self.random.below(2) == 0 {
                contents.changes.insert(sector, bytes);
            }
        }
        contents
    }
}

impl Disk for &mut Fragile {
    type Error = Wrong;

    fn count(&self) -> u64 {
        self.safe.count
    }

    fn read(&mut self, first: u64, buffer: &mut [u8]) -> Result<(), Wrong> {
        self.step()?;
        self.reads += 1;
        assert!(!buffer.is_empty() && buffer.len().is_multiple_of(SECTOR));
        for (sector, bytes) in (first..).zip(buffer.chunks_mut(SECTOR)) {
            let last = self.pending.iter().rfind(|(at, _)| *at == sector).map(|(_, bytes)| *bytes);
            bytes.copy_from_slice(&last.unwrap_or_else(|| self.safe.sector(sector)));
        }
        Ok(())
    }

    fn write(&mut self, first: u64, bytes: &[u8]) -> Result<(), Wrong> {
        let result = self.step();
        assert!(!bytes.is_empty() && bytes.len().is_multiple_of(SECTOR));
        let sectors: Vec<_> = (first..).zip(bytes.as_chunks().0.iter().copied()).collect();
        assert!(first + sectors.len() as u64 <= self.count(), "it writes outside");
        // Some of it can be there even if it fails.
        let done =
            if result.is_ok() { sectors.len() } else { self.random.below(sectors.len() as u64 + 1) as usize };
        self.pending.extend(&sectors[..done]);
        self.writes += 1;
        result
    }

    fn sync(&mut self) -> Result<(), Wrong> {
        match self.step() {
            Err(Wrong::Failed) if self.random.below(2) == 0 => {
                self.safe = self.after_cut();
                return Err(Wrong::Lost);
            }
            result => result?,
        }
        for (sector, bytes) in self.pending.drain(..) {
            self.safe.changes.insert(sector, bytes);
        }
        Ok(())
    }
}

/// A directory that is deleted at the end.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("alisio-fat-{}-{number}", std::process::id()));
        std::fs::create_dir_all(&path).expect("there is room");
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What another program says. `Err` if it finds something wrong.
fn tool(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new(program).args(args).output().expect("dosfstools and mtools must be there");
    if out.status.success() {
        return Ok(out.stdout);
    }
    Err(String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned())
}

fn text(path: &Path) -> &str {
    path.to_str().expect("it is text")
}

const SYSTEM: usize = 300_001;

/// A volume with a few files, and an empty directory in `/ALISIO/LOGS`, made by programs that are not ours.
fn make(sectors_per_cluster: u32, mebibytes: u32, options: &[&str]) -> Contents {
    let folder = Folder::new();
    let (disk, file) = (folder.file("disk"), folder.file("system"));
    let (cluster, blocks) = (sectors_per_cluster.to_string(), (mebibytes * 1024).to_string());
    let usual = ["-F", "32", "-s", &cluster, "-C", text(&disk), &blocks];
    tool("mkfs.fat", &[options, &usual].concat()).expect("it can");
    std::fs::write(&file, system()).expect("there is room");
    let mtools = |program: &str, args: &[&str]| {
        tool(program, &[&["-i", text(&disk)], args].concat()).expect("it can");
    };
    mtools("mmd", &["::/EFI", "::/ALISIO", "::/ALISIO/LOGS"]);
    mtools("mcopy", &[text(&file), "::/EFI/LOADER.EFI"]);
    mtools("mcopy", &[text(&file), "::/ALISIO/A file with a long name.txt"]);
    mtools("mcopy", &[text(&file), "::/ALISIO/LOGS/Another one with a long name.txt"]);
    mtools("mdel", &["::/ALISIO/A file with a long name.txt"]);
    mtools("mcopy", &[text(&file), "::/ALISIO/KERNEL.ELF"]);
    Contents::load(&disk)
}

fn system() -> Vec<u8> {
    (0..SYSTEM as u32).map(|index| (index * 7 + index / 251) as u8).collect()
}

fn small() -> Contents {
    make(1, 40, &[])
}

fn name(base: &str, extension: &str) -> Name {
    Name::new(base, extension).expect("it is right")
}

fn logs<D: Disk<Error = Wrong>>(volume: &mut Volume<D>) -> Directory {
    volume.directory(&[name("ALISIO", ""), name("LOGS", "")]).expect("it is there")
}

/// All the files, read with a program as simple as possible, which knows nothing of the other one. Everything
/// must be right, except that a file can have more clusters than it needs, and that some can be of nobody.
fn read_all(contents: &Contents) -> BTreeMap<String, Vec<u8>> {
    let boot = contents.sector(0);
    let half = |at: usize| u32::from(u16::from_le_bytes([boot[at], boot[at + 1]]));
    let long =
        |bytes: &Sector, at: usize| u32::from_le_bytes(*bytes[at..].first_chunk().expect("it is there"));
    let (per_cluster, reserved, copies) = (u32::from(boot[13]), half(14), u32::from(boot[16]));
    let data = reserved + copies * long(&boot, 36);
    let clusters = 2..2 + (long(&boot, 32) - data) / per_cluster;
    let entry = |cluster: u32| {
        let sector = contents.sector((reserved + cluster / 128).into());
        long(&sector, cluster as usize % 128 * 4) & 0x0fff_ffff
    };
    let free = long(&contents.sector(half(48).into()), 488);
    let right = || clusters.clone().filter(|cluster| entry(*cluster) == 0).count() as u32;
    assert!(free == u32::MAX || free == right(), "it does not have {free} free clusters");
    let mut owners = HashMap::new();
    let mut read = |path: &str, first: u32| {
        let (mut cluster, mut all) = (first, Vec::new());
        while cluster < 0x0fff_fff8 {
            assert!(cluster >= 2, "{path} has a cluster that is free");
            let other = owners.insert(cluster, path.to_owned());
            assert_eq!(other, None, "cluster {cluster} is also of {path}");
            let start = data + (cluster - 2) * per_cluster;
            for sector in start..start + per_cluster {
                all.extend_from_slice(&contents.sector(sector.into()));
            }
            cluster = entry(cluster);
        }
        all
    };
    let mut files = BTreeMap::new();
    let mut directories = vec![(String::new(), long(&boot, 44))];
    while let Some((path, first)) = directories.pop() {
        let records = read(&path, first);
        let mut records = records.as_chunks::<32>().0.iter();
        for record in records.by_ref().take_while(|record| record[0] != 0) {
            if record[0] == 0xe5 || record[0] == b'.' || record[11] & 8 != 0 {
                continue;
            }
            let part =
                |range: std::ops::Range<usize>| String::from_utf8_lossy(&record[range]).trim().to_owned();
            let path = format!("{path}/{}.{}", part(0..8), part(8..11));
            let half = |at: usize| u32::from(u16::from_le_bytes([record[at], record[at + 1]]));
            let (first, len) = (half(20) << 16 | half(26), half(28) | half(30) << 16);
            if record[11] & 0x10 != 0 {
                directories.push((path, first));
                continue;
            }
            assert_eq!((record[11], half(24) >> 5 & 0xf != 0), (0x20, true), "{path}");
            let mut file = if len == 0 { Vec::new() } else { read(&path, first) };
            assert!(file.len() >= len as usize, "{path} is cut: {} of {len}", file.len());
            file.truncate(len as usize);
            assert_eq!(files.insert(path, file), None, "twice");
        }
        assert!(records.all(|record| record[0] == 0), "there is something after the end of {path}");
    }
    files
}

/// Something that is not the same anywhere.
fn something(random: &mut Random, len: usize) -> Vec<u8> {
    let mut all: Vec<u8> =
        (0..len.div_ceil(4)).flat_map(|_| (random.below(1 << 32) as u32).to_le_bytes()).collect();
    all.truncate(len);
    all
}

/// Two programs of others believe that all is right, and read the same.
fn check_with_others(contents: &Contents, expected: &BTreeMap<String, Vec<u8>>) {
    let folder = Folder::new();
    let disk = folder.file("disk");
    contents.save(&disk);
    if let Err(complaint) = tool("fsck.fat", &["-n", text(&disk)]) {
        panic!("{complaint}");
    }
    for (path, bytes) in expected {
        let path = format!("::{}", path.trim_end_matches('.').replace("./", "/"));
        let read = tool("mtype", &["-i", text(&disk), &path]).expect("it is there");
        assert!(read == *bytes, "{path} is not the same");
    }
}

#[test]
fn a_file_is_what_others_read() {
    let kinds = [(1, 40, &[][..]), (8, 300, &["-f", "1"]), (64, 2100, &["-R", "64"]), (2, 80, &["-a"])];
    for (index, (per_cluster, size, options)) in kinds.into_iter().enumerate() {
        let before = make(per_cluster, size, options);
        let mut expected = read_all(&before);
        assert_eq!(expected.len(), 3);
        assert!(expected.values().all(|file| *file == system()));
        let mut random = Random::new(index as u64);
        let mut disk = Fragile::new(before, 1);
        let mut volume = Volume::open(&mut disk).expect("it is right");
        let directory = logs(&mut volume);
        for (number, most) in [(1, 1 << 20), (2, 100), (3, 1 << 16)] {
            let file_name = name(&format!("LOG{number:03}"), "TXT");
            let mut file = volume.create(directory, file_name, most, 1 << 20).expect("there is room");
            let mut all = Vec::new();
            for len in [1, 511, 1, 510, 512, 4096, 5000, 70, 20_000, 1, 300_000, 0] {
                let new = something(&mut random, len);
                let result = volume.append(&mut file, &new);
                if len as u32 > most - all.len() as u32 {
                    assert_eq!(result, Err(Problem::Full));
                    continue;
                }
                assert_eq!(result, Ok(()));
                all.extend(new);
                assert_eq!((file.len(), file.room()), (all.len() as u32, most - all.len() as u32));
            }
            let rest = something(&mut random, file.room() as usize);
            volume.append(&mut file, &rest).expect("it is exactly what there is room for");
            all.extend(rest);
            assert_eq!(volume.append(&mut file, b"x"), Err(Problem::Full));
            expected.insert(format!("/ALISIO./LOGS./LOG{number:03}.TXT"), all);
        }
        assert!(disk.pending.is_empty(), "all is safe");
        assert!(read_all(&disk.safe) == expected);
        check_with_others(&disk.safe, &expected);
    }
}

/// Where a new file can change something: not in what the others need.
#[test]
fn nothing_of_the_others_is_written_again() {
    let before = small();
    let mut disk = Fragile::new(before.clone(), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let (table, data) = (volume.table, volume.data);
    let directory = logs(&mut volume);
    let its_sector = volume.sector_of(directory.0);
    let mut file = volume.create(directory, name("NEW", "TXT"), 1 << 20, 0).expect("there is room");
    for _ in 0..100 {
        volume.append(&mut file, &[b'x'; 5000]).expect("the disk is right");
    }
    let last = volume.sector_of(file.first) + 500_000 / SECTOR as u64;
    let last = disk.safe.sector(last);
    let (contents, rest) = last.split_at(500_000 % SECTOR);
    assert!(contents.iter().all(|byte| *byte == b'x') && rest.iter().all(|byte| *byte == 0));
    // It is a sector of the start, which only says how much is free.
    let allowed = [its_sector, 1];
    for (sector, bytes) in &disk.safe.changes {
        let old = before.sector(*sector);
        if allowed.contains(sector) || *bytes == old {
            continue;
        }
        assert!(*sector >= table, "sector {sector}");
        if *sector < data {
            assert_eq!(old, [0; SECTOR], "sector {sector} of the table has something of another one");
        }
    }
    let system = |contents: &Contents| {
        let mut files = read_all(contents);
        files.remove("/ALISIO./LOGS./NEW.TXT");
        files
    };
    assert!(system(&disk.safe) == system(&before));
}

/// What happens if the power goes away in any moment, and what somebody finds later. Then this starts again with
/// what is there, several times.
#[test]
fn what_was_safe_is_there_after_the_power_goes_away() {
    let kinds = [small(), make(8, 300, &[])];
    for seed in 0..1500 {
        let mut random = Random::new(seed);
        let mut contents = kinds[(seed % 2) as usize].clone();
        let system = read_all(&contents);
        let mut expected = system.clone();
        for round in 1..=3 {
            let mut disk = Fragile::new(contents, seed * 10 + round);
            // It reads many times until the file is ready.
            let fails = [0, 0, 1][(seed % 3) as usize];
            disk.fails = fails * 200;
            let (mut done, mut trying) = (Vec::new(), Vec::new());
            let most = random.one_of([1 << 20, 3 << 16, 5000]) as u32;
            // The start only reads.
            let prepare = |disk: &mut Fragile| {
                let mut volume = Volume::open(disk)?;
                let directory = volume.directory(&[name("ALISIO", ""), name("LOGS", "")])?;
                volume.create(directory, name(&format!("LOG{round}"), "TXT"), most, 0)
            };
            let mut file = loop {
                match prepare(&mut disk) {
                    Ok(file) => break file,
                    Err(problem) => assert_eq!(problem, Problem::Disk(Wrong::Failed), "seed {seed}"),
                }
            };
            assert_eq!(disk.writes, 0);
            disk.fails = fails * 30;
            disk.left = random.below_one_of([20, 200, 2000]);
            let mut volume = loop {
                match Volume::open(&mut disk) {
                    Ok(volume) => break Some(volume),
                    Err(Problem::Disk(Wrong::Failed)) => (),
                    Err(problem) => {
                        assert_eq!(problem, Problem::Disk(Wrong::Off), "seed {seed}");
                        break None;
                    }
                }
            };
            while let Some(volume) = &mut volume
                && file.room() > 0
            {
                // If it has failed, the same again, with something else.
                let more = 1 + random.below_one_of([10, 1000, 100_000]) as usize;
                let more = something(&mut random, more.min(file.room() as usize - trying.len()));
                trying.extend(more);
                match volume.append(&mut file, &trying) {
                    Ok(()) => done.append(&mut trying),
                    Err(Problem::Disk(Wrong::Off)) => break,
                    Err(problem) => assert!(matches!(problem, Problem::Disk(_)), "seed {seed}: {problem:?}"),
                }
            }
            contents = disk.after_cut();
            let mut found = read_all(&contents);
            let path = format!("/ALISIO./LOGS./LOG{round}.TXT");
            let new = found.remove(&path);
            assert!(found == expected, "seed {seed}: something else has changed");
            expected.extend(new.clone().map(|new| (path, new)));
            let new = new.unwrap_or_default();
            let all = [done.clone(), trying].concat();
            assert!(new.len() >= done.len(), "seed {seed}: {} of {} bytes", new.len(), done.len());
            assert!(all.starts_with(&new), "seed {seed}: it is not what was written");
        }
        assert!(expected.iter().filter(|(path, _)| system.contains_key(*path)).eq(&system));
    }
}

/// Each one takes a while in a slow disk, and whoever wants a file may not have much time.
#[test]
fn it_does_not_read_more_than_what_it_needs() {
    let base = small();
    let mut disk = Fragile::new(base.clone(), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let directory = logs(&mut volume);
    // The directory goes on in 40 clusters that are together.
    let other = directory.0 + 128 * 100;
    let entry = volume.table as usize * SECTOR + directory.0 as usize * 4;
    let rest: Vec<_> =
        (1..40).map(|index| other + index).chain([0x0fff_ffff]).flat_map(u32::to_le_bytes).collect();
    let next = other.to_le_bytes();
    let at = entry + 100 * SECTOR;
    assert!(at % SECTOR + rest.len() <= SECTOR);
    let mut disk = Fragile::new(changed(&base, &[(entry, &next), (at, &rest)]), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let directory = logs(&mut volume);
    volume.create(directory, name("NEW", "TXT"), 1 << 20, 4 << 20).expect("there is room");
    // The start of the volume; for the first two directories, a sector of the table and what they have; for the
    // last one, two of the table, its first cluster and the others, of 8 in 8.
    const DIRECTORIES: u64 = 1 + 2 * 2 + 2 + 1 + 40 / 8;
    // What has to be free is 80 sectors of each table, and what is not does not reach 24. Also of 8 in 8.
    const TABLES: u64 = 2 * (80 + 24) / 8;
    assert!(disk.reads <= DIRECTORIES + TABLES, "{} reads", disk.reads);
}

#[test]
fn a_volume_that_is_full_is_not_touched() {
    let mut disk = Fragile::new(small(), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let directory = logs(&mut volume);
    let free = |volume: &mut Volume<&mut Fragile>, most, spare| {
        volume.create(directory, name("NEW", "TXT"), most, spare).map(|_| ())
    };
    assert_eq!(free(&mut volume, 1 << 20, 30 << 20), Ok(()));
    assert_eq!(free(&mut volume, 1 << 20, 39 << 20), Err(Problem::Full));
    assert_eq!(free(&mut volume, 39 << 20, 0), Err(Problem::Full));
    // In a sector of the directory there is room for 16 names, and it has some.
    let mut added = 0;
    let problem = loop {
        let new = volume.create(directory, name(&format!("N{added}"), ""), 1000, 0);
        match new.and_then(|mut file| volume.append(&mut file, b"x")) {
            Ok(()) => added += 1,
            Err(problem) => break problem,
        }
    };
    assert_eq!(problem, Problem::Full);
    let mut names = Vec::new();
    volume.names(directory, |name| names.push(name.to_string())).expect("the disk is right");
    assert_eq!(names.len(), added + 3, "{names:?}");
    assert!((8..=12).contains(&added), "{added}");
    let last = name("N3", "");
    assert_eq!(volume.create(directory, last, 1000, 0).map(|_| ()), Err(Problem::Repeated));
    check_with_others(&disk.safe, &read_all(&disk.safe));
}

/// All that is free counts, and nothing else does.
#[test]
fn what_has_to_stay_free_is_exact() {
    let mut disk = Fragile::new(small(), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let directory = logs(&mut volume);
    let (table, clusters) = (volume.table, volume.clusters);
    let mut can = |spare: u64| volume.create(directory, name("NEW", "TXT"), 1000, spare).is_ok();
    let most_spare = (0..40 << 11).rev().map(|sectors| sectors * SECTOR as u64).find(|spare| can(*spare));
    let entry = |cluster: u32| {
        let sector = disk.safe.sector(table + u64::from(cluster / 128));
        *sector[cluster as usize % 128 * 4..].first_chunk::<4>().expect("it is there")
    };
    let free = (2..2 + clusters).filter(|cluster| entry(*cluster) == [0; 4]).count();
    // It takes two clusters to have 1000 bytes.
    assert_eq!(most_spare, Some(((free - 2) * SECTOR) as u64));
}

/// The names go in many sectors, some of them together and some not, and every one of them counts.
#[test]
fn a_directory_can_be_long() {
    let base = small();
    let mut disk = Fragile::new(base.clone(), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let directory = logs(&mut volume);
    let (table, table_len) = (volume.table as usize, volume.table_len as usize);
    let other = directory.0 + 128 * 100;
    // Eleven that are together, and then two more somewhere else.
    let parts = [(directory.0, 1), (other, 11), (other + 20, 1), (other + 30, 1)];
    let mut chain: Vec<_> = parts.iter().flat_map(|(first, count)| *first..first + count).collect();
    chain.push(0x0fff_ffff);
    let links: Vec<_> = chain.windows(2).map(|pair| (pair[0] as usize, pair[1].to_le_bytes())).collect();
    let links = [0, table_len].into_iter().flat_map(|copy| {
        links.iter().map(move |(cluster, next)| ((table + copy) * SECTOR + cluster * 4, &next[..]))
    });
    // Nobody has counted what is free after that.
    let unknown = (SECTOR + 488, &[0xff; 4][..]);
    let mut disk = Fragile::new(changed(&base, &links.chain([unknown]).collect::<Vec<_>>()), 1);
    let mut expected = read_all(&disk.safe);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let directory = logs(&mut volume);
    let new_name = |number: usize| name(&format!("N{number}"), "");
    let mut added = 0;
    let problem = loop {
        let mut file = match volume.create(directory, new_name(added), 1000, 0) {
            Ok(file) => file,
            Err(problem) => break problem,
        };
        let contents = format!("this is {added}");
        volume.append(&mut file, contents.as_bytes()).expect("the disk is right");
        expected.insert(format!("/ALISIO./LOGS./N{added}."), contents.into_bytes());
        added += 1;
    };
    assert_eq!(problem, Problem::Full);
    // The others are of the directory itself, the one that it is in, and a file with a long name.
    assert!((14 * 16 - 8..14 * 16 - 4).contains(&added), "{added}");
    for number in 0..added {
        let result = volume.create(directory, new_name(number), 1000, 0).map(|_| ());
        assert_eq!(result, Err(Problem::Repeated), "{number}");
    }
    assert!(read_all(&disk.safe) == expected);
    check_with_others(&disk.safe, &read_all(&disk.safe));
}

/// An image with something changed: where, and what.
fn changed(base: &Contents, changes: &[(usize, &[u8])]) -> Contents {
    let mut contents = base.clone();
    for (at, bytes) in changes {
        let sector = (at / SECTOR) as u64;
        let mut all = contents.sector(sector);
        all[at % SECTOR..][..bytes.len()].copy_from_slice(bytes);
        contents.changes.insert(sector, all);
    }
    contents
}

fn open(contents: Contents) -> Result<(), Problem<Wrong>> {
    Volume::open(&mut Fragile::new(contents, 1)).map(|_| ())
}

#[test]
fn a_volume_that_makes_no_sense_is_refused() {
    let base = small();
    assert_eq!(open(base.clone()), Ok(()));
    let count = base.count as u32;
    let unknown: [(usize, &[u8]); 13] = [
        (510, &[0]),
        (11, &[0, 4]),
        (13, &[0]),
        (13, &[3]),
        (13, &[128]),
        // There are too few clusters then.
        (13, &[2]),
        (17, &[1]),
        (19, &[1]),
        (22, &[1]),
        (40, &[0x80]),
        (42, &[1]),
        (43, &[1]),
        (32, &66_000u32.to_le_bytes()),
    ];
    for change in unknown {
        assert_eq!(open(changed(&base, &[change])), Err(Problem::Unknown), "{change:?}");
    }
    let damaged: [(usize, &[u8]); 9] = [
        (32, &(count + 1).to_le_bytes()),
        (32, &100u32.to_le_bytes()),
        (36, &500u32.to_le_bytes()),
        (36, &u32::MAX.to_le_bytes()),
        (44, &1u32.to_le_bytes()),
        (44, &count.to_le_bytes()),
        (14, &[0, 0]),
        (16, &[0]),
        (16, &[3]),
    ];
    for change in damaged {
        assert_eq!(open(changed(&base, &[change])), Err(Problem::Damaged), "{change:?}");
    }
    // There would be enough clusters.
    assert_eq!(open(changed(&make(2, 120, &[]), &[(13, &[3])])), Err(Problem::Unknown));
    // The table would be long enough.
    let change = [(14, &[0, 0][..]), (32, &(count - 32).to_le_bytes())];
    assert_eq!(open(changed(&base, &change)), Err(Problem::Damaged));
    for sector in [0u16, 32, u16::MAX] {
        let mut disk = Fragile::new(changed(&base, &[(48, &sector.to_le_bytes())]), 1);
        assert_eq!(Volume::open(&mut disk).expect("it is right").count_of_free, None);
    }
    // It ends before the partition does, which is right.
    assert_eq!(open(changed(&base, &[(32, &(count - 100).to_le_bytes())])), Ok(()));
}

#[test]
fn a_directory_that_makes_no_sense_is_refused() {
    let base = small();
    let mut disk = Fragile::new(base.clone(), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let path = [name("ALISIO", ""), name("LOGS", "")];
    let directory = logs(&mut volume);
    for wrong in [&[name("NOBODY", "")][..], &[path[0], name("KERNEL", "ELF")], &[path[1]]] {
        assert_eq!(volume.directory(wrong), Err(Problem::Missing));
    }
    let entry = volume.table as usize * SECTOR + directory.0 as usize * 4;
    let records = volume.sector_of(directory.0) as usize * SECTOR;
    let create = |contents: Contents| {
        let mut disk = Fragile::new(contents, 1);
        let mut volume = Volume::open(&mut disk)?;
        let directory = volume.directory(&path)?;
        volume.create(directory, name("NEW", "TXT"), 1000, 0).map(|_| ())
    };
    assert_eq!(create(base.clone()), Ok(()));
    // It goes round in circles, it leads to nothing, to outside, or to a sector that does not work.
    for next in [directory.0, 0, 1, 0x0fff_fff0, 0x0fff_fff7] {
        let result = create(changed(&base, &[(entry, &next.to_le_bytes())]));
        assert_eq!(result, Err(Problem::Damaged), "{next:#x}");
    }
    // The first four bits are of nobody.
    assert_eq!(create(changed(&base, &[(entry, &u32::MAX.to_le_bytes())])), Ok(()));
    assert_eq!(create(changed(&base, &[(records + 15 * 32, b"X")])), Err(Problem::Damaged));
    // It goes round in circles, and there is nothing that seems to be the end.
    let deleted = [0xe5; SECTOR];
    let next = &directory.0.to_le_bytes();
    assert_eq!(create(changed(&base, &[(entry, next), (records, &deleted)])), Err(Problem::Damaged));
    // It has another cluster, and something in the bits that are of nobody.
    let (other, last) = (directory.0 + 128 * 100, 0x0fff_fff8u32.to_le_bytes());
    let next = &(other | 0xf000_0000).to_le_bytes();
    let its_records = records + (other - directory.0) as usize * SECTOR;
    let change = [
        (entry, &next[..]),
        (entry + 100 * SECTOR, &last),
        (records, &deleted),
        (its_records, b"NEW     TXT"),
    ];
    assert_eq!(create(changed(&base, &change)), Err(Problem::Repeated));
}

/// A sector of the table that only one of them has, for example because the power went away.
#[test]
fn what_seems_to_be_of_somebody_in_any_of_the_tables_is_not_used() {
    let base = small();
    let mut disk = Fragile::new(base.clone(), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let (table, table_len) = (volume.table as usize, volume.table_len as usize);
    let directory = logs(&mut volume);
    let first = |contents: Contents| {
        let mut disk = Fragile::new(contents, 1);
        let mut volume = Volume::open(&mut disk).expect("it is right");
        volume.create(directory, name("NEW", "TXT"), 200 * SECTOR as u32, 0).expect("there is room").first
    };
    let usual = first(base.clone());
    assert_eq!(usual % 128, 0);
    for (copy, value) in [(0, 0x0fff_ffffu32), (1, 0x0fff_ffff), (0, 0xf000_0000)] {
        // In the second of the two that it would use.
        let at = (table + copy * table_len) * SECTOR + (usual as usize + 200) * 4;
        let changed = changed(&base, &[(at, &value.to_le_bytes())]);
        assert_eq!(first(changed), usual + 256, "{copy} {value:#x}");
    }
}

/// Where the last free sectors of the table are, after filling all the others.
#[test]
fn a_file_can_be_at_the_end() {
    let base = small();
    let mut disk = Fragile::new(base.clone(), 1);
    let volume = Volume::open(&mut disk).expect("it is right");
    // The last sector has entries of clusters that there are not.
    let (table, last) = (volume.table as usize, (volume.clusters + 2) as usize / 128);
    assert_ne!((volume.clusters + 2) % 128, 0);
    let fill = |sectors: std::ops::Range<usize>| {
        let is_free = |sector: &usize| base.sector((table + sector) as u64) == [0; SECTOR];
        let mark = 0x0fff_fff7u32.to_le_bytes();
        let all = sectors.filter(is_free).map(|sector| ((table + sector) * SECTOR + 40, &mark[..]));
        changed(&base, &all.collect::<Vec<_>>())
    };
    let mut disk = Fragile::new(fill(1..last), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let directory = logs(&mut volume);
    let result = volume.create(directory, name("NEW", "TXT"), 1000, 0).map(|_| ());
    assert_eq!(result, Err(Problem::Full));

    let mut disk = Fragile::new(fill(1..last - 1), 1);
    let mut volume = Volume::open(&mut disk).expect("it is right");
    let directory = logs(&mut volume);
    let most = 128 * SECTOR as u32;
    let mut file = volume.create(directory, name("NEW", "TXT"), most, 0).expect("there is room");
    assert_eq!(file.first as usize, (last - 1) * 128);
    assert!(file.first > 1 << 16);
    let all = something(&mut Random::new(1), most as usize);
    volume.append(&mut file, &all).expect("the disk is right");
    assert!(read_all(&disk.safe)["/ALISIO./LOGS./NEW.TXT"] == all);
}

#[test]
fn a_name_has_two_parts() {
    assert_eq!(name("LOG001", "TXT").0, *b"LOG001  TXT");
    assert_eq!(name("LOG001", "TXT").parts(), [&b"LOG001"[..], b"TXT"]);
    assert_eq!(name("LOG001", "TXT").to_string(), "LOG001.TXT");
    assert_eq!(name("A-B_C123", "").to_string(), "A-B_C123");
    for (base, extension) in
        [("", ""), ("", "TXT"), ("NINELONG9", ""), ("A", "LONG"), ("a", ""), ("A.B", ""), ("Ñ", "")]
    {
        assert_eq!(Name::new(base, extension), None, "{base}.{extension}");
    }
}
