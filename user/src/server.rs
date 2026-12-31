//! What a service does with those that use it (docs/adr/0013).
//!
//! Whoever starts the service sends it, in the channel that it starts with, a side of the door of each
//! client, and with it who that client is. Through a door come connections, and through a connection,
//! requests. Nothing that a client sends is trusted, and none can leave the others without attention.

use core::array;

use alisio_abi::program::*;

use crate::messages::{answer, receive, send};
use crate::names::Name;
use crate::objects::{Owned, close, copy};
use crate::waits::{after, on, wait_any, wait_for};

/// The most that a service can have.
pub const MAX_DOORS: usize = 31;
/// Of each client. If it wants more, they wait until it closes others.
const CONNECTIONS_EACH: usize = 3;
pub const MAX_CONNECTIONS: usize = MAX_DOORS * CONNECTIONS_EACH;
/// That of who started it, and something else: see [`Server::wait_or`].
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

/// Something that a service has to know.
#[derive(Debug)]
pub enum Event {
    Opened(Connection),
    /// It is in [`Server::letter`]. If somebody waits for the answer, there is something to answer with.
    Request(Connection, Option<Owned>),
    Closed(Connection),
    /// Something else that the service was waiting for: see [`Server::wait_or`].
    Own,
    /// See [`Order::Finish`].
    Finish,
}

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
    client: Name,
    /// The client may have closed it, and still have connections.
    side: Option<Owned>,
    connections: [Option<Owned>; CONNECTIONS_EACH],
}

pub struct Server {
    starter: Handle,
    doors: [Option<Door>; MAX_DOORS],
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
        Self { starter, doors: array::from_fn(|_| None), turns: Turns::START, letter: Letter::EMPTY }
    }

    /// Who is there.
    pub fn client(&self, connection: Connection) -> Name {
        self.doors[connection.door].as_ref().map_or(Name::default(), |door| door.client)
    }

    /// The channel of a connection, for those that attend to it in some other way.
    pub fn channel(&self, connection: Connection) -> Option<Handle> {
        let door = self.doors[connection.door].as_ref()?;
        door.connections[connection.index].as_ref().map(Owned::get)
    }

    /// Waits until there is something to do.
    pub fn wait(&mut self) -> Event {
        self.wait_or(None)
    }

    /// The same, or until that is ready, and then this gives [`Event::Own`].
    pub fn wait_or(&mut self, own: Option<Condition>) -> Event {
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
            let event = match wait_any(&list[..count], NEVER) {
                Ok(index) => self.attend(places[index]),
                Err(error) => Err(error),
            };
            match event {
                Ok(Some(event)) => return event,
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
            Some(Order::Serve(client, side)) => {
                if let Some(place) = self.doors.iter_mut().find(|door| door.is_none()) {
                    // It is not in the letter any more.
                    self.letter.count = 0;
                    let side = Some(Owned::new(side));
                    *place = Some(Door { client, side, connections: array::from_fn(|_| None) });
                }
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
        // Anything could come here. If it is not a channel, or it cannot be waited for, it is not wanted.
        let is_channel = wait_for(ConditionKind::MESSAGE, channel, NOW);
        let Some(index) = door.connections.iter().position(Option::is_none) else { return Ok(None) };
        if !matches!(is_channel, Ok(()) | Err(Error::TIMED_OUT)) {
            return Ok(None);
        }
        self.letter.count = 0;
        door.connections[index] = Some(Owned::new(channel));
        Ok(Some(Event::Opened(Connection { door: number, index })))
    }

    fn read(&mut self, connection: Connection) -> Result<Option<Event>, Error> {
        let Some(channel) = self.channel(connection) else { return Ok(None) };
        match receive(channel, &mut self.letter, NOW) {
            Ok(reply) => Ok(Some(Event::Request(connection, reply.map(Owned::new)))),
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
        // Otherwise, whoever asked does not wait any more.
        if answer(reply.get(), &self.letter).is_ok() {
            reply.release();
        }
    }

    fn close_what_is_left(&mut self) {
        self.letter.handles().iter().for_each(|handle| _ = close(*handle));
        self.letter.count = 0;
    }
}

fn pause() {
    const PAUSE: u64 = 10_000_000;
    _ = wait_any(&[], after(PAUSE));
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
}
