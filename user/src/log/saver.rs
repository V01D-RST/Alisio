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

//! Saves the log in the disk from which this computer started, while everything works (docs/adr/0019).
//!
//! Each start has a file of its own, and what the others left is never changed. If the power goes away, what was
//! not saved yet is lost: at most, what came in the last second.

use alisio_abi::program::{ConditionKind, Handle, LOG_PIECE, NEVER};
use alisio_fat::{Directory, Disk, Name, NewFile, Problem, Volume};

use super::follow::Follower;
use crate::birth::{LOG_SERVICE, Own};
use crate::log;
use crate::server::{Event, Server};
use crate::storage::door::Failure;
use crate::storage::sectors::Sectors;
use crate::waits::{after, now, on, wait_for};

/// The longest file. What comes later is not saved.
const MOST: u32 = 1 << 20;
/// This much is always left for what the next start could have to save.
const SPARE: u64 = 4 << 20;
/// How much can wait to be saved: several pieces of the log.
pub const WAITING: usize = 16 << 10;

const LAST_NUMBER: u32 = 999;

/// The file of the log of this start.
struct Saver<'a, D> {
    volume: Volume<D>,
    file: NewFile,
    waiting: &'a mut [u8; WAITING],
    len: usize,
}

impl<'a, D: Disk> Saver<'a, D> {
    /// There is nothing in the disk until something is saved.
    fn open(disk: D, waiting: &'a mut [u8; WAITING]) -> Result<Self, Problem<D::Error>> {
        let mut volume = Volume::open(disk)?;
        let path = [Name::new("ALISIO", ""), Name::new("LOGS", "")];
        let directory = volume.directory(&path.map(|name| name.expect("it is right")))?;
        let name = next_name(&mut volume, directory)?;
        let file = volume.create(directory, name, MOST, SPARE)?;
        Ok(Self { volume, file, waiting, len: 0 })
    }

    /// Whether another piece of the log can wait too.
    fn has_room(&self) -> bool {
        self.waiting.len() - self.len >= LOG_PIECE as usize
    }

    /// There has to be room.
    fn add(&mut self, text: &str) {
        self.waiting[self.len..][..text.len()].copy_from_slice(text.as_bytes());
        self.len += text.len();
    }

    /// If this goes well, all that was waiting is safe. If not, the same can be tried again, but not if there is
    /// no more room: then, what fits is safe.
    fn save(&mut self) -> Result<(), Problem<D::Error>> {
        let fits = self.len.min(self.file.room() as usize);
        self.volume.append(&mut self.file, &self.waiting[..fits])?;
        let is_all = fits == self.len;
        self.len = 0;
        if is_all { Ok(()) } else { Err(Problem::Full) }
    }
}

/// The one after the highest that there is, like `LOG012.TXT`: even if somebody deletes some, the last one is the
/// last one.
fn next_name<D: Disk>(volume: &mut Volume<D>, directory: Directory) -> Result<Name, Problem<D::Error>> {
    let mut last = 0;
    volume.names(directory, |name| last = last.max(number_of(&name).unwrap_or(0)))?;
    let next = Some(last + 1).filter(|next| *next <= LAST_NUMBER).ok_or(Problem::Full)?;
    let digits = [next / 100, next / 10 % 10, next % 10].map(|digit| b'0' + digit as u8);
    let mut base = *b"LOG000";
    base[3..].copy_from_slice(&digits);
    Ok(Name::new(str::from_utf8(&base).expect("it is text"), "TXT").expect("it is right"))
}

fn number_of(name: &Name) -> Option<u32> {
    let [base, b"TXT"] = name.parts() else { return None };
    let digits = base
        .strip_prefix(b"LOG")
        .filter(|digits| digits.len() == 3 && digits.iter().all(u8::is_ascii_digit))?;
    str::from_utf8(digits).ok()?.parse().ok()
}

/// When to save, so that it is not all the time.
#[derive(Default)]
struct Pace {
    last: u64,
    /// How many times it has gone wrong since the last one that went well.
    failures: u32,
    /// There was more of the log when the last piece came.
    has_more: bool,
}

impl Pace {
    /// How long passes from one time to the next, at least, unless there is a lot to save.
    const PAUSE: u64 = 1_000_000_000;
    const MOST_FAILURES: u32 = 3;

    fn is_time(&self, now: u64, has_room: bool) -> bool {
        let is_late = now >= self.last.saturating_add(Self::PAUSE);
        match self.failures {
            0 if has_room => is_late && !self.has_more,
            0 => true,
            _ => is_late,
        }
    }

    /// When to look again, if nothing happens before.
    fn next(&self, now: u64) -> u64 {
        let next = self.last.saturating_add(Self::PAUSE);
        if next > now { next } else { now.saturating_add(Self::PAUSE) }
    }

    /// An error means that it is of no use to try again.
    fn save<D: Disk>(
        &mut self,
        saver: &mut Saver<D>,
        now: impl Fn() -> u64,
    ) -> Result<(), Problem<D::Error>> {
        let result = saver.save();
        self.last = now();
        match result {
            Ok(()) => self.failures = 0,
            Err(problem) => {
                self.failures += 1;
                if self.failures == Self::MOST_FAILURES || matches!(problem, Problem::Full) {
                    return Err(problem);
                }
            }
        }
        Ok(())
    }
}

/// The last thing in the file, if this has had time to save everything.
const END: &str = "this is the last thing that is saved here";

/// Saves the log until somebody asks the program to finish. `channel` is the one that it started with.
pub fn run(own: &Own, channel: Handle, waiting: &mut [u8; WAITING]) -> Result<(), Failure> {
    let mut server = Server::new(channel);
    let mut log = Follower::new(own.find(LOG_SERVICE).expect("it is in the table"));
    let sectors = Sectors::open(own)?;
    let mut saver = match Saver::open(&sectors, waiting) {
        Ok(saver) => saver,
        Err(problem) => return give_up(&mut server, problem),
    };
    let (mut pace, mut has_told) = (Pace::default(), false);
    loop {
        // What this does not take waits there.
        let news = if saver.has_room() { log.channel() } else { None };
        let limit = if saver.len > 0 || news.is_none() { pace.next(now()) } else { NEVER };
        match server.wait_until(news.map(|channel| on(ConditionKind::MESSAGE, channel)), limit) {
            Some(Event::Own) => pace.has_more = log.read(|text| saver.add(text)),
            Some(Event::Finish) => break,
            // Nobody asks this for anything else.
            Some(_) => (),
            None => pace.has_more = false,
        }
        if saver.len > 0 && pace.is_time(now(), saver.has_room()) {
            if let Err(problem) = pace.save(&mut saver, now) {
                return give_up(&mut server, problem);
            }
            if !has_told && pace.failures == 0 {
                log!("the log is saved in \\ALISIO\\LOGS\\{}", saver.file.name());
                has_told = true;
            }
        }
    }
    save_the_end(&mut saver, &mut log)
}

fn save_the_end<D: Disk<Error = Failure>>(saver: &mut Saver<D>, log: &mut Follower) -> Result<(), Failure> {
    log!("{END}");
    let limit = after(Pace::PAUSE);
    let mut is_the_end = false;
    while !is_the_end {
        let is_there = |channel| wait_for(ConditionKind::MESSAGE, channel, limit).is_ok();
        if saver.has_room() && log.channel().is_some_and(is_there) {
            log.read(|text| {
                is_the_end |= text.contains(END);
                saver.add(text);
            });
        } else {
            is_the_end = saver.has_room();
        }
        if !saver.has_room() || is_the_end {
            // Something from before may have to be written again.
            match saver.save().or_else(|_| saver.save()) {
                Ok(()) => (),
                Err(Problem::Disk(Failure::Gone)) => return Err(Failure::Gone),
                Err(problem) => {
                    log!("the end of the log is not saved: {problem}");
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

/// Says why, and waits until somebody asks the program to finish. If it was not here, it would start again.
fn give_up(server: &mut Server, problem: Problem<Failure>) -> Result<(), Failure> {
    if problem == Problem::Disk(Failure::Gone) {
        return Err(Failure::Gone);
    }
    log!("nothing else of the log is saved: {problem}");
    while !matches!(server.wait_or(None), Event::Finish) {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    use alisio_fat::SECTOR;

    use super::*;

    /// A disk with an empty volume, except for the directory of the log, which has room for 16 names.
    struct Stick {
        sectors: RefCell<HashMap<u64, [u8; SECTOR]>>,
        /// How many times it will fail, from now on.
        failures: Cell<u32>,
        syncs: Cell<u32>,
    }

    const RESERVED: u64 = 32;
    const TABLE: u64 = 1 << 10;
    const DATA: u64 = RESERVED + TABLE;
    const CLUSTERS: u64 = 100_000;
    /// The root is the cluster 2, its directory, the 3, and that of the log, the 4.
    const LOGS: u64 = DATA + 2;

    impl Stick {
        fn new() -> Self {
            let mut boot = [0; SECTOR];
            let mut put = |at: usize, bytes: &[u8]| boot[at..at + bytes.len()].copy_from_slice(bytes);
            put(11, &[0, 2, 1, RESERVED as u8, 0, 1]);
            put(32, &((DATA + CLUSTERS) as u32).to_le_bytes());
            put(36, &(TABLE as u32).to_le_bytes());
            put(44, &[2]);
            put(510, &[0x55, 0xaa]);
            let mut table = [0; SECTOR];
            table[..20].fill(0xff);
            let directory = |name: &[u8; 11], cluster| {
                let mut sector = [0; SECTOR];
                sector[..11].copy_from_slice(name);
                (sector[11], sector[26]) = (0x10, cluster);
                sector
            };
            let all = [
                (0, boot),
                (RESERVED, table),
                (DATA, directory(b"ALISIO     ", 3)),
                (DATA + 1, directory(b"LOGS       ", 4)),
            ];
            Self { sectors: RefCell::new(all.into()), failures: Cell::new(0), syncs: Cell::new(0) }
        }

        fn add(&self, index: usize, name: &[u8; 11]) {
            self.sectors.borrow_mut().entry(LOGS).or_insert([0; _])[index * 32..][..11].copy_from_slice(name);
        }

        /// What a file has, if it is there.
        fn read(&self, name: &str) -> Option<String> {
            let sectors = self.sectors.borrow();
            let records = sectors.get(&LOGS)?.as_chunks::<32>().0;
            let record = records.iter().find(|record| record[..11] == *name.as_bytes())?;
            let [first, len] = [[record[26], record[27]], [record[28], record[29]]].map(u16::from_le_bytes);
            // All its clusters are together.
            let start = DATA + u64::from(first) - 2;
            let mut all: Vec<_> =
                (start..=start + u64::from(len) / 512).flat_map(|at| sectors[&at]).collect();
            all.truncate(len.into());
            Some(String::from_utf8(all).expect("it is text"))
        }
    }

    impl Disk for &Stick {
        type Error = &'static str;

        fn count(&self) -> u64 {
            DATA + CLUSTERS
        }

        fn read(&mut self, first: u64, buffer: &mut [u8]) -> Result<(), &'static str> {
            for (sector, bytes) in (first..).zip(buffer.chunks_mut(SECTOR)) {
                bytes.copy_from_slice(self.sectors.borrow().get(&sector).unwrap_or(&[0; _]));
            }
            Ok(())
        }

        fn write(&mut self, first: u64, bytes: &[u8]) -> Result<(), &'static str> {
            self.sectors.borrow_mut().extend((first..).zip(bytes.as_chunks().0.iter().copied()));
            Ok(())
        }

        fn sync(&mut self) -> Result<(), &'static str> {
            self.syncs.update(|count| count + 1);
            let left = self.failures.get();
            self.failures.set(left.saturating_sub(1));
            if left == 0 { Ok(()) } else { Err("it fails") }
        }
    }

    fn name_after(names: &[&[u8; 11]]) -> Result<String, Problem<&'static str>> {
        let stick = Stick::new();
        names.iter().enumerate().for_each(|(index, name)| stick.add(index, name));
        Saver::open(&stick, &mut [0; WAITING]).map(|saver| saver.file.name().to_string())
    }

    #[test]
    fn each_start_has_the_next_number() {
        assert_eq!(name_after(&[]).as_deref(), Ok("LOG001.TXT"));
        assert_eq!(name_after(&[b"LOG001  TXT"]).as_deref(), Ok("LOG002.TXT"));
        // Not the ones that somebody has deleted.
        assert_eq!(
            name_after(&[b"LOG120  TXT", b"LOG009  TXT", b"\xe5OG500  TXT"]).as_deref(),
            Ok("LOG121.TXT")
        );
        let others: [&[u8; 11]; 5] =
            [b"LOG300  BAK", b"LOG1234 TXT", b"LOGX12  TXT", b"LOG+12  TXT", b"NOTES   TXT"];
        assert_eq!(name_after(&others).as_deref(), Ok("LOG001.TXT"));
        assert_eq!(name_after(&[b"LOG998  TXT"]).as_deref(), Ok("LOG999.TXT"));
        assert_eq!(name_after(&[b"LOG999  TXT"]), Err(Problem::Full));
    }

    #[test]
    fn all_that_was_waiting_is_in_the_file() {
        let stick = Stick::new();
        let mut waiting = [0; WAITING];
        let mut saver = Saver::open(&stick, &mut waiting).expect("it is right");
        assert_eq!(stick.read("LOG001  TXT"), None, "there is nothing to save yet");
        saver.add("one\n");
        saver.add("two\n");
        saver.save().expect("the disk is right");
        assert_eq!(stick.read("LOG001  TXT").as_deref(), Some("one\ntwo\n"));
        saver.add("three\n");
        stick.failures.set(1);
        assert_eq!(saver.save(), Err(Problem::Disk("it fails")));
        saver.add("four\n");
        saver.save().expect("the disk is right");
        assert_eq!(stick.read("LOG001  TXT").as_deref(), Some("one\ntwo\nthree\nfour\n"));
    }

    #[test]
    fn a_file_does_not_grow_for_ever() {
        let stick = Stick::new();
        let mut waiting = [0; WAITING];
        let mut saver = Saver::open(&stick, &mut waiting).expect("it is right");
        let piece = "x".repeat(LOG_PIECE as usize);
        for _ in 0..MOST as usize / piece.len() {
            assert!(saver.has_room());
            saver.add(&piece);
            if !saver.has_room() {
                assert_eq!(saver.save(), Ok(()));
            }
        }
        assert_eq!((saver.len, saver.file.room()), (0, 0));
        saver.add("x");
        assert_eq!(saver.save(), Err(Problem::Full));
    }

    #[test]
    fn it_does_not_save_all_the_time() {
        const PAUSE: u64 = Pace::PAUSE;
        let pace = |last, failures, has_more| Pace { last, failures, has_more };
        assert!(pace(0, 0, false).is_time(PAUSE, true));
        assert!(!pace(5, 0, false).is_time(PAUSE + 4, true) && pace(5, 0, false).is_time(PAUSE + 5, true));
        assert_eq!(
            [pace(5, 0, false).next(7), pace(5, 0, false).next(PAUSE + 5)],
            [PAUSE + 5, 2 * PAUSE + 5]
        );
        // The rest is about to come, if there is room for it.
        assert!(!pace(0, 0, true).is_time(9 * PAUSE, true));
        assert!(pace(5, 0, true).is_time(6, false));
        // It has just gone wrong.
        assert!(!pace(5, 1, true).is_time(6, false) && pace(5, 1, true).is_time(PAUSE + 5, false));
    }

    #[test]
    fn a_disk_that_always_fails_is_left() {
        let stick = Stick::new();
        let mut waiting = [0; WAITING];
        let mut saver = Saver::open(&stick, &mut waiting).expect("it is right");
        saver.add("one\n");
        let mut pace = Pace::default();
        stick.failures.set(2);
        assert_eq!([(); 3].map(|()| pace.save(&mut saver, || 7)), [Ok(()); 3]);
        assert_eq!((pace.failures, pace.last, saver.len), (0, 7, 0));
        saver.add("two\n");
        stick.failures.set(3);
        assert_eq!([(); 2].map(|()| pace.save(&mut saver, || 8)), [Ok(()); 2]);
        assert_eq!(pace.save(&mut saver, || 9), Err(Problem::Disk("it fails")));
        assert_eq!(stick.syncs.get(), 7);
    }
}
