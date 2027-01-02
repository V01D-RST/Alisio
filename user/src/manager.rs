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

//! Keeps the programs of a [`table`] running (docs/adr/0013).
//!
//! All of them start at once: what is sent to a service that is not ready yet waits. For each service that
//! a program uses there is a door, which is a channel. The program has one side, and the service, the
//! other one. The manager keeps a copy of the latter, which it never uses, so when a service fails the next
//! one gets the same doors and its clients can call again.
//!
//! Some programs find devices behind the one that they drive, which can come and go (docs/adr/0018). They make
//! the door for each one, and close it when the device is not there any more: see [`Found`]. The partitions of a
//! disk are the same, but only one of them can be written: see [`boot`].

use core::{array, fmt, mem};

use alisio_abi::program::*;

use crate::birth::{DEVICE, First, Given, MACHINE, NEWS};
use crate::devices::{self, Identity, Which};
use crate::groups::{OWN, look_at_machine, used};
use crate::log;
use crate::messages::{answer, create_channel, receive};
use crate::names::Name;
use crate::objects::{Owned, copy, kill, status};
use crate::programs::{Child, Ending, StartError, Starter};
use crate::server::{Order, give_door, is_of_use};
use crate::waits::{create_event, now, on, signal, until_any, wait_for};

pub mod boot;
pub mod drivers;
mod failures;
pub mod requests;
pub mod table;

use boot::Boot;
use drivers::Drivers;
use failures::Failures;
use requests::{Answer, INIT, Request, Thing};
use table::{Entry, Kind, MAX_ENTRIES, check, is_needed};

/// How many devices and partitions can be there at the same time that the kernel does not know.
const MAX_FOUND: usize = 64;

/// What a program has to end in order, in nanoseconds.
const TIME_TO_FINISH: u64 = 5_000_000_000;

enum State {
    /// It starts at that instant.
    Waiting(u64),
    /// If it has been told to finish, until that instant.
    Running(Child, Option<u64>),
    /// Its program has ended, but maybe not all that it started. Then, it will start again at that instant,
    /// or never.
    Leaving(Owned, Option<u64>),
    /// It will not start again.
    Over,
}

/// A device that has a driver.
enum Driven {
    /// The kernel gives it, and this is which one it is there.
    Given(Owned, u64),
    /// Its place in [`Manager::found`].
    Found(usize),
}

/// A device that another program has found, or a partition.
struct Found {
    what: Thing,
    /// That of its driver. The other side is closed when the device is not there any more, or when nobody can
    /// use it because whoever found it has failed.
    door: Owned,
    /// That of whoever can write in this partition too, which is only the driver of that of the start.
    writes: Option<Owned>,
    is_gone: bool,
    /// Places in the table: who found it, and who drives it. If nobody can, maybe later.
    finder: usize,
    driver: Option<usize>,
}

struct Manager<'a> {
    /// The table, and what each one has to drive.
    drivers: Drivers<Driven>,
    /// How many devices the kernel knows.
    known: u64,
    found: [Option<Found>; MAX_FOUND],
    /// Which partition is the one from which the computer started.
    boot: Boot,
    /// Whether each one has said that it has already told all that was there when it started.
    has_told_all: [bool; MAX_ENTRIES],
    starter: Starter<'a>,
    /// See [`LOG`].
    machine: Handle,
    /// See [`NEWS`].
    news: Owned,
    archive: Option<(Handle, u64)>,
    states: [State; MAX_ENTRIES],
    failures: [Failures; MAX_ENTRIES],
    /// For each program that is running and each service that it uses, the side of the service.
    doors: [[Option<Owned>; Given::MAX]; MAX_ENTRIES],
    /// Where those that can ask for something do it.
    requests: [Option<Owned>; MAX_ENTRIES],
    /// How many times each one has started.
    starts: [u64; MAX_ENTRIES],
    is_finishing: bool,
    /// Why, if somebody has asked for it.
    must_restart: bool,
}

/// Why nothing is running any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nobody was left with anything to do.
    Done,
    /// Somebody wants the computer to restart.
    Restart,
}

/// Runs all that there is in the table until there are only services left, or until somebody wants the computer
/// to restart. Then, they end in order, each one before those that it uses.
pub fn run(table: &[Entry], starter: Starter, first: &First) -> Outcome {
    check(table).expect("the table must be right");
    let machine = first.machine;
    let (drivers, known) = find_devices(table, machine);
    let can_start = |index: usize| index < table.len() && drivers.can_start(index);
    let states = array::from_fn(|index| if can_start(index) { State::Waiting(0) } else { State::Over });
    let names = fmt::from_fn(|f| drivers.table().iter().try_for_each(|entry| write!(f, " {}", entry.name)));
    log!("starting{names}");
    let mut manager = Manager {
        drivers,
        known,
        found: [const { None }; _],
        boot: Boot::Unknown(first.boot),
        has_told_all: [false; _],
        starter,
        machine,
        news: Owned::new(create_event(0).expect("nothing else has any memory yet")),
        archive: first.own.archive,
        states,
        failures: [Failures::default(); MAX_ENTRIES],
        doors: array::from_fn(|_| [const { None }; _]),
        requests: [const { None }; _],
        starts: [0; _],
        is_finishing: false,
        must_restart: false,
    };
    while manager.advance() {
        manager.tell_the_log();
        manager.wait();
    }
    if manager.must_restart { Outcome::Restart } else { Outcome::Done }
}

/// Gives each device that the kernel knows to whoever knows how to drive it. The others stay as the firmware
/// left them. Gives how many there are too.
fn find_devices(table: &[Entry], machine: Handle) -> (Drivers<Driven>, u64) {
    let mut drivers = Drivers::new(table);
    let mut count = 0;
    loop {
        let device = match devices::find(machine, count) {
            Ok(Some(device)) => device,
            Ok(None) => break,
            Err(error) => {
                log!("not all the devices are known: the kernel says {error:?}");
                break;
            }
        };
        if let Ok(identity) = Identity::of(device.get())
            && let Some(index) = drivers.add(|which| which.includes(identity), Driven::Given(device, count))
        {
            log!("{} drives {identity}", drivers.table()[index].name);
        }
        count += 1;
    }
    for (index, entry) in drivers.table().iter().enumerate() {
        // Those that others find come later.
        if !drivers.can_start(index)
            && !matches!(entry.drives, Some(Which::Interface(_) | Which::BootPartition))
        {
            log!("{} has nothing to drive", entry.name);
        }
    }
    (drivers, count)
}

impl Manager<'_> {
    /// Does all that can be done now. Returns whether there is something left for later.
    fn advance(&mut self) -> bool {
        for index in 0..self.drivers.table().len() {
            self.look_at(index);
            self.attend(index);
        }
        // The place that one leaves can be for another.
        while (0..MAX_FOUND).any(|place| self.look_at_found(place)) {}
        if self.decide_who_can_write() {
            while (0..MAX_FOUND).any(|place| self.look_at_found(place)) {}
        }
        let is_over = |index: usize| matches!(self.states[index], State::Over);
        let has_work = |(index, entry): (usize, &Entry)| entry.kind != Kind::Service && !is_over(index);
        self.is_finishing |= !self.drivers.table().iter().enumerate().any(has_work);
        if self.is_finishing {
            self.finish_those_that_nobody_needs();
        }
        !self.states.iter().all(|state| matches!(state, State::Over))
    }

    /// Whoever follows the log sees at once what this has said: it does not use the service for that, because it
    /// never waits for the others.
    fn tell_the_log(&self) {
        if log::has_written() {
            _ = signal(self.news.get());
        }
    }

    /// Until something changes, or it is time to do something.
    fn wait(&self) {
        const MOST: usize = 2 * MAX_ENTRIES + MAX_FOUND;
        const { assert!(MOST <= MAX_CONDITIONS, "it could not wait for all") };
        let mut list = [Condition::default(); MOST];
        let mut count = 0;
        for channel in self.requests.iter().flatten() {
            list[count] = on(ConditionKind::MESSAGE, channel.get());
            count += 1;
        }
        for found in self.found.iter().flatten().filter(|found| !found.is_gone) {
            list[count] = on(ConditionKind::CLOSED, found.door.get());
            count += 1;
        }
        let mut limit = NEVER;
        for state in &self.states {
            let (handle, until) = match state {
                State::Waiting(at) => (None, Some(*at)),
                State::Running(child, until) => (Some(&child.process), *until),
                State::Leaving(group, _) => (Some(group), None),
                State::Over => continue,
            };
            limit = limit.min(until.unwrap_or(NEVER));
            if let Some(handle) = handle {
                list[count] = on(ConditionKind::ENDED, handle.get());
                count += 1;
            }
        }
        until_any(&list[..count], limit);
    }

    fn look_at(&mut self, index: usize) {
        let now = now();
        match &self.states[index] {
            State::Waiting(at) if now >= *at => self.start(index),
            State::Running(child, limit) => match status(child.process.get()) {
                Ok(Status::NOT_ENDED) if limit.is_some_and(|limit| now >= limit) => {
                    log!("{} did not end in time", self.drivers.table()[index].name);
                    self.leave(index, None);
                }
                Ok(Status::NOT_ENDED) | Err(_) => (),
                Ok(status) => self.ended(index, status),
            },
            State::Leaving(group, next) if status(group.get()) != Ok(Status::NOT_ENDED) => {
                self.states[index] = next.map_or(State::Over, State::Waiting);
            }
            _ => (),
        }
    }

    /// Gives a found device to whoever knows how to drive it, and ends that one when the device is not there.
    /// Returns whether something has changed for others.
    fn look_at_found(&mut self, place: usize) -> bool {
        let Some(found) = &mut self.found[place] else { return false };
        let is_new = !found.is_gone && is_closed(&found.door);
        found.is_gone |= is_new;
        match found.driver {
            None if found.is_gone => {
                self.found[place] = None;
                true
            }
            None if self.is_finishing => false,
            None => {
                let is_it = |which: Which| match found.what {
                    Thing::Device(identity) => which.includes(identity),
                    Thing::Partition(partition) => {
                        which == Which::BootPartition && self.boot.is(partition, found.finder)
                    }
                };
                let Some(index) = self.drivers.add(is_it, Driven::Found(place)) else {
                    return false;
                };
                log!("{} drives {}", self.drivers.table()[index].name, found.what);
                found.driver = Some(index);
                self.states[index] = State::Waiting(0);
                // What happened to the last one with that name has nothing to do with this device.
                (self.failures[index], self.starts[index]) = (Failures::default(), 0);
                true
            }
            Some(index) if found.is_gone => {
                // When all ends, whoever found it does it after its driver.
                if is_new && !matches!(self.states[index], State::Over) {
                    log!("{} is not there any more, for {}", found.what, self.drivers.table()[index].name);
                }
                let is_over = self.tell_to_finish(index);
                if is_over {
                    self.drivers.remove(index);
                    self.found[place] = None;
                    if self.boot.lose(index) && !self.is_finishing {
                        log!("nobody can write any more: {}", boot::Reason::Gone);
                    }
                }
                is_over
            }
            Some(_) => false,
        }
    }

    /// When all that was there at the start is known, if somebody wants to write. Returns whether it is now.
    fn decide_who_can_write(&mut self) -> bool {
        let mut entries = self.drivers.table().iter().enumerate();
        let wants_to = |entry: &Entry| entry.drives == Some(Which::BootPartition);
        let is_looking = |(index, entry): (usize, &Entry)| {
            let is_there = self.drivers.can_start(index) && !matches!(self.states[index], State::Over);
            entry.finds_devices && is_there && !self.has_told_all[index]
        };
        if !matches!(self.boot, Boot::Unknown(_))
            || self.is_finishing
            || !self.drivers.table().iter().any(wants_to)
            || entries.any(is_looking)
        {
            return false;
        }
        let there = self.found.iter().flatten().filter(|found| !found.is_gone);
        self.boot.decide(there.filter_map(|found| match found.what {
            Thing::Partition(partition) => Some((partition, found.finder)),
            Thing::Device(_) => None,
        }));
        match self.boot {
            Boot::Known(partition, finder) => {
                let name = self.drivers.table()[finder].name;
                log!("this started from {} of {name}", Thing::Partition(partition));
            }
            Boot::Nobody(reason) => log!("nobody can write in any partition: {reason}"),
            Boot::Unknown(_) => (),
        }
        true
    }

    /// Does one of the things that it asks for, so that it cannot leave the others without attention.
    fn attend(&mut self, index: usize) {
        let Some(channel) = &self.requests[index] else { return };
        let mut letter = Letter::EMPTY;
        let reply = match receive(channel.get(), &mut letter, NOW) {
            Ok(reply) => reply.map(Owned::new),
            Err(Error::CLOSED) => {
                self.requests[index] = None;
                return;
            }
            Err(_) => return,
        };
        let request = Request::read(&letter);
        // From here on, these are of whoever has them.
        let mut given = [None, None];
        for (index, handle) in letter.handles().iter().enumerate() {
            let handle = Owned::new(*handle);
            if let Some(place) = given.get_mut(index) {
                *place = Some(handle);
            }
        }
        let answer_to_it = request.and_then(|request| self.obey(index, request, given));
        // It can have ended itself. And if nobody waits for the answer, there is nothing else to do.
        let Some(reply) = reply else { return };
        answer_to_it.unwrap_or(Answer::Refused).write(&mut letter);
        if answer(reply.get(), &letter).is_ok() {
            reply.release();
        }
    }

    /// `given` is what has come with that.
    fn obey(&mut self, who: usize, request: Request, given: [Option<Owned>; 2]) -> Option<Answer> {
        let Entry { name, asks_init, finds_devices, .. } = self.drivers.table()[who];
        let is_found = match request {
            _ if !finds_devices => None,
            Request::Found(identity, _) => Some(self.find(who, Thing::Device(identity), given)),
            Request::FoundPartition(partition, _) => Some(self.find(who, Thing::Partition(partition), given)),
            Request::AllIsFound => {
                self.has_told_all[who] = true;
                Some(true)
            }
            _ => None,
        };
        if let Some(is_found) = is_found {
            return is_found.then_some(Answer::Done);
        }
        if !asks_init {
            return None;
        }
        match request {
            Request::Program(number) => {
                let mut places =
                    (0..self.drivers.table().len()).filter(|index| !self.drivers.is_nothing(*index));
                Some(Answer::Program(self.describe(places.nth(number.try_into().ok()?)?)))
            }
            Request::Device(number) => {
                let (what, driver) = match number.checked_sub(self.known) {
                    None => {
                        let identity = Identity::of(devices::find(self.machine, number).ok()??.get()).ok()?;
                        let is_it = |driven: &Driven| matches!(driven, Driven::Given(_, at) if *at == number);
                        (Thing::Device(identity), self.drivers.driver_of(is_it))
                    }
                    Some(number) => {
                        let mut there = self.found.iter().flatten().filter(|found| !found.is_gone);
                        let found = there.nth(number.try_into().ok()?)?;
                        (found.what, found.driver.map(|index| self.drivers.table()[index].name))
                    }
                };
                Some(Answer::Device(requests::Device { what, driver }))
            }
            Request::Memory => {
                let [all, free] = [ALL_MEMORY, FREE_MEMORY].map(|what| look_at_machine(self.machine, what));
                let programs = used(OWN, MEMORY).ok()?;
                Some(Answer::Memory(requests::Memory { all: all.ok()?, free: free.ok()?, programs }))
            }
            Request::End(other) => {
                let index = self.drivers.table().iter().position(|entry| entry.name == other)?;
                self.end(index, name).then_some(Answer::Done)
            }
            Request::Restart => {
                log!("{name} wants the computer to restart");
                (self.is_finishing, self.must_restart) = (true, true);
                Some(Answer::Done)
            }
            Request::Found(..) | Request::FoundPartition(..) | Request::AllIsFound => None,
        }
    }

    /// `doors` are those for reading, or for all if it is not a partition, and for writing. Returns whether there
    /// is room for it. Otherwise, its doors are closed.
    fn find(&mut self, finder: usize, what: Thing, doors: [Option<Owned>; 2]) -> bool {
        let [Some(door), writes] = doors else { return false };
        // Anything could come here, and nothing that a program sends can stop this one.
        let is_of_use = is_of_use(door.get()) && writes.as_ref().is_none_or(|door| is_of_use(door.get()));
        if self.is_finishing || !is_of_use {
            return false;
        }
        let Some(place) = self.found.iter_mut().find(|found| found.is_none()) else {
            log!("there are too many devices, so nobody can use {what}");
            return false;
        };
        *place = Some(Found { what, door, writes, is_gone: false, finder, driver: None });
        true
    }

    fn describe(&self, index: usize) -> requests::Program {
        let Entry { name, limits, .. } = self.drivers.table()[index];
        let (state, group) = match &self.states[index] {
            State::Running(child, None) => (requests::State::Running, Some(&child.group)),
            State::Running(child, Some(_)) => (requests::State::Ending, Some(&child.group)),
            State::Leaving(group, _) => (requests::State::Ending, Some(group)),
            State::Waiting(_) => (requests::State::Waiting, None),
            State::Over => (requests::State::Over, None),
        };
        let has = |resource| group.and_then(|group| used(group.get(), resource).ok()).unwrap_or(0);
        let (memory, threads) = (has(MEMORY), has(THREADS));
        requests::Program { name, state, starts: self.starts[index], memory, threads, limits }
    }

    /// Because another one wants it, so it is not a failure. Returns whether it was running.
    fn end(&mut self, index: usize, who: Name) -> bool {
        let Entry { name, kind, .. } = self.drivers.table()[index];
        if self.is_finishing || !matches!(self.states[index], State::Running(..)) {
            return false;
        }
        let pause = if kind == Kind::Once { None } else { Some(0) };
        log!("{who} ends {name}{}", Plan(pause));
        self.leave(index, pause);
        true
    }

    fn start(&mut self, index: usize) {
        self.states[index] = match self.try_to_start(index) {
            Ok(child) => State::Running(child, None),
            Err(error) => {
                let pause = if error.is_temporary() { self.failures[index].add(now()) } else { None };
                log!("{} cannot start: {error}{}", self.drivers.table()[index].name, Plan(pause));
                self.next_start(index, pause).map_or(State::Over, State::Waiting)
            }
        };
    }

    fn try_to_start(&mut self, index: usize) -> Result<Child, StartError> {
        let entry = self.drivers.table()[index];
        let mut given = Given::default();
        if entry.writes_log {
            let rights = Rights::WRITE.and(Rights::READ).and(Rights::SEND);
            given.add(MACHINE, Owned::new(copy(self.machine, rights)?));
            given.add(NEWS, Owned::new(copy(self.news.get(), Rights::WAIT.and(Rights::SEND))?));
        }
        if let Some(archive) = self.archive.filter(|_| entry.starts_programs) {
            given.add_archive(archive)?;
        }
        let device = match &self.drivers.devices[index] {
            Some(Driven::Given(device, _)) => {
                Some((device, Rights::READ.and(Rights::CONTROL).and(Rights::SEND)))
            }
            Some(Driven::Found(place)) => {
                let found = self.found[*place].as_ref().expect("it is there until its driver is over");
                // Only the partition of the start has a driver, so this is what can write.
                Some((found.writes.as_ref().unwrap_or(&found.door), OF_CLIENT))
            }
            None => None,
        };
        if let Some((device, rights)) = device {
            given.add(DEVICE, Owned::new(copy(device.get(), rights)?));
        }
        if entry.asks_init || entry.finds_devices {
            let [client, side] = create_channel()?.map(Owned::new);
            given.add(INIT, client);
            self.requests[index] = Some(side);
        }
        for (used, service) in entry.uses.iter().enumerate() {
            let [client, side] = create_channel()?.map(Owned::new);
            given.add(*service, Owned::new(copy(client.get(), OF_CLIENT)?));
            let service = self.drivers.table().iter().position(|entry| entry.name == *service);
            match &self.states[service.expect("the table is right")] {
                // Nobody will ever have the other side.
                State::Over => continue,
                State::Running(child, _) => match give_door(child.channel.get(), entry.name, side.get()) {
                    // If it has just ended, the next one will get it.
                    Ok(()) | Err(Error::CLOSED) => (),
                    // It does not even look at what it is told. Another one may do better.
                    Err(Error::FULL) => _ = kill(child.process.get()),
                    Err(error) => return Err(error.into()),
                },
                // It will get it when it starts.
                State::Waiting(_) | State::Leaving(..) => (),
            }
            self.doors[index][used] = Some(side);
        }
        let child = self.starter.start(entry.program, entry.number, entry.limits, given)?;
        self.starts[index] += 1;
        for (client, doors) in self.drivers.table().iter().zip(&mut self.doors) {
            for (door, _) in doors.iter_mut().zip(client.uses).filter(|(_, used)| **used == entry.name) {
                let Some(side) = door else { continue };
                match give_door(child.channel.get(), client.name, side.get()) {
                    Ok(()) | Err(Error::CLOSED) => (),
                    // The client has put too much in it, and only that one loses it.
                    Err(Error::BAD_ARGUMENT) => *door = None,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(child)
    }

    /// Its program has ended, maybe because it had to.
    fn ended(&mut self, index: usize, status: Status) {
        let Entry { name, kind, .. } = self.drivers.table()[index];
        let was_asked = matches!(self.states[index], State::Running(_, Some(_))) || self.has_lost_it(index);
        let has_failed = match kind {
            Kind::Service => !was_asked,
            Kind::Session => !was_asked && status != Status::exited(0),
            Kind::Once => false,
        };
        let mut pause = None;
        if has_failed {
            pause = self.failures[index].add(now());
            log!("{name} {}{}", Ending(status), Plan(pause));
        } else if status != Status::exited(0) {
            log!("{name} {}", Ending(status));
        }
        self.leave(index, pause);
    }

    /// Whether it had to drive a device that is not there any more, although this may not know it yet.
    fn has_lost_it(&self, index: usize) -> bool {
        let Some(Driven::Found(place)) = self.drivers.devices[index] else { return false };
        self.found[place].as_ref().is_some_and(|found| found.is_gone || is_closed(&found.door))
    }

    /// Ends all that it started. Until then, the next one could not have enough memory.
    fn leave(&mut self, index: usize, pause: Option<u64>) {
        let next = self.next_start(index, pause);
        if let State::Running(child, _) = mem::replace(&mut self.states[index], State::Over) {
            _ = kill(child.group.get());
            self.states[index] = State::Leaving(child.group, next);
        }
    }

    /// After that pause, or never. Closes the doors that are of no use any more.
    fn next_start(&mut self, index: usize, pause: Option<u64>) -> Option<u64> {
        // The next one will have others. The services that it used see that this one is not there.
        self.doors[index] = [const { None }; _];
        self.requests[index] = None;
        self.has_told_all[index] = false;
        if pause.is_none() {
            // Its clients have to know that nobody will answer them.
            let name = self.drivers.table()[index].name;
            for (client, doors) in self.drivers.table().iter().zip(&mut self.doors) {
                let doors = doors.iter_mut().zip(client.uses);
                doors.filter(|(_, used)| **used == name).for_each(|(door, _)| *door = None);
            }
        }
        pause.map(|pause| now().saturating_add(pause))
    }

    fn finish_those_that_nobody_needs(&mut self) {
        // Those that are not there end at once. Nothing will tell that others are not needed since then.
        while self.finish_some() {}
    }

    /// Tells those that nobody needs to finish, until one of them is over. Returns whether there is one.
    fn finish_some(&mut self) -> bool {
        let is_over = array::from_fn(|index| matches!(self.states[index], State::Over));
        let drives_for = |found: &Found, finder| {
            found.finder == finder && found.driver.is_some_and(|driver| !is_over[driver])
        };
        let is_needed = |index| {
            // The driver could still have something to tell its device.
            is_needed(self.drivers.table(), index, &is_over)
                || self.found.iter().flatten().any(|found| drives_for(found, index))
        };
        let free: [bool; MAX_ENTRIES] = array::from_fn(|index| {
            index < self.drivers.table().len() && !is_over[index] && !is_needed(index)
        });
        // If one is over, others could be free now, so somebody will ask again.
        (0..MAX_ENTRIES).any(|index| free[index] && self.tell_to_finish(index))
    }

    /// It will not start again. Returns whether it is over.
    fn tell_to_finish(&mut self, index: usize) -> bool {
        let was_coming_back = match &mut self.states[index] {
            State::Running(child, limit) => {
                if limit.is_none() {
                    // If it does not get it, it ends all the same when the time comes.
                    _ = Order::Finish.send(child.channel.get());
                    *limit = Some(now().saturating_add(TIME_TO_FINISH));
                }
                false
            }
            state @ State::Waiting(_) => {
                *state = State::Over;
                true
            }
            State::Leaving(_, next) => next.take().is_some(),
            State::Over => false,
        };
        if was_coming_back {
            self.next_start(index, None);
        }
        matches!(self.states[index], State::Over)
    }
}

/// What a program can do with its side of a door.
const OF_CLIENT: Rights = Rights::WRITE.and(Rights::WAIT).and(Rights::SEND);

/// Whether the other side is.
fn is_closed(door: &Owned) -> bool {
    wait_for(ConditionKind::CLOSED, door.get(), NOW).is_ok()
}

/// What is going to happen with a service that is not there: it starts again after that pause, or never.
struct Plan(Option<u64>);

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        const TENTH: u64 = 100_000_000;
        match self.0.map(|pause| pause / TENTH) {
            None => write!(f, ", and it will not start again"),
            Some(0) => write!(f, ", so it starts again"),
            Some(tenths) => write!(f, ", so it starts again in {}.{} s", tenths / 10, tenths % 10),
        }
    }
}
