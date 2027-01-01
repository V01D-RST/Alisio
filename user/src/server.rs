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

//! What a service does with those that use it (docs/adr/0013).
//!
//! Whoever starts the service sends it, in the channel that it starts with, a side of the door of each
//! client, and with it who that client is. Through a door come connections, and through a connection,
//! requests. Nothing that a client sends is trusted, and none can leave the others without attention.
//!
//! A client can also introduce others, through a connection: those programs that it has started. They can use
//! the service as it does, but they never are taken for somebody else: see [`Client::is`].
//!
//! And a service can make doors itself, for what it finds: see [`Server::add`].

use core::{array, fmt};

use alisio_abi::program::*;

use crate::messages::{answer, receive, send};
use crate::names::Name;
use crate::objects::{Owned, close, copy};
use crate::waits::{on, pause, wait_any, wait_for};

/// The most that a service can have.
pub const MAX_DOORS: usize = 31;
/// Of those, how many can be for programs that a client introduces, and for all those that are introduced. The
/// rest are for those in the table of the manager, which always fit.
pub const MAX_INTRODUCED: usize = 6;
pub const MAX_INTRODUCED_BY_ALL: usize = 12;
/// Of each client. If it wants more, they wait until it closes others.
const CONNECTIONS_EACH: usize = 3;
pub const MAX_CONNECTIONS: usize = MAX_DOORS * CONNECTIONS_EACH;
/// That of who started it, and something else: see [`Server::wait_until`].
const OTHERS: usize = 2;
const _: () = assert!(OTHERS + MAX_DOORS + MAX_CONNECTIONS <= MAX_CONDITIONS, "it could not wait for all");

/// What whoever started a program can tell it later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Somebody with that name can use this service, through that door.
    Serve(Name, Handle),
    /// The system ends: leave everything in order, and end.
    Finish,
}

impl Order {
    fn read(letter: &Letter) -> Option<Self> {
        match (letter.bytes(), letter.handles()) {
            ([], []) => Some(Self::Finish),
            (name, [door]) => Some(Self::Serve(Name::read(name)?, *door)),
            _ => None,
        }
    }

    fn write(self, letter: &mut Letter) {
        match self {
            Self::Serve(name, door) => letter.write(name.bytes(), &[door]),
            Self::Finish => letter.write(&[], &[]),
        }
    }

    /// For a program that is not a service: whether it must end, because it has been told to or because
    /// whoever started it is not there. `channel` is the one that it started with.
    pub fn is_to_finish(channel: Handle) -> bool {
        let mut letter = Letter::EMPTY;
        match receive(channel, &mut letter, NOW) {
            Ok(reply) => {
                let handles = letter.handles().iter().copied().chain(reply);
                handles.for_each(|handle| drop(Owned::new(handle)));
                Self::read(&letter) == Some(Self::Finish)
            }
            Err(error) => error == Error::CLOSED,
        }
    }

    /// `channel` is the one that the other program started with.
    pub fn send(self, channel: Handle) -> Result<(), Error> {
        let mut letter = Letter::EMPTY;
        self.write(&mut letter);
        send(channel, &letter)
    }
}

/// Lets another program serve the client behind a door, of which this one keeps its side: if that program
/// ends, the client does not notice until somebody wants to use the door.
pub fn give_door(channel: Handle, client: Name, side: Handle) -> Result<(), Error> {
    // With fewer rights, whoever comes later could not have them all: they are never added.
    let door = Owned::new(copy(side, first_rights::CHANNEL)?);
    Order::Serve(client, door.get()).send(channel)?;
    door.release();
    Ok(())
}

/// Who uses a service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Client {
    pub name: Name,
    /// The one that has introduced it, or the first one of them if there are several. That one answers for it.
    pub introduced_by: Option<Name>,
}

impl Client {
    /// Whether it is the one that whoever started the service calls like that. Those that others introduce are
    /// not: they can have any name.
    pub fn is(&self, name: Name) -> bool {
        self.introduced_by.is_none() && self.name == name
    }
}

/// In a name there cannot be a `/`, so nobody can seem to be another one.
impl fmt::Display for Client {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.introduced_by.map_or(Ok(()), |other| write!(f, "{other}/"))?;
        write!(f, "{}", self.name)
    }
}

/// Somebody with that name can use the service too, through a door of which this is the side of the service.
/// Nobody waits for an answer, but if the service does not want it, it sends the same back without the door.
///
/// This works in any connection, so what the service itself understands cannot be like this: a 0, a name and a
/// handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Introduction(pub Name);

impl Introduction {
    const START: u8 = 0;

    pub fn write(self, letter: &mut Letter, door: Option<Handle>) {
        letter.write(&[Self::START], door.as_slice());
        letter.bytes[1..=Name::SIZE].copy_from_slice(self.0.bytes());
        letter.len += Name::SIZE as u32;
    }

    /// With the door, or without it if it comes back.
    pub fn read(letter: &Letter) -> Option<(Self, Option<Handle>)> {
        let name = letter.bytes().strip_prefix(&[Self::START]).and_then(Name::read)?;
        let door = match letter.handles() {
            [] => None,
            [door] => Some(*door),
            _ => return None,
        };
        Some((Self(name), door))
    }
}

/// Something that a service has to know.
#[derive(Debug)]
pub enum Event {
    Opened(Connection),
    /// It is in [`Server::letter`]. If somebody waits for the answer, there is something to answer with.
    Request(Connection, Option<Owned>),
    Closed(Connection),
    /// Something else that the service was waiting for: see [`Server::wait_until`].
    Own,
    /// See [`Order::Finish`].
    Finish,
}

/// Those doors that come from the same one, with those of whoever a client has introduced. There never is
/// another one like this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin(u64);

/// One of those that there are now. When it is closed, another one can get the same number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    door: usize,
    index: usize,
}

impl Connection {
    /// Less than [`MAX_CONNECTIONS`].
    pub fn number(self) -> usize {
        self.door * CONNECTIONS_EACH + self.index
    }
}

struct Door {
    client: Client,
    origin: Origin,
    /// The client may have closed it, and still have connections.
    side: Option<Owned>,
    connections: [Option<Owned>; CONNECTIONS_EACH],
}

impl Door {
    fn new(client: Client, origin: Origin, side: Handle) -> Self {
        Self { client, origin, side: Some(Owned::new(side)), connections: array::from_fn(|_| None) }
    }
}

pub struct Server {
    starter: Handle,
    doors: [Option<Door>; MAX_DOORS],
    /// How many there have been.
    origins: u64,
    turns: Turns,
    /// The last request. What it has is closed unless somebody takes it from there.
    pub letter: Letter,
}

/// Who is looked at first, so that nobody waits for ever because another one always has something to do:
/// neither a client, nor a connection of a client that has several, nor the service itself.
struct Turns {
    is_own_first: bool,
    door: usize,
    connections: [usize; MAX_DOORS],
}

impl Turns {
    const START: Self = Self { is_own_first: true, door: 0, connections: [0; MAX_DOORS] };

    fn doors(&self) -> impl Iterator<Item = usize> + use<> {
        (self.door..MAX_DOORS).chain(0..self.door)
    }

    fn connections(&self, door: usize) -> impl Iterator<Item = usize> + use<> {
        let first = self.connections[door];
        (first..CONNECTIONS_EACH).chain(0..first)
    }

    /// What of the service itself goes before the rest, and what goes after it.
    fn split<T>(&self, own: Option<T>) -> (Option<T>, Option<T>) {
        if self.is_own_first { (own, None) } else { (None, own) }
    }

    /// That one was attended to, so the next time it is the last one.
    fn had_one(&mut self, place: Place) {
        self.is_own_first = !matches!(place, Place::Own);
        if let Place::Door(door) | Place::Connection(Connection { door, .. }) = place {
            self.door = (door + 1) % MAX_DOORS;
        }
        if let Place::Connection(Connection { door, index }) = place {
            self.connections[door] = (index + 1) % CONNECTIONS_EACH;
        }
    }
}

/// What a condition is about.
#[derive(Clone, Copy)]
enum Place {
    Own,
    Starter,
    Door(usize),
    Connection(Connection),
}

impl Server {
    /// `starter` is the channel that the program starts with, without its first message.
    pub fn new(starter: Handle) -> Self {
        let doors = array::from_fn(|_| None);
        Self { starter, doors, origins: 0, turns: Turns::START, letter: Letter::EMPTY }
    }

    /// Who is there.
    pub fn client(&self, connection: Connection) -> Client {
        self.doors[connection.door].as_ref().map_or(Client::default(), |door| door.client)
    }

    /// The channel of a connection, for those that attend to it in some other way.
    pub fn channel(&self, connection: Connection) -> Option<Handle> {
        let door = self.doors[connection.door].as_ref()?;
        door.connections[connection.index].as_ref().map(Owned::get)
    }

    /// Whether the other side is closed. There could be no event for that yet: whoever comes later can be seen
    /// first.
    pub fn has_gone(&self, connection: Connection) -> bool {
        let is_closed = |channel| wait_for(ConditionKind::CLOSED, channel, NOW).is_ok();
        self.channel(connection).is_none_or(is_closed)
    }

    /// From where the client that is there comes.
    pub fn origin(&self, connection: Connection) -> Option<Origin> {
        self.doors[connection.door].as_ref().map(|door| door.origin)
    }

    /// Whether any of them is still there.
    pub fn has(&self, origin: Origin) -> bool {
        self.doors.iter().flatten().any(|door| door.origin == origin)
    }

    pub fn has_room(&self) -> bool {
        self.doors.iter().any(Option::is_none)
    }

    /// A door that the service has made, of which this is its side. If there is no room, it is closed.
    pub fn add(&mut self, name: Name, side: Owned) -> Option<Origin> {
        let place = self.doors.iter_mut().find(|door| door.is_none())?;
        self.origins += 1;
        let origin = Origin(self.origins);
        *place = Some(Door::new(Client { name, introduced_by: None }, origin, side.release()));
        Some(origin)
    }

    /// Nobody can use those doors any more, and their connections end, without an event for that.
    pub fn remove(&mut self, origin: Origin) {
        self.doors.iter_mut().for_each(|door| drop(door.take_if(|door| door.origin == origin)));
    }

    /// Waits until there is something to do.
    pub fn wait(&mut self) -> Event {
        self.wait_or(None)
    }

    /// The same, or until that is ready, and then this gives [`Event::Own`].
    pub fn wait_or(&mut self, own: Option<Condition>) -> Event {
        self.wait_until(own, NEVER).expect("that instant never comes")
    }

    /// The same, or until that instant, and then there is nothing.
    pub fn wait_until(&mut self, own: Option<Condition>, limit: u64) -> Option<Event> {
        loop {
            self.close_what_is_left();
            let mut list = [Condition::default(); MAX_CONDITIONS];
            let mut places = [Place::Starter; MAX_CONDITIONS];
            let mut count = 0;
            let mut add = |place, condition| {
                (places[count], list[count]) = (place, condition);
                count += 1;
            };
            let (first, last) = self.turns.split(own);
            first.into_iter().for_each(|own| add(Place::Own, own));
            self.for_each_place(|place, channel| add(place, on(ConditionKind::MESSAGE, channel)));
            last.into_iter().for_each(|own| add(Place::Own, own));
            let event = match wait_any(&list[..count], limit) {
                Ok(index) => self.attend(places[index]),
                Err(Error::TIMED_OUT) => return None,
                Err(error) => Err(error),
            };
            match event {
                Ok(Some(event)) => return Some(event),
                Ok(None) => (),
                // It is something of this moment, like a lack of memory. What there was is still there.
                Err(_) => pause(),
            }
        }
    }

    fn for_each_place(&self, mut job: impl FnMut(Place, Handle)) {
        job(Place::Starter, self.starter);
        for number in self.turns.doors() {
            let Some(door) = &self.doors[number] else { continue };
            // It only has a turn after another connection is closed, so it does not take all of them.
            let has_room = door.connections.iter().any(Option::is_none);
            door.side.iter().filter(|_| has_room).for_each(|side| job(Place::Door(number), side.get()));
            for index in self.turns.connections(number) {
                let place = Place::Connection(Connection { door: number, index });
                door.connections[index].iter().for_each(|connection| job(place, connection.get()));
            }
        }
    }

    fn attend(&mut self, place: Place) -> Result<Option<Event>, Error> {
        self.turns.had_one(place);
        match place {
            Place::Own => Ok(Some(Event::Own)),
            Place::Starter => self.obey(),
            Place::Door(number) => self.open(number),
            Place::Connection(connection) => self.read(connection),
        }
    }

    fn obey(&mut self) -> Result<Option<Event>, Error> {
        match receive(self.starter, &mut self.letter, NOW) {
            Ok(_) => (),
            // Without it, nobody else can come.
            Err(Error::CLOSED) => return Ok(Some(Event::Finish)),
            Err(error) => return Err(error),
        }
        match Order::read(&self.letter) {
            Some(Order::Finish) => return Ok(Some(Event::Finish)),
            Some(Order::Serve(name, side)) => {
                // It is not in the letter any more.
                self.letter.count = 0;
                _ = self.add(name, Owned::new(side));
            }
            None => (),
        }
        Ok(None)
    }

    /// Somebody wants a connection, or does not want the door any more.
    fn open(&mut self, number: usize) -> Result<Option<Event>, Error> {
        let Some(door) = &mut self.doors[number] else { return Ok(None) };
        let Some(side) = &door.side else { return Ok(None) };
        // Whoever waits for an answer to this has made a mistake, and gets an error.
        let reply = receive(side.get(), &mut self.letter, NOW).map(|reply| reply.map(Owned::new));
        match reply {
            Ok(_) => (),
            Err(Error::CLOSED) => {
                door.side = None;
                self.forget_if_empty(number);
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
        let (&[channel], []) = (self.letter.handles(), self.letter.bytes()) else { return Ok(None) };
        let Some(index) = door.connections.iter().position(Option::is_none) else { return Ok(None) };
        if !is_of_use(channel) {
            return Ok(None);
        }
        self.letter.count = 0;
        door.connections[index] = Some(Owned::new(channel));
        Ok(Some(Event::Opened(Connection { door: number, index })))
    }

    fn read(&mut self, connection: Connection) -> Result<Option<Event>, Error> {
        let Some(channel) = self.channel(connection) else { return Ok(None) };
        match receive(channel, &mut self.letter, NOW) {
            Ok(reply) => {
                // Whoever waits for an answer to an introduction has made a mistake, and gets an error.
                let reply = reply.map(Owned::new);
                match Introduction::read(&self.letter) {
                    Some((introduction, Some(side))) => {
                        self.meet(connection, channel, introduction, side);
                        Ok(None)
                    }
                    _ => Ok(Some(Event::Request(connection, reply))),
                }
            }
            Err(error @ (Error::OUT_OF_MEMORY | Error::INTERRUPTED)) => Err(error),
            // The client may have kept this side too, and be faster.
            Err(Error::TIMED_OUT) => Ok(None),
            // It is closed, or it cannot be read.
            Err(_) => {
                self.close(connection);
                Ok(Some(Event::Closed(connection)))
            }
        }
    }

    fn meet(&mut self, connection: Connection, channel: Handle, introduction: Introduction, side: Handle) {
        if self.add_introduced(connection, introduction.0, side) {
            // It is not in the letter any more.
            self.letter.count = 0;
        } else {
            // The rest of the letter is as it came.
            self.close_what_is_left();
            // If there is no room for it, whoever sent all that does not want to know.
            _ = send(channel, &self.letter);
        }
    }

    fn add_introduced(&mut self, by: Connection, name: Name, side: Handle) -> bool {
        let Some(&Door { client, origin, .. }) = self.doors[by.door].as_ref() else { return false };
        let introduced = self.doors.iter().flatten().filter(|door| door.client.introduced_by.is_some());
        if !can_introduce(origin, introduced.map(|door| door.origin)) || !is_of_use(side) {
            return false;
        }
        let Some(place) = self.doors.iter_mut().find(|door| door.is_none()) else { return false };
        let introduced_by = client.introduced_by.or(Some(client.name));
        *place = Some(Door::new(Client { name, introduced_by }, origin, side));
        true
    }

    /// Ends a connection, without an event for it.
    pub fn close(&mut self, connection: Connection) {
        if let Some(door) = &mut self.doors[connection.door] {
            door.connections[connection.index] = None;
        }
        self.forget_if_empty(connection.door);
    }

    fn forget_if_empty(&mut self, number: usize) {
        let is_empty = |door: &Door| door.side.is_none() && door.connections.iter().all(Option::is_none);
        self.doors[number].take_if(|door| is_empty(door));
    }

    /// Answers a request, if somebody waits for that. What came with it and nobody took is closed.
    pub fn answer(&mut self, reply: Option<Owned>, bytes: &[u8]) {
        self.close_what_is_left();
        let Some(reply) = reply else { return };
        self.letter.write(bytes, &[]);
        answer_with(reply, &self.letter);
    }

    fn close_what_is_left(&mut self) {
        self.letter.handles().iter().for_each(|handle| _ = close(*handle));
        self.letter.count = 0;
    }
}

/// The same for a letter that already is somewhere else.
pub fn answer_with(reply: Owned, letter: &Letter) {
    // Otherwise, whoever asked does not wait any more.
    if answer(reply.get(), letter).is_ok() {
        reply.release();
    }
}

/// Whether another one can come from there, if those that have been introduced come from these places.
fn can_introduce(origin: Origin, introduced: impl Iterator<Item = Origin> + Clone) -> bool {
    let from_there = introduced.clone().filter(|other| *other == origin).count();
    from_there < MAX_INTRODUCED && introduced.count() < MAX_INTRODUCED_BY_ALL
}

/// Anything could come from another program. If it is not a channel, or it cannot be waited for, it is not
/// wanted.
pub fn is_of_use(channel: Handle) -> bool {
    matches!(wait_for(ConditionKind::MESSAGE, channel, NOW), Ok(()) | Err(Error::TIMED_OUT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_has_a_turn_although_all_of_them_always_want_something() {
        const CLIENTS: [usize; 3] = [0, 7, MAX_DOORS - 1];
        let mut turns = Turns::START;
        let mut attended = [0; MAX_CONNECTIONS];
        for _ in 0..10 * CLIENTS.len() * CONNECTIONS_EACH {
            let door = turns.doors().find(|door| CLIENTS.contains(door)).expect("they are there");
            let index = turns.connections(door).next().expect("they are there");
            let connection = Connection { door, index };
            attended[connection.number()] += 1;
            turns.had_one(Place::Connection(connection));
        }
        for door in CLIENTS {
            let each = (0..CONNECTIONS_EACH).map(|index| attended[Connection { door, index }.number()]);
            assert_eq!(each.collect::<Vec<_>>(), [10; CONNECTIONS_EACH], "client {door}");
        }
    }

    #[test]
    fn a_service_that_always_has_something_of_its_own_and_its_clients_take_turns() {
        let mut turns = Turns::START;
        let attended = array::from_fn::<_, 6, _>(|_| {
            let is_own = turns.split(Some(())).0.is_some();
            turns.had_one(if is_own { Place::Own } else { Place::Door(3) });
            is_own
        });
        assert_eq!(attended, [true, false, true, false, true, false]);
        assert_eq!(turns.split(None::<()>), (None, None));
    }

    #[test]
    fn an_order_is_understood_at_the_other_side() {
        let door = Order::Serve(Name::new("measure"), Handle(7));
        for order in [door, Order::Finish] {
            let mut letter = Letter::EMPTY;
            order.write(&mut letter);
            assert_eq!(Order::read(&letter), Some(order));
        }
        let mut letter = Letter::EMPTY;
        letter.write(b"measure", &[Handle(7)]);
        assert_eq!(Order::read(&letter), None, "it is not a name");
        letter.write(b"finish", &[]);
        assert_eq!(Order::read(&letter), None);
    }

    #[test]
    fn nobody_introduces_so_many_that_others_cannot() {
        let mut introduced = Vec::new();
        // The last one finds that there are too many in total.
        for (origin, most) in [(1, MAX_INTRODUCED), (2, MAX_INTRODUCED - 1), (3, 1), (4, 0), (2, 0)] {
            let origin = Origin(origin);
            let before = introduced.len();
            while can_introduce(origin, introduced.iter().copied()) {
                introduced.push(origin);
                if origin == Origin(2) && introduced.len() - before == most {
                    break;
                }
            }
            assert_eq!(introduced.len() - before, most, "from {origin:?}");
        }
        assert_eq!(introduced.len(), MAX_INTRODUCED_BY_ALL);
    }

    #[test]
    fn an_introduction_is_understood_at_both_sides() {
        let introduction = Introduction(Name::new("measure"));
        let mut letter = Letter::EMPTY;
        for door in [Some(Handle(7)), None] {
            introduction.write(&mut letter, door);
            assert_eq!(Introduction::read(&letter), Some((introduction, door)));
        }
        let name = *introduction.0.bytes();
        let with = |bytes: &[u8], handles: &[Handle]| {
            let mut letter = Letter::EMPTY;
            letter.write(bytes, handles);
            Introduction::read(&letter).is_some()
        };
        assert!(with(&[&[0][..], &name].concat(), &[Handle(1)]));
        assert!(!with(&[&[0][..], &name].concat(), &[Handle(1), Handle(2)]));
        assert!(!with(&[&[1][..], &name].concat(), &[Handle(1)]), "it is a request");
        assert!(!with(&name, &[Handle(1)]));
        assert!(!with(&[0], &[Handle(1)]));
        assert!(!with(&[&[0][..], b"a strange name!!"].concat(), &[Handle(1)]));
    }

    #[test]
    fn whoever_is_introduced_is_never_taken_for_another_one() {
        const KEYBOARD: Name = Name::new("keyboard");
        let real = Client { name: KEYBOARD, introduced_by: None };
        let other = Client { introduced_by: Some(Name::new("shell")), ..real };
        assert!(real.is(KEYBOARD) && !real.is(Name::new("shell")));
        assert!(!other.is(KEYBOARD) && !other.is(Name::new("shell")));
        assert_eq!((real.to_string(), other.to_string()), ("keyboard".into(), "shell/keyboard".into()));
    }
}
