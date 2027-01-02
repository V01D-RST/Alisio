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

extern crate std;

mod concurrent;

use super::*;
use crate::interleavings;
use crate::random::Random;
use Importance::{Background, Normal};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::{boxed::Box, vec};

/// Which thread it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Id(u32);

/// What a message can carry here.
#[derive(Clone)]
enum Thing {
    Number(u32),
    Reply(Arc<Reply<Fake>>),
    End(End<Fake>),
}

/// The rest of the computer: threads that are woken up, and the memory of the programs.
#[derive(Clone, Default)]
struct Fake(Arc<Computer>);

#[derive(Default)]
struct Computer {
    woken: Mutex<Vec<Id>>,
    importance: Mutex<HashMap<Id, Importance>>,
    memory: Mutex<HashMap<u64, u64>>,
}

impl Locks for Fake {
    type Lock<T: Send> = interleavings::Lock<T>;

    fn pause() {
        interleavings::pause();
    }
}

impl World for Fake {
    type Object = Thing;
    type Thread = Id;

    fn as_reply(object: &Thing) -> Option<&Arc<Reply<Self>>> {
        if let Thing::Reply(reply) = object { Some(reply) } else { None }
    }
    fn as_end(object: &Thing) -> Option<&End<Self>> {
        if let Thing::End(end) = object { Some(end) } else { None }
    }
    fn read(&self, _: Word, place: u64, _: WordSize) -> u64 {
        // The program can change it at any moment.
        interleavings::pause();
        self.0.memory.lock().unwrap().get(&place).copied().unwrap_or(0)
    }
    fn wake(&mut self, thread: Id) {
        self.0.woken.lock().unwrap().push(thread);
        interleavings::wake(thread.0 as usize);
    }
    fn set_importance(&mut self, thread: Id, importance: Importance) {
        let before = self.0.importance.lock().unwrap().insert(thread, importance);
        assert_ne!(before, Some(importance), "it already was");
    }
}

type Thread = Arc<Waiter<Fake>>;
type Element = super::Element<Fake>;
type Outcome = super::Outcome<Fake>;

struct Sim {
    waits: Waits<'static, Fake>,
    threads: u32,
}

impl Sim {
    fn new() -> Self {
        Self { waits: Waits::new(Box::leak(Box::new(Table::default())), Fake::default()), threads: 0 }
    }

    fn thread(&mut self, importance: Importance) -> Thread {
        let thread = Arc::new(Waiter::new(importance));
        let id = Id(self.threads);
        self.threads += 1;
        self.set_importance(id, importance);
        self.waits.start(&thread, id);
        thread
    }

    /// How it is before anybody lends it anything.
    fn set_importance(&self, id: Id, importance: Importance) {
        self.waits.world.0.importance.lock().unwrap().insert(id, importance);
    }

    fn threads<const N: usize>(&mut self) -> [Thread; N] {
        core::array::from_fn(|_| self.thread(Normal))
    }

    fn wait(&mut self, thread: &Thread, mode: Mode, elements: Vec<Element>) -> Option<Outcome> {
        self.waits.begin(thread, mode, entries(elements), true)
    }

    /// Without waiting.
    fn look(&mut self, thread: &Thread, elements: Vec<Element>) -> Option<Outcome> {
        self.waits.begin(thread, Mode::Any, entries(elements), false)
    }

    /// Must not end at once.
    fn park(&mut self, thread: &Thread, elements: Vec<Element>) {
        assert!(self.wait(thread, Mode::Any, elements).is_none(), "it did not wait");
    }

    fn receive(&mut self, thread: &Thread, end: &End<Fake>) -> Option<Outcome> {
        self.wait(thread, Mode::Any, vec![Element::Take(end.clone())])
    }

    fn outcome(&mut self, thread: &Thread) -> Option<Outcome> {
        self.waits.finish(thread, None)
    }

    fn give_up(&mut self, thread: &Thread) -> Option<Outcome> {
        self.waits.finish(thread, Some(Outcome::TimedOut))
    }

    /// Those that have been woken up since the last time.
    fn woken(&mut self) -> Vec<Id> {
        core::mem::take(&mut self.waits.world.0.woken.lock().unwrap())
    }

    fn importance(&self, thread: &Thread) -> Importance {
        self.importance_of(thread.state.lock().id.unwrap())
    }

    fn importance_of(&self, id: Id) -> Importance {
        self.waits.world.0.importance.lock().unwrap()[&id]
    }

    /// Those that wait for a word, in order.
    fn line(&self, word: Word) -> Vec<Spot<Fake>> {
        let bucket = self.waits.table.buckets[words::bucket_of(word)].lock();
        bucket.all().find(|(other, _)| *other == word).map_or(vec![], |(_, line)| line)
    }

    fn words(&self) -> Vec<(Word, Vec<Spot<Fake>>)> {
        self.waits.table.buckets.iter().flat_map(|bucket| bucket.lock().all().collect::<Vec<_>>()).collect()
    }

    fn send(&mut self, end: &End<Fake>, number: u32) -> Result<(), SendError> {
        self.waits.send(end, &mut parcel(number))
    }

    /// The other side of `end` gets a message from `thread`, which waits for the answer.
    fn call(&mut self, thread: &Thread, end: &End<Fake>, number: u32) -> Arc<Reply<Fake>> {
        let reply = Arc::new(Reply::new());
        let mut message = parcel(number);
        message.front_mut().unwrap().reply = Some(Thing::Reply(reply.clone()));
        let outcome = self.waits.call(thread, end, &reply, &mut message, true);
        assert!(matches!(outcome, Ok(None)), "{outcome:?}");
        reply
    }
}

fn entries(elements: Vec<Element>) -> Vec<Entry<Fake>> {
    elements.into_iter().map(Entry::from).collect()
}

fn event(clears: bool) -> Arc<Notice<Fake>> {
    Arc::new(Notice::new(clears))
}

fn on(event: &Arc<Notice<Fake>>) -> Element {
    Element::Notice(event.clone())
}

fn word(place: u64) -> Word {
    Word { memory: 1, offset: place }
}

fn same(place: u64, value: u64) -> Element {
    Element::Same { word: word(place), place, size: WordSize::Four, value, owner: None }
}

fn same_with_owner(place: u64, value: u64, owner: &Thread) -> Element {
    Element::Same { word: word(place), place, size: WordSize::Four, value, owner: Some(owner.clone()) }
}

fn parcel(number: u32) -> Parcel<Fake> {
    Parcel::from([Message { bytes: number.to_le_bytes().to_vec(), objects: Vec::new(), reply: None }])
}

fn number(message: &Message<Fake>) -> u32 {
    u32::from_le_bytes(message.bytes[..].try_into().unwrap())
}

#[track_caller]
fn assert_ready(outcome: Option<Outcome>, index: usize) {
    assert!(matches!(outcome, Some(Outcome::Ready(i)) if i == index), "{outcome:?}, not {index}");
}

#[track_caller]
fn assert_number(outcome: Option<Outcome>, expected: u32) -> Message<Fake> {
    match outcome {
        Some(Outcome::Message(message)) if number(&message) == expected => message,
        _ => panic!("{outcome:?}, not {expected}"),
    }
}

macro_rules! assert_outcome {
    ($outcome:expr, $pattern:pat) => {
        let outcome = $outcome;
        match outcome {
            $pattern => (),
            _ => panic!("{outcome:?}, not {}", stringify!($pattern)),
        }
    };
}

#[test]
fn an_event_that_clears_by_itself_is_for_one_thread() {
    let mut sim = Sim::new();
    let [a, b, c] = sim.threads();
    let event = event(true);
    sim.park(&a, vec![on(&event)]);
    sim.park(&b, vec![on(&event)]);
    sim.waits.signal(&event);
    assert_eq!(sim.woken(), [Id(0)], "the first one that came");
    assert_ready(sim.outcome(&a), 0);
    assert_outcome!(sim.outcome(&b), None);
    sim.waits.signal(&event);
    assert_ready(sim.outcome(&b), 0);
    assert_outcome!(sim.wait(&c, Mode::Any, vec![on(&event)]), None);
    assert_outcome!(sim.give_up(&c), Some(Outcome::TimedOut));
    // Twice is the same as once, if nobody has seen it.
    sim.waits.signal(&event);
    sim.waits.signal(&event);
    assert_ready(sim.wait(&c, Mode::Any, vec![on(&event)]), 0);
    sim.park(&c, vec![on(&event)]);
}

#[test]
fn an_event_that_does_not_clear_is_for_everybody() {
    let mut sim = Sim::new();
    let [a, b, c] = sim.threads();
    let event = event(false);
    sim.park(&a, vec![on(&event)]);
    sim.park(&b, vec![on(&event)]);
    sim.waits.signal(&event);
    assert_eq!(sim.woken().len(), 2);
    for thread in [&a, &b] {
        assert_ready(sim.outcome(thread), 0);
    }
    assert_ready(sim.wait(&c, Mode::Any, vec![on(&event)]), 0);
    sim.waits.clear(&event);
    sim.park(&c, vec![on(&event)]);
}

#[test]
fn the_first_of_the_list_that_is_ready_wins_and_the_rest_do_not_change() {
    let mut sim = Sim::new();
    let [a] = sim.threads();
    let events = [event(true), event(true), event(true)];
    let list = || events.iter().map(on).collect::<Vec<_>>();
    sim.waits.signal(&events[2]);
    sim.waits.signal(&events[1]);
    assert_ready(sim.wait(&a, Mode::Any, list()), 1);
    assert_ready(sim.wait(&a, Mode::Any, list()), 2);
    sim.park(&a, list());
    sim.waits.signal(&events[2]);
    sim.waits.signal(&events[0]);
    assert_eq!(sim.woken().len(), 1);
    assert_ready(sim.outcome(&a), 2);
    assert_ready(sim.wait(&a, Mode::Any, list()), 0);
}

#[test]
fn waiting_for_all_takes_nothing_until_everything_is_there_at_once() {
    let mut sim = Sim::new();
    let [both, one] = sim.threads();
    let events = [event(true), event(true)];
    let list = || events.iter().map(on).collect::<Vec<_>>();
    assert_outcome!(sim.wait(&both, Mode::All, list()), None);
    sim.waits.signal(&events[0]);
    assert_outcome!(sim.outcome(&both), None);
    // Somebody else can take it meanwhile.
    assert_ready(sim.wait(&one, Mode::Any, vec![on(&events[0])]), 0);
    sim.waits.signal(&events[1]);
    assert_outcome!(sim.outcome(&both), None);
    sim.waits.signal(&events[0]);
    assert_ready(sim.outcome(&both), 0);
    sim.park(&one, list());
    // One of them went back to how it was before the other was signalled.
    assert_outcome!(sim.wait(&both, Mode::All, list()), None);
    assert_outcome!(sim.give_up(&one), Some(Outcome::TimedOut));
    sim.waits.signal(&events[0]);
    sim.waits.clear(&events[0]);
    sim.waits.signal(&events[1]);
    assert_outcome!(sim.outcome(&both), None);
    sim.waits.signal(&events[0]);
    assert_ready(sim.outcome(&both), 0);
}

#[test]
fn who_gives_up_does_not_take_anything_later() {
    let mut sim = Sim::new();
    let [a, b] = sim.threads();
    let events = [event(true), event(true)];
    sim.park(&a, vec![on(&events[0]), on(&events[1])]);
    sim.park(&b, vec![on(&events[1])]);
    assert_outcome!(sim.give_up(&a), Some(Outcome::TimedOut));
    sim.waits.signal(&events[1]);
    assert_eq!(sim.woken(), [Id(1)]);
    sim.waits.signal(&events[0]);
    assert_eq!(sim.woken(), []);
    // If both things happen, what it was waiting for counts.
    sim.park(&a, vec![on(&events[1])]);
    sim.waits.signal(&events[1]);
    assert_ready(sim.give_up(&a), 0);
    // It does not wait at all if there is no time.
    assert_ready(sim.look(&a, vec![on(&events[0])]), 0);
    assert_outcome!(sim.look(&a, vec![on(&events[0])]), Some(Outcome::TimedOut));
    sim.waits.signal(&events[0]);
    assert_eq!(sim.woken().len(), 1, "only the one from before");
}

#[test]
fn an_interruption_is_never_lost_and_takes_nothing() {
    let mut sim = Sim::new();
    let [a] = sim.threads();
    let event = event(true);
    sim.park(&a, vec![on(&event)]);
    sim.waits.interrupt(&a);
    assert_eq!(sim.woken().len(), 1);
    sim.waits.signal(&event);
    assert_outcome!(sim.outcome(&a), Some(Outcome::Interrupted));
    // It was not waiting, so it is for the next time. Several are the same as one.
    sim.waits.interrupt(&a);
    sim.waits.interrupt(&a);
    assert_outcome!(sim.wait(&a, Mode::Any, vec![on(&event)]), Some(Outcome::Interrupted));
    assert_ready(sim.wait(&a, Mode::Any, vec![on(&event)]), 0);
    // Whoever does something else can also attend to it. It is not for the next wait any more.
    assert!(!a.take_interruption());
    sim.waits.interrupt(&a);
    assert!(a.take_interruption());
    assert!(!a.take_interruption());
    assert_outcome!(sim.look(&a, vec![on(&event)]), Some(Outcome::TimedOut));
    // It had what it wanted, but it does not know yet.
    sim.park(&a, vec![on(&event)]);
    sim.waits.signal(&event);
    sim.waits.interrupt(&a);
    assert_ready(sim.outcome(&a), 0);
    assert_outcome!(sim.wait(&a, Mode::Any, vec![]), Some(Outcome::Interrupted));
    // With nothing in the list, only this ends it.
    sim.park(&a, vec![]);
    sim.waits.interrupt(&a);
    assert_outcome!(sim.outcome(&a), Some(Outcome::Interrupted));
}

#[test]
fn messages_arrive_in_order_up_to_a_limit() {
    let mut sim = Sim::new();
    let [a, b, reader] = sim.threads();
    let [left, right] = End::pair();
    let limit = MAX_QUEUED as u32;
    (0..limit).for_each(|number| assert_eq!(sim.send(&left, number), Ok(())));
    let mut extra = parcel(1000);
    assert_eq!(sim.waits.send(&left, &mut extra), Err(SendError::Full));
    assert_eq!(number(extra.front().unwrap()), 1000, "it is still here");
    assert_eq!(sim.send(&right, 5), Ok(()), "the other way is another queue");
    // Room is for everybody: each one will try, and wait again.
    sim.park(&a, vec![Element::Room(left.clone())]);
    sim.park(&b, vec![Element::Room(left.clone())]);
    assert_number(sim.receive(&reader, &right), 0);
    assert_eq!(sim.woken().len(), 2);
    assert_ready(sim.outcome(&a), 0);
    assert_ready(sim.outcome(&b), 0);
    assert_eq!(sim.waits.send(&left, &mut extra), Ok(()));
    assert!(extra.is_empty());
    (1..limit).chain([1000]).for_each(|number| _ = assert_number(sim.receive(&reader, &right), number));
    assert_outcome!(sim.receive(&reader, &right), None);
    assert_ready(sim.wait(&a, Mode::Any, vec![Element::Room(left.clone())]), 0);
    assert_number(sim.receive(&a, &left), 5);
}

#[test]
fn a_message_goes_to_who_has_waited_the_longest() {
    let mut sim = Sim::new();
    let [a, b, c, watcher] = sim.threads();
    let [left, right] = End::pair();
    sim.park(&a, vec![Element::Take(right.clone())]);
    sim.park(&b, vec![Element::Take(right.clone())]);
    sim.park(&watcher, vec![Element::Message(right.clone())]);
    sim.send(&left, 1).unwrap();
    sim.send(&left, 2).unwrap();
    assert_eq!(sim.woken(), [0, 1].map(Id), "there was nothing left to see");
    assert_number(sim.outcome(&b), 2);
    assert_number(sim.outcome(&a), 1);
    sim.send(&left, 3).unwrap();
    assert_ready(sim.outcome(&watcher), 0);
    // It could not keep it, so it is as if nobody had received it.
    let message = assert_number(sim.receive(&a, &right), 3);
    sim.send(&left, 4).unwrap();
    sim.waits.put_back(&right, &mut Parcel::from([message]));
    assert_number(sim.receive(&c, &right), 3);
    assert_number(sim.receive(&c, &right), 4);
    sim.park(&b, vec![Element::Take(right.clone())]);
    sim.waits.put_back(&right, &mut parcel(5));
    assert_number(sim.outcome(&b), 5);
}

#[test]
fn the_other_side_finds_out_that_one_was_closed() {
    let mut sim = Sim::new();
    let [a, b, c, d] = sim.threads();
    let [left, right] = End::pair();
    sim.send(&left, 1).unwrap();
    sim.send(&right, 2).unwrap();
    sim.send(&right, 3).unwrap();
    sim.park(&a, vec![Element::Closed(left.clone())]);
    let lost = sim.waits.close(&right);
    assert_eq!(lost.iter().map(number).collect::<Vec<_>>(), [1], "nobody will read it");
    assert_ready(sim.outcome(&a), 0);
    assert_eq!(sim.send(&left, 4), Err(SendError::Closed));
    // What had been sent before still arrives.
    assert_ready(sim.wait(&a, Mode::Any, vec![Element::Message(left.clone())]), 0);
    assert_number(sim.receive(&a, &left), 2);
    assert_number(sim.receive(&a, &left), 3);
    assert_outcome!(sim.receive(&a, &left), Some(Outcome::Closed));
    for element in [Element::Message, Element::Room, Element::Closed] {
        assert_ready(sim.wait(&a, Mode::Any, vec![element(left.clone())]), 0);
    }

    let [left, right] = End::pair();
    sim.park(&a, vec![Element::Take(left.clone())]);
    sim.park(&b, vec![Element::Message(left.clone())]);
    sim.park(&c, vec![Element::Closed(left.clone())]);
    for number in 0..MAX_QUEUED as u32 {
        sim.send(&left, number).unwrap();
    }
    sim.park(&d, vec![Element::Room(left.clone())]);
    assert_eq!(sim.waits.close(&right).len(), MAX_QUEUED);
    assert_outcome!(sim.outcome(&a), Some(Outcome::Closed));
    for thread in [&b, &c, &d] {
        assert_ready(sim.outcome(thread), 0);
    }
}

#[test]
fn a_call_waits_for_its_own_answer() {
    let mut sim = Sim::new();
    let [client, other, server] = sim.threads();
    let [left, right] = End::pair();
    let first = sim.call(&client, &left, 1);
    let second = sim.call(&other, &left, 2);
    for expected in [1, 2] {
        let message = assert_number(sim.receive(&server, &right), expected);
        assert!(message.reply.is_some());
    }
    sim.park(&server, vec![Element::GivenUp(second.clone())]);
    assert_eq!(sim.waits.answer(&second, &mut parcel(20)), Ok(()));
    assert_ready(sim.outcome(&server), 0);
    assert_outcome!(sim.outcome(&client), None);
    assert_number(sim.outcome(&other), 20);
    assert_eq!(sim.waits.answer(&first, &mut parcel(10)), Ok(()));
    assert_number(sim.outcome(&client), 10);
    // Only once, and closing it afterwards does nothing.
    let mut again = parcel(11);
    assert_eq!(sim.waits.answer(&first, &mut again), Err(SendError::Closed));
    assert_eq!(again.len(), 1);
    sim.woken();
    sim.waits.close_reply(&first);
    assert_eq!(sim.woken(), []);
}

#[test]
fn a_call_that_will_not_have_an_answer_ends() {
    let mut sim = Sim::new();
    let [client, server] = sim.threads();
    let [left, right] = End::pair();
    let reply = sim.call(&client, &left, 1);
    sim.waits.close_reply(&reply);
    assert_outcome!(sim.outcome(&client), Some(Outcome::Closed));

    let reply = sim.call(&client, &left, 2);
    sim.park(&server, vec![Element::GivenUp(reply.clone())]);
    assert_outcome!(sim.give_up(&client), Some(Outcome::TimedOut));
    assert_ready(sim.outcome(&server), 0);
    assert_eq!(sim.waits.answer(&reply, &mut parcel(20)), Err(SendError::Closed));
    assert_outcome!(sim.outcome(&client), None);

    let reply = sim.call(&client, &left, 3);
    sim.waits.interrupt(&client);
    assert_outcome!(sim.outcome(&client), Some(Outcome::Interrupted));
    assert_ready(sim.wait(&server, Mode::Any, vec![Element::GivenUp(reply)]), 0);

    // Nothing was sent, so nothing is lost.
    let reply = Arc::new(Reply::new());
    let mut message = parcel(4);
    assert_outcome!(sim.waits.call(&client, &left, &reply, &mut message, false), Ok(Some(Outcome::TimedOut)));
    sim.waits.interrupt(&client);
    assert_outcome!(
        sim.waits.call(&client, &left, &reply, &mut message, true),
        Ok(Some(Outcome::Interrupted))
    );
    (3..MAX_QUEUED as u32).for_each(|number| sim.send(&left, number).unwrap());
    assert_outcome!(sim.waits.call(&client, &left, &reply, &mut message, true), Err(SendError::Full));
    sim.waits.close(&right);
    assert_outcome!(sim.waits.call(&client, &left, &reply, &mut message, true), Err(SendError::Closed));
    assert_eq!(message.len(), 1);
    assert_outcome!(sim.outcome(&client), None);
    sim.park(&client, vec![]);
}

#[test]
fn words_wake_up_only_those_that_wait_for_them() {
    let mut sim = Sim::new();
    let [a, b, c, d] = sim.threads();
    sim.waits.world.0.memory.lock().unwrap().insert(8, 5);
    assert_ready(sim.wait(&a, Mode::Any, vec![same(4, 0), same(8, 4)]), 1);
    sim.park(&a, vec![same(8, 5)]);
    sim.park(&b, vec![same(4, 0), same(8, 5)]);
    sim.park(&c, vec![same(8, 5)]);
    sim.park(&d, vec![same(8, 5)]);
    assert_eq!(sim.waits.wake(word(12), 10, Owner::Thread(None)), 0);
    assert_eq!(sim.waits.wake(Word { memory: 2, offset: 8 }, 10, Owner::Thread(None)), 0);
    assert_eq!(sim.waits.wake(word(8), 0, Owner::Thread(None)), 0);
    assert_eq!(sim.waits.wake(word(8), 2, Owner::Thread(None)), 2);
    assert_eq!(sim.woken(), [0, 1].map(Id), "in order");
    assert_ready(sim.outcome(&a), 0);
    assert_ready(sim.outcome(&b), 1);
    assert_eq!(sim.waits.wake(word(4), 1, Owner::Thread(None)), 0, "it does not wait any more");
    assert_eq!(sim.waits.wake(word(8), usize::MAX, Owner::Thread(None)), 2);
    // Nobody remembers it for later.
    sim.outcome(&a);
    sim.park(&a, vec![same(8, 5)]);
}

#[test]
fn waiters_can_be_moved_to_another_word() {
    let mut sim = Sim::new();
    let [a, b, c, d] = sim.threads();
    for thread in [&a, &b, &c, &d] {
        sim.park(thread, vec![same(8, 0)]);
    }
    let value = |value| Element::Same { word: word(8), place: 8, size: WordSize::Four, value, owner: None };
    let nobody = || Owner::Thread(None);
    assert_outcome!(sim.waits.requeue(&value(1), word(2000), 1, 9, nobody()), Err(Changed));
    assert_eq!(sim.woken(), []);
    assert_outcome!(sim.waits.requeue(&value(0), word(2000), 1, 2, nobody()), Ok((1, 2)));
    assert_eq!(sim.woken(), [Id(0)]);
    assert_eq!(sim.waits.wake(word(8), 9, nobody()), 1);
    assert_eq!(sim.woken(), [Id(3)]);
    assert_eq!(sim.waits.wake(word(2000), 1, nobody()), 1);
    assert_ready(sim.outcome(&b), 0);
    assert_outcome!(sim.give_up(&c), Some(Outcome::TimedOut));
    assert_eq!(sim.waits.wake(word(2000), 1, nobody()), 0);
    // To the same one: nothing changes.
    sim.outcome(&a);
    sim.park(&a, vec![same(8, 0)]);
    assert_outcome!(sim.waits.requeue(&value(0), word(8), 0, 9, nobody()), Ok((0, 0)));
    assert_eq!(sim.waits.wake(word(8), 9, nobody()), 1);
}

/// A thread can be several times in the same line, and leave from any place.
#[test]
fn nobody_is_skipped_when_a_thread_leaves_a_line() {
    let mut sim = Sim::new();
    let [a, b, c, d] = sim.threads();
    let [one, other] = [event(false), event(true)];
    for leaves in 0..4 {
        sim.waits.clear(&one);
        let threads = [&a, &b, &c, &d];
        for thread in threads {
            sim.park(thread, vec![on(&one), on(&other), on(&one), on(&one)]);
        }
        sim.woken();
        sim.give_up(threads[leaves]);
        sim.waits.signal(&other);
        let first = (0..4).find(|i| *i != leaves).unwrap();
        assert_eq!(sim.woken(), [Id(first as u32)]);
        assert_ready(sim.outcome(threads[first]), 1);
        sim.waits.signal(&one);
        let rest: Vec<_> = (0..4).filter(|i| ![leaves, first].contains(i)).collect();
        assert_eq!(sim.woken(), [0, 1].map(|i| Id(rest[i] as u32)));
        rest.iter().for_each(|i| assert_ready(sim.outcome(threads[*i]), 0));
    }
    // With words, which only are there while somebody waits.
    sim.park(&a, vec![same(4, 0), same(8, 0), same(4, 0)]);
    sim.park(&b, vec![same(4, 0)]);
    sim.park(&c, vec![same(8, 0)]);
    assert_eq!(sim.waits.wake(word(8), 1, Owner::Thread(None)), 1);
    assert_ready(sim.outcome(&a), 1);
    assert_eq!(sim.words().len(), 2);
    assert_eq!(sim.waits.wake(word(4), 5, Owner::Thread(None)), 1);
    assert_ready(sim.outcome(&b), 0);
    sim.give_up(&c);
    assert!(sim.words().is_empty());
}

/// While this works, nobody else in the whole system can wait for anything.
#[test]
fn many_threads_with_long_lists_do_not_take_long() {
    let mut sim = Sim::new();
    let threads: Vec<_> = (0..2000).map(|_| sim.thread(Normal)).collect();
    let owner = sim.thread(Background);
    let [event, missing] = [event(false), event(false)];
    let [left, right] = End::pair();
    let start = std::time::Instant::now();
    for (i, thread) in threads.iter().enumerate() {
        // The same thing, as many times as it can be.
        let (mode, last) = if i % 2 == 0 { (Mode::Any, &event) } else { (Mode::All, &missing) };
        let mut list: Vec<_> = (0..127).map(|_| on(&event)).collect();
        list.push(on(last));
        assert_outcome!(sim.wait(thread, mode, list), None);
    }
    sim.waits.signal(&event);
    assert_eq!(sim.woken().len(), 1000);
    sim.waits.signal(&missing);
    assert_eq!(sim.woken().len(), 1000);
    threads.iter().for_each(|thread| _ = sim.outcome(thread).unwrap());

    let messages = || (0..128).map(|_| Element::Message(left.clone())).collect();
    threads.iter().for_each(|thread| sim.park(thread, messages()));
    sim.waits.close(&right);
    threads.iter().for_each(|thread| assert_ready(sim.outcome(thread), 0));
    threads.iter().for_each(|thread| sim.park(thread, vec![same_with_owner(4, 0, &owner)]));
    let owned = |owner: &Thread| Owner::Thread(Some(owner.clone()));
    assert_eq!(sim.waits.requeue(&same(4, 0), word(8), 1, usize::MAX, owned(&owner)), Ok((1, 1999)));
    for _ in 0..999 {
        assert_eq!(sim.waits.wake(word(8), 1, Owner::FirstWoken), 1);
    }
    assert_eq!(sim.waits.wake(word(8), usize::MAX, owned(&owner)), 1000);
    // It is a small part of a second, unless the time grows with the square of something.
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

#[test]
fn who_waits_lends_its_importance() {
    let mut sim = Sim::new();
    let client = sim.thread(Normal);
    let [server, helper] = [(); 2].map(|()| sim.thread(Background));
    let [left, right] = End::pair();
    // One server was waiting, so it is important from the first moment.
    sim.park(&server, vec![Element::Take(right.clone())]);
    let reply = sim.call(&client, &left, 1);
    assert_eq!(sim.importance(&server), Normal);
    sim.outcome(&server);
    // It passes the work on, with a message or by calling somebody else.
    let [to_helper, of_helper] = End::pair();
    let mut message = parcel(2);
    message.front_mut().unwrap().objects.push((Thing::Reply(reply.clone()), Rights::ALL));
    sim.waits.send(&to_helper, &mut message).unwrap();
    assert_eq!((sim.importance(&server), sim.importance(&helper)), (Background, Background));
    sim.receive(&helper, &of_helper);
    assert_eq!((sim.importance(&server), sim.importance(&helper)), (Background, Normal));
    let inner = sim.call(&helper, &to_helper, 3);
    assert_eq!(sim.importance(&server), Background, "nobody has it yet");
    sim.receive(&server, &of_helper);
    assert_eq!((sim.importance(&server), sim.importance(&helper)), (Normal, Normal));
    sim.waits.set_holder(&inner, None);
    assert_eq!((sim.importance(&server), sim.importance(&helper)), (Background, Normal));
    sim.waits.set_holder(&inner, Some(&server));
    assert_eq!((sim.importance(&server), sim.importance(&helper)), (Normal, Normal));
    sim.waits.answer(&inner, &mut parcel(4)).unwrap();
    assert_eq!((sim.importance(&server), sim.importance(&helper)), (Background, Normal));
    sim.waits.answer(&reply, &mut parcel(5)).unwrap();
    assert_eq!((sim.importance(&server), sim.importance(&helper)), (Background, Background));
}

#[test]
fn a_loan_goes_where_the_reply_goes() {
    let mut sim = Sim::new();
    let client = sim.thread(Normal);
    let [server, asker] = [(); 2].map(|()| sim.thread(Background));
    let [left, right] = End::pair();
    let reply = sim.call(&client, &left, 1);
    let message = assert_number(sim.receive(&server, &right), 1);
    assert_eq!(sim.importance(&server), Normal);
    // It could not receive it, after all.
    sim.waits.put_back(&right, &mut Parcel::from([message]));
    assert_eq!(sim.importance(&server), Background);
    sim.receive(&server, &right);
    // It gives the work to somebody who asks for it.
    let question = sim.call(&asker, &left, 2);
    let mut answer = parcel(3);
    answer.front_mut().unwrap().objects.push((Thing::Reply(reply), Rights::ALL));
    sim.waits.answer(&question, &mut answer).unwrap();
    assert_eq!((sim.importance(&server), sim.importance(&asker)), (Background, Normal));
}

#[test]
fn a_loan_ends_when_nobody_waits() {
    let mut sim = Sim::new();
    let clients = [Normal, Normal, Background].map(|importance| sim.thread(importance));
    let server = sim.thread(Background);
    let [left, right] = End::pair();
    let replies = clients.each_ref().map(|client| sim.call(client, &left, 0));
    for _ in 0..3 {
        sim.receive(&server, &right);
    }
    assert_eq!(sim.importance(&server), Normal);
    sim.waits.close_reply(&replies[0]);
    assert_eq!(sim.importance(&server), Normal);
    sim.give_up(&clients[1]);
    assert_eq!(sim.importance(&server), Background, "the one that is left has nothing to lend");
    // Until somebody lends it something.
    let boss = sim.thread(Normal);
    sim.park(&boss, vec![same_with_owner(4, 0, &clients[2])]);
    assert_eq!((sim.importance(&clients[2]), sim.importance(&server)), (Normal, Normal));
    sim.waits.interrupt(&boss);
    // It stops waiting by itself.
    assert_outcome!(sim.outcome(&boss), Some(Outcome::Interrupted));
    assert_eq!((sim.importance(&clients[2]), sim.importance(&server)), (Background, Background));
}

#[test]
fn a_word_can_have_an_owner() {
    let mut sim = Sim::new();
    let [a, b, c] = sim.threads();
    let [x, y, z] = [(); 3].map(|()| sim.thread(Background));
    sim.park(&a, vec![same_with_owner(4, 0, &x)]);
    sim.park(&z, vec![same_with_owner(4, 0, &x)]);
    assert_eq!(sim.importance(&x), Normal);
    // The last one to say who it is knows better.
    sim.park(&b, vec![same_with_owner(4, 0, &y)]);
    assert_eq!((sim.importance(&x), sim.importance(&y)), (Background, Normal));
    // The first one that wakes up will be the owner.
    assert_eq!(sim.waits.wake(word(4), 1, Owner::FirstWoken), 1);
    assert_ready(sim.outcome(&a), 0);
    assert_eq!(sim.importance(&y), Background);
    assert_eq!(sim.waits.wake(word(4), 1, Owner::FirstWoken), 1);
    assert_ready(sim.outcome(&z), 0);
    assert_eq!(sim.importance(&z), Normal, "b is still there");
    assert_eq!(sim.waits.wake(word(4), 0, Owner::Thread(Some(x.clone()))), 0);
    assert_eq!((sim.importance(&x), sim.importance(&z)), (Normal, Background));
    // Moving it changes who it waits for.
    let from = same(4, 0);
    sim.park(&c, vec![same_with_owner(4, 0, &x)]);
    assert_outcome!(sim.waits.requeue(&from, word(8), 0, 1, Owner::Thread(Some(y.clone()))), Ok((0, 1)));
    assert_eq!((sim.importance(&x), sim.importance(&y)), (Normal, Normal));
    assert_outcome!(sim.waits.requeue(&from, word(8), 0, 1, Owner::Thread(Some(y.clone()))), Ok((0, 1)));
    assert_eq!((sim.importance(&x), sim.importance(&y)), (Background, Normal));
    assert_eq!(sim.waits.wake(word(8), 2, Owner::FirstWoken), 2);
    assert_eq!(sim.importance(&y), Background);
    sim.outcome(&b);
    // Waiting for several things at once, nobody in particular is making it wait.
    let several = vec![same(4, 0), same(8, 0)];
    sim.park(&b, several);
    assert_eq!(sim.waits.wake(word(4), 0, Owner::Thread(Some(x.clone()))), 0);
    assert_eq!(sim.importance(&x), Background);
    // Each word has its own.
    sim.outcome(&c);
    sim.park(&a, vec![same_with_owner(12, 0, &x)]);
    sim.park(&c, vec![same_with_owner(16, 0, &y)]);
    assert_eq!((sim.importance(&x), sim.importance(&y)), (Normal, Normal));
}

#[test]
fn threads_that_wait_for_each_other_do_not_stay_important() {
    let mut sim = Sim::new();
    let boss = sim.thread(Normal);
    let ring = [(); 3].map(|()| sim.thread(Background));
    for (i, thread) in ring.iter().enumerate() {
        sim.park(thread, vec![same_with_owner(i as u64 * 4, 0, &ring[(i + 1) % 3])]);
    }
    assert!(ring.iter().all(|thread| sim.importance(thread) == Background));
    sim.park(&boss, vec![same_with_owner(100, 0, &ring[1])]);
    assert!(ring.iter().all(|thread| sim.importance(thread) == Normal));
    sim.give_up(&boss);
    // What the ring believes does not matter until one of them can go on.
    sim.give_up(&ring[2]);
    assert!(ring.iter().all(|thread| sim.importance(thread) == Background));
}

#[test]
fn a_loan_can_come_before_the_thread() {
    let mut sim = Sim::new();
    let client = sim.thread(Normal);
    let late = Arc::new(Waiter::new(Background));
    sim.park(&client, vec![same_with_owner(4, 0, &late)]);
    let id = Id(77);
    sim.set_importance(id, Background);
    sim.waits.start(&late, id);
    assert_eq!(sim.importance_of(id), Normal);
    // And end after it: nobody has to know.
    sim.waits.end(&late);
    sim.give_up(&client);
    assert_eq!(sim.importance_of(id), Normal);
}

/// What should happen, kept in the simplest way.
#[derive(Default)]
struct Model {
    /// Those of the events, by their position.
    active: Vec<bool>,
    /// What each side of each channel can receive.
    inboxes: Vec<[VecDeque<u32>; 2]>,
    is_open: Vec<[bool; 2]>,
    /// Who waits, in order, and for what.
    waiting: Vec<(usize, Mode, Vec<What>)>,
    /// Who waits for each word, and in which place of its list, in order.
    words: [Vec<(usize, usize)>; WORDS],
    owners: [Option<usize>; WORDS],
    /// Who has each reply, if anybody. `None` once it is over.
    replies: Vec<Option<Option<usize>>>,
}

/// The same as [`Element`], but with positions.
#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    Event(usize),
    Take(usize, usize),
    Message(usize, usize),
    Room(usize, usize),
    Closed(usize, usize),
    GivenUp(usize),
    Answer(usize),
    Word(usize),
}

const WORDS: usize = 5;
const THREADS: usize = 8;

impl Model {
    fn is_ready(&self, what: What) -> bool {
        match what {
            What::Event(event) => self.active[event],
            What::Take(channel, side) | What::Message(channel, side) => {
                !self.inboxes[channel][side].is_empty() || !self.is_open[channel][1 - side]
            }
            What::Room(channel, side) => {
                self.inboxes[channel][1 - side].len() < MAX_QUEUED || !self.is_open[channel][1 - side]
            }
            What::Closed(channel, side) => !self.is_open[channel][1 - side],
            What::GivenUp(reply) => self.replies[reply].is_none(),
            What::Answer(_) | What::Word(_) => false,
        }
    }

    fn wait(&mut self, thread: usize, mode: Mode, list: Vec<What>) {
        for (place, what) in list.iter().enumerate() {
            if let What::Word(word) = what {
                self.words[*word].push((thread, place));
            }
        }
        self.waiting.push((thread, mode, list));
    }

    fn stop(&mut self, thread: usize) -> Option<(Mode, Vec<What>)> {
        let position = self.waiting.iter().position(|(other, ..)| *other == thread)?;
        self.words.iter_mut().for_each(|word| word.retain(|(other, _)| *other != thread));
        let (_, mode, list) = self.waiting.remove(position);
        Some((mode, list))
    }

    /// Whom each thread makes important.
    fn lends_to(&self, thread: usize) -> Option<usize> {
        let (.., list) = self.waiting.iter().find(|(waiting, ..)| *waiting == thread)?;
        match list[..] {
            [What::Answer(reply)] => self.replies[reply]?,
            [What::Word(word)] => self.owners[word],
            _ => None,
        }
    }
}

/// Everything at once, in any order. After each step, nobody can be waiting for something that is
/// already there.
#[test]
fn nothing_is_lost_in_any_order() {
    for seed in 0..60 {
        run(seed);
    }
}

fn run(seed: u64) {
    let mut random = Random(seed);
    let mut sim = Sim::new();
    let importance = |i: usize| if i.is_multiple_of(2) { Normal } else { Background };
    let threads: Vec<_> = (0..THREADS).map(|i| sim.thread(importance(i))).collect();
    let events: Vec<_> = (0..4).map(|i| event(i < 3)).collect();
    let mut channels = vec![End::pair(), End::pair()];
    let mut replies: Vec<Arc<Reply<Fake>>> = Vec::new();
    let mut model = Model { active: vec![false; 4], ..Model::default() };
    model.inboxes.resize_with(2, Default::default);
    model.is_open.resize(2, [true; 2]);
    let mut serial = 0;
    let mut counts = [0u32; 8];

    for step in 0..3000 {
        let mut below = |limit: usize| random.below(limit as u64) as usize;
        let thread = below(THREADS);
        let channel = channels.len() - 1 - below(2);
        let side = below(2);
        let is_waiting = |model: &Model, thread| model.waiting.iter().any(|(other, ..)| *other == thread);
        // Replies are numbers for the model, and messages carry their own.
        let mut take = None;
        match below(16) {
            // To wait for something, with or without time.
            0..=5 if !is_waiting(&model, thread) => {
                let mut mode = if below(3) == 0 { Mode::All } else { Mode::Any };
                let mut list = Vec::new();
                for _ in 0..1 + below(4) {
                    let channel = channels.len() - 1 - below(2);
                    let what = match below(7) {
                        0..=2 => What::Event(below(events.len())),
                        3 => What::Message(channel, below(2)),
                        4 => What::Room(channel, below(2)),
                        5 if !replies.is_empty() => What::GivenUp(below(replies.len())),
                        5 => What::Closed(channel, below(2)),
                        _ => What::Word(below(WORDS)),
                    };
                    list.push(what);
                }
                if list.iter().any(|what| matches!(what, What::Word(_))) {
                    mode = Mode::Any;
                }
                if below(4) == 0 {
                    (mode, list) = (Mode::Any, vec![What::Take(channel, side)]);
                }
                let owner = if below(2) == 0 { Some(below(THREADS)) } else { None };
                let elements = list.iter().map(|what| match *what {
                    What::Event(event) => on(&events[event]),
                    What::Take(channel, side) => Element::Take(channels[channel][side].clone()),
                    What::Message(channel, side) => Element::Message(channels[channel][side].clone()),
                    What::Room(channel, side) => Element::Room(channels[channel][side].clone()),
                    What::Closed(channel, side) => Element::Closed(channels[channel][side].clone()),
                    What::GivenUp(reply) => Element::GivenUp(replies[reply].clone()),
                    What::Word(place) => match owner.filter(|_| list.len() == 1) {
                        Some(owner) => same_with_owner(place as u64 * 4, 0, &threads[owner]),
                        None => same(place as u64 * 4, 0),
                    },
                    What::Answer(_) => unreachable!(),
                });
                let can_wait = below(5) > 0;
                let outcome = sim.waits.begin(&threads[thread], mode, entries(elements.collect()), can_wait);
                match outcome {
                    None => {
                        assert!(can_wait);
                        if let [What::Word(word)] = list[..] {
                            model.owners[word] = owner;
                        }
                        model.wait(thread, mode, list);
                    }
                    Some(outcome) => take = Some((thread, mode, list, outcome)),
                }
            }
            // To call.
            6 if !is_waiting(&model, thread) => {
                serial += 1;
                let reply = Arc::new(Reply::new());
                let mut message = parcel(serial);
                message.front_mut().unwrap().reply = Some(Thing::Reply(reply.clone()));
                message.front_mut().unwrap().objects.push((Thing::Number(replies.len() as u32), Rights::ALL));
                let end = &channels[channel][side];
                match sim.waits.call(&threads[thread], end, &reply, &mut message, true) {
                    Ok(None) => {
                        model.wait(thread, Mode::Any, vec![What::Answer(replies.len())]);
                        model.inboxes[channel][1 - side].push_back(serial);
                        model.replies.push(Some(None));
                        replies.push(reply);
                    }
                    Ok(Some(Outcome::Interrupted)) => assert_eq!(message.len(), 1),
                    Err(_) => assert!(
                        !model.is_ready(What::Room(channel, side)) || !model.is_open[channel][1 - side]
                    ),
                    outcome => panic!("{outcome:?}"),
                }
            }
            7 | 8 => {
                let event = below(events.len());
                sim.waits.signal(&events[event]);
                model.active[event] = true;
            }
            9 => {
                let event = below(events.len());
                sim.waits.clear(&events[event]);
                model.active[event] = false;
            }
            10 | 11 => {
                // Many at once, for it to get full.
                for _ in 0..if below(20) == 0 { MAX_QUEUED } else { 1 } {
                    serial += 1;
                    let can = model.is_open[channel][1 - side] && model.is_ready(What::Room(channel, side));
                    assert_eq!(sim.send(&channels[channel][side], serial).is_ok(), can);
                    if can {
                        model.inboxes[channel][1 - side].push_back(serial);
                    }
                    // What arrives must be seen one by one.
                    settle(&mut sim, &mut model, &threads, None, &mut counts);
                }
            }
            12 => {
                let (word, count) = (below(WORDS), below(3));
                let expected = count.min(waiters(&model.words[word]));
                let owner = Some(below(THREADS)).filter(|owner| *owner < 4);
                let new_owner = Owner::Thread(owner.map(|owner| threads[owner].clone()));
                assert_eq!(sim.waits.wake(self::word(word as u64 * 4), count, new_owner), expected);
                model.owners[word] = owner;
            }
            13 => {
                let (from, to, wake, count) = (below(WORDS), below(WORDS), below(2), below(3));
                let element = same(from as u64 * 4, 0);
                let owner = below(THREADS);
                let new_owner = Owner::Thread(Some(threads[owner].clone()));
                let moved = sim.waits.requeue(&element, word(to as u64 * 4), wake, count, new_owner);
                // Those that wake up are out of the queue before the rest move.
                let woken = wake.min(waiters(&model.words[from]));
                settle(&mut sim, &mut model, &threads, None, &mut counts);
                let queue = &mut model.words[from];
                let moving = if from == to { 0 } else { count.min(queue.len()) };
                assert_eq!(moved, Ok((woken, moving)));
                if from != to {
                    let moving: Vec<_> = queue.drain(..moving).collect();
                    for (thread, place) in &moving {
                        let waiting = model.waiting.iter_mut().find(|(other, ..)| other == thread);
                        waiting.unwrap().2[*place] = What::Word(to);
                    }
                    model.words[to].extend(moving);
                }
                model.owners[to] = Some(owner);
            }
            14 if !replies.is_empty() => {
                let mut pending = (0..replies.len()).filter(|reply| model.replies[*reply].is_some());
                let reply = pending.next().filter(|_| below(4) > 0).unwrap_or(below(replies.len()));
                let is_over = model.replies[reply].is_none();
                match below(4) {
                    0 | 1 => {
                        serial += 1;
                        let result = sim.waits.answer(&replies[reply], &mut parcel(serial));
                        assert_eq!(result.is_err(), is_over);
                        model.replies[reply] = None;
                    }
                    2 => {
                        sim.waits.close_reply(&replies[reply]);
                        model.replies[reply] = None;
                    }
                    _ => {
                        sim.waits.set_holder(&replies[reply], Some(&threads[thread]));
                        if !is_over {
                            model.replies[reply] = Some(Some(thread));
                        }
                    }
                }
            }
            _ if below(4) > 0 => {
                if let Some((mode, list)) = model.stop(thread) {
                    let outcome = match below(2) {
                        0 => sim.give_up(&threads[thread]),
                        _ => {
                            sim.waits.interrupt(&threads[thread]);
                            sim.outcome(&threads[thread])
                        }
                    };
                    take = Some((thread, mode, list, outcome.expect("it is over")));
                }
            }
            _ => {
                let end = channels[channel][side].clone();
                let lost = sim.waits.close(&end);
                assert!(lost.iter().map(number).eq(model.inboxes[channel][side].drain(..)));
                for message in &lost {
                    if let Some(Thing::Reply(reply)) = &message.reply {
                        sim.waits.close_reply(reply);
                        let position = replies.iter().position(|other| Arc::ptr_eq(other, reply)).unwrap();
                        model.replies[position] = None;
                    }
                }
                model.is_open[channel][side] = false;
                channels.push(End::pair());
                model.inboxes.push(Default::default());
                model.is_open.push([true; 2]);
            }
        }
        settle(&mut sim, &mut model, &threads, take, &mut counts);
        check(&sim, &model, &threads, step);
    }
    // Each way to end a wait has been seen several times.
    assert!(counts.iter().all(|count| *count > 5), "seed {seed}: {counts:?}");
}

fn waiters(word: &[(usize, usize)]) -> usize {
    (0..THREADS).filter(|thread| word.iter().any(|(other, _)| other == thread)).count()
}

type Ended = (usize, Mode, Vec<What>, Outcome);

/// Applies to the model what the threads say that has happened to them.
fn settle(sim: &mut Sim, model: &mut Model, threads: &[Thread], first: Option<Ended>, counts: &mut [u32; 8]) {
    let mut ended: Vec<_> = first.into_iter().collect();
    for (thread, waiter) in threads.iter().enumerate() {
        if let Some(outcome) = sim.waits.finish(waiter, None) {
            let (mode, list) = model.stop(thread).expect("it was waiting");
            ended.push((thread, mode, list, outcome));
        }
    }
    // Some saw a message before another one took it, or room after that.
    let ready = |(_, mode, list, outcome): &Ended| match (outcome, mode) {
        (Outcome::Ready(index), Mode::Any) => vec![list[*index]],
        (Outcome::Ready(_), Mode::All) => list.clone(),
        _ => vec![],
    };
    let mut unexplained: Vec<_> = ended.iter().flat_map(ready).collect();
    unexplained.retain(|what| !matches!(what, What::Word(_) | What::Event(_)) && !model.is_ready(*what));
    for end in ended {
        let ready = ready(&end);
        // After all of them, because the same event can be there twice.
        assert!(
            ready.iter().all(|what| !matches!(what, What::Event(_)) || model.is_ready(*what)),
            "{ready:?}"
        );
        for what in ready {
            if let What::Event(event @ 0..3) = what {
                model.active[event] = false;
            }
        }
        let (thread, mode, list, outcome) = end;
        counts[match (&outcome, mode) {
            (Outcome::Ready(_), Mode::Any) => 0,
            (Outcome::Ready(_), Mode::All) => 1,
            (Outcome::Message(_), _) if matches!(list[..], [What::Take(..)]) => 2,
            (Outcome::Message(_), _) => 3,
            (Outcome::Closed, _) if matches!(list[..], [What::Take(..)]) => 4,
            (Outcome::Closed, _) => 5,
            (Outcome::Interrupted, _) => 6,
            (Outcome::TimedOut, _) => 7,
        }] += 1;
        match (outcome, &list[..]) {
            (Outcome::Message(message), [What::Take(channel, side)]) => {
                assert_eq!(Some(number(&message)), model.inboxes[*channel][*side].pop_front());
                if let [(Thing::Number(reply), _)] = message.objects[..]
                    && let Some(holder) = &mut model.replies[reply as usize]
                {
                    *holder = Some(thread);
                }
            }
            (Outcome::Closed, [What::Take(channel, side)]) => {
                assert!(!model.is_open[*channel][1 - *side] && model.inboxes[*channel][*side].is_empty());
            }
            (_, [What::Answer(reply)]) => model.replies[*reply] = None,
            _ => (),
        }
    }
    unexplained.retain(|what| !model.is_ready(*what));
    assert!(unexplained.is_empty(), "{unexplained:?} were not there");
}

fn check(sim: &Sim, model: &Model, threads: &[Thread], step: usize) {
    for (thread, mode, list) in &model.waiting {
        let is_satisfied = match mode {
            Mode::Any => list.iter().any(|what| model.is_ready(*what)),
            Mode::All => list.iter().all(|what| model.is_ready(*what)),
        };
        assert!(!is_satisfied, "step {step}: {thread} waits for {mode:?} of {list:?}, and it is there");
    }
    for (index, model) in model.words.iter().enumerate() {
        let number = |waiter| threads.iter().position(|thread| Arc::ptr_eq(thread, waiter)).unwrap();
        let line = sim.line(word(index as u64 * 4));
        let line: Vec<_> = line.iter().map(|spot| (number(&spot.wait.waiter), spot.index)).collect();
        assert_eq!(line, *model, "step {step}");
    }

    let mut expected = [false; THREADS];
    for lender in (0..THREADS).step_by(2) {
        let mut next = Some(lender);
        while let Some(thread) = next.filter(|thread| !core::mem::replace(&mut expected[*thread], true)) {
            next = model.lends_to(thread);
        }
    }
    for (thread, expected) in expected.into_iter().enumerate() {
        let mut next = model.lends_to(thread);
        let mut is_in_ring = false;
        for _ in 0..THREADS {
            is_in_ring |= next == Some(thread);
            next = next.and_then(|next| model.lends_to(next));
        }
        let actual = sim.importance(&threads[thread]) == Normal;
        assert!(
            actual == expected || actual && is_in_ring,
            "step {step}: {thread} is {actual}, not {expected}"
        );
    }
}

/// A message with sides of channels.
fn carrying(ends: &[&End<Fake>]) -> Parcel<Fake> {
    let mut parcel = parcel(1);
    let things = ends.iter().map(|end| (Thing::End((*end).clone()), Rights::ALL));
    parcel.front_mut().unwrap().objects.extend(things);
    parcel
}

/// Nobody could ever receive it, nor what comes with it.
#[test]
fn a_channel_cannot_be_inside_itself() {
    let mut sim = Sim::new();
    let [a] = sim.threads();
    let [one, two, three] = [0; 3].map(|_| End::pair());
    sim.waits.send(&one[0], &mut carrying(&[&two[1]])).unwrap();
    sim.waits.send(&two[0], &mut carrying(&[&three[1]])).unwrap();
    // Straight away, through one that is there, and through two. The message is still of who sends it.
    for (to, end) in [(&one, &one), (&two, &one), (&three, &one), (&three, &two)] {
        let mut parcel = carrying(&[&End::pair()[0], &end[1]]);
        assert_eq!(sim.waits.send(&to[0], &mut parcel), Err(SendError::Nested));
        assert_eq!(parcel.len(), 1);
        let reply = Arc::new(Reply::new());
        let answer = sim.waits.call(&a, &to[0], &reply, &mut parcel, true);
        assert!(matches!(answer, Err(SendError::Nested)));
        assert_eq!(parcel.len(), 1);
    }
    // The other sides are not there, and the other way around there is no problem.
    sim.waits.send(&three[0], &mut carrying(&[&one[0], &two[0]])).unwrap();
    sim.waits.send(&one[0], &mut carrying(&[&three[1]])).unwrap();
    // Once somebody has received what was in the way, it can be sent. And then it cannot come back.
    let Some(Outcome::Message(message)) = sim.receive(&a, &two[1]) else { panic!("there is one") };
    sim.waits.send(&three[0], &mut carrying(&[&two[1]])).unwrap();
    let mut message = Parcel::from([message]);
    sim.waits.put_back(&two[1], &mut message);
    assert_eq!(message.len(), 1, "it would be inside itself");
    let Some(Outcome::Message(first)) = sim.receive(&a, &three[1]) else { panic!("there is one") };
    let Some(Outcome::Message(second)) = sim.receive(&a, &three[1]) else { panic!("there is one") };
    sim.waits.put_back(&two[1], &mut message);
    assert!(message.is_empty());
    drop((first, second));
}

/// Looking has to end soon, because meanwhile nobody else can send any channel.
#[test]
fn there_can_be_many_channels_inside_others_but_not_too_many() {
    let mut sim = Sim::new();
    let mut last = End::pair();
    let mut depth = 0;
    let next_one = |_| {
        let next = End::pair();
        let result = sim.waits.send(&next[0], &mut carrying(&[&last[1]]));
        assert!(matches!(result, Ok(()) | Err(SendError::Nested)));
        depth += u32::from(result.is_ok());
        result.is_ok().then_some(core::mem::replace(&mut last, next))
    };
    let all: Vec<_> = (0..10_000).map_while(next_one).collect();
    assert!((500..=1024).contains(&depth), "{depth}");
    // With several ways to get to each one, there would be more ways than anybody can try.
    let mut last = End::pair();
    for _ in 0..100 {
        let next = End::pair();
        let result = sim.waits.send(&next[0], &mut carrying(&[&last[1]; 16]));
        if result.is_err() {
            return drop(all);
        }
        last = next;
    }
    panic!("it takes for ever");
}

/// Which side of a channel each message has inside, for each side.
type Inside = HashMap<(usize, usize), VecDeque<Vec<(usize, usize)>>>;

fn can_reach(inside: &Inside, from: (usize, usize), to: (usize, usize)) -> bool {
    let (mut next, mut seen) = (vec![from], std::collections::HashSet::new());
    while let Some(side) = next.pop() {
        if side == to {
            return true;
        }
        if seen.insert(side) {
            next.extend(inside.get(&side).into_iter().flatten().flatten());
        }
    }
    false
}

/// It is refused exactly when it has to be.
#[test]
fn channels_inside_others_at_random() {
    let mut refused = 0;
    for seed in 0..300 {
        let mut random = Random(seed);
        let mut sim = Sim::new();
        let [a] = sim.threads();
        let channels: Vec<_> = (0..5).map(|_| End::pair()).collect();
        let mut inside = Inside::new();
        for _ in 0..200 {
            let mut side = || ((random.next() % 5) as usize, (random.next() % 2) as usize);
            let (to, sent) = (side(), [side(), side()]);
            let end = |(channel, side): (usize, usize)| &channels[channel][side];
            let count = inside.entry(to).or_default().len();
            match random.next() % 5 {
                0..2 => {
                    let sent = &sent[..1 + (random.next() % 2) as usize];
                    if count == MAX_QUEUED {
                        continue;
                    }
                    let is_wrong = sent.iter().any(|side| can_reach(&inside, *side, to));
                    let ends: Vec<_> = sent.iter().map(|side| end(*side)).collect();
                    let result = sim.waits.send(end((to.0, 1 - to.1)), &mut carrying(&ends));
                    assert_eq!(result, if is_wrong { Err(SendError::Nested) } else { Ok(()) });
                    refused += u32::from(is_wrong);
                    if !is_wrong {
                        inside.get_mut(&to).unwrap().push_back(sent.to_vec());
                    }
                }
                what if let Some(sent) = inside.get_mut(&to).unwrap().pop_front() => {
                    let outcome = sim.receive(&a, end(to));
                    let Some(Outcome::Message(message)) = outcome else { panic!("{outcome:?}") };
                    if what == 4 {
                        let mut parcel = Parcel::from([message]);
                        sim.waits.put_back(end(to), &mut parcel);
                        assert!(parcel.is_empty(), "nobody has sent anything meanwhile");
                        inside.get_mut(&to).unwrap().push_front(sent);
                    }
                }
                _ => (),
            }
        }
    }
    assert!(refused > 1000, "{refused}");
}
