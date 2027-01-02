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

//! The programs that a program starts when it is not the first one (docs/adr/0017).
//!
//! What they can use is a part of what this one can. For each service there is a new door, and this program
//! introduces it to the service through its own connection. It keeps the side of the service, so if that one
//! fails, it can introduce the same door to the next one, and whoever uses it does not notice.

use core::array;

use alisio_abi::program::*;

use crate::birth::{Given, Own};
use crate::doors::connect;
use crate::messages::{create_channel, receive, send};
use crate::names::Name;
use crate::objects::{Owned, copy, kill, status};
use crate::programs::{Child, Limits, StartError, Starter};
use crate::server::{Introduction, MAX_INTRODUCED};
use crate::waits::{after, on};

/// The most that there can be at once. All of them can use the same service.
pub const MOST: usize = MAX_INTRODUCED;
/// The most services that they can use, all together.
const MOST_SERVICES: usize = 4;

/// What to start, and what it can use.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// How it is called. If there is another one with that name, there will be a number after it.
    pub name: Name,
    /// That of its file in the archive.
    pub program: &'static str,
    /// What it starts with.
    pub number: u64,
    /// Services, among those that this program can use.
    pub uses: &'static [Name],
    /// Whether it can start others.
    pub starts_programs: bool,
    pub limits: Limits,
}

/// A service that this program lets others use.
struct Shared {
    name: Name,
    door: Handle,
    /// The one with which the doors were introduced: while it is there, the service knows them. `None` if
    /// nobody needs it now.
    connection: Option<Owned>,
}

/// The side that a service needs.
struct Side {
    side: Owned,
    is_introduced: bool,
}

/// One that is running.
pub struct Running {
    pub name: Name,
    pub limits: Limits,
    child: Child,
    /// For each of the services that this program shares.
    sides: [Option<Side>; MOST_SERVICES],
}

impl Running {
    /// With all that it has started.
    pub fn group(&self) -> Handle {
        self.child.group.get()
    }
}

pub struct Children<'a> {
    starter: Starter<'a>,
    archive: Option<(Handle, u64)>,
    services: [Option<Shared>; MOST_SERVICES],
    all: [Option<Running>; MOST],
}

impl<'a> Children<'a> {
    /// They will be able to use those `services`, if this program can.
    pub fn new(starter: Starter<'a>, own: &Own, services: &[Name]) -> Self {
        let mut found = services
            .iter()
            .filter_map(|name| own.find(*name).map(|door| Shared { name: *name, door, connection: None }));
        let services = array::from_fn(|_| found.next());
        assert!(found.next().is_none(), "there is no room for so many services");
        Self { starter, archive: own.archive, services, all: array::from_fn(|_| None) }
    }

    /// Starts one, and gives the name that it has.
    pub fn start(&mut self, plan: &Plan) -> Result<Name, StartError> {
        let place = self.all.iter().position(Option::is_none).ok_or(Error::FULL)?;
        let name = self.free_name(plan.name);
        let mut given = Given::default();
        let mut sides = [const { None }; MOST_SERVICES];
        for (service, side) in self.services.iter().zip(&mut sides) {
            let Some(service) = service.as_ref().filter(|service| plan.uses.contains(&service.name)) else {
                continue;
            };
            let [client, its] = create_channel()?.map(Owned::new);
            let rights = Rights::WRITE.and(Rights::WAIT).and(Rights::SEND);
            given.add(service.name, Owned::new(copy(client.get(), rights)?));
            *side = Some(Side { side: its, is_introduced: false });
        }
        if let Some(archive) = self.archive.filter(|_| plan.starts_programs) {
            given.add_archive(archive)?;
        }
        let child = self.starter.start(plan.program, plan.number, plan.limits, given)?;
        self.all[place] = Some(Running { name, limits: plan.limits, child, sides });
        self.look_after_doors();
        Ok(name)
    }

    fn free_name(&self, name: Name) -> Name {
        let is_free = |name: &Name| self.iter().all(|running| running.name != *name);
        // There are more numbers than programs.
        [name].into_iter().chain((2..100).map(|number| name.numbered(number))).find(is_free).unwrap_or(name)
    }

    /// Those that are running, or have just ended.
    pub fn iter(&self) -> impl Iterator<Item = &Running> {
        self.all.iter().flatten()
    }

    /// Ends one, with all that it has started. Returns whether there was one: it is there until
    /// [`Self::next_ended`] gives it.
    pub fn end(&self, name: Name) -> bool {
        self.iter().find(|running| running.name == name).is_some_and(|running| kill(running.group()).is_ok())
    }

    /// One that has ended, with how it did. What it had started ends with it.
    pub fn next_ended(&mut self) -> Option<(Name, Status)> {
        self.all.iter_mut().find_map(|place| {
            let ending = status(place.as_ref()?.child.process.get()).ok()?;
            let ended = place.take_if(|_| ending != Status::NOT_ENDED)?;
            Some((ended.name, ending))
        })
    }

    /// What there is to wait for, together with what else this program does. Then, [`Self::look_after_doors`]
    /// and [`Self::next_ended`] do what is needed.
    pub fn conditions(&self) -> impl Iterator<Item = Condition> {
        let ended = self.iter().map(|running| on(ConditionKind::ENDED, running.child.process.get()));
        let connections = self.services.iter().flatten().filter_map(|service| service.connection.as_ref());
        ended.chain(connections.map(|connection| on(ConditionKind::MESSAGE, connection.get())))
    }

    /// The most conditions that there are.
    pub const MOST_CONDITIONS: usize = MOST + MOST_SERVICES;

    /// The longest that it can wait for them: until then, some service may not know somebody.
    pub fn limit(&self) -> u64 {
        const A_WHILE: u64 = 100_000_000;
        let sides = self.iter().flat_map(|running| running.sides.iter().flatten());
        if sides.into_iter().all(|side| side.is_introduced) { NEVER } else { after(A_WHILE) }
    }

    /// Introduces to the services those that they do not know yet. If a service has failed, that is all of them.
    pub fn look_after_doors(&mut self) {
        for (index, service) in self.services.iter_mut().enumerate() {
            let Some(service) = service else { continue };
            hear_what_it_says(service, index, &mut self.all);
            let mut users = users_of(index, &mut self.all).peekable();
            if users.peek().is_none() {
                service.connection = None;
                continue;
            }
            let mut is_new = false;
            if service.connection.is_none() {
                match connect(service.door, NOW) {
                    Ok(connection) => service.connection = Some(connection),
                    // There is no service, and there will not be one.
                    Err(Error::CLOSED) => {
                        users.for_each(|(_, side)| *side = None);
                        continue;
                    }
                    Err(_) => continue,
                }
                is_new = true;
            }
            let Some(connection) = &service.connection else { continue };
            for (name, place) in users {
                let Some(side) = place else { continue };
                side.is_introduced &= !is_new;
                if side.is_introduced {
                    continue;
                }
                match introduce(connection.get(), name, side.side.get()) {
                    Ok(()) => side.is_introduced = true,
                    // Whoever uses it has put too much there, and only that one loses it.
                    Err(Error::BAD_ARGUMENT) => *place = None,
                    // It will be later.
                    Err(_) => (),
                }
            }
        }
    }
}

/// Those that use the service with that index, with their sides.
fn users_of(
    index: usize,
    all: &mut [Option<Running>; MOST],
) -> impl Iterator<Item = (Name, &mut Option<Side>)> {
    let running = all.iter_mut().flatten();
    running.map(move |running| (running.name, &mut running.sides[index])).filter(|(_, side)| side.is_some())
}

/// Forgets the connection if it is of no use any more, and the doors that the service does not want.
fn hear_what_it_says(service: &mut Shared, index: usize, all: &mut [Option<Running>; MOST]) {
    let mut letter = Letter::EMPTY;
    while let Some(connection) = &service.connection {
        match receive(connection.get(), &mut letter, NOW) {
            Ok(reply) => {
                drop(reply.map(Owned::new));
                letter.handles().iter().for_each(|handle| drop(Owned::new(*handle)));
                if let Some((Introduction(refused), None)) = Introduction::read(&letter) {
                    let refused = users_of(index, all).find(|(name, _)| *name == refused);
                    refused.into_iter().for_each(|(_, side)| *side = None);
                }
            }
            Err(Error::CLOSED) => service.connection = None,
            Err(_) => break,
        }
    }
}

/// Lets a service know a new client, whose door this program goes on having.
fn introduce(connection: Handle, name: Name, side: Handle) -> Result<(), Error> {
    // With fewer rights, whoever comes later could not have them all: they are never added.
    let door = Owned::new(copy(side, first_rights::CHANNEL)?);
    let mut letter = Letter::EMPTY;
    Introduction(name).write(&mut letter, Some(door.get()));
    send(connection, &letter)?;
    door.release();
    Ok(())
}
