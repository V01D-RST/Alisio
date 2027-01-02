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

//! What threads wait for, and who makes them wait: events, messages, answers, and changes in
//! memory (docs/adr/0007).
//!
//! This only decides. The kernel blocks the threads and wakes them up, and it always looks at
//! [`Waits::finish`] before it believes that a wait is over.
//!
//! Whoever waits keeps what it waits for alive. Nothing that has to do something more when it is
//! dropped is dropped here: messages, and what they carry, go back to the caller.
//!
//! # Locks
//!
//! Threads that wait for different things must not slow each other down, so everything has its own
//! lock (docs/adr/0009): each event, channel and reply, each group of words, and each thread. A thread
//! enters the lines of what it waits for one by one. Whoever has something for it takes it out of
//! that line, and ends its wait if nobody else did before: only one can, because of the lock of the
//! thread. It leaves the rest of the lines by itself when it wakes up. Until then, whoever finds it
//! there takes it out, and goes on with the next one.
//!
//! They are always taken in this order: channels, replies, events, groups of words, threads, and loans.
//! Those of the same kind, by their address. The memory allocator and the threads of the kernel come
//! after all of them. Before any other, only to put a side of a channel in a message, there is one for
//! the whole system: two of them could be right one by one, and wrong together.
//!
//! Programs decide how many threads wait and for how many things. So nothing goes through a line
//! looking for somebody: whoever is the first has what it wanted, or goes away.

mod line;
mod loans;
#[cfg(test)]
mod tests;
mod words;

use alloc::collections::LinkedList;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alisio_abi::program::{MAX_CONDITIONS, MAX_QUEUED, Rights};

use crate::locks::{Exclusive, Guard, Key, Locks, Shared};
use crate::scheduler::Importance;
use line::{Line, Links, Spot};
use loans::{Credit, Debt, Loans};
pub use words::{BUCKETS, Bucket, Table};

/// What the kernel does for this.
pub trait World: Locks {
    /// What a message can carry.
    type Object: Send;
    /// Which thread it is.
    type Thread: Copy + Send + Sync;

    /// The reply that an object is, if it is one.
    fn as_reply(object: &Self::Object) -> Option<&Arc<Reply<Self>>>;
    /// The side of a channel that an object is, if it is one.
    fn as_end(object: &Self::Object) -> Option<&End<Self>>;
    /// What a word has now.
    fn read(&self, word: Word, place: u64, size: WordSize) -> u64;
    /// It must look at [`Waits::finish`]. This can be with something locked.
    fn wake(&mut self, thread: Self::Thread);
    /// The same.
    fn set_importance(&mut self, thread: Self::Thread, importance: Importance);
    /// Runs something whose memory is not of whoever waits: others may still need it when that one has
    /// gone.
    fn reserve_for_all<R>(&self, job: impl FnOnce() -> R) -> R {
        job()
    }
}

pub struct Message<W: World> {
    pub bytes: Vec<u8>,
    pub objects: Vec<(W::Object, Rights)>,
    /// If the sender waits for an answer.
    pub reply: Option<W::Object>,
}

impl<W: World> fmt::Debug for Message<W> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self { bytes, objects, .. } = self;
        write!(f, "a message with {bytes:?} and {} objects", objects.len())
    }
}

impl<W: World> Message<W> {
    fn replies(&self) -> impl Iterator<Item = &Arc<Reply<W>>> {
        self.objects.iter().map(|(object, _)| object).chain(&self.reply).filter_map(W::as_reply)
    }

    fn ends(&self) -> impl Iterator<Item = &End<W>> {
        self.objects.iter().filter_map(|(object, _)| W::as_end(object))
    }
}

/// How many messages, and sides of channels in them, can be looked at to know whether one would be inside
/// itself.
const MOST_NESTED: usize = 1024;

/// One message, or none if somebody has taken it. As a list, it goes into a queue without using
/// any memory.
pub type Parcel<W> = LinkedList<Message<W>>;

/// A thread, for all that has to do with waiting.
pub struct Waiter<W: World> {
    /// The importance that it has without anybody's help.
    own: Importance,
    state: W::Lock<WaiterState<W>>,
    /// The next wait must end at once. The thread can take it without locking anything.
    is_interrupted: AtomicBool,
    /// Only if it is in the background.
    credit: Shared<Credit<W>>,
}

struct WaiterState<W: World> {
    /// While it exists.
    id: Option<W::Thread>,
    /// Until [`Waits::finish`].
    wait: Option<Arc<Wait<W>>>,
    status: Status<W>,
}

/// How the current wait is.
enum Status<W: World> {
    Pending,
    /// Somebody has an outcome for it, and is about to say it.
    Chosen,
    Over(Outcome<W>),
}

impl<W: World> WaiterState<W> {
    /// Whether that wait is the current one, and nothing has ended it.
    fn is_pending(&self, wait: &Arc<Wait<W>>) -> bool {
        self.wait.as_ref().is_some_and(|current| Arc::ptr_eq(current, wait))
            && matches!(self.status, Status::Pending)
    }
}

impl<W: World> Waiter<W> {
    pub fn new(importance: Importance) -> Self {
        let state = WaiterState { id: None, wait: None, status: Status::Pending };
        Self {
            own: importance,
            state: Exclusive::new(state),
            is_interrupted: AtomicBool::new(false),
            credit: Shared::new(Credit::new()),
        }
    }

    /// Whether somebody interrupted this thread, which is not waiting. The next wait will not know.
    pub fn take_interruption(&self) -> bool {
        // Most times there is nothing, and looking is cheaper.
        self.is_interrupted.load(Ordering::Relaxed) && self.is_interrupted.swap(false, Ordering::Acquire)
    }

    /// From here on, this can end that wait. It does not start if somebody had interrupted it.
    fn start(&self, wait: &Arc<Wait<W>>) -> bool {
        let mut state = self.state.lock();
        assert!(state.wait.is_none(), "it was waiting");
        let can = !self.take_interruption();
        if can {
            state.wait = Some(wait.clone());
        }
        can
    }
}

/// Everything that a thread waits for at once.
struct Wait<W: World> {
    waiter: Arc<Waiter<W>>,
    mode: Mode,
    entries: Vec<Entry<W>>,
    /// To lock everything at once, if the mode is [`Mode::All`]: an entry for each lock, in order.
    locks: Vec<u8>,
}

/// An element in the list of a thread, with its place in the line of those that wait for it.
pub struct Entry<W: World> {
    element: Element<W>,
    /// If the mode is [`Mode::All`], only one of the elements is in its line: any that is missing.
    /// Others only add them with the lock of the thread, and if it is still waiting.
    links: Shared<Links<W>>,
    /// If it waits for a word, where that is. It can change, with the locks of the old and the new
    /// place.
    bucket: AtomicUsize,
    /// Which of [`Wait::locks`] is that of this element.
    lock: u8,
}

impl<W: World> From<Element<W>> for Entry<W> {
    fn from(element: Element<W>) -> Self {
        Self { element, links: Shared::new(Links::new()), bucket: AtomicUsize::new(0), lock: 0 }
    }
}

impl<W: World> Wait<W> {
    fn new(waiter: Arc<Waiter<W>>, mode: Mode, mut entries: Vec<Entry<W>>) -> Self {
        let mut locks = Vec::new();
        if mode == Mode::All {
            assert!(entries.len() <= MAX_CONDITIONS, "there are too many");
            let mut order: Vec<_> = (0..entries.len() as u8).collect();
            order.sort_unstable_by_key(|index| entries[usize::from(*index)].element.lock_order());
            for index in order {
                let place = entries[usize::from(index)].element.lock_order();
                if locks.last().is_none_or(|last| entries[usize::from(*last)].element.lock_order() != place) {
                    locks.push(index);
                }
                entries[usize::from(index)].lock = locks.len() as u8 - 1;
            }
        }
        Self { waiter, mode, entries, locks }
    }

    /// Whether there is somebody in particular who makes it wait.
    fn is_for_one(&self) -> bool {
        self.entries.len() == 1
    }

    /// Ends it, unless something else did. Returns which thread has to be woken up.
    fn end(self: &Arc<Self>, outcome: Outcome<W>) -> Option<W::Thread> {
        let mut state = self.waiter.state.lock();
        if !state.is_pending(self) {
            return None;
        }
        state.status = Status::Over(outcome);
        state.id
    }

    /// The same, when the outcome still needs something from here. [`Self::conclude`] must follow.
    fn choose(self: &Arc<Self>) -> bool {
        let mut state = self.waiter.state.lock();
        let can = state.is_pending(self);
        if can {
            state.status = Status::Chosen;
        }
        can
    }

    fn conclude(&self, outcome: Outcome<W>) -> Option<W::Thread> {
        let mut state = self.waiter.state.lock();
        state.status = Status::Over(outcome);
        state.id
    }
}

/// Something that can be active. It is what events are, and how others know that something ended.
pub struct Notice<W: World>(W::Lock<NoticeState<W>>);

struct NoticeState<W: World> {
    key: Key,
    is_active: bool,
    /// By itself, for the first one that receives it.
    clears: bool,
    line: Line<W>,
}

impl<W: World> Notice<W> {
    pub fn new(clears: bool) -> Self {
        Self(Exclusive::new(NoticeState { key: Key::new(), is_active: false, clears, line: Line::new() }))
    }
}

struct Channel<W: World>(W::Lock<ChannelState<W>>);

struct ChannelState<W: World> {
    key: Key,
    sides: [Side<W>; 2],
}

struct Side<W: World> {
    is_open: bool,
    /// What it can receive.
    inbox: LinkedList<Message<W>>,
    /// Who waits, on this side, for a message, for room, or for the other one to be closed.
    messages: Line<W>,
    room: Line<W>,
    closed: Line<W>,
}

impl<W: World> Side<W> {
    const fn new() -> Self {
        let inbox = LinkedList::new();
        Self { is_open: true, inbox, messages: Line::new(), room: Line::new(), closed: Line::new() }
    }

    /// Whether it can receive another message.
    fn check_room(&self) -> Result<(), SendError> {
        match self.is_open {
            false => Err(SendError::Closed),
            true if self.inbox.len() >= MAX_QUEUED => Err(SendError::Full),
            true => Ok(()),
        }
    }
}

/// One of the two sides of a channel. The side is open until [`Waits::close`], and not while
/// there is one of these.
pub struct End<W: World> {
    channel: Arc<Channel<W>>,
    side: usize,
}

impl<W: World> Clone for End<W> {
    fn clone(&self) -> Self {
        Self { channel: self.channel.clone(), side: self.side }
    }
}

impl<W: World> End<W> {
    /// The two sides of a new channel.
    pub fn pair() -> [Self; 2] {
        let sides = [Side::new(), Side::new()];
        let channel = Arc::new(Channel(Exclusive::new(ChannelState { key: Key::new(), sides })));
        [0, 1].map(|side| Self { channel: channel.clone(), side })
    }

    pub fn is_same_channel(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.channel, &other.channel)
    }

    fn other(&self) -> Self {
        Self { channel: self.channel.clone(), side: 1 - self.side }
    }
}

/// The answer that somebody waits for. It only comes once.
pub struct Reply<W: World>(W::Lock<ReplyState<W>>);

struct ReplyState<W: World> {
    key: Key,
    /// What the caller is waiting with, until it stops. It lends its importance to who is working on
    /// this.
    caller: Option<Arc<Wait<W>>>,
    debt: Debt<W>,
    /// Who waits for the caller to give up.
    given_up: Line<W>,
}

impl<W: World> Reply<W> {
    pub fn new() -> Self {
        let state = ReplyState { key: Key::new(), caller: None, debt: Debt::new(), given_up: Line::new() };
        Self(Exclusive::new(state))
    }
}

impl<W: World> Default for Reply<W> {
    fn default() -> Self {
        Self::new()
    }
}

/// Some bytes of memory that programs share. They can see it at different addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Word {
    /// Never reused.
    pub memory: u64,
    pub offset: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordSize {
    One = 1,
    Two = 2,
    Four = 4,
    Eight = 8,
}

/// Something to wait for.
pub enum Element<W: World> {
    /// It is active.
    Notice(Arc<Notice<W>>),
    /// There is a message on this side, or there will never be one.
    Message(End<W>),
    /// The same, but it takes the message. It has to be the only one.
    Take(End<W>),
    /// The other side has room for a message, or is closed.
    Room(End<W>),
    /// The other side is closed.
    Closed(End<W>),
    /// Whoever called does not wait for this any more.
    GivenUp(Arc<Reply<W>>),
    /// The answer to a call. Only [`Waits::call`] can wait for it.
    Answer(Arc<Reply<W>>),
    /// The word had something else than `value`, or [`Waits::wake`]. If this is the only element,
    /// `owner` is who makes everybody wait there. It cannot be with [`Mode::All`].
    Same { word: Word, place: u64, size: WordSize, value: u64, owner: Option<Arc<Waiter<W>>> },
}

impl<W: World> Element<W> {
    /// Several locks are taken in this order.
    fn lock_order(&self) -> (u8, usize) {
        match self {
            Self::Message(end) | Self::Room(end) | Self::Closed(end) => (0, Arc::as_ptr(&end.channel).addr()),
            Self::GivenUp(reply) => (1, Arc::as_ptr(reply).addr()),
            Self::Notice(notice) => (2, Arc::as_ptr(notice).addr()),
            Self::Take(_) | Self::Answer(_) | Self::Same { .. } => panic!("it cannot wait for this and more"),
        }
    }
}

/// What an element waits for, locked.
enum Held<'a, W: World + 'a> {
    Notice(Guard<'a, W, NoticeState<W>>),
    Channel(Guard<'a, W, ChannelState<W>>),
    Reply(Guard<'a, W, ReplyState<W>>),
}

impl<'a, W: World> Held<'a, W> {
    fn new(element: &'a Element<W>) -> Self {
        match element {
            Element::Notice(notice) => Self::Notice(notice.0.lock()),
            Element::Message(end) | Element::Take(end) | Element::Room(end) | Element::Closed(end) => {
                Self::Channel(end.channel.0.lock())
            }
            Element::GivenUp(reply) | Element::Answer(reply) => Self::Reply(reply.0.lock()),
            Element::Same { .. } => panic!("words have their own way"),
        }
    }

    /// Whether there is any reason not to wait for that, which must be this.
    fn is_ready(&self, element: &Element<W>) -> bool {
        match (element, self) {
            (Element::Notice(_), Self::Notice(notice)) => notice.is_active,
            (Element::Message(end) | Element::Take(end), Self::Channel(channel)) => {
                !channel.sides[end.side].inbox.is_empty() || !channel.sides[1 - end.side].is_open
            }
            (Element::Room(end), Self::Channel(channel)) => {
                channel.sides[1 - end.side].check_room() != Err(SendError::Full)
            }
            (Element::Closed(end), Self::Channel(channel)) => !channel.sides[1 - end.side].is_open,
            (Element::GivenUp(_), Self::Reply(reply)) => reply.caller.is_none(),
            _ => panic!("it is something else"),
        }
    }

    /// Where threads are while they wait for that.
    fn line(&mut self, element: &Element<W>) -> (&mut Key, &mut Line<W>) {
        match (element, self) {
            (Element::Notice(_), Self::Notice(notice)) => {
                let notice = &mut **notice;
                (&mut notice.key, &mut notice.line)
            }
            (Element::GivenUp(_), Self::Reply(reply)) => {
                let reply = &mut **reply;
                (&mut reply.key, &mut reply.given_up)
            }
            (element, Self::Channel(channel)) => {
                let channel = &mut **channel;
                let line = match element {
                    Element::Message(end) | Element::Take(end) => &mut channel.sides[end.side].messages,
                    Element::Room(end) => &mut channel.sides[end.side].room,
                    Element::Closed(end) => &mut channel.sides[end.side].closed,
                    _ => panic!("it is something else"),
                };
                (&mut channel.key, line)
            }
            _ => panic!("it is something else"),
        }
    }

    fn add(&mut self, spot: Spot<W>) {
        let wait = spot.wait.clone();
        let (key, line) = self.line(&wait.entries[spot.index].element);
        line.add(key, spot);
    }

    fn remove(&mut self, spot: &Spot<W>) {
        let (key, line) = self.line(&spot.entry().element);
        line.remove(key, spot);
    }

    /// Somebody has seen that it is ready.
    fn consume(&mut self) {
        if let Self::Notice(notice) = self {
            notice.is_active &= !notice.clears;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The first of the list that is ready ends the wait, and only that one is taken.
    Any,
    /// They must all be ready at the same instant. Until then, none is taken.
    All,
}

/// How a wait ended.
pub enum Outcome<W: World> {
    /// With the position in the list of what was ready.
    Ready(usize),
    /// What it waited for was this.
    Message(Message<W>),
    /// There will not be a message, or an answer.
    Closed,
    Interrupted,
    TimedOut,
}

impl<W: World> fmt::Debug for Outcome<W> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Ready(index) => write!(f, "{index} is ready"),
            Self::Message(message) => message.fmt(f),
            Self::Closed => f.write_str("closed"),
            Self::Interrupted => f.write_str("interrupted"),
            Self::TimedOut => f.write_str("timed out"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    Full,
    Closed,
    /// A side of a channel would be inside itself, or there are too many inside others to know.
    Nested,
}

/// The word does not have that value any more.
#[derive(Debug, PartialEq, Eq)]
pub struct Changed;

/// Who makes wait those that wait for a word, from now on.
pub enum Owner<W: World> {
    Thread(Option<Arc<Waiter<W>>>),
    /// The first one that this wakes up.
    FirstWoken,
}

impl<W: World> Owner<W> {
    fn known(self, first_woken: Option<Arc<Waiter<W>>>) -> Option<Arc<Waiter<W>>> {
        match self {
            Self::Thread(owner) => owner,
            Self::FirstWoken => first_woken,
        }
    }
}

/// Something that starts or ends waits. Each CPU makes its own.
pub struct Waits<'a, W: World> {
    table: &'a Table<W>,
    pub world: W,
}

impl<'a, W: World> Waits<'a, W> {
    /// Those that wait for the same word, and those that lend something to each other, must always
    /// use the same table.
    pub fn new(table: &'a Table<W>, world: W) -> Self {
        Self { table, world }
    }

    fn loans(&mut self) -> Loans<'_, W> {
        Loans { lock: &self.table.loans, world: &mut self.world }
    }

    /// The thread exists, with its own importance.
    pub fn start(&mut self, waiter: &Waiter<W>, id: W::Thread) {
        waiter.state.lock().id = Some(id);
        if waiter.own == Importance::Background {
            self.loans().start(waiter, id);
        }
    }

    /// The thread is about to end.
    pub fn end(&mut self, waiter: &Waiter<W>) {
        waiter.state.lock().id = None;
        if waiter.own == Importance::Background {
            self.loans().end(waiter);
        }
    }

    /// Starts to wait, unless there is an outcome at once. If `can_wait` is false, there always is.
    /// It must not be waiting for anything else. This uses memory for the list.
    pub fn begin(
        &mut self,
        waiter: &Arc<Waiter<W>>,
        mode: Mode,
        list: Vec<Entry<W>>,
        can_wait: bool,
    ) -> Option<Outcome<W>> {
        let wait = Arc::new(Wait::new(waiter.clone(), mode, list));
        if !waiter.start(&wait) {
            return Some(Outcome::Interrupted);
        }
        let is_over = match mode {
            Mode::Any => {
                // If there are several, it must be in all the lines at some instant. Otherwise one
                // could be ready before this looks at it, and another one only after.
                let enters = can_wait || wait.entries.len() > 1;
                (0..wait.entries.len()).any(|index| self.try_one(&wait, index, enters))
            }
            Mode::All => self.try_all(&wait, can_wait).is_some(),
        };
        if is_over || !can_wait { self.finish(waiter, Some(Outcome::TimedOut)) } else { None }
    }

    /// Looks at one of the elements, for the thread itself: takes it if it is ready, or else enters
    /// its line. Returns whether the wait is over.
    fn try_one(&mut self, wait: &Arc<Wait<W>>, index: usize, enters: bool) -> bool {
        let element = &wait.entries[index].element;
        if let Element::Same { .. } = element {
            return self.try_word(wait, index, enters);
        }
        let mut held = Held::new(element);
        if !held.is_ready(element) {
            if enters {
                held.add(Spot { wait: wait.clone(), index });
            }
            return false;
        }
        self.give(&mut held, wait, index);
        if let Element::Take(end) = element {
            self.settle(&Element::Room(end.other()), held);
        }
        true
    }

    /// Takes everything if it is all ready. Otherwise, it enters the line of something that is not.
    /// Returns who has to be woken up, if the wait is over because of this.
    fn try_all(&mut self, wait: &Arc<Wait<W>>, enters: bool) -> Option<W::Thread> {
        let mut held: [_; MAX_CONDITIONS] = [const { None }; MAX_CONDITIONS];
        for (place, index) in held.iter_mut().zip(&wait.locks) {
            *place = Some(Held::new(&wait.entries[usize::from(*index)].element));
        }
        fn of<'b, 'a, W: World>(
            held: &'b mut [Option<Held<'a, W>>],
            entry: &Entry<W>,
        ) -> &'b mut Held<'a, W> {
            held[usize::from(entry.lock)].as_mut().expect("all are locked")
        }
        let is_missing = |entry: &Entry<W>| !of(&mut held, entry).is_ready(&entry.element);
        if let Some(index) = wait.entries.iter().position(is_missing) {
            let state = wait.waiter.state.lock();
            // If it is over, the thread may have already left.
            if enters && state.is_pending(wait) {
                of(&mut held, &wait.entries[index]).add(Spot { wait: wait.clone(), index });
            }
            return None;
        }
        let id = wait.end(Outcome::Ready(0))?;
        wait.entries.iter().for_each(|entry| of(&mut held, entry).consume());
        Some(id)
    }

    /// Ends a wait with one of its elements, which is ready, unless it was over. Then nothing changes.
    /// Returns who has to be woken up.
    fn give(&mut self, held: &mut Held<W>, wait: &Arc<Wait<W>>, index: usize) -> Option<W::Thread> {
        let (Element::Take(end), Held::Channel(channel)) = (&wait.entries[index].element, &mut *held) else {
            let id = wait.end(Outcome::Ready(index))?;
            held.consume();
            return Some(id);
        };
        if !wait.choose() {
            return None;
        }
        let Some(message) = channel.sides[end.side].inbox.pop_front() else {
            return wait.conclude(Outcome::Closed);
        };
        // Before it can do anything with them.
        message.replies().for_each(|reply| self.set_holder(reply, Some(&wait.waiter)));
        wait.conclude(Outcome::Message(message))
    }

    /// Something may be ready, and is locked: ends the waits that were only missing that. If somebody
    /// gets a message here, there were none before, so that does not make room for more.
    fn settle<'b>(&mut self, element: &'b Element<W>, mut held: Held<'b, W>) {
        while held.is_ready(element)
            && let Some(spot) = held.line(element).1.first().cloned()
        {
            held.remove(&spot);
            let woken = match spot.wait.mode {
                Mode::Any => self.give(&mut held, &spot.wait, spot.index),
                Mode::All => {
                    // It needs all the locks, in their order. Meanwhile it is in no line, but this
                    // will not forget it.
                    drop(held);
                    let woken = self.try_all(&spot.wait, true);
                    held = Held::new(element);
                    woken
                }
            };
            woken.into_iter().for_each(|id| self.world.wake(id));
        }
    }

    /// How a wait ended, if it did. If it did not, it can end now. If it does not even then, somebody
    /// is ending it, and will wake up the thread at once.
    pub fn finish(&mut self, waiter: &Arc<Waiter<W>>, otherwise: Option<Outcome<W>>) -> Option<Outcome<W>> {
        let mut state = waiter.state.lock();
        let outcome = match core::mem::replace(&mut state.status, Status::Pending) {
            Status::Over(outcome) => Some(outcome),
            Status::Pending => otherwise.filter(|_| state.wait.is_some()),
            Status::Chosen => {
                state.status = Status::Chosen;
                None
            }
        };
        let wait = outcome.as_ref().and_then(|_| state.wait.take());
        drop(state);
        wait.iter().for_each(|wait| self.leave(wait));
        outcome
    }

    /// Takes a wait that is over out of the lines where it still is.
    fn leave(&mut self, wait: &Arc<Wait<W>>) {
        for (index, entry) in wait.entries.iter().enumerate() {
            let spot = || Spot { wait: wait.clone(), index };
            match &entry.element {
                Element::Answer(reply) => _ = self.hang_up(reply),
                Element::Same { .. } => self.leave_word(&spot()),
                element => {
                    W::pause();
                    // Most times, whoever ended the wait took it out. Nobody can add it again.
                    if entry.links.is_free() {
                        continue;
                    }
                    let mut held = Held::new(element);
                    if !entry.links.is_free() {
                        held.remove(&spot());
                    }
                }
            }
        }
    }

    /// Ends the wait of a thread or, if it is not waiting, the next one.
    pub fn interrupt(&mut self, waiter: &Waiter<W>) {
        let mut state = waiter.state.lock();
        if state.wait.is_some() && matches!(state.status, Status::Pending) {
            state.status = Status::Over(Outcome::Interrupted);
            let id = state.id;
            drop(state);
            id.into_iter().for_each(|id| self.world.wake(id));
        } else {
            waiter.is_interrupted.store(true, Ordering::Release);
        }
    }

    pub fn signal(&mut self, notice: &Arc<Notice<W>>) {
        let element = Element::Notice(notice.clone());
        let mut state = notice.0.lock();
        state.is_active = true;
        self.settle(&element, Held::Notice(state));
    }

    pub fn clear(&mut self, notice: &Notice<W>) {
        notice.0.lock().is_active = false;
    }

    /// Makes sure that `end` will not be inside itself once it has that message, because then nobody
    /// could ever receive it, nor see it go away. It is so until this lock is released.
    fn check_nesting(&self, end: &End<W>, parcel: &Parcel<W>) -> Result<Option<Guard<'a, W, ()>>, SendError> {
        let mut inside: Vec<_> = parcel.iter().flat_map(Message::ends).cloned().collect();
        if inside.is_empty() {
            return Ok(None);
        }
        let guard = self.table.nesting.lock();
        // Others can take messages out meanwhile, but not put more channels in.
        let mut left = MOST_NESTED;
        while let Some(next) = inside.pop() {
            if next.side == end.side && next.is_same_channel(end) {
                return Err(SendError::Nested);
            }
            let channel = next.channel.0.lock();
            let inbox = &channel.sides[next.side].inbox;
            let ends = inbox.iter().flat_map(Message::ends).count();
            left = left.checked_sub(inbox.len() + ends).ok_or(SendError::Nested)?;
            inside.extend(inbox.iter().flat_map(Message::ends).cloned());
        }
        Ok(Some(guard))
    }

    /// Sends a message to the other side. If it cannot, it is still in the parcel.
    pub fn send(&mut self, end: &End<W>, parcel: &mut Parcel<W>) -> Result<(), SendError> {
        let _nesting = self.check_nesting(&end.other(), parcel)?;
        let element = Element::Message(end.other());
        let mut channel = end.channel.0.lock();
        let other = &mut channel.sides[1 - end.side];
        other.check_room()?;
        // Nobody works on them until somebody receives this.
        parcel.iter().flat_map(Message::replies).for_each(|reply| self.set_holder(reply, None));
        other.inbox.append(parcel);
        self.settle(&element, Held::Channel(channel));
        Ok(())
    }

    /// As if whoever received a message never had. It is the next one again. If it cannot be there any
    /// more, because of the channels that it has, it is still in the parcel.
    pub fn put_back(&mut self, end: &End<W>, parcel: &mut Parcel<W>) {
        let Ok(_nesting) = self.check_nesting(end, parcel) else { return };
        parcel.iter().flat_map(Message::replies).for_each(|reply| self.set_holder(reply, None));
        let element = Element::Message(end.clone());
        let mut channel = end.channel.0.lock();
        let inbox = &mut channel.sides[end.side].inbox;
        parcel.append(inbox);
        core::mem::swap(parcel, inbox);
        self.settle(&element, Held::Channel(channel));
    }

    /// Sends a message and waits for `reply`, which the message must have. If there is an outcome
    /// at once, nothing was sent.
    pub fn call(
        &mut self,
        waiter: &Arc<Waiter<W>>,
        end: &End<W>,
        reply: &Arc<Reply<W>>,
        parcel: &mut Parcel<W>,
        can_wait: bool,
    ) -> Result<Option<Outcome<W>>, SendError> {
        if waiter.take_interruption() {
            return Ok(Some(Outcome::Interrupted));
        }
        let _nesting = self.check_nesting(&end.other(), parcel)?;
        let entries = alloc::vec![Element::Answer(reply.clone()).into()];
        let wait = Arc::new(Wait::new(waiter.clone(), Mode::Any, entries));
        let element = Element::Message(end.other());
        // Until the message is there, nobody can take away its room.
        let mut channel = end.channel.0.lock();
        let other = &mut channel.sides[1 - end.side];
        other.check_room()?;
        if !can_wait {
            return Ok(Some(Outcome::TimedOut));
        }
        if !waiter.start(&wait) {
            return Ok(Some(Outcome::Interrupted));
        }
        let mut state = reply.0.lock();
        state.caller = Some(wait);
        state.debt.lend(waiter, &mut self.loans());
        drop(state);
        parcel.iter().flat_map(Message::replies).for_each(|reply| self.set_holder(reply, None));
        other.inbox.append(parcel);
        self.settle(&element, Held::Channel(channel));
        Ok(None)
    }

    /// Answers a call. If nobody waits for it any more, the message is still in the parcel.
    pub fn answer(&mut self, reply: &Arc<Reply<W>>, parcel: &mut Parcel<W>) -> Result<(), SendError> {
        let wait = self.hang_up(reply).filter(Wait::choose).ok_or(SendError::Closed)?;
        let message = parcel.pop_front().expect("there is a message");
        // With nothing locked: the message could even carry this same reply.
        message.replies().for_each(|reply| self.set_holder(reply, Some(&wait.waiter)));
        let woken = wait.conclude(Outcome::Message(message));
        woken.into_iter().for_each(|id| self.world.wake(id));
        Ok(())
    }

    /// There will not be an answer, if there was not.
    pub fn close_reply(&mut self, reply: &Arc<Reply<W>>) {
        let woken = self.hang_up(reply).and_then(|wait| wait.end(Outcome::Closed));
        woken.into_iter().for_each(|id| self.world.wake(id));
    }

    /// The caller does not wait for this any more. Returns what it was waiting with, only once.
    fn hang_up(&mut self, reply: &Arc<Reply<W>>) -> Option<Arc<Wait<W>>> {
        let element = Element::GivenUp(reply.clone());
        let mut state = reply.0.lock();
        let wait = state.caller.take()?;
        state.debt.end_loan(&wait.waiter, &mut self.loans());
        self.settle(&element, Held::Reply(state));
        Some(wait)
    }

    /// Changes who is working on an answer.
    pub fn set_holder(&mut self, reply: &Reply<W>, holder: Option<&Arc<Waiter<W>>>) {
        let mut state = reply.0.lock();
        if state.caller.is_some() {
            state.debt.set_owner(holder, &mut self.loans());
        }
    }

    /// Closes a side for ever. Returns the messages that nobody will receive.
    pub fn close(&mut self, end: &End<W>) -> LinkedList<Message<W>> {
        let mut channel = end.channel.0.lock();
        let side = &mut channel.sides[end.side];
        side.is_open = false;
        let lost = core::mem::take(&mut side.inbox);
        drop(channel);
        for element in [Element::Message, Element::Room, Element::Closed] {
            let element = element(end.other());
            self.settle(&element, Held::new(&element));
        }
        lost
    }
}
