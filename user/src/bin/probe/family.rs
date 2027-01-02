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

//! Programs that start others with a part of what they have: see `system::children`.

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{LOG_SERVICE, Own, receive_own};
use system::children::{self, Children, Plan};
use system::console::CONSOLE;
use system::doors::Failure;
use system::log;
use system::log::follow::Follower;
use system::manager::table::Entry;
use system::names::Name;
use system::programs::{Limits, Starter};
use system::server::Order;
use system::waits::{now, wait_any, wait_for};

use crate::failures::{ARCHIVE, PLACE, open_handles};
use crate::objects::EXITS;
use crate::services::{self, ADD, BY_MISTAKE, COUNTER, COUNTS, FAIL, once, request, service, service_of};
use crate::services::{LIMITS, wait_until_it_is_gone};
use crate::team::{MS, soon};

/// Starts all of the following.
pub const IS_A_PARENT: u64 = CHILDREN + 38;
/// Uses a service that fails, through a door that comes from its parent.
pub const USES_A_DOOR: u64 = CHILDREN + 39;
/// Uses services that are not there any more, or that never were.
pub const LOSES_A_DOOR: u64 = CHILDREN + 40;
/// Has the name of another one, and wants to be taken for it.
pub const HAS_ANOTHER_NAME: u64 = CHILDREN + 41;
/// Starts another one.
pub const IS_AN_HEIR: u64 = CHILDREN + 42;
/// Uses a service in which there are too many already.
pub const IS_ONE_TOO_MANY: u64 = CHILDREN + 43;
/// Always has something to ask.
pub const ASKS_FOR_EVER: u64 = CHILDREN + 44;
/// Has a door, and does nothing with it.
pub const HAS_A_DOOR: u64 = CHILDREN + 45;
/// Starts others all the time, and they use a service.
pub const IS_ANOTHER_PARENT: u64 = CHILDREN + 47;
/// Uses that service once.
pub const ADDS_ONE: u64 = CHILDREN + 48;
/// Uses it once too, and keeps its door.
pub const ADDS_ONE_AND_STAYS: u64 = CHILDREN + 49;

const PARENT: Name = Name::new("parent");
const VICTIM: Name = Name::new("victim");
const MISSING: Name = Name::new("missing");
const CHILD: Name = Name::new("child");
const HEIR: Name = Name::new("heir");
const IDLE: Name = Name::new("idle");
/// Two programs introduce others to this one.
const SHARED: Name = Name::new("shared");

pub const TABLE: &[Entry] = &[
    Entry {
        starts_programs: true,
        limits: Limits { memory: 64 << 20, threads: 100 },
        ..once(PARENT, IS_A_PARENT, &[LOG_SERVICE, COUNTER, VICTIM, MISSING, SHARED])
    },
    Entry {
        starts_programs: true,
        limits: Limits { memory: 16 << 20, threads: 40 },
        ..service(Name::new("neighbour"), IS_ANOTHER_PARENT, &[LOG_SERVICE, SHARED])
    },
    service(SHARED, COUNTS, &[LOG_SERVICE]),
    service(COUNTER, COUNTS, &[LOG_SERVICE]),
    service(VICTIM, COUNTS, &[LOG_SERVICE]),
    Entry { program: "nobody", ..service(MISSING, 0, &[]) },
    services::LOG,
];

pub fn be_one(what: u64, channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    match what {
        IS_A_PARENT => be_a_parent(&own),
        USES_A_DOOR => use_a_door(&own),
        LOSES_A_DOOR => lose_a_door(&own),
        HAS_ANOTHER_NAME => pretend(&own),
        IS_AN_HEIR => be_an_heir(&own),
        IS_ANOTHER_PARENT => be_another_parent(&own, channel),
        ADDS_ONE | ADDS_ONE_AND_STAYS => {
            let mut shared = service_of(&own, SHARED);
            assert!(request(&mut shared, &[ADD]).is_ok());
            if what == ADDS_ONE_AND_STAYS {
                _ = wait_any(&[], NEVER);
            }
        }
        IS_ONE_TOO_MANY => {
            wait_until_it_is_gone(&mut service_of(&own, COUNTER));
            log!("self-test: this one was one too many");
        }
        ASKS_FOR_EVER => {
            let mut counter = service_of(&own, COUNTER);
            while request(&mut counter, &[ADD]).is_ok() {}
            panic!("the service does not fail");
        }
        _ => _ = wait_any(&[], NEVER),
    }
}

const fn plan(name: Name, number: u64, uses: &'static [Name]) -> Plan {
    Plan { name, program: "probe", number, uses, starts_programs: false, limits: LIMITS }
}

fn starter_of(own: &Own) -> Starter<'static> {
    Starter::new(own, ARCHIVE, PLACE).expect("it can start others")
}

/// Until one ends, and says which. Meanwhile, the services know all of them.
fn wait_for_one(children: &mut Children) -> (Name, Status) {
    let limit = soon();
    loop {
        children.look_after_doors();
        if let Some(ended) = children.next_ended() {
            return ended;
        }
        let mut list = [Condition::default(); Children::MOST_CONDITIONS];
        let count = list.iter_mut().zip(children.conditions()).map(|(place, one)| *place = one).count();
        _ = wait_any(&list[..count], limit.min(children.limit()));
        assert!(now() < limit, "nobody ends");
    }
}

fn be_a_parent(own: &Own) {
    const SERVICES: &[Name] = &[LOG_SERVICE, COUNTER, VICTIM, MISSING, Name::new("unknown")];
    let starter = starter_of(own);
    let mut children = Children::new(starter, own, SERVICES);
    // The first line and the first child leave some things behind.
    log!("self-test: a program is going to start others");
    children.start(&plan(CHILD, EXITS, &[])).expect("there is memory");
    assert_eq!(wait_for_one(&mut children), (CHILD, Status::exited(0)));
    let before = open_handles();

    const LOSER: Name = Name::new("loser");
    children.start(&plan(LOSER, LOSES_A_DOOR, &[LOG_SERVICE, VICTIM, MISSING])).expect("there is memory");
    const ALL_OF_THEM: &[Name] = &[LOG_SERVICE, COUNTER, Name::new("unknown")];
    children.start(&plan(CHILD, USES_A_DOOR, ALL_OF_THEM)).expect("there is memory");
    assert_eq!(wait_for_one(&mut children), (CHILD, Status::exited(0)));
    children.start(&plan(CONSOLE, HAS_ANOTHER_NAME, &[LOG_SERVICE])).expect("there is memory");
    assert_eq!(wait_for_one(&mut children), (CONSOLE, Status::exited(0)));
    log!("self-test: a program had a part of what its parent has, also after a failure of the service");
    assert_eq!(wait_for_one(&mut children), (LOSER, Status::exited(0)));
    log!("self-test: a program noticed that a service of its parent will not be there any more");

    let idle = plan(IDLE, HAS_A_DOOR, &[COUNTER]);
    let name = |children: &mut Children| children.start(&idle).expect("there is memory");
    assert_eq!(name(&mut children), IDLE);
    (2..children::MOST).for_each(|number| assert_eq!(name(&mut children), IDLE.numbered(number)));
    let heir = Plan { starts_programs: true, ..plan(HEIR, IS_AN_HEIR, &[LOG_SERVICE, COUNTER]) };
    children.start(&Plan { limits: Limits { memory: 16 << 20, ..LIMITS }, ..heir }).expect("there is memory");
    assert!(children.start(&idle).is_err(), "there are too many");
    assert_eq!(wait_for_one(&mut children), (HEIR, Status::exited(0)));
    assert!(!children.end(HEIR), "it is not there");
    let second = IDLE.numbered(2);
    assert!(children.end(second));
    assert_eq!(wait_for_one(&mut children), (second, Status::KILLED));
    // There is a place, and a name, for another one, and also in the service.
    assert_eq!(name(&mut children), second);
    children.end(second);
    assert_eq!(wait_for_one(&mut children), (second, Status::KILLED));
    for number in 0..200 {
        // Some are ended before they have done anything, or even before the service knows them.
        let child = children.start(&plan(CHILD, ASKS_FOR_EVER, &[COUNTER])).expect("there is memory");
        _ = wait_any(&[], system::waits::after(number % 20 * MS / 4));
        assert!(children.end(child));
        assert_eq!(wait_for_one(&mut children), (child, Status::KILLED));
    }
    (3..children::MOST).for_each(|number| assert!(children.end(IDLE.numbered(number))));
    children.end(IDLE);
    (2..children::MOST).for_each(|_| assert_eq!(wait_for_one(&mut children).1, Status::KILLED));
    children.look_after_doors();
    assert_eq!(open_handles(), before);
    log!("self-test: nothing was left of those that a program had started");
    let mut children = Children::new(starter, own, &[SHARED]);
    // These end with their parent.
    for _ in 0..children::MOST {
        children.start(&plan(IDLE, ADDS_ONE_AND_STAYS, &[SHARED])).expect("there is memory");
    }
    see_others_use_it(own, &mut children);
}

/// This program cannot introduce anybody else, but that is not a problem for the others, nor for those that it
/// has introduced.
fn see_others_use_it(own: &Own, children: &mut Children) {
    const ENOUGH: u64 = 10 + children::MOST as u64;
    let mut shared = service_of(own, SHARED);
    let mut add = || request(&mut shared, &[ADD]).expect("there is a service").0;
    let (start, limit) = (add(), soon());
    let mut own_ones = 0;
    while add() - start - own_ones < ENOUGH {
        own_ones += 1;
        children.look_after_doors();
        assert_eq!(children.next_ended(), None, "there was a place for this one");
        assert!(now() < limit, "the others cannot use it");
        _ = wait_any(&[], system::waits::after(MS));
    }
    log!("self-test: others can start programs although this one cannot start more");
}

fn be_another_parent(own: &Own, channel: Handle) {
    let mut children = Children::new(starter_of(own), own, &[SHARED]);
    while !Order::is_to_finish(channel) {
        children.start(&plan(CHILD, ADDS_ONE, &[SHARED])).expect("there is memory");
        assert_eq!(wait_for_one(&mut children), (CHILD, Status::exited(0)));
    }
}

fn use_a_door(own: &Own) {
    assert_eq!((own.archive, own.find(VICTIM), own.find(Name::new("unknown"))), (None, None, None));
    let mut counter = service_of(own, COUNTER);
    let (first, me) = request(&mut counter, &[ADD]).expect("there is a service");
    assert_eq!(request(&mut counter, &[ADD]), Ok((first + 1, me)));
    for _ in 0..3 {
        assert_eq!(request(&mut counter, &[FAIL, BY_MISTAKE]), Err(Failure::Lost));
        assert_eq!(request(&mut counter, &[ADD]), Ok((1, me)));
    }
    assert_eq!(me, CHILD);
    log!("self-test: another service took the place of the one that failed");
}

fn lose_a_door(own: &Own) {
    wait_until_it_is_gone(&mut service_of(own, MISSING));
    let mut victim = service_of(own, VICTIM);
    while request(&mut victim, &[FAIL, BY_MISTAKE]) == Err(Failure::Lost) {}
    wait_until_it_is_gone(&mut victim);
}

/// Its parent has called it like the only one that can read what the others say.
fn pretend(own: &Own) {
    let mut follower = Follower::new(own.find(LOG_SERVICE).expect("its parent gives it"));
    let channel = follower.channel().expect("there is a service");
    let result = wait_for(ConditionKind::MESSAGE, channel, system::waits::after(500 * MS));
    assert_eq!(result, Err(Error::TIMED_OUT), "it could read what the others say");
}

fn be_an_heir(own: &Own) {
    let mut children = Children::new(starter_of(own), own, &[LOG_SERVICE, COUNTER]);
    let last = plan(Name::new("last"), IS_ONE_TOO_MANY, &[LOG_SERVICE, COUNTER]);
    children.start(&last).expect("there is memory");
    assert_eq!(wait_for_one(&mut children), (last.name, Status::exited(0)));
}
