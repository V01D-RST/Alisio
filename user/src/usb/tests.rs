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

use std::pin::pin;
use std::sync::atomic::AtomicU32;

use super::blocks::{Code, Setup};
use super::bus::{self, Bus, Memory, TASKS};
use super::devices::{Ended, Interface, Problem};
use super::memory::{PAGE, Shared};
use super::registers::Machine;
use super::start::{self, Failure};
use super::*;
use crate::devices::Identity;

mod gadgets;
mod loans;
pub mod model;

use gadgets::{Answer, Gadget};
use model::{Firmware, MS, Traits, World};

const SECOND: u64 = 1000 * MS;

/// The driver with its controller.
struct Stage<'a> {
    world: &'static World,
    bus: &'a Bus<'static, &'static World>,
    turn: &'a mut dyn FnMut(),
    /// What is there now, as the driver sees it.
    found: Vec<(Interface, Identity)>,
    loans: Vec<loans::Lent>,
}

impl Stage<'_> {
    fn pass(&mut self, time: u64) {
        let end = self.world.now() + time;
        loop {
            (self.turn)();
            assert_eq!(self.bus.failure(), None);
            self.found.extend(std::iter::from_fn(|| self.bus.next_interface()));
            self.found.retain(|(interface, _)| self.bus.has_interface(*interface));
            self.end_loans();
            if self.world.now() >= end {
                return;
            }
            self.world.sleep(self.bus.limit().min(end));
        }
    }

    /// The models of what is there, in order.
    fn models(&self) -> Vec<u16> {
        let mut models: Vec<_> = self.found.iter().map(|(_, identity)| identity.model).collect();
        models.sort();
        models
    }
}

/// Memory for the controller. No page is next to the one before.
fn memory(count: usize, start: u64) -> (&'static [AtomicU32], &'static [u64]) {
    let words: Vec<_> = (0..count * PAGE / 4).map(|_| AtomicU32::new(0)).collect();
    let pages: Vec<_> = (0..count as u64).map(|page| start + (page * 7919 % 10007) * PAGE as u64).collect();
    (words.leak(), pages.leak())
}

const FAR: u64 = 0x12_0000_0000;
const NEAR: u64 = 0x1000_0000;

fn begin(world: &'static World, start: u64) -> Result<Bus<'static, &'static World>, Failure> {
    let capabilities = start::stop(&world)?;
    assert!(world.is_free(), "the firmware still has it");
    let (words, pages) = memory(bus::pages(&capabilities), start);
    world.lend(words, pages);
    Bus::start(world, capabilities, Shared::new(words, pages), Box::leak(Box::<Memory>::new_uninit()))
}

/// `prepare` is what happens before the driver starts.
fn play(traits: Traits, seed: u64, prepare: impl FnOnce(&World), scene: impl FnOnce(&mut Stage)) {
    let world: &World = Box::leak(Box::new(World::new(traits, seed)));
    prepare(world);
    let bus = begin(world, if traits.reaches_all { FAR } else { NEAR }).expect("it starts");
    {
        let mut tasks = pin!([(); TASKS].map(|()| bus.work()));
        let mut turn = || bus.turn(tasks.as_mut());
        scene(&mut Stage { world, bus: &bus, turn: &mut turn, found: Vec::new(), loans: Vec::new() });
    }
    assert_eq!(bus.finish(), Ok(()));
    world.take_back();
}

#[test]
fn an_endpoint_is_looked_at_as_often_as_it_wants() {
    let slow = [1, 2, 3, 4, 8, 10, 16, 127, 128, 255].map(|wanted| Speed::Low.interval(wanted));
    assert_eq!(slow, [3, 4, 4, 5, 6, 6, 7, 9, 10, 10]);
    assert_eq!([1, 4, 16, 17, 255].map(|wanted| Speed::High.interval(wanted)), [0, 3, 15, 15, 15]);
}

#[test]
fn each_speed_has_its_number() {
    let all = [Speed::Full, Speed::Low, Speed::High, Speed::Super];
    assert_eq!(all.map(Speed::usual_number), [1, 2, 3, 4]);
}

/// Each way in which a controller can be different from the others.
fn all_traits() -> [Traits; 8] {
    let usual = Traits::default();
    [
        usual,
        Traits { has_big_contexts: true, ..usual },
        Traits { controls_power: true, ..usual },
        Traits { reaches_all: false, ..usual },
        Traits { spares: 0, firmware: Firmware::Absent, ..usual },
        Traits { spares: 100, firmware: Firmware::Stays, ..usual },
        Traits { names_speeds: true, slots: 255, ..usual },
        Traits { slots: 4, old_ports: 1, super_ports: 1, ..usual },
    ]
}

#[test]
fn any_controller_starts_and_finds_what_was_there() {
    for (index, traits) in all_traits().into_iter().enumerate() {
        println!("{index}: {traits:?}");
        let prepare = |world: &World| {
            world.plug((0, 1), Gadget::keyboard(Speed::Low), false);
            // In the last port.
            world.plug((0, traits.old_ports + traits.super_ports), Gadget::stick(Speed::Super), false);
        };
        play(traits, index as u64, prepare, |stage| {
            stage.pass(SECOND);
            assert_eq!(stage.models(), [1, 2]);
            assert_eq!(stage.world.slots(), 2);
        });
    }
}

/// Many times, because each one has another order of things.
fn play_often(times: u64, prepare: impl Fn(&World), scene: impl Fn(&mut Stage)) {
    for seed in 0..times {
        println!("seed {seed}");
        play(Traits::default(), seed * 0x9e37_79b9 + 1, &prepare, &scene);
    }
}

#[test]
fn what_is_connected_can_come_and_go() {
    let scene = |stage: &mut Stage| {
        stage.pass(100 * MS);
        assert_eq!(stage.models(), []);
        for port in 1..=4 {
            let speed = [Speed::Low, Speed::Full, Speed::High, Speed::High][usize::from(port) - 1];
            stage.world.plug((0, port), Gadget::keyboard(speed), false);
        }
        stage.world.plug((0, 5), Gadget::stick(Speed::Super), false);
        stage.pass(2 * SECOND);
        assert_eq!(stage.models(), [1, 1, 1, 1, 2]);
        let first = stage.found.clone();
        stage.world.unplug((0, 1));
        stage.pass(100 * MS);
        assert_eq!(stage.models().len(), 4);
        stage.world.unplug((0, 5));
        stage.world.plug((0, 1), Gadget::double(Speed::Full), false);
        stage.pass(SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![1, 1, 1, 3, 3], 4));
        let count = first.iter().filter(|(interface, _)| stage.bus.has_interface(*interface)).count();
        assert_eq!(count, 3, "that of the first port is another one");
        (1..=4).for_each(|port| stage.world.unplug((0, port)));
        stage.pass(100 * MS);
        assert_eq!((stage.models(), stage.world.slots()), (vec![], 0));
    };
    play_often(20, |_| (), scene);
}

#[test]
fn something_can_go_at_any_time() {
    let scene = |stage: &mut Stage| {
        for time in 0..60 {
            let port = 1 + time % 6;
            let gadget = Gadget::stick(if port > 4 { Speed::Super } else { Speed::High });
            stage.world.plug((0, port), gadget, stage.world.random(4) == 0 && port > 4);
            // What takes the longest is the first 100 ms, and there are other tests for that.
            stage.pass(95 * MS);
            stage.pass(stage.world.random(120 * MS));
            stage.world.unplug((0, port));
            if stage.world.random(2) == 0 {
                stage.pass(stage.world.random(20 * MS));
            }
        }
        stage.pass(100 * MS);
        assert_eq!((stage.models(), stage.world.slots()), (vec![], 0));
        stage.world.plug((0, 2), Gadget::keyboard(Speed::Low), false);
        stage.pass(SECOND);
        assert_eq!(stage.models(), [1], "it still works");
    };
    play_often(30, |_| (), scene);
}

#[test]
fn hubs_can_be_behind_hubs() {
    let scene = |stage: &mut Stage| {
        let world = stage.world;
        // One of high speed, with a slower one behind, and slow devices behind both.
        let first = world.plug((0, 1), Gadget::hub(Speed::High, 7), false);
        stage.pass(SECOND);
        world.plug((first, 3), Gadget::keyboard(Speed::Low), false);
        let second = world.plug((first, 7), Gadget::hub(Speed::Full, 4), false);
        world.plug((first, 1), Gadget::stick(Speed::High), false);
        world.plug((second, 4), Gadget::keyboard(Speed::Low), false);
        world.plug((second, 1), Gadget::stick(Speed::Full), false);
        // Those of USB 3.
        let third = world.plug((0, 6), Gadget::hub(Speed::Super, 4), false);
        let fourth = world.plug((third, 2), Gadget::hub(Speed::Super, 15), false);
        world.plug((fourth, 15), Gadget::stick(Speed::Super), false);
        // Nothing translates for this one.
        let fifth = world.plug((0, 3), Gadget::hub(Speed::Full, 2), false);
        world.plug((fifth, 2), Gadget::keyboard(Speed::Low), false);
        stage.pass(4 * SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![1, 1, 1, 2, 2, 2], 11));
        world.unplug((first, 3));
        stage.pass(SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![1, 1, 2, 2, 2], 10));
        world.unplug((0, 6));
        stage.pass(SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![1, 1, 2, 2], 7));
        world.unplug((0, 1));
        stage.pass(SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![1], 2));
        world.plug((fifth, 1), Gadget::keyboard(Speed::Full), false);
        world.plug((0, 6), Gadget::stick(Speed::Super), false);
        stage.pass(SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![1, 1, 2], 4));
    };
    play_often(20, |_| (), scene);
}

#[test]
fn there_can_be_five_hubs_one_behind_another_and_no_more() {
    for speed in [Speed::High, Speed::Super] {
        play_often(
            5,
            |_| (),
            |stage| {
                let mut place = (0, if speed == Speed::Super { 5 } else { 1 });
                for _ in 0..5 {
                    place = (stage.world.plug(place, Gadget::hub(speed, 4), false), 4);
                }
                stage.world.plug(place, Gadget::stick(speed), false);
                stage.pass(5 * SECOND);
                assert_eq!((stage.models(), stage.world.slots()), (vec![2], 6));
                stage.world.unplug(place);
                place = (stage.world.plug(place, Gadget::hub(speed, 4), false), 1);
                stage.world.plug(place, Gadget::stick(speed), false);
                stage.pass(SECOND);
                assert_eq!((stage.models(), stage.world.slots()), (vec![], 5));
            },
        );
    }
}

#[test]
fn a_device_that_fails_once_is_tried_again() {
    use Answer::*;
    // The numbers are those of the requests: what it is, and to choose what it does.
    let faults: [fn(&mut Gadget); 8] = [
        |gadget| gadget.at_address = [Broken, Stall].into(),
        |gadget| gadget.at_address = [Silence].into(),
        |gadget| gadget.faults = vec![(6, Stall)],
        |gadget| gadget.faults = vec![(6, Broken), (6, Silence)],
        |gadget| gadget.faults = vec![(6, Done)],
        |gadget| gadget.faults = vec![(6, Data(vec![18, 1, 0]))],
        |gadget| gadget.faults = vec![(9, Stall), (9, Silence)],
        |gadget| (gadget.at_address, gadget.faults) = ([Broken].into(), vec![(9, Broken)]),
    ];
    for (index, fault) in faults.into_iter().enumerate() {
        println!("fault {index}");
        let scene = |stage: &mut Stage| {
            let hub = stage.world.plug((0, 2), Gadget::hub(Speed::High, 4), false);
            let bad = |gadget: Gadget| {
                let mut gadget = gadget;
                fault(&mut gadget);
                gadget
            };
            stage.world.plug((0, 1), bad(Gadget::keyboard(Speed::Low)), false);
            stage.world.plug((hub, 3), bad(Gadget::stick(Speed::Full)), false);
            stage.world.plug((hub, 1), bad(Gadget::double(Speed::High)), false);
            stage.world.plug((0, 5), bad(Gadget::stick(Speed::Super)), false);
            stage.pass(60 * SECOND);
            assert_eq!((stage.models(), stage.world.slots()), (vec![1, 2, 2, 3, 3], 5));
        };
        play_often(4, |_| (), scene);
    }
}

#[test]
fn a_device_that_never_works_is_left_alone_until_there_is_another_one() {
    let scene = |stage: &mut Stage| {
        let world = stage.world;
        let hub = world.plug((0, 2), Gadget::hub(Speed::High, 4), false);
        let mut places = vec![(0, 1), (0, 3), (hub, 2), (hub, 4)];
        let bad = |fault: Answer| {
            let faults = vec![(6, fault.clone()); 20];
            Gadget { at_address: vec![fault; 3].into(), faults, ..Gadget::keyboard(Speed::Full) }
        };
        let all = [Answer::Silence, Answer::Broken, Answer::Stall, Answer::Data(vec![])];
        for (place, fault) in places.iter().zip(all) {
            world.plug(*place, bad(fault), false);
        }
        stage.pass(100 * SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![], 1), "only the hub");
        let last = places.pop().expect("it is there");
        for place in [last, places[0]] {
            world.unplug(place);
            world.plug(place, Gadget::stick(Speed::Full), false);
        }
        // They do not bother the others.
        world.plug((0, 4), Gadget::double(Speed::Low), false);
        stage.pass(2 * SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![2, 2, 3, 3], 4));
    };
    play_often(10, |_| (), scene);
}

#[test]
fn it_is_known_when_all_that_was_there_has_been_found() {
    let prepare = |world: &World| {
        let hub = world.plug((0, 1), Gadget::hub(Speed::High, 7), false);
        let second = world.plug((hub, 7), Gadget::hub(Speed::Full, 4), false);
        world.plug((second, 4), Gadget::stick(Speed::Full), false);
        world.plug((0, 6), Gadget::stick(Speed::Super), true);
        let faults = vec![(6, Answer::Silence); 20];
        world.plug((hub, 2), Gadget { faults, ..Gadget::keyboard(Speed::Full) }, false);
    };
    let settle = |stage: &mut Stage| {
        let start = stage.world.now();
        while !stage.bus.has_settled() {
            assert!(stage.world.now() < start + 100 * SECOND, "it never knows");
            stage.pass(5 * MS);
        }
        stage.world.now() - start
    };
    let scene = |stage: &mut Stage| {
        assert!(settle(stage) > 5 * SECOND, "one of them does not say what it is");
        assert_eq!(stage.models(), [2, 2]);
        let limit = stage.bus.limit();
        assert!(limit > stage.world.now(), "it does not have to come back for that: {limit}");
        stage.pass(5 * SECOND);
        assert!(stage.bus.has_settled());
        stage.world.plug((0, 2), Gadget::stick(Speed::High), false);
        stage.pass(50 * MS);
        assert!(!stage.bus.has_settled());
        assert!((2 * SECOND..3 * SECOND).contains(&settle(stage)));
    };
    play_often(10, prepare, scene);
    // Even if there is nothing.
    play_often(1, |_| (), |stage| assert!((2 * SECOND..3 * SECOND).contains(&settle(stage))));
}

#[test]
fn a_port_that_is_stuck_can_be_used_after_a_warm_reset() {
    let scene = |stage: &mut Stage| {
        stage.world.plug((0, 5), Gadget::stick(Speed::Super), true);
        let hub = stage.world.plug((0, 6), Gadget::hub(Speed::Super, 4), true);
        stage.pass(2 * SECOND);
        stage.world.plug((hub, 1), Gadget::stick(Speed::Super), true);
        stage.pass(2 * SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![2, 2], 3));
    };
    play_often(10, |_| (), scene);
}

#[test]
fn there_can_be_more_devices_than_places() {
    let traits = Traits { slots: 3, ..Traits::default() };
    let scene = |stage: &mut Stage| {
        (1..=4).for_each(|port| _ = stage.world.plug((0, port), Gadget::keyboard(Speed::Full), false));
        stage.pass(10 * SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![1, 1, 1], 3));
        (1..=4).for_each(|port| stage.world.unplug((0, port)));
        stage.pass(SECOND);
        stage.world.plug((0, 1), Gadget::stick(Speed::Full), false);
        stage.pass(SECOND);
        assert_eq!((stage.models(), stage.world.slots()), (vec![2], 1));
    };
    play(traits, 5, |_| (), scene);
}

#[test]
fn all_the_places_can_be_used_at_once() {
    let scene = |stage: &mut Stage| {
        let world = stage.world;
        let hubs = [1, 2, 3].map(|port| world.plug((0, port), Gadget::hub(Speed::High, 15), false));
        stage.pass(SECOND);
        for place in 0..bus::SLOTS - hubs.len() {
            let place = (hubs[place % 3], (place / 3) as u8 + 1);
            world.plug(place, Gadget::keyboard(Speed::Low), false);
        }
        stage.pass(10 * SECOND);
        assert_eq!((stage.models(), world.slots()), (vec![1; bus::SLOTS - hubs.len()], bus::SLOTS));
        // There is no room for another one until some of them go, and nobody else notices.
        world.plug((0, 4), Gadget::stick(Speed::High), false);
        stage.pass(10 * SECOND);
        assert_eq!((stage.models().len(), world.slots()), (bus::SLOTS - hubs.len(), bus::SLOTS));
        for (interface, _) in &stage.found {
            assert!(stage.bus.read(*interface, 0x81));
        }
        hubs.iter().for_each(|hub| (1..=10).for_each(|port| world.unplug((*hub, port))));
        stage.pass(2 * SECOND);
        assert_eq!((stage.models(), world.slots()), (vec![2], hubs.len() + 1));
    };
    play_often(3, |_| (), scene);
}

#[test]
fn one_reset_is_enough_for_what_works() {
    let scene = |stage: &mut Stage| {
        let world = stage.world;
        let hub = world.plug((0, 1), Gadget::hub(Speed::High, 4), false);
        let other = world.plug((0, 5), Gadget::hub(Speed::Super, 4), false);
        stage.pass(SECOND);
        let mut slow = vec![hub, world.plug((0, 2), Gadget::keyboard(Speed::Low), false)];
        slow.extend([1, 2, 3].map(|port| world.plug((hub, port), Gadget::double(Speed::Full), false)));
        let fast = [other, world.plug((other, 1), Gadget::stick(Speed::Super), false)];
        stage.pass(3 * SECOND);
        assert_eq!(stage.models(), [1, 2, 3, 3, 3, 3, 3, 3]);
        assert!(slow.iter().all(|node| world.resets(*node) == 1));
        assert!(fast.iter().all(|node| world.resets(*node) == 0), "they do it by themselves");
    };
    play_often(10, |_| (), scene);
}

#[test]
fn a_hub_can_say_something_of_itself() {
    for speed in [Speed::Full, Speed::High, Speed::Super] {
        let scene = |stage: &mut Stage| {
            let place = (0, if speed == Speed::Super { 6 } else { 2 });
            let hub = stage.world.plug(place, Gadget::hub(speed, 4), false);
            stage.pass(SECOND);
            for (index, changes) in [0b01, 0b10, 0b11].into_iter().enumerate() {
                stage.world.change_hub(hub, changes);
                stage.pass(500 * MS);
                assert_eq!(stage.world.changes_of_hub(hub), 0, "it would say so for ever");
                stage.world.plug((hub, index as u8 + 1), Gadget::stick(speed), false);
                stage.pass(SECOND);
                assert_eq!(stage.models(), vec![2; index + 1]);
            }
        };
        play_often(5, |_| (), scene);
    }
}

#[test]
fn what_is_behind_a_hub_does_not_notice_that_it_fails_once() {
    let scene = |stage: &mut Stage| {
        let world = stage.world;
        let hub = world.plug((0, 1), Gadget::hub(Speed::High, 4), false);
        stage.pass(SECOND);
        let (node, keyboard) = plug_one(stage, (hub, 1), Gadget::keyboard(Speed::Low));
        for (index, fault) in
            [Answer::Stall, Answer::Broken, Answer::Data(vec![0; 9])].into_iter().enumerate()
        {
            world.send(hub, 0x81, fault);
            // This is what it wanted to say.
            world.plug((hub, index as u8 + 2), Gadget::stick(Speed::Full), false);
            stage.pass(2 * SECOND);
            assert_eq!(stage.models().len(), index + 2);
        }
        assert!(stage.bus.has_interface(keyboard));
        assert_eq!([hub, node].map(|node| world.resets(node)), [1, 1]);
        // If it always fails, it is better to start again, and then to leave it.
        (0..100).for_each(|_| world.send(hub, 0x81, Answer::Broken));
        stage.pass(60 * SECOND);
        assert_eq!((stage.models(), world.slots(), world.resets(hub)), (vec![], 0, 3));
    };
    play_often(5, |_| (), scene);
}

/// The keyboard of a scene, as its driver sees it.
fn plug_one(stage: &mut Stage, place: (usize, u8), gadget: Gadget) -> (usize, Interface) {
    let count = stage.found.len();
    let node = stage.world.plug(place, gadget, false);
    stage.pass(SECOND);
    assert_eq!(stage.found.len(), count + 1);
    (node, stage.found[count].0)
}

type What = (Ended, Result<Vec<u8>, Problem>);

fn take(stage: &Stage, interface: Interface) -> Option<What> {
    stage.bus.take(interface, |_| true, |what, result| (what, result.map(<[u8]>::to_vec)))
}

#[test]
fn a_driver_gets_what_its_device_says() {
    let scene = |stage: &mut Stage| {
        let (node, keyboard) = plug_one(stage, (0, 1), Gadget::keyboard(Speed::Low));
        let (number, endpoints) = stage.bus.describe(keyboard).expect("it is there");
        let endpoints: Vec<_> = endpoints.iter().flatten().map(|endpoint| endpoint.address).collect();
        assert_eq!((number, endpoints), (0, vec![0x81]));
        assert!(!stage.bus.read(keyboard, 0x82) && !stage.bus.read(keyboard, 0x01), "it has only one");
        let said = |bytes: &[u8]| Some((Ended::Data(0x81), Ok(bytes.to_vec())));
        for round in 0..40 {
            assert!(stage.bus.read(keyboard, 0x81));
            stage.pass(20 * MS);
            assert_eq!(take(stage, keyboard), None);
            assert!(stage.bus.read(keyboard, 0x81), "it already waits");
            stage.world.send(node, 0x81, Answer::Data(vec![round; 8]));
            stage.world.send(node, 0x81, Answer::Data(vec![round; 3]));
            stage.pass(20 * MS);
            assert_eq!(take(stage, keyboard), said(&[round; 8]));
            assert_eq!(take(stage, keyboard), None, "nobody has asked for the other one");
            assert!(stage.bus.read(keyboard, 0x81));
            stage.pass(20 * MS);
            assert_eq!(take(stage, keyboard), said(&[round; 3]));
        }
        // It says that it cannot, and then it goes on.
        for (what, problem) in [
            (Answer::Stall, Problem::Refused),
            (Answer::Broken, Problem::Failed(Code::TRANSACTION)),
            (Answer::Data(vec![0; 9]), Problem::Failed(Code::BABBLE)),
        ] {
            assert!(stage.bus.read(keyboard, 0x81));
            stage.world.send(node, 0x81, what);
            stage.world.send(node, 0x81, Answer::Data(vec![7; 8]));
            stage.pass(SECOND);
            assert_eq!(take(stage, keyboard), Some((Ended::Data(0x81), Err(problem))));
            assert!(stage.bus.read(keyboard, 0x81));
            stage.pass(SECOND);
            assert_eq!(take(stage, keyboard), said(&[7; 8]));
        }
    };
    play_often(10, |_| (), scene);
}

#[test]
fn a_driver_asks_its_device() {
    const LIGHTS: Setup = Setup::new(0x21, 9, 0x200, 0, 1);
    const REPORT: Setup = Setup::new(0xa1, 1, 0x100, 0, 8);
    const ODD: Setup = Setup::new(0xa1, 3, 0, 0, 1);
    let scene = |stage: &mut Stage| {
        let gadget = Gadget::keyboard(Speed::Full);
        let answers = vec![(REPORT.0, Answer::Data(vec![1, 2, 3]))];
        let (node, keyboard) = plug_one(stage, (0, 1), Gadget { answers, ..gadget });
        for lights in 0..20 {
            assert!(stage.bus.ask(keyboard, LIGHTS, &[lights]));
            assert!(!stage.bus.ask(keyboard, LIGHTS, &[9]), "one thing at a time");
            stage.pass(50 * MS);
            assert_eq!(take(stage, keyboard).map(|(what, _)| what), Some(Ended::Request));
            let asked = stage.world.with(node, |gadget| core::mem::take(&mut gadget.asked));
            assert_eq!(asked.last(), Some(&(LIGHTS.0, vec![lights])));
            assert!(stage.bus.ask(keyboard, REPORT, &[]));
            stage.pass(50 * MS);
            assert_eq!(take(stage, keyboard), Some((Ended::Request, Ok(vec![1, 2, 3]))));
            assert!(stage.bus.ask(keyboard, ODD, &[]));
            stage.pass(50 * MS);
            assert_eq!(take(stage, keyboard), Some((Ended::Request, Err(Problem::Refused))));
        }
        // It does not answer, and then it does.
        stage.world.with(node, |gadget| gadget.faults = vec![(1, Answer::Silence)]);
        assert!(stage.bus.ask(keyboard, REPORT, &[]));
        stage.pass(4 * SECOND);
        assert_eq!(take(stage, keyboard), None);
        stage.pass(2 * SECOND);
        assert_eq!(take(stage, keyboard), Some((Ended::Request, Err(Problem::Silent))));
        assert!(stage.bus.ask(keyboard, REPORT, &[]));
        stage.pass(SECOND);
        assert_eq!(take(stage, keyboard), Some((Ended::Request, Ok(vec![1, 2, 3]))));
        // What is too long, or does not say how long it is.
        let long = Setup::new(0x21, 9, 0, 0, 65);
        assert!(!stage.bus.ask(keyboard, long, &[0; 65]) && !stage.bus.ask(keyboard, LIGHTS, &[]));
        assert!(!stage.bus.ask(keyboard, REPORT, &[1]));
        assert!(!stage.bus.ask(keyboard, Setup::new(0xa1, 1, 0, 0, 4097), &[]));
        stage.world.unplug((0, 1));
        stage.pass(MS);
        assert!(!stage.bus.ask(keyboard, REPORT, &[]) && !stage.bus.read(keyboard, 0x81));
    };
    play_often(10, |_| (), scene);
}

#[test]
fn a_driver_that_goes_does_not_leave_anything_for_the_next_one() {
    const REPORT: Setup = Setup::new(0xa1, 1, 0x100, 0, 8);
    const OTHER: Setup = Setup::new(0xa1, 1, 0x200, 0, 8);
    for time in [0, 1, 2, 5, 20].map(|time| time * MS) {
        let scene = |stage: &mut Stage| {
            let answers = [(REPORT.0, Answer::Data(vec![1])), (OTHER.0, Answer::Data(vec![2]))];
            let gadget = Gadget { answers: answers.into(), ..Gadget::keyboard(Speed::Full) };
            let (_, keyboard) = plug_one(stage, (0, 1), gadget);
            assert!(stage.bus.ask(keyboard, REPORT, &[]));
            stage.pass(time);
            stage.bus.leave(keyboard);
            assert!(stage.bus.ask(keyboard, OTHER, &[]));
            stage.pass(SECOND);
            assert_eq!(take(stage, keyboard), Some((Ended::Request, Ok(vec![2]))));
        };
        play_often(10, |_| (), scene);
    }
}

/// See [`World::take_back`].
#[test]
fn a_controller_that_waits_for_its_devices_stops_too() {
    let with_a_keyboard = |stage: &mut Stage| {
        let (_, keyboard) = plug_one(stage, (0, 1), Gadget::keyboard(Speed::High));
        assert!(stage.bus.read(keyboard, 0x81));
        stage.pass(SECOND);
    };
    play_often(10, |_| (), with_a_keyboard);
    let with_a_hub = |stage: &mut Stage| {
        stage.world.plug((0, 1), Gadget::hub(Speed::High, 4), false);
        stage.pass(SECOND);
    };
    play_often(10, |_| (), with_a_hub);
}

#[test]
fn the_interfaces_of_a_device_do_not_mix() {
    const REPORT: Setup = Setup::new(0xa1, 1, 0x100, 0, 8);
    const OTHER: Setup = Setup::new(0xa1, 1, 0x100, 1, 8);
    let scene = |stage: &mut Stage| {
        let answers = [(REPORT.0, Answer::Data(vec![1; 8])), (OTHER.0, Answer::Data(vec![2; 4]))];
        let gadget = Gadget { answers: answers.into(), ..Gadget::double(Speed::High) };
        let node = stage.world.plug((0, 2), gadget, false);
        stage.pass(SECOND);
        let [(keys, _), (other, _)] = stage.found[..] else { panic!("there are two") };
        assert_eq!(
            [keys, other].map(|one| stage.bus.describe(one).map(|(number, _)| number)),
            [Some(0), Some(1)]
        );
        assert!(!stage.bus.read(keys, 0x82) && !stage.bus.read(other, 0x81));
        for _ in 0..20 {
            assert!(stage.bus.read(keys, 0x81) && stage.bus.read(other, 0x82));
            assert!(stage.bus.ask(keys, REPORT, &[]) && stage.bus.ask(other, OTHER, &[]));
            stage.world.send(node, 0x82, Answer::Data(vec![4; 4]));
            stage.world.send(node, 0x81, Answer::Data(vec![3; 8]));
            let mut all = [vec![], vec![]];
            for _ in 0..10 {
                stage.pass(10 * MS);
                all[0].extend(take(stage, keys));
                all[1].extend(take(stage, other));
            }
            all.iter_mut().for_each(|one| one.sort_by_key(|(what, _)| *what != Ended::Request));
            let expected = |a: Vec<u8>, address, b: Vec<u8>| {
                vec![(Ended::Request, Ok(a)), (Ended::Data(address), Ok(b))]
            };
            assert_eq!(all, [expected(vec![1; 8], 0x81, vec![3; 8]), expected(vec![2; 4], 0x82, vec![4; 4])]);
        }
    };
    play_often(10, |_| (), scene);
}

/// Each thing has its own place in the memory.
#[test]
fn what_comes_from_several_places_does_not_mix() {
    const REPORT: Setup = Setup::new(0xa1, 1, 0x100, 0, 4096);
    let scene = |stage: &mut Stage| {
        let all = [Speed::High, Speed::Super, Speed::Full].map(|speed| {
            let answers =
                vec![(REPORT.0, Answer::Data((0..4096u32).map(|byte| (byte % 251) as u8).collect()))];
            let place = (0, if speed == Speed::Super { 5 } else { speed as u8 + 1 });
            plug_one(stage, place, Gadget { answers, ..Gadget::panel(speed) })
        });
        for round in 0..5 {
            let bytes = |node: usize, address: u8| vec![(node as u8 * 5 + round) << 3 | address & 7; 64];
            for (node, interface) in all {
                assert!(stage.bus.ask(interface, REPORT, &[]));
                for address in 0x81..0x88 {
                    assert!(stage.bus.read(interface, address));
                    stage.world.send(node, address, Answer::Data(bytes(node, address)));
                }
            }
            stage.pass(200 * MS);
            for (node, interface) in all {
                let report = (0..4096u32).map(|byte| (byte % 251) as u8).collect();
                assert_eq!(take(stage, interface), Some((Ended::Request, Ok(report))));
                for address in 0x81..0x88 {
                    let expected = (Ended::Data(address), Ok(bytes(node, address)));
                    assert_eq!(take(stage, interface), Some(expected));
                }
            }
        }
    };
    play_often(5, |_| (), scene);
}

/// The controller and the driver do not agree, so nothing can be right any more.
#[test]
fn a_controller_that_makes_mistakes_is_not_used_any_more() {
    let play = |traits, gadget, mistake: Option<(u32, u32, u32)>| {
        let world: &World = Box::leak(Box::new(World::new(traits, 3)));
        world.plug((0, 1), gadget, false);
        mistake.into_iter().for_each(|(kind, code, slot)| world.mistake(kind, code, slot));
        let bus = begin(world, FAR).expect("it starts");
        let mut tasks = pin!([(); TASKS].map(|()| bus.work()));
        while bus.failure().is_none() && world.now() < 20 * SECOND {
            bus.turn(tasks.as_mut());
            if world.now() > 15 * SECOND {
                world.unplug((0, 1));
            }
            world.sleep(bus.limit().min(world.now() + 100 * MS));
        }
        bus.failure()
    };
    let fails =
        |kind, code, slot| play(Traits::default(), Gadget::keyboard(Speed::Low), Some((kind, code, slot)));
    const ENABLE: u32 = 9;
    const DISABLE: u32 = 10;
    assert_eq!([0, 33, 255].map(|slot| fails(ENABLE, 1, slot)), [Some(Failure::Strange); 3]);
    assert_eq!(fails(DISABLE, 11, 1), Some(Failure::Refused("forget a device", Code(11))));
    assert_eq!(fails(ENABLE, 9, 0), None, "that one is not a mistake");
    let silent = Gadget { at_address: [Answer::Silence].into(), ..Gadget::keyboard(Speed::Low) };
    let stuck = Traits { never_aborts: true, ..Traits::default() };
    assert_eq!(play(stuck, silent.clone(), None), Some(Failure::Stuck("end a command")));
    assert_eq!(play(Traits::default(), silent, None), None);
}

#[test]
fn a_controller_that_fails_says_so() {
    let world: &World = Box::leak(Box::new(World::new(Traits::default(), 1)));
    let bus = begin(world, FAR).expect("it starts");
    let mut tasks = pin!([(); TASKS].map(|()| bus.work()));
    bus.turn(tasks.as_mut());
    assert_eq!(bus.failure(), None);
    world.break_down();
    bus.turn(tasks.as_mut());
    assert!(matches!(bus.failure(), Some(Failure::Broken(_))));
}

#[test]
fn if_something_that_happened_is_lost_nothing_is_right_any_more() {
    let world: &World = Box::leak(Box::new(World::new(Traits::default(), 1)));
    let bus = begin(world, FAR).expect("it starts");
    world.lose_an_event();
    bus.turn(pin!([(); TASKS].map(|()| bus.work())));
    assert_eq!(bus.failure(), Some(Failure::Refused("write what happens", Code(21))));
}

#[test]
fn a_controller_that_cannot_be_used_is_refused() {
    let start = |traits, start| {
        let world: &World = Box::leak(Box::new(World::new(traits, 1)));
        begin(world, start).err()
    };
    let usual = Traits::default();
    let near = Traits { reaches_all: false, ..usual };
    assert_eq!([start(usual, FAR), start(near, NEAR)], [None; 2]);
    // Everything, or only what is not in the first page.
    assert_eq!([FAR, 0xfff0_0000].map(|place| start(near, place)), [Some(Failure::TooFar); 2]);
    assert_eq!(start(Traits { page_sizes: 0b101, ..usual }, FAR), None);
    assert_eq!(start(Traits { page_sizes: 0b10, ..usual }, FAR), Some(Failure::OtherPages));
    assert_eq!(start(Traits { spares: 512, ..usual }, FAR), None);
    assert_eq!(start(Traits { spares: 513, ..usual }, FAR), Some(Failure::Strange));
}

/// Whoever made it was thinking about something else, or wants to do harm.
#[test]
fn a_device_can_lie_about_itself() {
    let scene = |stage: &mut Stage| {
        let world = stage.world;
        world.plug((0, 4), Gadget::keyboard(Speed::Low), false);
        for time in 0..30 {
            let speed = [Speed::Full, Speed::High, Speed::Low][time % 3];
            let mut gadget = match time % 4 {
                0 => Gadget::keyboard(speed),
                1 => Gadget::stick(if speed == Speed::Low { Speed::High } else { speed }),
                2 => Gadget::double(speed),
                _ => Gadget::hub(if speed == Speed::Low { Speed::High } else { speed }, 4),
            };
            gadget.lies = true;
            // Not the size of its packets nor the value that chooses what it does: with those, what fails
            // is the simulated controller.
            for _ in 0..=world.random(3) {
                let configuration = &mut gadget.configuration;
                let place = world.random(configuration.len() as u64) as usize;
                if place != 5 {
                    configuration[place] = world.random(256) as u8;
                }
            }
            let len = gadget.configuration.len() as u64;
            if world.random(4) == 0 {
                gadget.configuration.truncate(6 + world.random(len) as usize);
            }
            if world.random(4) == 0 {
                gadget.device.truncate(world.random(18) as usize + 8);
            }
            world.plug((0, 1), gadget, false);
            stage.pass(SECOND);
            world.unplug((0, 1));
            stage.pass(200 * MS);
            assert_eq!((stage.models(), stage.world.slots()), (vec![1], 1));
        }
    };
    play_often(30, |_| (), scene);
}

/// What is there, without the hubs.
fn expected(world: &World, places: &[(usize, u8)]) -> Vec<u16> {
    let mut models = Vec::new();
    for (node, _) in places {
        models.extend(world.with(*node, |gadget| {
            let count = gadget.configuration[4];
            (0..count).filter(|_| gadget.ports == 0).map(|_| u16::from(gadget.device[10])).collect::<Vec<_>>()
        }));
    }
    models.sort();
    models
}

#[test]
fn anything_can_be_connected_anywhere_at_any_time() {
    for (index, traits) in all_traits().into_iter().enumerate() {
        for seed in 0..12 {
            println!("{index}, seed {seed}");
            let scene = |stage: &mut Stage| random_scene(stage, traits);
            play(traits, seed * 0x1234_5679 + 7, |_| (), scene);
        }
    }
}

fn random_scene(stage: &mut Stage, traits: Traits) {
    let world = stage.world;
    // Each port that there is, with what it has, and where it is: `(hub, port)`.
    let mut ports: Vec<((usize, u8), Option<usize>, Speed)> = Vec::new();
    ports.extend((1..=traits.old_ports).map(|port| ((0, port), None, Speed::High)));
    ports.extend((1..=traits.super_ports).map(|port| ((0, traits.old_ports + port), None, Speed::Super)));
    let mut count = 0;
    let most = usize::from(traits.slots).min(bus::SLOTS);
    for time in 1..=120 {
        let choice = world.random(ports.len() as u64) as usize;
        let (place, there, fastest) = ports[choice];
        if let Some(node) = there {
            world.unplug(place);
            ports[choice].1 = None;
            // With all that is behind it.
            let mut gone = vec![node];
            while let Some(hub) = gone.pop() {
                ports.retain(|((node, _), device, _)| {
                    let is_there = *node != hub;
                    gone.extend(device.filter(|_| !is_there));
                    is_there
                });
            }
        } else if ports.iter().filter(|(_, device, _)| device.is_some()).count() < most {
            let speeds = match fastest {
                Speed::Super => &[Speed::Super][..],
                Speed::High => &[Speed::High, Speed::Full, Speed::Low],
                _ => &[Speed::Full, Speed::Low],
            };
            let speed = speeds[world.random(speeds.len() as u64) as usize];
            let depth = std::iter::successors(Some(place), |(hub, _)| {
                (*hub != 0).then(|| {
                    ports.iter().find(|(_, device, _)| *device == Some(*hub)).expect("it is in one").0
                })
            })
            .count();
            let gadget = match world.random(4) {
                0 if speed != Speed::Low && depth <= 5 => {
                    Gadget::hub(speed, [2, 4, 7][world.random(3) as usize])
                }
                1 if speed != Speed::Low => Gadget::stick(speed),
                2 => Gadget::double(speed),
                _ => Gadget::keyboard(speed),
            };
            let behind = gadget.ports;
            let node = world.plug(place, gadget, speed == Speed::Super && world.random(3) == 0);
            ports[choice].1 = Some(node);
            ports.extend((1..=behind).map(|port| ((node, port), None, speed)));
            count += 1;
        }
        match world.random(4) {
            0 => (),
            1 => stage.pass(world.random(10 * MS)),
            2 => stage.pass(world.random(200 * MS)),
            _ => stage.pass(world.random(SECOND)),
        }
        if time % 20 == 0 {
            stage.pass(10 * SECOND);
            let there: Vec<_> =
                ports.iter().filter_map(|(_, device, _)| device.map(|node| (node, 0))).collect();
            assert_eq!(stage.models(), expected(world, &there), "after {time}: {ports:?}");
            assert_eq!(world.slots(), there.len());
        }
    }
    assert!(count > 30, "it was not worth it");
}
