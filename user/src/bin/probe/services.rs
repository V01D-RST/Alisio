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

//! Services that fail, clients that lie, and what the manager does with them.

use core::arch::asm;

use alisio_abi::probe::*;
use alisio_abi::program::*;
use system::birth::{First, LOG_SERVICE, MACHINE, Own, receive_own};
use system::console::CONSOLE;
use system::doors::{Failure, Service, connect};
use system::log::Request;
use system::log::follow::{Followed, Follower};
use system::manager::Outcome;
use system::manager::table::{Entry, Kind};
use system::messages::{ask, create_channel, send};
use system::names::Name;
use system::objects::*;
use system::programs::{Limits, Starter};
use system::server::{Event, Server};
use system::waits::*;
use system::{exit, log, manager};

use crate::console::{FRAGILE, TYPING};
use crate::failures::{ARCHIVE, PLACE, open_handles};
use crate::objects::PAGE;
use crate::team::{MS, SECOND, soon};
use crate::{disks, family, finders, requests, usb};

/// A service that counts, and fails if it is asked to.
pub const COUNTS: u64 = CHILDREN + 15;
/// A service that uses the one that counts, also at the end.
pub const ASKS_FOR_OTHERS: u64 = CHILDREN + 16;
/// A service that fails as soon as it starts.
pub const NEVER_STARTS: u64 = CHILDREN + 17;
/// A service that does not look at anything that others send.
pub const LISTENS_TO_NOBODY: u64 = CHILDREN + 18;
/// Uses all of them.
pub const USES_THEM: u64 = CHILDREN + 19;
/// Sends what it should not to a service.
pub const LIES: u64 = CHILDREN + 20;
/// Uses that service at the same time.
pub const IS_IN_BETWEEN: u64 = CHILDREN + 21;
/// Gives time to the others.
pub const WAITS_A_WHILE: u64 = CHILDREN + 22;
/// Until all the services that fail are given up.
pub const WAITS_FOR_THE_END: u64 = CHILDREN + 23;
/// Writes the log, and fails after a few lines.
pub const WRITES_A_LITTLE: u64 = CHILDREN + 24;
/// Reads all that there is in the log.
pub const FOLLOWS_THE_LOG: u64 = CHILDREN + 31;
/// The same, although the service fails.
pub const FOLLOWS_THE_LOG_TO_THE_END: u64 = CHILDREN + 32;
/// Does nothing for a while, and ends in a way that only whoever started it says something about.
pub const ENDS_QUIETLY: u64 = CHILDREN + 54;
/// Follows the log until it sees that.
pub const FOLLOWS_WHAT_ONE_SAYS: u64 = CHILDREN + 55;

pub const LIMITS: Limits = Limits { memory: 4 << 20, threads: 40 };

pub const COUNTER: Name = Name::new("counter");
const MIDDLE: Name = Name::new("middle");
const BROKEN: Name = Name::new("broken");
const DEAF: Name = Name::new("deaf");
const MISSING: Name = Name::new("missing");
const VICTIM: Name = Name::new("victim");

pub const fn service(name: Name, number: u64, uses: &'static [Name]) -> Entry {
    Entry { number, limits: LIMITS, ..Entry::service(name, "probe", uses) }
}

pub const fn once(name: Name, number: u64, uses: &'static [Name]) -> Entry {
    Entry { kind: Kind::Once, ..service(name, number, uses) }
}

pub const LOG: Entry = Entry { program: "log", writes_log: true, ..service(LOG_SERVICE, 0, &[]) };

/// The clients come first, so what they send has to wait.
const ALL_KINDS: &[Entry] = &[
    once(Name::new("client"), USES_THEM, &[LOG_SERVICE, COUNTER, MIDDLE, BROKEN, DEAF, MISSING]),
    once(Name::new("liar"), LIES, &[LOG_SERVICE, VICTIM]),
    once(CONSOLE, FOLLOWS_THE_LOG, &[LOG_SERVICE]),
    once(Name::new("witness"), IS_IN_BETWEEN, &[LOG_SERVICE, VICTIM]),
    service(MIDDLE, ASKS_FOR_OTHERS, &[LOG_SERVICE, COUNTER]),
    service(COUNTER, COUNTS, &[LOG_SERVICE]),
    service(VICTIM, COUNTS, &[LOG_SERVICE]),
    service(BROKEN, NEVER_STARTS, &[]),
    service(DEAF, LISTENS_TO_NOBODY, &[]),
    Entry { program: "nobody", ..service(MISSING, 0, &[]) },
    LOG,
];

/// All these fail, and each time that they start there is another door to the deaf one. In the end, it has
/// more than it can have without looking at them.
const TOO_MANY_DOORS: &[Entry] = &[
    service(DEAF, LISTENS_TO_NOBODY, &[]),
    service(Name::new("b0"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b1"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b2"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b3"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b4"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b5"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b6"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b7"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b8"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b9"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b10"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b11"), NEVER_STARTS, &[DEAF]),
    service(Name::new("b12"), NEVER_STARTS, &[DEAF]),
    once(Name::new("patient"), WAITS_FOR_THE_END, THOSE_THAT_FAIL),
];

/// Together, they start more times than the messages that fit in a channel. All of them are needed for that.
const THOSE_THAT_FAIL: &[Name] = &[
    Name::new("b0"),
    Name::new("b1"),
    Name::new("b2"),
    Name::new("b3"),
    Name::new("b4"),
    Name::new("b5"),
    Name::new("b6"),
    Name::new("b7"),
    Name::new("b8"),
    Name::new("b9"),
    Name::new("b10"),
    Name::new("b11"),
    Name::new("b12"),
];
const _: () = assert!(5 * THOSE_THAT_FAIL.len() > MAX_QUEUED);

/// When the only one that had something to do ends, two of the others are not there: they are waiting to
/// start again. Without them nobody needs the last ones, and nothing else is going to happen.
///
/// Before that, it writes a few lines, although the log fails too.
const NOBODY_THERE: &[Entry] = &[
    Entry { writes_log: true, ..service(LOG_SERVICE, WRITES_A_LITTLE, &[]) },
    service(COUNTER, COUNTS, &[LOG_SERVICE]),
    service(MIDDLE, NEVER_STARTS, &[COUNTER]),
    service(BROKEN, NEVER_STARTS, &[MIDDLE]),
    once(Name::new("patient"), WAITS_A_WHILE, &[LOG_SERVICE]),
    once(CONSOLE, FOLLOWS_THE_LOG_TO_THE_END, &[LOG_SERVICE]),
];

/// While the only one that says something is the one that looks after the others, which does not need a service
/// for that.
const NOBODY_ELSE_SPEAKS: &[Entry] =
    &[once(Name::new("quiet"), ENDS_QUIETLY, &[]), once(CONSOLE, FOLLOWS_WHAT_ONE_SAYS, &[LOG_SERVICE]), LOG];

pub fn manage_them(detail: u64, first: First) {
    let starter = Starter::new(&first.own, ARCHIVE, PLACE).expect("the kernel gives it");
    let before = open_handles();
    let start = now();
    let table = match detail {
        0 => ALL_KINDS,
        1 => TOO_MANY_DOORS,
        2 => NOBODY_THERE,
        3 => TYPING,
        4 => FRAGILE,
        5 => family::TABLE,
        6 => requests::TABLE,
        7 => finders::TABLE,
        8 => usb::TABLE,
        9 => disks::TABLE,
        _ => NOBODY_ELSE_SPEAKS,
    };
    let outcome = manager::run(table, starter, &first);
    let wants_to_restart = table.iter().any(|entry| entry.asks_init);
    assert_eq!(outcome, if wants_to_restart { Outcome::Restart } else { Outcome::Done });
    let time = now() - start;
    assert!(detail != 2 || time < 10 * SECOND, "it waited for those that were not there: {} ms", time / MS);
    assert_eq!(open_handles(), before);
    log!("self-test: nothing was left of the services");
}

pub fn be_one(what: u64, channel: Handle) {
    let own = receive_own(channel).expect("whoever started this left them there");
    match what {
        COUNTS => count(channel, |_| ()),
        ASKS_FOR_OTHERS => ask_for_others(own, channel),
        NEVER_STARTS => fail(BY_MISTAKE),
        WRITES_A_LITTLE => write_a_little(own, channel),
        LISTENS_TO_NOBODY => _ = wait_any(&[], NEVER),
        USES_THEM => use_them(own),
        LIES => lie(own),
        IS_IN_BETWEEN => be_in_between(own),
        FOLLOWS_THE_LOG => follow_the_log(
            own,
            [
                "Alisio kernel",
                "free memory: ",
                "\nconsole: self-test: this is following itself, with ñ and €\n",
                "\nliar: self-test: a line of a liar, which is right\n",
            ],
        ),
        FOLLOWS_THE_LOG_TO_THE_END => follow_the_log(
            own,
            [
                "Alisio kernel",
                "\npatient: self-test: message 1 of 9\n",
                "\nprobe: log failed with exception 14, so it starts again",
                "\npatient: self-test: message 9 of 9\n",
            ],
        ),
        WAITS_A_WHILE => {
            // Those that fail have done it four times by then, and the next one is much later.
            let limit = after(5 * SECOND);
            (1..=3 * LINES).for_each(|line| log!("self-test: message {line} of {}", 3 * LINES));
            _ = wait_any(&[], limit);
        }
        ENDS_QUIETLY => {
            _ = wait_any(&[], after(2 * SECOND));
            exit(3);
        }
        FOLLOWS_WHAT_ONE_SAYS => {
            let mut follower = Follower::new(own.find(LOG_SERVICE).expect("it is in the table"));
            let mut search = Search::new(["\nprobe: quiet ended with code 3\n"]);
            let limit = after(10 * SECOND);
            while search.is_there.contains(&false) {
                read_more(&mut follower, &mut search, limit);
            }
            log!("self-test: what only one says is there without waiting for others");
        }
        WAITS_FOR_THE_END => {
            THOSE_THAT_FAIL.iter().for_each(|name| wait_until_it_is_gone(&mut service_of(&own, *name)));
        }
        _ => unreachable!("nobody else comes here"),
    }
}

// What the service that counts understands: one of these bytes. Its answer is a number, and who asked.
pub const ADD: u8 = 1;
/// How many handles it has.
const HANDLES: u8 = 2;
/// It needs another byte, for how.
pub const FAIL: u8 = 3;
/// Its answer to anything else.
const REFUSED: &[u8] = b"what?";

pub const BY_MISTAKE: u8 = 0;
pub const BY_ITSELF: u8 = 1;

pub fn fail(how: u8) -> ! {
    if how == BY_ITSELF {
        exit(0);
    }
    // SAFETY: there never is anything there, so nothing changes and nothing continues after this.
    unsafe { asm!("mov byte ptr [0], 1", "ud2", options(noreturn)) }
}

fn count(channel: Handle, before_the_end: impl FnOnce(&mut Server)) {
    let mut server = Server::new(channel);
    let mut total = 0;
    loop {
        match server.wait() {
            Event::Request(client, reply) => {
                let number = match (server.letter.bytes(), server.letter.handles()) {
                    (&[ADD], []) => {
                        total += 1;
                        Some(total)
                    }
                    (&[HANDLES], []) => Some(open_handles() as u64),
                    (&[FAIL, how], []) => fail(how),
                    _ => None,
                };
                let mut answer = [0; 8 + Name::SIZE];
                answer[8..].copy_from_slice(server.client(client).name.bytes());
                match number {
                    Some(number) => {
                        answer[..8].copy_from_slice(&u64::to_le_bytes(number));
                        server.answer(reply, &answer);
                    }
                    None => server.answer(reply, REFUSED),
                }
            }
            Event::Opened(_) | Event::Closed(_) | Event::Own => (),
            Event::Finish => return before_the_end(&mut server),
        }
    }
}

/// What each one writes before it fails.
const LINES: usize = 3;

/// Whoever wanted to write the next line has no answer, so the next one gets that line again.
fn write_a_little(own: Own, channel: Handle) {
    let machine = own.find(MACHINE).expect("it is in the table");
    let (mut server, mut followed) = (Server::new(channel), Followed::default());
    let mut written = 0;
    loop {
        match server.wait() {
            Event::Request(client, reply) => {
                match Request::read(&server.letter).expect("all of them are right") {
                    Request::Line(_) if written == LINES => fail(BY_MISTAKE),
                    Request::Line(line) => {
                        log::write(machine, &server.client(client), line).expect("it can");
                        written += 1;
                    }
                    Request::Follow(from) => assert!(followed.add(&server, client, from)),
                }
                server.answer(reply, &[]);
            }
            Event::Opened(_) | Event::Closed(_) | Event::Own => (),
            Event::Finish => return,
        }
        followed.send(&server, machine);
    }
}

/// Asks the service that counts for something. Gives its number, and who it believes that this is.
pub fn request(service: &mut Service, what: &[u8]) -> Result<(u64, Name), Failure> {
    let mut letter = Letter::EMPTY;
    letter.write(what, &[]);
    service.ask(&mut letter, soon())?;
    let (number, name) = letter.bytes().split_first_chunk().expect("it is a number and a name");
    Ok((u64::from_le_bytes(*number), Name::read(name).expect("it is a name")))
}

pub fn service_of(own: &Own, name: Name) -> Service {
    Service::new(own.find(name).expect("it is in the table"))
}

fn ask_for_others(own: Own, channel: Handle) {
    // It has something to do at the end, and for that it needs the other one, even if it fails then.
    count(channel, |_| {
        let mut counter = service_of(&own, COUNTER);
        assert!(request(&mut counter, &[ADD]).is_ok());
        assert_eq!(request(&mut counter, &[FAIL, BY_MISTAKE]), Err(Failure::Lost));
        assert_eq!(request(&mut counter, &[ADD]), Ok((1, MIDDLE)));
        log!("self-test: what this needs was there until the end");
    });
}

fn use_them(own: Own) {
    const ME: Name = Name::new("client");
    let start = now();
    for name in [VICTIM, MACHINE] {
        assert_eq!(own.find(name), None, "it is not for this program");
    }
    let mut counter = service_of(&own, COUNTER);
    for number in 1..=20 {
        assert_eq!(request(&mut counter, &[ADD]), Ok((number, ME)));
    }
    for how in [BY_MISTAKE, BY_ITSELF] {
        assert_eq!(request(&mut counter, &[FAIL, how]), Err(Failure::Lost));
        // Another one, which knows nothing of what the first one did.
        assert_eq!(request(&mut counter, &[ADD]), Ok((1, ME)));
        assert_eq!(request(&mut counter, &[ADD]), Ok((2, ME)));
    }
    assert_eq!(request(&mut service_of(&own, MIDDLE), &[ADD]), Ok((1, ME)));
    log!("self-test: those that failed were replaced, behind the same door");
    drop(counter);
    several_connections(own.find(COUNTER).expect("it is in the table"));

    let mut deaf = service_of(&own, DEAF);
    let answer = deaf.ask(&mut Letter::EMPTY.clone(), after(100 * MS));
    assert_eq!(answer, Err(Failure::Kernel(Error::TIMED_OUT)));

    let mut missing = service_of(&own, MISSING);
    wait_until_it_is_gone(&mut missing);
    let mut broken = service_of(&own, BROKEN);
    wait_until_it_is_gone(&mut broken);
    let time = now() - start;
    assert!(time >= 11 * SECOND, "it was given up too soon: {} ms", time / MS);
    assert_eq!(request(&mut broken, &[ADD]), Err(Failure::Gone), "for ever");
    log!("self-test: those that never work were given up");
}

pub fn wait_until_it_is_gone(service: &mut Service) {
    // What was sent before that is lost.
    let answers = [(); 2].map(|()| request(service, &[ADD]));
    assert!(answers == [Err(Failure::Lost), Err(Failure::Gone)] || answers == [Err(Failure::Gone); 2]);
}

/// If there are too many, the last ones wait.
fn several_connections(door: Handle) {
    const MOST: usize = 3;
    let mut all = [(); MOST + 1].map(|()| Some(connect(door, soon()).expect("there is a service")));
    let add = |connection: &Option<Owned>, limit| {
        let mut letter = Letter::EMPTY;
        letter.write(&[ADD], &[]);
        ask(connection.as_ref().expect("it is there").get(), &mut letter, limit)
    };
    all[..MOST].iter().for_each(|connection| assert_eq!(add(connection, soon()), Ok(())));
    assert_eq!(add(&all[MOST], after(100 * MS)), Err(Error::TIMED_OUT));
    all[0] = None;
    assert_eq!(add(&all[MOST], soon()), Ok(()));
    for busy in 1..=MOST {
        for other in (1..=MOST).filter(|other| *other != busy) {
            let [busy, other] = [busy, other].map(|index| all[index].as_ref().expect("it is there").get());
            share_the_turns(busy, other);
        }
    }
}

/// Although there always is something to do in one connection, the others of the same client have a turn.
fn share_the_turns(busy: Handle, other: Handle) {
    /// Many more than those that fit in a channel, which are attended to sooner or later in any case.
    const MESSAGES: u32 = 1000;
    let mut letter = Letter::EMPTY;
    letter.write(&[ADD], &[]);
    let limit = soon();
    let mut sent = [0; 2];
    while sent[0] + sent[1] < MESSAGES {
        assert!(now() < limit, "nobody attends to these");
        for (count, channel) in sent.iter_mut().zip([busy, other]) {
            *count += u32::from(send(channel, &letter).is_ok());
        }
    }
    let [busy, other] = sent;
    assert!(2 * other > busy, "{busy} of a connection were attended to, and only {other} of another one");
}

/// What is remembered between two pieces of a text: enough for a line that is cut.
const KEPT: usize = 80;

/// Looks for some lines in a text that comes in pieces.
struct Search<const N: usize> {
    expected: [&'static str; N],
    is_there: [bool; N],
    last: [u8; KEPT + LOG_PIECE as usize],
    len: usize,
}

impl<const N: usize> Search<N> {
    fn new(expected: [&'static str; N]) -> Self {
        Self { expected, is_there: [false; N], last: [0; _], len: 0 }
    }

    fn look_at(&mut self, text: &str) {
        if self.len + text.len() > self.last.len() {
            self.last.copy_within(self.len - KEPT..self.len, 0);
            self.len = KEPT;
        }
        self.last[self.len..self.len + text.len()].copy_from_slice(text.as_bytes());
        self.len += text.len();
        let last = &self.last[..self.len];
        for (is_there, line) in self.is_there.iter_mut().zip(self.expected) {
            *is_there |= last.windows(line.len()).any(|part| part == line.as_bytes());
        }
    }
}

fn read_more<const N: usize>(follower: &mut Follower, search: &mut Search<N>, limit: u64) {
    let channel = follower.channel().expect("there is a service");
    wait_for(ConditionKind::MESSAGE, channel, limit).expect("there is more to read");
    follower.read(|text| search.look_at(text));
}

/// All of it, from what the kernel said at the start to what others are saying now.
fn follow_the_log(own: Own, expected: [&'static str; 4]) {
    let door = own.find(LOG_SERVICE).expect("it is in the table");
    let mut follower = Follower::new(door);
    let mut pieces = 0;
    let mut search = Search::new(expected);
    let limit = after(30 * SECOND);
    while search.is_there.contains(&false) {
        read_more(&mut follower, &mut search, limit);
        pieces += 1;
        if pieces == 3 {
            log!("self-test: this is following itself, with ñ and €");
        }
    }
    log!("self-test: the console could follow the log, in {pieces} pieces");

    // Whoever comes later gets at once all that there is, and does not wait for more.
    let mut search = Search::new(expected);
    let limit = after(20 * SECOND);
    Follower::new(door).catch_up(limit, |text| search.look_at(text));
    assert!(now() < limit, "it waited for what nobody had written yet");
    assert!(search.is_there[3], "it did not get all that there was");
    log!("self-test: who comes late to the log gets all of it at once");
}

fn lie(own: Own) {
    let door = own.find(VICTIM).expect("it is in the table");
    let mut victim = Service::new(door);
    let (before, _) = request(&mut victim, &[HANDLES]).expect("it answers");
    let connection = connect(door, soon()).expect("there is a service");
    let refuse = |channel: Handle, bytes: &[u8], count: usize| {
        let handles = [(); Letter::MAX_HANDLES].map(|()| Owned::new(create_event(0).expect("it fits")));
        let mut letter = Letter::EMPTY;
        letter.write(bytes, &handles.each_ref().map(Owned::get)[..count]);
        let result = ask(channel, &mut letter, soon());
        result.map(|()| [REFUSED, log::REFUSED].contains(&letter.bytes()))
    };
    for round in 0..200 {
        // Requests that do not exist, or with something that nobody has asked for.
        assert_eq!(refuse(connection.get(), &[99], 0), Ok(true));
        assert_eq!(refuse(connection.get(), &[], round % 17), Ok(true));
        assert_eq!(refuse(connection.get(), &[ADD], Letter::MAX_HANDLES), Ok(true));
        assert_eq!(refuse(connection.get(), &[0xff; Letter::MAX_LEN], 1), Ok(true));
        // Through the door, where only channels should come. Nobody answers there.
        assert_eq!(refuse(door, &[], round % 17), Err(Error::CLOSED));
        assert_eq!(refuse(door, &[ADD], 0), Err(Error::CLOSED));
    }
    strange_channels(door);
    // Nobody waits for the answers, and there are always more.
    let others = [(); 2].map(|()| connect(door, soon()).expect("there is a service"));
    let mut letter = Letter::EMPTY;
    letter.write(&[ADD], &[]);
    let limit = after(SECOND);
    let mut sent = 0;
    while now() < limit {
        for channel in [&connection, &others[0], &others[1]] {
            sent += u32::from(send(channel.get(), &letter).is_ok());
        }
    }
    assert!(sent > 200, "only {sent}");
    drop((others, connection));
    for _ in 0..200 {
        drop(connect(door, soon()).expect("it is still there"));
    }
    // It is still opening and closing those. In the end there only can be one more, that of the witness.
    let limit = soon();
    let handles = |victim: &mut Service| request(victim, &[HANDLES]).expect("it answers").0;
    while handles(&mut victim) > before + 1 {
        assert!(now() < limit, "it had {before} handles, and now {}", handles(&mut victim));
    }

    let log =
        connect(own.find(LOG_SERVICE).expect("it is in the table"), soon()).expect("there is a service");
    let refuse_line = |line: &[u8], count: usize| {
        let mut bytes = [1; log::LONGEST + 2];
        bytes[1..=line.len()].copy_from_slice(line);
        refuse(log.get(), &bytes[..=line.len()], count)
    };
    assert_eq!(refuse_line(&[b'a', 0xff], 0), Ok(true));
    assert_eq!(refuse_line(b"a line with something else", 1), Ok(true));
    assert_eq!(refuse_line(&[b'a'; log::LONGEST + 1], 0), Ok(true));
    assert_eq!(refuse_line(b"self-test: a line of a liar, which is right", 0), Ok(false));
    let mut letter = Letter::EMPTY;
    Request::Follow(0).write(&mut letter);
    assert_eq!(refuse(log.get(), letter.bytes(), 0), Ok(true), "it is only for the console");
    log!("self-test: a long line: {:->300}", 1);
    log!("self-test: a line\nclient: that looks like two");
    exit(3);
}

/// They are not what they look like, or the client keeps what it should give.
fn strange_channels(door: Handle) {
    let pair = || create_channel().expect("there is memory").map(Owned::new);
    let send_it = |handle: Owned| {
        let mut letter = Letter::EMPTY;
        letter.write(&[], &[handle.get()]);
        send(door, &letter).expect("there is room");
        handle.release();
    };
    let all = first_rights::CHANNEL;
    for rights in [all.without(Rights::WAIT), all.without(Rights::READ), Rights::SEND] {
        let [own, its] = pair();
        send_it(Owned::new(copy(its.get(), rights).expect("there are fewer")));
        drop(its);
        // There may be room for it or not, but the other side is closed in the end.
        _ = send(own.get(), &Letter::EMPTY);
        wait_for(ConditionKind::CLOSED, own.get(), soon()).expect("nobody can use it");
    }
    let memory = Owned::new(create_memory(PAGE).expect("there is memory"));
    send_it(memory);
    // Both sides have the same one, so who receives each message is a matter of luck.
    let [own, its] = pair();
    send_it(Owned::new(copy(its.get(), all).expect("it can be copied")));
    for _ in 0..200 {
        _ = send(own.get(), &Letter::EMPTY);
        _ = system::messages::receive(its.get(), &mut Letter::EMPTY.clone(), NOW);
    }
}

/// Whatever the other one does, this one has its answers.
fn be_in_between(own: Own) {
    let mut victim = service_of(&own, VICTIM);
    let mut slowest = 0;
    let limit = after(4 * SECOND);
    while now() < limit {
        let start = now();
        let (_, name) = request(&mut victim, &[ADD]).expect("it answers");
        assert_eq!(name, Name::new("witness"));
        slowest = slowest.max(now() - start);
    }
    log!("self-test: a liar did not disturb another client, which waited {} ms at most", slowest / MS);
}
