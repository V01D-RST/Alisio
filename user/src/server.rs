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
const _: () = assert!(1 + MAX_DOORS + MAX_CONNECTIONS <= MAX_CONDITIONS, "it could not wait for all");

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
    /// The first door to be looked at, so that everyone has a turn.
    next: usize,
    /// The last request. What it has is closed unless somebody takes it from there.
    pub letter: Letter,
}

/// What a condition is about.
#[derive(Clone, Copy)]
enum Place {
    Starter,
    Door(usize),
    Connection(Connection),
}

impl Server {
    /// `starter` is the channel that the program starts with, without its first message.
    pub fn new(starter: Handle) -> Self {
        Self { starter, doors: array::from_fn(|_| None), next: 0, letter: Letter::EMPTY }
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
        loop {
            self.close_what_is_left();
            let mut list = [Condition::default(); MAX_CONDITIONS];
            let mut places = [Place::Starter; MAX_CONDITIONS];
            let mut count = 0;
            self.for_each_place(|place, channel| {
                list[count] = on(ConditionKind::MESSAGE, channel);
                places[count] = place;
                count += 1;
            });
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
        for number in (self.next..MAX_DOORS).chain(0..self.next) {
            let Some(door) = &self.doors[number] else { continue };
            let has_room = door.connections.iter().any(Option::is_none);
            door.side.iter().filter(|_| has_room).for_each(|side| job(Place::Door(number), side.get()));
            for (index, connection) in door.connections.iter().enumerate() {
                let place = Place::Connection(Connection { door: number, index });
                connection.iter().for_each(|connection| job(place, connection.get()));
            }
        }
    }

    fn attend(&mut self, place: Place) -> Result<Option<Event>, Error> {
        match place {
            Place::Starter => self.obey(),
            Place::Door(number) => {
                self.next = (number + 1) % MAX_DOORS;
                self.open(number)
            }
            Place::Connection(connection) => {
                self.next = (connection.door + 1) % MAX_DOORS;
                self.read(connection)
            }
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
