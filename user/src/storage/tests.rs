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

//! The driver of USB disks with a simulated one.

mod stick;

use std::collections::{HashMap, HashSet};

use super::bulk_only::Wire;
use super::disk::{Disk, Problem, Sense};
use super::{Place, SECTOR};
use crate::usb::door::{Failure, Fault};
use stick::{CLIENT_LOAN, Sector, Stick, Wrong, sector_with, value_of};

const COUNT: u32 = 64;

/// Some sectors of the memory of the client.
fn place(index: usize, count: usize) -> Place {
    Place { loan: CLIENT_LOAN, offset: (index * SECTOR) as u32, len: (count * SECTOR) as u32 }
}

fn started() -> Disk<Stick> {
    Disk::start(Stick::new(COUNT)).expect("nothing is wrong with it")
}

fn put(disk: &Disk<Stick>, index: usize, value: u64) {
    disk.wire().client().write_bytes(index * SECTOR, &sector_with(value));
}

fn get(disk: &Disk<Stick>, index: usize) -> u64 {
    let mut sector: Sector = [0; SECTOR];
    disk.wire().client().read_bytes(index * SECTOR, &mut sector);
    value_of(&sector)
}

/// What goes wrong with the next commands.
fn wrong(disk: &Disk<Stick>, all: &[Wrong]) {
    disk.wire().state.borrow_mut().wrongs = all.iter().copied().map(Some).collect();
}

/// What somebody would find there after taking its power away.
fn medium(disk: &Disk<Stick>, sector: usize) -> u64 {
    value_of(&disk.wire().state.borrow().medium[sector])
}

#[test]
fn a_disk_can_be_read_and_written() {
    let mut disk = started();
    assert_eq!(disk.count(), u64::from(COUNT));
    disk.read(5, place(2, 3)).unwrap();
    assert_eq!([2, 3, 4].map(|index| get(&disk, index)), [6, 7, 8], "each one is different");
    [100, 101].into_iter().enumerate().for_each(|(index, value)| put(&disk, index, value));
    disk.write(u64::from(COUNT) - 2, place(0, 2)).unwrap();
    disk.read(u64::from(COUNT) - 2, place(5, 2)).unwrap();
    assert_eq!([get(&disk, 5), get(&disk, 6)], [100, 101]);
    assert_eq!(medium(&disk, 62), 63, "it is not safe yet");
    disk.sync().unwrap();
    assert_eq!([61, 62, 63].map(|sector| medium(&disk, sector)), [62, 100, 101]);
    assert_eq!([60, 62].map(|sector| value_of(&disk.look(sector).unwrap())), [61, 100]);
    assert_eq!(disk.wire().state.borrow().resets, 0);
}

#[test]
fn nothing_outside_of_the_disk_can_be_asked_for() {
    let mut disk = started();
    let last = u64::from(COUNT);
    let before = disk.wire().state.borrow().commands.len();
    for (first, place) in [
        (last, place(0, 1)),
        (last - 1, place(0, 2)),
        (u64::MAX, place(0, 1)),
        (1 << 32, place(0, 1)),
        (0, Place { len: 0, ..place(0, 1) }),
        (0, Place { len: 513, ..place(0, 1) }),
        (0, Place { len: 0xffff_fe00, ..place(0, 1) }),
    ] {
        assert_eq!(disk.read(first, place), Err(Problem::Outside));
        assert_eq!(disk.write(first, place), Err(Problem::Outside));
    }
    assert_eq!(disk.wire().state.borrow().commands.len(), before, "it does not even ask");
}

#[test]
fn it_waits_for_a_disk_that_is_not_ready() {
    const SECOND: u64 = 1_000_000_000;
    let stick = Stick::new(COUNT);
    stick.state.borrow_mut().news.extend([(6, 0x29, 0), (6, 0x28, 0), (6, 0x2a, 1)]);
    stick.state.borrow_mut().ready_at = 20 * SECOND;
    let disk = Disk::start(stick).expect("it only is slow");
    assert!((20 * SECOND..21 * SECOND).contains(&disk.wire().now()));
    let stick = Stick::new(COUNT);
    stick.state.borrow_mut().ready_at = u64::MAX;
    let sense = Sense { is_late: false, key: 2, code: 4, more: 1 };
    assert_eq!(Disk::start(stick).err(), Some(Problem::Disk(sense)), "not for ever");
}

#[test]
fn what_is_not_a_disk_that_it_knows_is_left_alone() {
    let start = |change: fn(&mut stick::State)| {
        let stick = Stick::new(COUNT);
        change(&mut stick.state.borrow_mut());
        Disk::start(stick).err()
    };
    assert_eq!(start(|state| state.kind = 5), Some(Problem::OtherKind(5)), "a CD");
    assert_eq!(start(|state| state.kind = 0x7f), Some(Problem::OtherKind(0x7f)), "nothing");
    assert_eq!(start(|state| state.sector_size = 4096), Some(Problem::OtherSectors(4096)));
    assert_eq!(start(|state| state.last_sector = !0), Some(Problem::TooLarge));
    assert_eq!(start(|state| state.wrongs = [None, Some(Wrong::IsTakenOut)].into()), Some(Problem::Empty));
    assert_eq!(start(|state| state.last_sector = !0 - 1), None);
}

#[test]
fn whatever_goes_wrong_once_is_done_again() {
    for one in Wrong::HARMLESS {
        for before in 0..3 {
            let stick = Stick::new(COUNT);
            stick.state.borrow_mut().wrongs = std::iter::repeat_n(None, before).chain([Some(one)]).collect();
            assert!(Disk::start(stick).is_ok(), "{one:?} at the start");
        }
        let mut disk = started();
        wrong(&disk, &[one]);
        disk.read(9, place(0, 4)).unwrap_or_else(|problem| panic!("{one:?}: {problem}"));
        assert_eq!([0, 1, 2, 3].map(|index| get(&disk, index)), [10, 11, 12, 13], "{one:?}");
        (0..4).for_each(|index| put(&disk, index, 200 + index as u64));
        wrong(&disk, &[one]);
        disk.write(9, place(0, 4)).unwrap_or_else(|problem| panic!("{one:?}: {problem}"));
        wrong(&disk, &[one]);
        // If it has started again, what was written could be lost.
        let is_safe = one != Wrong::Says(6, 0x29, 0);
        assert_eq!(disk.sync(), if is_safe { Ok(()) } else { Err(Problem::Lost) }, "{one:?}");
        assert_eq!([9, 10, 11, 12].map(|sector| medium(&disk, sector)), [200, 201, 202, 203], "{one:?}");
        assert_eq!([8, 13].map(|sector| medium(&disk, sector)), [9, 14], "{one:?}");
        assert_eq!(disk.sync(), Ok(()));
    }
}

#[test]
fn what_always_goes_wrong_is_a_failure() {
    for one in Wrong::HARMLESS.into_iter().chain([Wrong::HalfAndLies, Wrong::Dies]) {
        let mut disk = started();
        wrong(&disk, &[one; 1000]);
        let result = disk.read(9, place(0, 4));
        if one == Wrong::Recovered || one == Wrong::StallsAtStatus(1) {
            assert_eq!(result, Ok(()), "{one:?}");
            continue;
        }
        let problem = result.expect_err("it never works");
        match one {
            Wrong::Says(key @ (0 | 2 | 0xb), code, more) | Wrong::SaysAfterHalf(key, code, more) => {
                assert_eq!(problem, Problem::Disk(Sense { is_late: false, key, code, more }));
            }
            Wrong::Half | Wrong::HalfAndLies | Wrong::HalfAndPads => assert_eq!(problem, Problem::Short),
            _ => assert!(matches!(problem, Problem::Wire(Failure::Device(_))), "{one:?}: {problem:?}"),
        }
        if one != Wrong::Dies {
            wrong(&disk, &[]);
            assert_eq!(disk.read(9, place(0, 4)), Ok(()), "after {one:?} it still works");
            assert_eq!(get(&disk, 0), 10);
        }
    }
}

#[test]
fn a_disk_that_is_unplugged_is_not_asked_again() {
    let mut disk = started();
    wrong(&disk, &[Wrong::IsUnplugged]);
    assert_eq!(disk.read(0, place(0, 1)), Err(Problem::Wire(Failure::Gone)));
    let before = disk.wire().now();
    assert_eq!(disk.sync(), Err(Problem::Wire(Failure::Gone)));
    assert!(disk.wire().now() - before < 100_000_000);
}

#[test]
fn nothing_is_done_with_another_medium() {
    for one in [Wrong::IsChanged, Wrong::IsTakenOut] {
        let mut disk = started();
        put(&disk, 0, 100);
        disk.write(1, place(0, 1)).unwrap();
        wrong(&disk, &[one]);
        assert_eq!(disk.write(2, place(0, 1)), Err(Problem::Changed));
        let before = disk.wire().state.borrow().commands.len();
        assert_eq!(disk.write(2, place(0, 1)), Err(Problem::Changed), "it is not for this client");
        assert_eq!(disk.read(2, place(0, 1)), Err(Problem::Changed));
        assert_eq!(disk.sync(), Err(Problem::Changed));
        assert_eq!(disk.wire().state.borrow().commands.len(), before);
        assert!(disk.wire().state.borrow().cache.is_empty());
    }
}

#[test]
fn if_nobody_knows_why_something_has_failed_the_medium_could_be_another_one() {
    let failing = |news, one| {
        let mut disk = started();
        disk.wire().state.borrow_mut().is_for_sense = true;
        disk.wire().state.borrow_mut().news.push_back(news);
        wrong(&disk, &[one]);
        (disk.write(9, place(0, 1)), disk)
    };
    for one in Wrong::HARMLESS {
        let (result, mut disk) = failing((6, 0x28, 0), one);
        assert_eq!(result, Err(Problem::Changed), "{one:?}");
        assert_eq!(disk.write(9, place(0, 1)), Err(Problem::Changed), "{one:?}, and it stays like that");
        assert!(disk.wire().state.borrow().cache.is_empty());
        // The others are those that have answered, and do not do it twice.
        let is_known =
            matches!(one, Wrong::RefusesCommand | Wrong::SilentAtCommand | Wrong::StallsAtStatus(1));
        let (result, _) = failing((6, 0x2a, 1), one);
        assert_eq!(result, if is_known { Ok(()) } else { Err(Problem::Changed) }, "{one:?}");
    }
}

#[test]
fn nobody_writes_in_a_protected_disk() {
    let mut disk = started();
    disk.wire().state.borrow_mut().is_protected = true;
    assert_eq!(disk.write(2, place(0, 1)), Err(Problem::Protected));
    assert_eq!(disk.read(2, place(0, 1)), Ok(()));
}

#[test]
fn a_disk_without_a_cache_does_not_have_to_know_how_to_empty_it() {
    let mut disk = started();
    disk.wire().state.borrow_mut().knows_sync = false;
    disk.wire().state.borrow_mut().commands.clear();
    assert_eq!([disk.sync(), disk.sync()], [Ok(()); 2]);
    assert_eq!(disk.wire().state.borrow().commands, [0x35, 3], "it is asked once");
    // But if what fails is something else, nobody knows.
    let mut disk = started();
    let sense = Sense { is_late: false, key: 5, code: 0x26, more: 0 };
    wrong(&disk, &[Wrong::Says(5, 0x26, 0)]);
    assert_eq!(disk.sync(), Err(Problem::Disk(sense)));
}

#[test]
fn what_the_disk_loses_is_known_in_the_next_sync() {
    for one in [Wrong::LosesSomething, Wrong::Restarts] {
        let mut disk = started();
        (0..4).for_each(|index| put(&disk, index, 100));
        disk.write(1, place(0, 4)).unwrap();
        wrong(&disk, &[one]);
        assert_eq!(disk.read(20, place(5, 1)), Ok(()), "that has nothing to do with it");
        assert_eq!(get(&disk, 5), 21);
        assert_eq!(disk.sync(), Err(Problem::Lost));
        disk.write(1, place(0, 4)).unwrap();
        assert_eq!(disk.sync(), Ok(()));
        assert_eq!(medium(&disk, 1), 100);
    }
    // If all was safe, that is nobody's business.
    let mut disk = started();
    wrong(&disk, &[Wrong::Restarts]);
    disk.write(1, place(0, 1)).unwrap();
    disk.sync().unwrap();
    wrong(&disk, &[Wrong::Restarts]);
    assert_eq!([disk.read(1, place(0, 1)), disk.sync()], [Ok(()); 2]);
}

/// A client that writes, and that writes again what may be lost, against a disk where anything can fail.
#[test]
fn what_the_driver_says_that_is_safe_is_there() {
    use crate::usb::tests::model::Random;
    let (mut synced, mut lost, mut failed) = (0, 0, 0);
    for seed in 1..400 {
        let mut random = Random(seed);
        let mut disk = started();
        let mut next = 1000;
        // What is there for sure, and what else could be, for the sectors that were written after that.
        let mut safe: HashMap<u64, u64> = (0..u64::from(COUNT)).map(|sector| (sector, sector + 1)).collect();
        let mut others: HashMap<u64, HashSet<u64>> = HashMap::new();
        // For each sector, the last one that has been written, if it was accepted.
        let mut last: HashMap<u64, Option<u64>> = HashMap::new();
        for _ in 0..60 {
            let some = [Wrong::LosesSomething, Wrong::Restarts, Wrong::HalfAndLies];
            let wrongs = (0..4).map(|_| match random.below(3) {
                0 => {
                    let mut all = Wrong::HARMLESS.into_iter().chain(some);
                    all.nth(random.below(29) as usize)
                }
                _ => None,
            });
            let wrongs: Vec<_> = wrongs.collect();
            disk.wire().state.borrow_mut().is_for_sense = random.below(4) == 0;
            disk.wire().state.borrow_mut().wrongs = wrongs.into();
            let count = 1 + random.below(8);
            let first = random.below(u64::from(COUNT) - count);
            let where_to = place(random.below(8) as usize, count as usize);
            let from = where_to.offset as usize / SECTOR;
            match random.below(5) {
                0 | 1 => {
                    let result = disk.read(first, where_to);
                    failed += u32::from(result.is_err());
                    for index in (0..count).filter(|_| result.is_ok()) {
                        let (sector, value) = (first + index, get(&disk, from + index as usize));
                        let is_other = others.get(&sector).is_some_and(|others| others.contains(&value));
                        assert!(value == safe[&sector] || is_other, "{seed}: {value} in {sector}");
                    }
                }
                2 | 3 => {
                    for index in 0..count {
                        next += 1;
                        put(&disk, from + index as usize, next);
                    }
                    let result = disk.write(first, where_to);
                    failed += u32::from(result.is_err());
                    for index in 0..count {
                        let value = next - (count - 1 - index);
                        others.entry(first + index).or_default().insert(value);
                        last.insert(first + index, result.is_ok().then_some(value));
                    }
                }
                _ => match disk.sync() {
                    Ok(()) => {
                        synced += 1;
                        for (sector, value) in last.drain() {
                            let there = medium(&disk, sector as usize);
                            // If a write has failed, whoever did it knows that there can be anything.
                            let is_right = value.is_none_or(|value| value == there);
                            assert!(is_right, "{seed}: {there} in {sector}, not {value:?}");
                            safe.insert(sector, there);
                        }
                        others.clear();
                    }
                    Err(problem) => {
                        lost += u32::from(problem == Problem::Lost);
                        last.values_mut().for_each(|value| *value = None);
                    }
                },
            }
            if disk.read(0, place(0, 1)) == Err(Problem::Changed) {
                break;
            }
        }
    }
    assert!(synced > 1000 && lost > 100 && failed > 100, "it was not worth it: {synced}, {lost}, {failed}");
}

#[test]
fn what_goes_wrong_can_be_told() {
    let text = |problem: Problem| problem.to_string();
    assert_eq!(text(Problem::Disk(Sense { is_late: false, key: 0xb, code: 4, more: 1 })), "it says b/04/01");
    assert_eq!(text(Problem::Wire(Failure::Gone)), "it is not there any more");
    assert_eq!(
        text(Problem::Wire(Failure::Device(Fault::Silent))),
        "it does not answer as it should: Device(Silent)"
    );
}
