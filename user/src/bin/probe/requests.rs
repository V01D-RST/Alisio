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

//! What a program can ask `init` for: see `system::manager::requests`.

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{LOG_SERVICE, receive_own};
use system::devices::{Connection, Identity};
use system::doors::Failure;
use system::log;
use system::manager::requests::*;
use system::manager::table::{Entry, Kind};
use system::messages::{ask, create_channel, send};
use system::names::Name;
use system::objects::Owned;
use system::server::{Event, Server};
use system::waits::{create_event, now, wait_for};

use crate::family::HAS_A_DOOR;
use crate::objects::EXITS;
use crate::services::{
    self, ADD, BY_MISTAKE, COUNTER, COUNTS, FAIL, LIMITS, once, request, service, service_of,
};
use crate::team::{MS, sleep, soon};

/// Asks for all that there is.
pub const ASKS_INIT: u64 = CHILDREN + 46;

const ASKER: Name = Name::new("asker");
const GUEST: Name = Name::new("guest");
const WORKER: Name = Name::new("worker");

pub const TABLE: &[Entry] = &[
    Entry { asks_init: true, kind: Kind::Session, ..service(ASKER, ASKS_INIT, &[LOG_SERVICE, COUNTER]) },
    // Nobody uses the computer through this one, so it is not missed.
    Entry { kind: Kind::Session, ..service(GUEST, EXITS, &[]) },
    once(WORKER, HAS_A_DOOR, &[]),
    service(COUNTER, COUNTS, &[LOG_SERVICE]),
    services::LOG,
];

pub fn ask_init(channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    let init = Init::new(own.find(INIT).expect("it is in the table"));
    match how_is(&init, ASKER).starts {
        1 => {
            look(&init);
            let mut counter = service_of(&own, COUNTER);
            // More times than a service can fail.
            for round in 1..=8 {
                assert!(request(&mut counter, &[ADD]).is_ok());
                assert_eq!(init.ask(Request::End(COUNTER)), Ok(Answer::Done));
                assert_eq!(request(&mut counter, &[ADD]), Err(Failure::Lost));
                assert_eq!(request(&mut counter, &[ADD]), Ok((1, ASKER)));
                assert_eq!(how_is(&init, COUNTER).starts, 1 + round);
            }
            log!("self-test: a service that is ended starts again, and that is not a failure");
            see_how_it_waits(&init, || {
                assert_eq!(request(&mut counter, &[FAIL, BY_MISTAKE]), Err(Failure::Lost));
            });
            lie(own.find(INIT).expect("it is in the table"), &init);
            services::fail(BY_MISTAKE);
        }
        2 => {
            _ = init.ask(Request::End(ASKER));
            unreachable!("it has ended");
        }
        _ => restart(&init, channel),
    }
}

fn how_is(init: &Init, name: Name) -> Program {
    init.programs().find(|program| program.name == name).expect("it is in the table")
}

fn wait_until(init: &Init, name: Name, is_it: impl Fn(&Program) -> bool) -> Program {
    let limit = soon();
    loop {
        let program = how_is(init, name);
        if is_it(&program) {
            return program;
        }
        assert!(now() < limit, "{program:?}");
        sleep(MS);
    }
}

fn look(init: &Init) {
    assert!(init.programs().map(|program| program.name).eq(TABLE.iter().map(|entry| entry.name)));
    let own = how_is(init, ASKER);
    assert_eq!((own.state, own.limits, own.threads), (State::Running, LIMITS, 1));
    assert!((1..LIMITS.memory).contains(&own.memory), "{own:?}");
    let guest = wait_until(init, GUEST, |guest| guest.state == State::Over);
    assert_eq!((guest.starts, guest.memory, guest.threads), (1, 0, 0));

    let Ok(Answer::Memory(Memory { all, free, programs })) = init.ask(Request::Memory) else {
        panic!("it always knows");
    };
    assert!(own.memory < programs && programs < all - free, "{programs} of {all}, and {free} are free");
    assert!(free > all / 2, "{free} of {all} are free, and nobody has asked for much");

    let devices = || {
        init.devices().map(|device| match device.what {
            Thing::Device(identity) => identity,
            Thing::Partition(_) => panic!("nobody has found any"),
        })
    };
    assert!(devices().count() > 2, "there are some in each machine");
    assert!(devices().eq(devices()));
    for model in [built_in::SCREEN, built_in::KEYBOARD] {
        let is_it = |identity: Identity| (identity.vendor, identity.model) == (built_in::VENDOR, model);
        assert_eq!(devices().filter(|identity| is_it(*identity)).count(), 1);
    }
    assert!(init.devices().all(|device| device.driver.is_none()));
    log!("self-test: init knows how everything is");
}

/// Between two starts, if they are not immediate.
fn see_how_it_waits(init: &Init, mut fail: impl FnMut()) {
    let starts = how_is(init, COUNTER).starts;
    // The first time there is no pause, and the second one is so short that maybe nobody sees it.
    (1..=3).for_each(|round| {
        fail();
        if round == 3 {
            let waiting = wait_until(init, COUNTER, |counter| counter.state == State::Waiting);
            assert_eq!((waiting.starts, waiting.memory, waiting.threads), (starts + 2, 0, 0));
            assert_eq!(init.ask(Request::End(COUNTER)), Ok(Answer::Refused), "it is not there");
        }
        let next = wait_until(init, COUNTER, |counter| counter.starts == starts + round);
        assert_eq!(next.state, State::Running);
    });
}

fn lie(channel: Handle, init: &Init) {
    assert_eq!(init.ask(Request::End(WORKER)), Ok(Answer::Done));
    wait_until(init, WORKER, |worker| worker.state == State::Over);
    for (request, why) in [
        (Request::End(WORKER), "it has ended"),
        (Request::End(Name::new("nobody")), "there is no such program"),
        (Request::Program(TABLE.len() as u64), "there are not so many"),
        (Request::Program(!0), "nor so many"),
        (Request::Device(1 << 32), "nor so many devices"),
    ] {
        assert_eq!(init.ask(request), Ok(Answer::Refused), "{why}");
    }
    let refused = {
        let mut letter = Letter::EMPTY;
        Answer::Refused.write(&mut letter);
        letter
    };
    for round in 0..200 {
        let handles = [(); Letter::MAX_HANDLES].map(|()| Owned::new(create_event(0).expect("it fits")));
        let handles = &handles.each_ref().map(Owned::get);
        let mut letter = Letter::EMPTY;
        // The first ones are empty or do not exist, and the last one has what nobody has asked for.
        let bytes: &[u8] = [&[][..], &[99], &[5; 9], &[4; 17]][round % 4];
        letter.write(bytes, &handles[..if round % 4 == 3 { Letter::MAX_HANDLES } else { round % 3 }]);
        if round % 5 == 0 {
            // Nobody waits for the answer.
            assert_eq!(send(channel, &letter), Ok(()));
        } else {
            assert_eq!(ask(channel, &mut letter, soon()), Ok(()));
            assert_eq!(letter.bytes(), refused.bytes());
        }
    }
    // It has nothing to do with this program what devices there are.
    let [its, own] = create_channel().expect("it fits").map(Owned::new);
    let identity = Identity { connection: Connection::Usb, vendor: 1, model: 2, class: 3 };
    init.tell_of(identity, its).expect("it listens");
    assert_eq!(wait_for(ConditionKind::CLOSED, own.get(), soon()), Ok(()));
    assert!(init.devices().all(|device| device.what != Thing::Device(identity)));
    log!("self-test: init refuses what is not right");
}

fn restart(init: &Init, channel: Handle) {
    let mut server = Server::new(channel);
    assert_eq!(init.ask(Request::Restart), Ok(Answer::Done));
    assert_eq!(init.ask(Request::End(COUNTER)), Ok(Answer::Refused));
    assert!(matches!(server.wait(), Event::Finish));
    assert_eq!(how_is(init, ASKER).state, State::Ending);
    assert_eq!(how_is(init, COUNTER).state, State::Running, "this one can still need it");
    log!("self-test: nothing else is ended when all of them are ending");
}
