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

//! Data that goes to and from the memory of the drivers.

use super::super::loans::{MOST_LOANS, MOST_OF_ONE, MOST_PAGES, MOST_TOUCHED};
use super::*;

const IN: u8 = 0x81;
const OUT: u8 = 0x02;

/// Memory that a driver has lent.
pub struct Lent {
    number: usize,
    words: &'static [AtomicU32],
    pages: Vec<u64>,
}

impl Lent {
    fn memory(&self) -> Shared<'_> {
        Shared::new(self.words, &self.pages)
    }

    fn read(&self) -> Vec<u8> {
        let mut bytes = vec![0; self.pages.len() * PAGE];
        self.memory().read_bytes(0, &mut bytes);
        bytes
    }
}

impl Stage<'_> {
    /// The controller cannot use any more those that the driver says that it does not need.
    pub fn end_loans(&mut self) {
        while let Some(number) = self.bus.next_unused() {
            let index = self.loans.iter().position(|loan| loan.number == number).expect("it was lent");
            self.world.end_loan(&self.loans.remove(index).pages);
        }
    }

    /// Something else is in each one. Gives its number.
    fn lend(&mut self, interface: Interface, count: usize) -> usize {
        let (words, _) = memory(count, 0);
        // Each page is anywhere, and none of them is used by anybody else.
        let pages: Vec<_> = (0..count).map(|_| self.world.new_page()).collect();
        let number = self.bus.lend(interface, &pages).expect("there is room");
        assert!(self.loans.iter().all(|loan| loan.number != number), "somebody has it");
        self.world.lend(words, &pages);
        let loan = Lent { number, words, pages };
        loan.memory().write_bytes(0, &self.some_bytes(count * PAGE));
        self.loans.push(loan);
        number
    }

    fn lent(&self, number: usize) -> &Lent {
        self.loans.iter().find(|loan| loan.number == number).expect("it is there")
    }

    fn some_bytes(&self, len: usize) -> Vec<u8> {
        let words = (0..len.div_ceil(8)).flat_map(|_| self.world.random(u64::MAX).to_le_bytes());
        words.take(len).collect()
    }

    /// What its driver gets when it asks for that.
    fn moves(
        &mut self,
        stick: Interface,
        address: u8,
        part: (usize, usize, usize),
    ) -> Result<usize, Problem> {
        assert!(self.bus.start_moving(stick, address, part.0, part.1, part.2));
        for _ in 0..40_000 {
            self.pass(MS);
            if let Some(moved) = take_moved(self, stick) {
                return moved;
            }
        }
        panic!("it never ends");
    }
}

fn take_moved(stage: &Stage, stick: Interface) -> Option<Result<usize, Problem>> {
    let (what, moved) = take(stage, stick)?;
    assert_eq!(what, Ended::Request);
    Some(moved.map(|bytes| u32::from_le_bytes(bytes.try_into().expect("four bytes")) as usize))
}

fn plug_stick(stage: &mut Stage, speed: Speed) -> (usize, Interface) {
    plug_one(stage, (0, if speed == Speed::Super { 5 } else { 1 }), Gadget::stick(speed))
}

/// A part of a loan, which starts anywhere.
fn some_part(stage: &Stage, pages: usize) -> (usize, usize) {
    let random = |end: usize| stage.world.random(end as u64) as usize;
    let sizes = [1, 13, 31, 63, 64, 65, 512, 1024, 4095, 4096, 8192, 65536, 1 + random(MOST_TOUCHED * PAGE)];
    let len = sizes[random(sizes.len())];
    let most = (pages * PAGE).checked_sub(len).expect("it fits");
    let offset = [0, 1, 512, 4095, 4096, random(most + 1)][random(6)].min(most);
    // It has to touch as few pages as it can.
    if len + offset % PAGE > MOST_TOUCHED * PAGE { (offset / PAGE * PAGE, len) } else { (offset, len) }
}

#[test]
fn data_of_any_size_goes_both_ways() {
    for speed in [Speed::Full, Speed::High, Speed::Super] {
        let scene = |stage: &mut Stage| {
            let (node, stick) = plug_stick(stage, speed);
            let loan = stage.lend(stick, MOST_PAGES);
            for _ in 0..60 {
                let (offset, len) = some_part(stage, MOST_PAGES);
                let before = stage.lent(loan).read();
                if stage.world.random(2) == 0 {
                    assert_eq!(stage.moves(stick, OUT, (loan, offset, len)), Ok(len));
                    let mut received = stage.world.with(node, |stick| core::mem::take(&mut stick.received));
                    assert_eq!(received.pop(), Some((OUT, before[offset..offset + len].to_vec())));
                    assert_eq!(received, []);
                    assert_eq!(stage.lent(loan).read(), before);
                    continue;
                }
                // It can have less than that, or nothing at all.
                let given =
                    [len, stage.world.random(len as u64 + 1) as usize][stage.world.random(2) as usize];
                let bytes = stage.some_bytes(given);
                stage.world.send(node, IN, Answer::Data(bytes.clone()));
                assert_eq!(stage.moves(stick, IN, (loan, offset, len)), Ok(given), "{offset} {len}");
                let after = [&before[..offset], &bytes, &before[offset + given..]].concat();
                assert!(stage.lent(loan).read() == after, "{offset} {len} {given}");
            }
        };
        play_often(6, |_| (), scene);
    }
}

#[test]
fn what_fails_does_not_stop_what_comes_after() {
    let scene = |stage: &mut Stage| {
        let (node, stick) = plug_stick(stage, Speed::High);
        let loan = stage.lend(stick, 4);
        for round in 0..12 {
            let (offset, len) = (round * 300, 9000 - round * 700);
            let long = Answer::Data(vec![7; len + 1]);
            let problems = [
                (IN, Answer::Stall, Problem::Refused),
                (OUT, Answer::Stall, Problem::Refused),
                (IN, Answer::Broken, Problem::Failed(Code::TRANSACTION)),
                (OUT, Answer::Broken, Problem::Failed(Code::TRANSACTION)),
                (IN, long, Problem::Failed(Code::BABBLE)),
            ];
            let (address, fault, problem) = problems[stage.world.random(5) as usize].clone();
            stage.world.send(node, address, fault);
            assert_eq!(stage.moves(stick, address, (loan, offset, len)), Err(problem));
            // Any number of packets, so that each side has to count from the same place.
            stage.world.send(node, IN, Answer::Data(vec![round as u8; 13 + 512 * round]));
            assert_eq!(stage.moves(stick, IN, (loan, 0, 8192)), Ok(13 + 512 * round));
            assert_eq!(stage.moves(stick, OUT, (loan, 5, 31)), Ok(31));
        }
    };
    play_often(10, |_| (), scene);
}

#[test]
fn a_device_that_does_not_answer_can_be_asked_again() {
    let scene = |stage: &mut Stage| {
        let (node, stick) = plug_stick(stage, Speed::Full);
        let loan = stage.lend(stick, 3);
        for round in 0..6 {
            let (address, other) = if stage.world.random(2) == 0 { (IN, OUT) } else { (OUT, IN) };
            stage.world.send(node, address, Answer::Silence);
            assert!(stage.bus.start_moving(stick, address, loan, 10, 10_000));
            stage.pass(29 * SECOND);
            assert_eq!(take_moved(stage, stick), None);
            stage.pass(2 * SECOND);
            assert_eq!(take_moved(stage, stick), Some(Err(Problem::Silent)));
            for address in [address, other, address] {
                stage.world.send(node, IN, Answer::Data(vec![round; 100]));
                let moved = stage.moves(stick, address, (loan, 0, 100));
                assert_eq!(moved, Ok(100));
                stage.world.with(node, |stick| stick.data.clear());
            }
        }
    };
    play_often(10, |_| (), scene);
}

/// Another driver can start at any time, and what the first one was doing does not touch the memory after that.
#[test]
fn a_driver_that_goes_takes_its_memory_with_it() {
    for time in [0, 1, 2, 3, 5, 20].map(|time| time * MS) {
        let scene = |stage: &mut Stage| {
            let (node, stick) = plug_stick(stage, Speed::Super);
            for round in 0..5 {
                let loans = [stage.lend(stick, 2), stage.lend(stick, MOST_PAGES)];
                let address = if stage.world.random(2) == 0 { IN } else { OUT };
                match stage.world.random(4) {
                    0 => stage.world.send(node, address, Answer::Silence),
                    1 => stage.world.send(node, address, Answer::Stall),
                    2 => stage.world.send(node, IN, Answer::Data(vec![round; 20_000])),
                    _ => (),
                }
                assert!(stage.bus.start_moving(stick, address, loans[1], 100, 20_000));
                stage.pass(time + stage.world.random(MS));
                stage.bus.leave(stick);
                let new = stage.lend(stick, 1);
                // The last one could have left something half done.
                assert!(stage.bus.start_again(stick));
                stage.pass(200 * MS);
                assert_eq!(take_moved(stage, stick), Some(Ok(0)));
                assert_eq!(stage.loans.len(), 1, "nobody uses the others");
                stage.world.with(node, |stick| stick.data.clear());
                stage.world.send(node, IN, Answer::Data(vec![round; 7]));
                assert_eq!(stage.moves(stick, IN, (new, 1, 9)), Ok(7));
                assert_eq!(stage.lent(new).read()[1..8], [round; 7]);
                assert_eq!(stage.moves(stick, OUT, (new, 0, 4096)), Ok(4096));
                assert!(stage.bus.take_back(stick, new));
                stage.pass(0);
                assert!(stage.loans.is_empty());
            }
        };
        play_often(10, |_| (), scene);
    }
}

#[test]
fn a_loan_can_end_while_it_is_used() {
    let scene = |stage: &mut Stage| {
        let (node, stick) = plug_stick(stage, Speed::High);
        let [loan, other] = [2, 2].map(|count| stage.lend(stick, count));
        assert!(stage.bus.take_back(stick, other) && !stage.bus.take_back(stick, other));
        assert!(!stage.bus.start_moving(stick, IN, other, 0, 5000));
        assert!(stage.bus.start_moving(stick, IN, loan, 0, 5000));
        // It can have started or not.
        if stage.world.random(2) == 0 {
            stage.pass(stage.world.random(3 * MS));
        }
        assert!(stage.bus.take_back(stick, loan));
        stage.end_loans();
        assert_eq!(stage.loans.len(), 1);
        stage.pass(SECOND);
        assert_eq!(stage.loans.len(), 1, "the controller has it");
        stage.world.send(node, IN, Answer::Data(vec![3; 5000]));
        stage.pass(SECOND);
        assert_eq!((take_moved(stage, stick), stage.loans.len()), (Some(Ok(5000)), 0));
    };
    play_often(10, |_| (), scene);
}

#[test]
fn a_device_can_go_while_its_data_moves() {
    for time in 0..8 {
        let scene = |stage: &mut Stage| {
            for round in 0..6 {
                let speed = [Speed::Super, Speed::High][round % 2];
                let place = (0, if speed == Speed::Super { 5 } else { 1 });
                let (node, stick) = plug_one(stage, place, Gadget::stick(speed));
                let loan = stage.lend(stick, 5);
                let address = [IN, OUT][stage.world.random(2) as usize];
                match stage.world.random(4) {
                    0 => stage.world.send(node, address, Answer::Silence),
                    1 => stage.world.send(node, address, Answer::Stall),
                    2 => stage.world.send(node, IN, Answer::Data(vec![1; 15_000])),
                    _ => (),
                }
                assert!(stage.bus.start_moving(stick, address, loan, 1, 20_000));
                stage.pass(time * MS);
                stage.world.unplug(place);
                stage.pass(10 * MS);
                assert!(!stage.bus.has_interface(stick));
                stage.bus.leave(stick);
                stage.pass(100 * MS);
                assert_eq!((stage.loans.len(), stage.world.slots()), (0, 0));
            }
        };
        play_often(6, |_| (), scene);
    }
}

#[test]
fn both_ends_can_start_again_at_any_time() {
    let scene = |stage: &mut Stage| {
        let (node, stick) = plug_stick(stage, Speed::High);
        let loan = stage.lend(stick, 1);
        for _ in 0..20 {
            for _ in 0..stage.world.random(4) {
                let fault = [Answer::Stall, Answer::Broken, Answer::Data(vec![1; 99])];
                stage.world.send(node, IN, fault[stage.world.random(3) as usize].clone());
                let _ = stage.moves(stick, IN, (loan, 0, 4096));
                assert_eq!(stage.moves(stick, OUT, (loan, 0, 100)), Ok(100));
            }
            assert!(stage.bus.start_again(stick));
            assert!(!stage.bus.start_moving(stick, OUT, loan, 0, 1), "one thing at a time");
            stage.pass(100 * MS);
            assert_eq!(take_moved(stage, stick), Some(Ok(0)));
        }
    };
    play_often(10, |_| (), scene);
}

#[test]
fn several_sticks_and_a_keyboard_do_not_mix() {
    let scene = |stage: &mut Stage| {
        let (keys, keyboard) = plug_one(stage, (0, 2), Gadget::keyboard(Speed::Low));
        let sticks = [((0, 1), Speed::High), ((0, 3), Speed::Full), ((0, 6), Speed::Super)]
            .map(|(place, speed)| plug_one(stage, place, Gadget::stick(speed)));
        let loans = sticks.map(|(_, stick)| stage.lend(stick, MOST_PAGES));
        for round in 0..15 {
            let parts = [(); 3].map(|()| some_part(stage, MOST_PAGES));
            let bytes = parts.map(|(_, len)| stage.some_bytes(len));
            assert!(stage.bus.read(keyboard, IN));
            for (index, (node, stick)) in sticks.into_iter().enumerate() {
                let (offset, len) = parts[index];
                assert!(stage.bus.start_moving(stick, IN, loans[index], offset, len));
                stage.world.send(node, IN, Answer::Data(bytes[index].clone()));
            }
            stage.world.send(keys, IN, Answer::Data(vec![round; 8]));
            stage.pass(100 * MS);
            assert_eq!(take(stage, keyboard), Some((Ended::Data(IN), Ok(vec![round; 8]))));
            for (index, (_, stick)) in sticks.into_iter().enumerate() {
                let (offset, len) = parts[index];
                assert_eq!(take_moved(stage, stick), Some(Ok(len)));
                assert!(stage.lent(loans[index]).read()[offset..offset + len] == bytes[index]);
            }
        }
    };
    play_often(5, |_| (), scene);
}

#[test]
fn a_driver_can_only_use_what_is_its_own() {
    let scene = |stage: &mut Stage| {
        let (_, keyboard) = plug_one(stage, (0, 2), Gadget::keyboard(Speed::Low));
        let (_, stick) = plug_one(stage, (0, 1), Gadget::stick(Speed::High));
        let (_, other) = plug_one(stage, (0, 3), Gadget::stick(Speed::High));
        let bus = stage.bus;
        let [its, of_other, of_keyboard] = [stick, other, keyboard].map(|one| stage.lend(one, MOST_PAGES));
        for (address, loan, offset, len) in [
            (OUT, of_other, 0, 1),
            (OUT, MOST_LOANS - 1, 0, 1),
            (OUT, MOST_LOANS, 0, 1),
            (OUT, usize::MAX, 0, 1),
            (OUT, its, 0, 0),
            (OUT, its, MOST_PAGES * PAGE, 1),
            (OUT, its, MOST_PAGES * PAGE - 1, 2),
            (OUT, its, usize::MAX, 2),
            (OUT, its, 1, MOST_TOUCHED * PAGE),
            (0x82, its, 0, 1),
            (0x01, its, 0, 1),
            (0, its, 0, 1),
        ] {
            assert!(!bus.start_moving(stick, address, loan, offset, len), "{address} {loan} {offset} {len}");
        }
        assert!(!bus.start_moving(keyboard, IN, of_keyboard, 0, 8), "that one is not for this");
        assert!(!bus.read(stick, IN));
        assert!(!bus.take_back(stick, of_other) && !bus.take_back(stick, usize::MAX));
        // There is a limit for each one, so there is always something for the others.
        assert!(bus.lend(stick, &[]).is_none() && bus.lend(stick, &[0x1000; MOST_PAGES + 1]).is_none());
        (1..MOST_OF_ONE).for_each(|_| _ = stage.lend(stick, 1));
        assert!(bus.lend(stick, &[0x1000]).is_none());
        stage.lend(other, 1);
        stage.world.unplug((0, 1));
        stage.pass(MS);
        assert!(bus.lend(stick, &[0x1000]).is_none() && !bus.start_moving(stick, OUT, its, 0, 1));
        assert!(!bus.start_again(stick));
        bus.leave(stick);
        stage.pass(10 * MS);
        assert_eq!(stage.loans.len(), 3);
    };
    play_often(3, |_| (), scene);
}

#[test]
fn a_controller_is_not_given_what_it_cannot_reach() {
    let scene = |stage: &mut Stage| {
        let (_, stick) = plug_stick(stage, Speed::High);
        assert!(stage.bus.lend(stick, &[0x5000, 1 << 32]).is_none());
        assert!(stage.bus.lend(stick, &[0x5000, 0xffff_f000]).is_some());
    };
    play(Traits { reaches_all: false, ..Traits::default() }, 7, |_| (), scene);
}
