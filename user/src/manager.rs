//! Keeps the programs of a [`table`] running (docs/adr/0013).
//!
//! All of them start at once: what is sent to a service that is not ready yet waits. For each service that
//! a program uses there is a door, which is a channel. The program has one side, and the service, the
//! other one. The manager keeps a copy of the latter, which it never uses, so when a service fails the next
//! one gets the same doors and its clients can call again.

use core::{array, fmt, mem};

use alisio_abi::program::*;

use crate::birth::{DEVICE, First, Given, MACHINE};
use crate::devices::{self, Identity};
use crate::log;
use crate::messages::create_channel;
use crate::objects::{Owned, copy, kill, status};
use crate::programs::{Child, Ending, StartError, Starter};
use crate::server::{Order, give_door};
use crate::waits::{now, on, wait_any};

pub mod drivers;
mod failures;
pub mod table;

use drivers::Drivers;
use failures::Failures;
use table::{Entry, Kind, MAX_ENTRIES, check, is_needed};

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

struct Manager<'a> {
    table: &'a [Entry],
    /// What each one has to drive.
    devices: &'a [Option<Owned>; MAX_ENTRIES],
    starter: Starter<'a>,
    /// See [`LOG`].
    machine: Handle,
    archive: Option<(Handle, u64)>,
    states: [State; MAX_ENTRIES],
    failures: [Failures; MAX_ENTRIES],
    /// For each program that is running and each service that it uses, the side of the service.
    doors: [[Option<Owned>; Given::MAX]; MAX_ENTRIES],
    is_finishing: bool,
}

/// Runs all that there is in the table until those that have to do something once have done it. Then, the
/// services end in order, each one before those that it uses.
pub fn run(table: &[Entry], starter: Starter, first: &First) {
    check(table).expect("the table must be right");
    let machine = first.machine;
    let drivers = find_devices(table, machine);
    let table = drivers.table();
    let can_start = |index: usize| index < table.len() && drivers.can_start(index);
    let mut manager = Manager {
        table,
        devices: &drivers.devices,
        starter,
        machine,
        archive: first.own.archive,
        states: array::from_fn(|index| if can_start(index) { State::Waiting(0) } else { State::Over }),
        failures: [Failures::default(); MAX_ENTRIES],
        doors: array::from_fn(|_| [const { None }; _]),
        is_finishing: false,
    };
    log!("starting{}", fmt::from_fn(|f| table.iter().try_for_each(|entry| write!(f, " {}", entry.name))));
    while manager.advance() {
        manager.wait();
    }
}

/// Gives each device to whoever knows how to drive it. The others stay as the firmware left them.
fn find_devices(table: &[Entry], machine: Handle) -> Drivers<Owned> {
    let mut drivers = Drivers::new(table);
    if table.iter().all(|entry| entry.drives.is_none()) {
        return drivers;
    }
    for position in 0.. {
        let device = match devices::find(machine, position) {
            Ok(Some(device)) => device,
            Ok(None) => break,
            Err(error) => {
                log!("not all the devices are known: the kernel says {error:?}");
                break;
            }
        };
        let Ok(identity) = Identity::of(device.get()) else { continue };
        if let Some(name) = drivers.add(identity, device) {
            log!("{name} drives {identity}");
        }
    }
    let table = drivers.table().iter().enumerate();
    let idle = table.filter(|(index, _)| !drivers.can_start(*index));
    idle.for_each(|(_, entry)| log!("{} has nothing to drive", entry.name));
    drivers
}

impl Manager<'_> {
    /// Does all that can be done now. Returns whether there is something left for later.
    fn advance(&mut self) -> bool {
        for index in 0..self.table.len() {
            self.look_at(index);
        }
        // STUB: until there is somebody who can ask for something else, this is all.
        let is_over = |index: usize| matches!(self.states[index], State::Over);
        let has_work = |(index, entry): (usize, &Entry)| entry.kind == Kind::Once && !is_over(index);
        self.is_finishing |= !self.table.iter().enumerate().any(has_work);
        if self.is_finishing {
            self.finish_those_that_nobody_needs();
        }
        !self.states.iter().all(|state| matches!(state, State::Over))
    }

    /// Until something changes, or it is time to do something.
    fn wait(&self) {
        let mut list = [Condition::default(); MAX_ENTRIES];
        let mut count = 0;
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
        // However it ends, what matters is how everything is then.
        _ = wait_any(&list[..count], limit);
    }

    fn look_at(&mut self, index: usize) {
        let now = now();
        match &self.states[index] {
            State::Waiting(at) if now >= *at => self.start(index),
            State::Running(child, limit) => match status(child.process.get()) {
                Ok(Status::NOT_ENDED) if limit.is_some_and(|limit| now >= limit) => {
                    log!("{} did not end in time", self.table[index].name);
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

    fn start(&mut self, index: usize) {
        self.states[index] = match self.try_to_start(index) {
            Ok(child) => State::Running(child, None),
            Err(error) => {
                let pause = if error.is_temporary() { self.failures[index].add(now()) } else { None };
                log!("{} cannot start: {error}{}", self.table[index].name, Plan(pause));
                self.next_start(index, pause).map_or(State::Over, State::Waiting)
            }
        };
    }

    fn try_to_start(&mut self, index: usize) -> Result<Child, StartError> {
        let entry = self.table[index];
        let mut given = Given::default();
        if entry.writes_log {
            let rights = Rights::WRITE.and(Rights::READ).and(Rights::SEND);
            given.add(MACHINE, Owned::new(copy(self.machine, rights)?));
        }
        if let Some(archive) = self.archive.filter(|_| entry.starts_programs) {
            given.add_archive(archive)?;
        }
        if let Some(device) = &self.devices[index] {
            let rights = Rights::READ.and(Rights::CONTROL).and(Rights::SEND);
            given.add(DEVICE, Owned::new(copy(device.get(), rights)?));
        }
        for (used, service) in entry.uses.iter().enumerate() {
            let [client, side] = create_channel()?.map(Owned::new);
            let rights = Rights::WRITE.and(Rights::WAIT).and(Rights::SEND);
            given.add(*service, Owned::new(copy(client.get(), rights)?));
            let service = self.table.iter().position(|entry| entry.name == *service);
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
        for (client, doors) in self.table.iter().zip(&mut self.doors) {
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
        let Entry { name, kind, .. } = self.table[index];
        let was_asked = matches!(self.states[index], State::Running(_, Some(_)));
        let mut pause = None;
        if kind == Kind::Service && !was_asked {
            pause = self.failures[index].add(now());
            log!("{name} {}{}", Ending(status), Plan(pause));
        } else if status != Status::exited(0) {
            log!("{name} {}", Ending(status));
        }
        self.leave(index, pause);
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
        if pause.is_none() {
            // Its clients have to know that nobody will answer them.
            let name = self.table[index].name;
            for (client, doors) in self.table.iter().zip(&mut self.doors) {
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

    /// Those that nobody needs now. Returns whether any of them is already over.
    fn finish_some(&mut self) -> bool {
        let mut is_any_over = false;
        let is_over = array::from_fn(|index| matches!(self.states[index], State::Over));
        for index in (0..self.table.len()).filter(|index| !is_needed(self.table, *index, &is_over)) {
            match &mut self.states[index] {
                State::Running(child, limit @ None) => {
                    // If it does not get it, it ends all the same when the time comes.
                    _ = Order::Finish.send(child.channel.get());
                    *limit = Some(now().saturating_add(TIME_TO_FINISH));
                }
                state @ State::Waiting(_) => {
                    *state = State::Over;
                    is_any_over = true;
                }
                State::Leaving(_, next) => *next = None,
                _ => (),
            }
        }
        is_any_over
    }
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
