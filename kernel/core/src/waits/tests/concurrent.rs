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

//! Several CPUs at once. Whatever the threads see, they must also be able to see it if whole operations
//! happen one after another: that is what a single lock for everything would do.

use super::*;
use crate::interleavings::{Grain, Job, Reason, operation, outcomes, park};
use alloc::collections::BTreeMap;
use std::format;
use std::string::String;

/// What a thread does. Threads, events, channels and words are numbers.
#[derive(Clone, Debug)]
enum Op {
    Wait(Mode, Vec<What>, Limit),
    /// From one side of a channel to the other.
    Send(usize, usize),
    /// The same, with the reply to the last question that this thread has received.
    Forward(usize, usize),
    Receive(usize, usize, Limit),
    /// As if it had not received the last message.
    PutBack(usize, usize),
    Call(usize, usize, Limit),
    /// The last question that it has received.
    Answer,
    /// The same, with the reply to the one before that.
    AnswerWithReply,
    Refuse,
    Close(usize, usize),
    Signal(usize),
    Clear(usize),
    Interrupt(usize),
    /// A program changes the word.
    Write(usize, u64),
    Wake(usize, usize, Owner),
    /// If the word is 0.
    Requeue(usize, usize, [usize; 2], Owner),
}

#[derive(Clone, Copy, Debug)]
enum What {
    Event(usize),
    Message(usize, usize),
    Room(usize, usize),
    Closed(usize, usize),
    /// The caller of the last question that this thread has received.
    GivenUp,
    /// While it is 0. With its owner.
    Word(usize, Option<usize>),
    /// While it is 1.
    One(usize),
}

#[derive(Clone, Copy, Debug)]
enum Limit {
    Never,
    Any,
    Now,
}

#[derive(Clone, Copy, Debug)]
enum Owner {
    Nobody,
    Thread(usize),
    FirstWoken,
}

struct Case {
    importance: Vec<Importance>,
    ops: Vec<Vec<Op>>,
    /// Those that are active at the beginning.
    active: Vec<usize>,
    /// How many messages the first side of each channel can receive at the beginning.
    messages: [usize; 2],
}

const EVENTS: usize = 3;

struct Shared {
    /// Not here, because it must stay where it is.
    table: Box<Table<Fake>>,
    world: Fake,
    threads: Vec<Thread>,
    /// The last one does not clear by itself.
    events: [Arc<Notice<Fake>>; EVENTS],
    channels: [[End<Fake>; 2]; 2],
}

struct Actor<'a> {
    shared: &'a Shared,
    number: usize,
    questions: Vec<Arc<Reply<Fake>>>,
    last: Option<Message<Fake>>,
    said: Vec<String>,
}

impl Shared {
    fn new(case: &Case) -> Self {
        let threads = case.importance.iter().map(|importance| Arc::new(Waiter::new(*importance)));
        let mut shared = Self {
            table: Box::new(Table::default()),
            world: Fake::default(),
            threads: threads.collect(),
            events: core::array::from_fn(|_| event(true)),
            channels: [End::pair(), End::pair()],
        };
        // Their locks are taken by address, and that has to be the same order every time.
        shared.events.sort_by_key(|event| Arc::as_ptr(event).addr());
        shared.events[EVENTS - 1].0.lock().clears = false;
        shared.channels.sort_by_key(|[end, _]| Arc::as_ptr(&end.channel).addr());
        let mut waits = shared.waits();
        for (number, importance) in case.importance.iter().enumerate() {
            let id = Id(number as u32);
            shared.world.0.importance.lock().unwrap().insert(id, *importance);
            waits.start(&shared.threads[number], id);
        }
        case.active.iter().for_each(|event| waits.signal(&shared.events[*event]));
        for (channel, count) in shared.channels.iter().zip(case.messages) {
            (0..count).for_each(|_| waits.send(&channel[1], &mut parcel(0)).unwrap());
        }
        drop(waits);
        shared
    }

    fn waits(&self) -> Waits<'_, Fake> {
        Waits::new(&self.table, self.world.clone())
    }

    fn importance(&self) -> String {
        let importance = self.world.0.importance.lock().unwrap();
        let letter = |number| if importance[&Id(number)] == Normal { 'N' } else { 'b' };
        (0..self.threads.len() as u32).map(letter).collect()
    }

    /// How everything is once all the threads have ended. Nothing must be left of their waits.
    fn end(&self, case: &Case, said: &[String]) -> String {
        for (thread, importance) in self.threads.iter().zip(&case.importance) {
            assert!(thread.state.lock().wait.is_none());
            let id = thread.state.lock().id.unwrap();
            let now = self.world.0.importance.lock().unwrap()[&id];
            assert_eq!(now, *importance, "somebody still lends something: {said:?}");
            assert_eq!(Arc::strong_count(thread), 1, "something still remembers it: {said:?}");
        }
        assert!(self.table.buckets.iter().all(|bucket| bucket.lock().all().next().is_none()));
        let events = self.events.each_ref().map(|event| {
            let event = event.0.lock();
            assert!(event.line.first().is_none(), "somebody is still in line: {said:?}");
            u8::from(event.is_active)
        });
        let channels = self.channels.each_ref().map(|[end, _]| {
            let channel = end.channel.0.lock();
            channel.sides.each_ref().map(|side| {
                let lines = [&side.messages, &side.room, &side.closed];
                assert!(
                    lines.iter().all(|line| line.first().is_none()),
                    "somebody is still in line: {said:?}"
                );
                side.inbox.iter().map(number).filter(|number| *number > 0).collect::<Vec<_>>()
            })
        });
        let interrupted: Vec<_> =
            self.threads.iter().map(|thread| u8::from(thread.take_interruption())).collect();
        format!("{} | {events:?} {channels:?} {interrupted:?}", said.join(" | "))
    }
}

impl Actor<'_> {
    fn waiter(&self) -> &Thread {
        &self.shared.threads[self.number]
    }

    fn run(&mut self, place: usize, op: &Op) {
        operation();
        let shared = self.shared;
        let mut waits = shared.waits();
        let serial = (self.number * 10 + place + 1) as u32;
        let answer = match op {
            Op::Wait(mode, list, limit) => {
                let list = list.iter().filter_map(|what| self.element(*what)).collect();
                let can_wait = !matches!(limit, Limit::Now);
                let outcome = waits.begin(self.waiter(), *mode, entries(list), can_wait);
                self.finish(outcome, *limit)
            }
            Op::Send(channel, side) => {
                format!("{:?}", waits.send(&shared.channels[*channel][*side], &mut parcel(serial)))
            }
            Op::Forward(channel, side) => match self.questions.pop() {
                Some(question) => {
                    let mut message = parcel(serial);
                    message.front_mut().unwrap().reply = Some(Thing::Reply(question.clone()));
                    let result = waits.send(&shared.channels[*channel][*side], &mut message);
                    if result.is_err() {
                        self.questions.push(question);
                    }
                    format!("{result:?}")
                }
                None => "-".into(),
            },
            Op::Receive(channel, side, limit) => {
                let list = entries(vec![Element::Take(shared.channels[*channel][*side].clone())]);
                let outcome = waits.begin(self.waiter(), Mode::Any, list, !matches!(limit, Limit::Now));
                self.finish(outcome, *limit)
            }
            Op::PutBack(channel, side) => {
                if let Some(message) = self.last.take() {
                    message.replies().for_each(|_| _ = self.questions.pop());
                    waits.put_back(&shared.channels[*channel][*side], &mut Parcel::from([message]));
                }
                String::new()
            }
            Op::Call(channel, side, limit) => {
                let reply = Arc::new(Reply::new());
                let mut message = parcel(serial);
                message.front_mut().unwrap().reply = Some(Thing::Reply(reply.clone()));
                let end = &shared.channels[*channel][*side];
                let can_wait = !matches!(limit, Limit::Now);
                match waits.call(self.waiter(), end, &reply, &mut message, can_wait) {
                    Ok(outcome) => self.finish(outcome, *limit),
                    Err(e) => format!("{e:?}"),
                }
            }
            Op::Answer | Op::AnswerWithReply => match self.questions.pop() {
                Some(question) => {
                    let mut message = parcel(serial);
                    if matches!(op, Op::AnswerWithReply) {
                        message.front_mut().unwrap().reply = self.questions.pop().map(Thing::Reply);
                    }
                    let result = waits.answer(&question, &mut message);
                    let kept = message.pop_front().and_then(|message| message.reply);
                    self.questions.extend(kept.and_then(|kept| Fake::as_reply(&kept).cloned()));
                    format!("{result:?}")
                }
                None => "-".into(),
            },
            Op::Refuse => {
                self.questions.pop().iter().for_each(|question| waits.close_reply(question));
                String::new()
            }
            Op::Close(channel, side) => {
                let lost = waits.close(&shared.channels[*channel][*side]);
                let said =
                    format!("{:?}", lost.iter().map(number).filter(|number| *number > 0).collect::<Vec<_>>());
                lost.iter().flat_map(Message::replies).for_each(|reply| {
                    operation();
                    waits.close_reply(reply);
                });
                said
            }
            Op::Signal(event) => {
                waits.signal(&shared.events[*event]);
                String::new()
            }
            Op::Clear(event) => {
                waits.clear(&shared.events[*event]);
                String::new()
            }
            Op::Interrupt(thread) => {
                waits.interrupt(&shared.threads[*thread]);
                String::new()
            }
            Op::Write(place, value) => {
                shared.world.0.memory.lock().unwrap().insert(*place as u64, *value);
                String::new()
            }
            Op::Wake(place, limit, owner) => {
                format!("{}", waits.wake(word(*place as u64), *limit, self.owner(*owner)))
            }
            Op::Requeue(from, to, [wake, limit], owner) => {
                let (from, to) = (same(*from as u64, 0), word(*to as u64));
                format!("{:?}", waits.requeue(&from, to, *wake, *limit, self.owner(*owner)))
            }
        };
        self.said.push(answer);
    }

    fn owner(&self, owner: Owner) -> super::Owner<Fake> {
        match owner {
            Owner::Nobody => super::Owner::Thread(None),
            Owner::Thread(number) => super::Owner::Thread(Some(self.shared.threads[number].clone())),
            Owner::FirstWoken => super::Owner::FirstWoken,
        }
    }

    fn element(&self, what: What) -> Option<Element> {
        let end = |channel: usize, side: usize| self.shared.channels[channel][side].clone();
        Some(match what {
            What::Event(number) => on(&self.shared.events[number]),
            What::Message(channel, side) => Element::Message(end(channel, side)),
            What::Room(channel, side) => Element::Room(end(channel, side)),
            What::Closed(channel, side) => Element::Closed(end(channel, side)),
            What::GivenUp => Element::GivenUp(self.questions.last()?.clone()),
            What::Word(place, None) => same(place as u64, 0),
            What::One(place) => same(place as u64, 1),
            What::Word(place, Some(owner)) => same_with_owner(place as u64, 0, &self.shared.threads[owner]),
        })
    }

    /// Does what the kernel does while a thread waits.
    fn finish(&mut self, mut outcome: Option<Outcome>, limit: Limit) -> String {
        let mut can_time_out = matches!(limit, Limit::Any);
        let mut note = String::new();
        while outcome.is_none() {
            let otherwise = match park(can_time_out) {
                Reason::Woken => None,
                Reason::TimedOut => Some(Outcome::TimedOut),
                Reason::Forgotten => {
                    // Nothing else happens now, so this is how everything has to be.
                    note = format!(" {}", self.shared.importance());
                    Some(Outcome::TimedOut)
                }
            };
            can_time_out &= otherwise.is_none();
            operation();
            outcome = self.shared.waits().finish(self.waiter(), otherwise);
        }
        match outcome.unwrap() {
            Outcome::Message(message) => {
                self.questions.extend(message.replies().cloned());
                let said = format!("{}", number(&message));
                self.last = Some(message);
                said
            }
            other => format!("{other:?}{note}"),
        }
    }
}

/// Everything that can happen, with those places to give way.
fn all_of(case: &Case, grain: Grain, changes: u32) -> BTreeMap<String, Vec<interleavings::Choice>> {
    let job = |number: usize| -> Job<Shared> {
        Box::new(move |shared: &Shared| {
            let mut actor = Actor { shared, number, questions: vec![], last: None, said: vec![] };
            case.ops[number].iter().enumerate().for_each(|(place, op)| actor.run(place, op));
            // Nobody will answer the rest.
            for question in actor.questions {
                operation();
                shared.waits().close_reply(&question);
            }
            actor.said.join(",")
        })
    };
    let jobs: Vec<_> = (0..case.ops.len()).map(job).collect();
    outcomes(grain, changes, || Shared::new(case), &jobs, |shared, said| shared.end(case, said))
}

#[track_caller]
fn assert_atomic(case: &Case, changes: u32) {
    let mut found = all_of(case, Grain::Everything, changes);
    // Most need very few changes between whole operations, and there can be many orders.
    let mut expected = BTreeMap::new();
    for changes in 0..8 {
        expected = all_of(case, Grain::Operations, changes);
        found.retain(|outcome, _| !expected.contains_key(outcome));
        if found.is_empty() {
            return;
        }
    }
    panic!("{:#?}: {found:#?} are not in {:#?}", case.ops, expected.keys());
}

fn case<const N: usize>(ops: [&[Op]; N]) -> Case {
    let ops = ops.map(|ops| ops.to_vec()).to_vec();
    Case { importance: vec![Normal; N], ops, active: vec![], messages: [0; 2] }
}

fn any(list: &[What]) -> Op {
    Op::Wait(Mode::Any, list.to_vec(), Limit::Never)
}

fn any_until(list: &[What]) -> Op {
    Op::Wait(Mode::Any, list.to_vec(), Limit::Any)
}

fn all(list: &[What]) -> Op {
    Op::Wait(Mode::All, list.to_vec(), Limit::Never)
}

use self::Limit::{Any, Never, Now};
use self::Op::*;
use self::What::Event;

#[test]
fn an_event_is_not_lost_nor_given_twice() {
    assert_atomic(&case([&[any(&[Event(0)])], &[Signal(0)]]), 3);
    assert_atomic(&case([&[any(&[Event(0)])], &[any(&[Event(0)])], &[Signal(0), Signal(0)]]), 2);
    assert_atomic(&case([&[any(&[Event(0), Event(1)])], &[Signal(0)], &[Signal(1)]]), 2);
    assert_atomic(
        &case([&[any(&[Event(0), Event(1)])], &[any(&[Event(1), Event(0)])], &[Signal(0), Signal(1)]]),
        2,
    );
    // One gives up just when it was about to have it.
    assert_atomic(&case([&[any_until(&[Event(0)])], &[Signal(0)]]), 3);
    assert_atomic(&case([&[any_until(&[Event(0)])], &[any(&[Event(0)])], &[Signal(0)]]), 2);
    assert_atomic(&case([&[any_until(&[Event(0), Event(1)])], &[any(&[Event(1)])], &[Signal(1)]]), 2);
}

#[test]
fn looking_without_waiting_sees_everything_at_once() {
    let look = Op::Wait(Mode::Any, vec![Event(0), Event(1)], Now);
    let mut case = case([&[look], &[Signal(0), Clear(1)]]);
    case.active = vec![1];
    assert_atomic(&case, 3);
}

#[test]
fn everything_at_once_is_all_or_nothing() {
    let both = [Event(0), Event(1)];
    let other_way = [Event(1), Event(0)];
    assert_atomic(&case([&[all(&both)], &[Signal(0)], &[Signal(1)]]), 2);
    assert_atomic(&case([&[all(&both)], &[all(&other_way)], &[Signal(0), Signal(1)]]), 2);
    // Somebody takes one of them meanwhile, or it goes back.
    assert_atomic(&case([&[all(&both)], &[any(&[Event(0)])], &[Signal(0), Signal(1), Signal(0)]]), 2);
    assert_atomic(&case([&[all(&both)], &[Signal(0), Clear(0), Signal(1)]]), 3);
    let until = || Op::Wait(Mode::All, both.to_vec(), Any);
    assert_atomic(&case([&[until()], &[Signal(0), Signal(1)]]), 3);
    assert_atomic(&case([&[until()], &[Signal(0)]]), 3);
    assert_atomic(&case([&[until(), any(&[Event(0)])], &[Signal(0), Signal(1)]]), 2);
    // Things of all kinds, and some of them twice.
    let mut mixed = case([
        &[all(&[Event(2), What::Message(0, 0), Event(0), What::Room(0, 1), Event(2)])],
        &[all(&[What::Message(0, 0), Event(0)])],
        &[Send(0, 1), Signal(2), Signal(0)],
    ]);
    assert_atomic(&mixed, 1);
    mixed.active = vec![2];
    assert_atomic(&mixed, 1);
}

#[test]
fn an_interruption_is_for_one_wait() {
    let twice = [any(&[Event(0)]), any(&[Event(0)])];
    assert_atomic(&case([&twice, &[Interrupt(0)], &[Signal(0)]]), 2);
    assert_atomic(&case([&twice, &[Interrupt(0), Interrupt(0)]]), 3);
    assert_atomic(&case([&[any(&[Event(0), Event(1)])], &[Interrupt(0)], &[Signal(1)]]), 2);
    assert_atomic(&case([&[all(&[Event(0), Event(1)])], &[Interrupt(0)], &[Signal(1), Signal(0)]]), 2);
}

#[test]
fn a_message_is_not_lost_nor_received_twice() {
    let receive = |limit| Receive(0, 0, limit);
    assert_atomic(&case([&[receive(Never)], &[Send(0, 1)]]), 3);
    assert_atomic(&case([&[receive(Never)], &[receive(Never)], &[Send(0, 1), Send(0, 1)]]), 2);
    assert_atomic(&case([&[receive(Any)], &[receive(Never)], &[Send(0, 1)]]), 2);
    assert_atomic(&case([&[receive(Never)], &[any(&[What::Message(0, 0)])], &[Send(0, 1)]]), 2);
    assert_atomic(&case([&[receive(Never), PutBack(0, 0)], &[receive(Never)], &[Send(0, 1)]]), 2);
    // The other side is closed at the same time.
    assert_atomic(&case([&[receive(Never)], &[Send(0, 1), Close(0, 1)]]), 3);
    assert_atomic(&case([&[any(&[What::Closed(0, 0), Event(0)])], &[Close(0, 1)], &[Signal(0)]]), 2);
    assert_atomic(&case([&[Send(0, 1)], &[Close(0, 0)], &[any(&[What::Closed(0, 1)])]]), 2);
}

#[test]
fn who_waits_for_room_finds_it() {
    let room = [What::Room(0, 1)];
    let mut full = case([&[any(&room), Send(0, 1)], &[Receive(0, 0, Now)]]);
    full.messages = [MAX_QUEUED, 0];
    assert_atomic(&full, 3);
    let mut full = case([&[any(&room), Send(0, 1)], &[any(&room), Send(0, 1)], &[Receive(0, 0, Now)]]);
    full.messages = [MAX_QUEUED, 0];
    assert_atomic(&full, 1);
    let mut full = case([&[any(&room), Send(0, 1)], &[Close(0, 0)]]);
    full.messages = [MAX_QUEUED, 0];
    assert_atomic(&full, 3);
}

#[test]
fn a_call_ends_once() {
    let call = |limit| Call(0, 1, limit);
    let receive = Receive(0, 0, Never);
    assert_atomic(&case([&[call(Never)], &[receive.clone(), Answer]]), 3);
    assert_atomic(&case([&[call(Any)], &[receive.clone(), Answer]]), 3);
    assert_atomic(&case([&[call(Any), any_until(&[Event(0)])], &[receive.clone(), Answer], &[Signal(0)]]), 1);
    assert_atomic(&case([&[call(Never)], &[receive.clone(), Refuse]]), 3);
    assert_atomic(&case([&[call(Never)], &[receive.clone(), Answer], &[Interrupt(0)]]), 2);
    assert_atomic(&case([&[call(Never)], &[Close(0, 0)], &[Interrupt(0)]]), 2);
    // The server finds out that nobody waits for it any more.
    let watch = any(&[What::GivenUp, Event(0)]);
    assert_atomic(&case([&[call(Any)], &[receive.clone(), watch.clone(), Answer], &[Signal(0)]]), 1);
    assert_atomic(&case([&[call(Any)], &[receive, watch.clone(), watch, Answer]]), 2);
}

#[test]
fn a_loan_ends_with_the_wait() {
    let [n, b] = [Normal, Background];
    let call = |limit| Call(0, 1, limit);
    let receive = Receive(0, 0, Never);
    let loans = |importance: [_; 3], ops| Case {
        importance: importance.to_vec(),
        ops,
        active: vec![],
        messages: [0; 2],
    };
    // The work goes from one to another while the caller gives up.
    let ops = vec![vec![call(Any)], vec![receive.clone(), Forward(1, 1)], vec![Receive(1, 0, Never), Answer]];
    assert_atomic(&loans([n, b, b], ops), 2);
    // Now nobody works on it.
    let ops = vec![vec![call(Never)], vec![Receive(0, 0, Any), Forward(1, 1), any(&[Event(0)])]];
    assert_atomic(&Case { importance: vec![n, b], ops, active: vec![], messages: [0; 2] }, 2);
    let ops = vec![vec![call(Any)], vec![receive.clone(), PutBack(0, 0)], vec![receive.clone(), Answer]];
    assert_atomic(&loans([n, b, b], ops), 1);
    // Who works on it calls somebody else.
    let relay = vec![receive.clone(), Call(1, 1, Any), Answer];
    let ops = vec![vec![call(Any)], relay, vec![Receive(1, 0, Never), Answer]];
    assert_atomic(&loans([n, b, b], ops), 1);
    // Two callers.
    let ops = vec![vec![call(Any)], vec![call(Any)], vec![receive.clone(), receive, Answer, Answer]];
    assert_atomic(&loans([n, b, b], ops), 1);
}

#[test]
fn answers_that_carry_each_other_do_not_wait_for_each_other() {
    let server = [Receive(0, 0, Never), Receive(0, 0, Never), AnswerWithReply];
    let ops = [&[Call(0, 1, Any)][..], &[Call(0, 1, Any)], &server];
    let mut case = case(ops);
    assert_atomic(&case, 1);
    case.importance = vec![Normal, Background, Background];
    assert_atomic(&case, 1);
}

#[test]
fn a_change_in_a_word_is_not_missed() {
    let wait = |limit| Op::Wait(Mode::Any, vec![What::Word(0, None)], limit);
    let wake = |count| Wake(0, count, Owner::Nobody);
    assert_atomic(&case([&[wait(Never)], &[Write(0, 1), wake(1)]]), 3);
    assert_atomic(&case([&[wait(Never)], &[wait(Never)], &[Write(0, 1), wake(1), wake(1)]]), 2);
    assert_atomic(&case([&[wait(Any)], &[wait(Never)], &[wake(1)]]), 2);
    let several = || any(&[What::Word(0, None), What::Word(1, None), What::Word(0, None)]);
    assert_atomic(&case([&[several()], &[several()], &[wake(1), Wake(1, 1, Owner::Nobody)]]), 1);
}

#[test]
fn nobody_is_lost_between_two_words() {
    let wait = |place, limit| Op::Wait(Mode::Any, vec![What::Word(place, None)], limit);
    let requeue = |from, to, counts| Requeue(from, to, counts, Owner::Nobody);
    let wake = |place| Wake(place, 1, Owner::Nobody);
    assert_atomic(&case([&[wait(0, Any)], &[requeue(0, 1, [0, 1])], &[wake(1)]]), 3);
    assert_atomic(&case([&[wait(0, Any), wait(0, Any)], &[requeue(0, 1, [0, 1]), wake(1)]]), 3);
    assert_atomic(&case([&[wait(0, Never)], &[wait(0, Any)], &[requeue(0, 1, [1, 1]), wake(1)]]), 2);
    // Those that came after the word changed do not go.
    let after = Op::Wait(Mode::Any, vec![What::One(0)], Any);
    assert_atomic(&case([&[Write(0, 1), after], &[requeue(0, 1, [0, 1])]]), 3);
    // Both ways at once, and through a third one.
    assert_atomic(&case([&[wait(0, Any)], &[requeue(0, 1, [0, 1])], &[requeue(1, 0, [0, 1])]]), 3);
    let there = [requeue(0, 1, [0, 1]), requeue(1, 2, [0, 1])];
    assert_atomic(&case([&[wait(0, Any)], &there, &[wake(2)]]), 2);
}

#[test]
fn the_owner_of_a_word_is_important_while_somebody_waits() {
    let [n, b] = [Normal, Background];
    let wait = |place, owner, limit| Op::Wait(Mode::Any, vec![What::Word(place, Some(owner))], limit);
    let chain = |importance: [_; 3], ops| Case {
        importance: importance.to_vec(),
        ops,
        active: vec![],
        messages: [0; 2],
    };
    // 0 waits for 1, which waits for 2.
    let ops = vec![vec![wait(0, 1, Any)], vec![wait(1, 2, Any)], vec![Wake(1, 1, Owner::Nobody)]];
    assert_atomic(&chain([n, b, b], ops), 2);
    let ops = vec![vec![wait(0, 1, Any)], vec![wait(1, 2, Any)], vec![Wake(0, 0, Owner::Thread(2))]];
    assert_atomic(&chain([n, b, b], ops), 2);
    // In a ring.
    let ops = vec![vec![wait(0, 1, Any)], vec![wait(1, 2, Any)], vec![wait(2, 1, Any)]];
    assert_atomic(&chain([n, b, b], ops), 2);
    // The one that wakes up is the next owner, for those that move too.
    let first = vec![wait(0, 2, Any), Wake(1, 1, Owner::FirstWoken)];
    let ops = vec![first.clone(), first, vec![Requeue(0, 1, [1, 1], Owner::FirstWoken)]];
    assert_atomic(&chain([b, n, b], ops), 1);
}

/// Each one is right, but both cannot be.
#[test]
fn two_channels_do_not_get_inside_each_other_at_once() {
    let setup = || Shared::new(&case([&[], &[]]));
    let job = |cpu: usize| -> Job<Shared> {
        Box::new(move |shared| {
            let [this, other] = [&shared.channels[cpu], &shared.channels[1 - cpu]];
            format!("{:?}", shared.waits().send(&this[0], &mut carrying(&[&other[1]])))
        })
    };
    // What each one had was put back when the other one had sent its own.
    let late: Job<Shared> = Box::new(|shared| {
        let mut waits = shared.waits();
        let [one, other] = &shared.channels;
        waits.put_back(&one[1], &mut carrying(&[&other[1]]));
        String::new()
    });
    let found = outcomes(Grain::Everything, 3, setup, &[job(0), job(1)], |shared, said| {
        let inboxes = shared.channels.each_ref().map(|[end, _]| end.channel.0.lock().sides[1].inbox.len());
        format!("{} {inboxes:?}", said.join(" "))
    });
    assert_eq!(
        found.into_keys().collect::<Vec<_>>(),
        ["Err(Nested) Ok(()) [0, 1]", "Ok(()) Err(Nested) [1, 0]"]
    );
    let found = outcomes(Grain::Everything, 3, setup, &[late, job(1)], |shared, _| {
        let inboxes = shared.channels.each_ref().map(|[end, _]| end.channel.0.lock().sides[1].inbox.len());
        format!("{inboxes:?}")
    });
    assert_eq!(found.into_keys().collect::<Vec<_>>(), ["[0, 1]", "[1, 0]"]);
}

/// With a single lock for everything, sixteen CPUs were slower than one, and nobody found out until it
/// ran on the Lenovo (docs/adr/0009).
#[test]
fn threads_that_wait_for_different_things_do_not_slow_each_other_down() {
    let setup = || Shared::new(&case([&[], &[], &[], &[]]));
    // Each one is a CPU with two threads, which only have to do with each other.
    let job = |cpu: usize| -> Job<Shared> {
        Box::new(move |shared| {
            let mut waits = shared.waits();
            let [one, other] = [0, 1].map(|thread| &shared.threads[cpu * 2 + thread]);
            let event = &shared.events[cpu];
            assert!(waits.begin(one, Mode::Any, entries(vec![on(event)]), true).is_none());
            waits.signal(event);
            assert!(waits.finish(one, None).is_some());

            let [server, client] = &shared.channels[cpu];
            let list = entries(vec![Element::Take(server.clone())]);
            assert!(waits.begin(one, Mode::Any, list, true).is_none());
            let reply = Arc::new(Reply::new());
            let mut question = parcel(1);
            question.front_mut().unwrap().reply = Some(Thing::Reply(reply.clone()));
            assert!(waits.call(other, client, &reply, &mut question, true).unwrap().is_none());
            assert!(waits.finish(one, None).is_some());
            waits.answer(&reply, &mut parcel(2)).unwrap();
            assert!(waits.finish(other, None).is_some());

            let place = cpu as u64;
            let list = entries(vec![same_with_owner(place, 0, other)]);
            assert!(waits.begin(one, Mode::Any, list, true).is_none());
            assert_eq!(waits.wake(word(place), 1, super::Owner::FirstWoken), 1);
            assert!(waits.finish(one, None).is_some());
            format!("{}", interleavings::shared_locks())
        })
    };
    let found = outcomes(Grain::Everything, 0, setup, &[job(0), job(1)], |_, said| said.join(" "));
    assert_eq!(found.into_keys().collect::<Vec<_>>(), ["0 0"], "both have used the same locks");
}
