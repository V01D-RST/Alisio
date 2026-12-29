//! What threads wait for, and who makes them wait: events, messages, answers, and changes in
//! memory (docs/adr/0007). A single lock protects it all, because a thread can wait for several
//! things to be there at the same instant.
//!
//! This only decides. The kernel blocks the threads and wakes them up, and it always looks at
//! [`Waits::finish`] before it believes that a wait is over.
//!
//! Whoever waits keeps what it waits for alive. Nothing that has to do something more when it is
//! dropped is dropped here: messages, and what they carry, go back to the caller.

mod shared;
#[cfg(test)]
#[allow(unsafe_code)]
mod tests;

use alloc::collections::{LinkedList, TryReserveError, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use alisio_abi::program::Rights;

use crate::scheduler::{Importance, ThreadId};
use shared::{Key, Shared};

/// Messages that can be on their way in each direction of a channel.
pub const MAX_QUEUED: usize = 64;

/// What the kernel does for this, with everything locked.
pub trait World {
    /// What a word has now.
    fn read(&self, place: u64, size: WordSize) -> u64;
    /// It must look at [`Waits::finish`].
    fn wake(&mut self, thread: ThreadId);
    fn set_importance(&mut self, thread: ThreadId, importance: Importance);
}

/// What a message can carry.
pub trait Carried: Sized {
    fn as_reply(&self) -> Option<&Arc<Reply<Self>>>;
}

pub struct Message<O> {
    pub bytes: Vec<u8>,
    pub objects: Vec<(O, Rights)>,
    /// If the sender waits for an answer.
    pub reply: Option<O>,
}

impl<O> fmt::Debug for Message<O> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Self { bytes, objects, .. } = self;
        write!(f, "a message with {bytes:?} and {} objects", objects.len())
    }
}

impl<O: Carried> Message<O> {
    fn replies(&self) -> impl Iterator<Item = &Arc<Reply<O>>> {
        self.objects.iter().map(|(object, _)| object).chain(&self.reply).filter_map(O::as_reply)
    }
}

/// One message, or none if somebody has taken it. As a list, it goes into a queue without using
/// any memory.
pub type Parcel<O> = LinkedList<Message<O>>;

/// A thread, for all that has to do with waiting.
pub struct Waiter<O>(Shared<WaiterState<O>>);

struct WaiterState<O> {
    /// While it exists.
    id: Option<ThreadId>,
    own: Importance,
    /// How many threads that are important are waiting for this one.
    lenders: usize,
    /// Who makes this one wait, if there is only one.
    lends_to: Option<Arc<Waiter<O>>>,
    /// The next wait must end at once.
    is_interrupted: bool,
    wait: Option<Wait<O>>,
}

struct Wait<O> {
    mode: Mode,
    elements: Vec<Element<O>>,
    /// Once it has one, it is in no queue.
    outcome: Option<Outcome<O>>,
}

impl<O> WaiterState<O> {
    fn importance(&self) -> Importance {
        if self.lenders > 0 { Importance::Normal } else { self.own }
    }
}

impl<O> Waiter<O> {
    pub const fn new(importance: Importance) -> Self {
        Self(Shared::new(WaiterState {
            id: None,
            own: importance,
            lenders: 0,
            lends_to: None,
            is_interrupted: false,
            wait: None,
        }))
    }
}

/// Something that can be active. It is what events are, and how others know that something ended.
pub struct Notice<O>(Shared<NoticeState<O>>);

struct NoticeState<O> {
    is_active: bool,
    /// By itself, for the first one that receives it.
    clears: bool,
    queue: Queue<O>,
}

impl<O> Notice<O> {
    pub const fn new(clears: bool) -> Self {
        Self(Shared::new(NoticeState { is_active: false, clears, queue: VecDeque::new() }))
    }
}

struct Channel<O>([Shared<Side<O>>; 2]);

struct Side<O> {
    is_open: bool,
    /// What it can receive.
    inbox: LinkedList<Message<O>>,
    /// Who waits for anything on this side.
    queue: Queue<O>,
}

/// One of the two sides of a channel. The side is open until [`Waits::close`], and not while
/// there is one of these.
pub struct End<O> {
    channel: Arc<Channel<O>>,
    side: bool,
}

impl<O> Clone for End<O> {
    fn clone(&self) -> Self {
        Self { channel: self.channel.clone(), side: self.side }
    }
}

impl<O> End<O> {
    /// The two sides of a new channel.
    pub fn pair() -> [Self; 2] {
        let side = || Shared::new(Side { is_open: true, inbox: LinkedList::new(), queue: VecDeque::new() });
        let channel = Arc::new(Channel([side(), side()]));
        [false, true].map(|side| Self { channel: channel.clone(), side })
    }

    pub fn is_same_channel(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.channel, &other.channel)
    }

    fn other(&self) -> Self {
        Self { channel: self.channel.clone(), side: !self.side }
    }

    fn this(&self) -> &Shared<Side<O>> {
        &self.channel.0[usize::from(self.side)]
    }

    fn opposite(&self) -> &Shared<Side<O>> {
        &self.channel.0[usize::from(!self.side)]
    }
}

/// The answer that somebody waits for. It only comes once.
pub struct Reply<O>(Shared<ReplyState<O>>);

struct ReplyState<O> {
    /// Until it stops waiting. It lends its importance to who is working on this.
    caller: Option<Arc<Waiter<O>>>,
    /// Who waits for the caller to give up.
    queue: Queue<O>,
}

impl<O> Reply<O> {
    pub const fn new() -> Self {
        Self(Shared::new(ReplyState { caller: None, queue: VecDeque::new() }))
    }
}

impl<O> Default for Reply<O> {
    fn default() -> Self {
        Self::new()
    }
}

/// Some bytes of memory that programs share. They can see it at different addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
pub enum Element<O> {
    /// It is active.
    Notice(Arc<Notice<O>>),
    /// There is a message on this side, or there will never be one.
    Message(End<O>),
    /// The same, but it takes the message.
    Take(End<O>),
    /// The other side has room for a message, or is closed.
    Room(End<O>),
    /// The other side is closed.
    Closed(End<O>),
    /// Whoever called does not wait for this any more.
    GivenUp(Arc<Reply<O>>),
    /// The answer to a call. Only [`Waits::call`] can wait for it.
    Answer(Arc<Reply<O>>),
    /// The word had something else than `value`, or [`Waits::wake`]. If this is the only element,
    /// `owner` is who makes everybody wait there.
    Same { word: Word, place: u64, size: WordSize, value: u64, owner: Option<Arc<Waiter<O>>> },
}

impl<O> Clone for Element<O> {
    fn clone(&self) -> Self {
        match self {
            Self::Notice(notice) => Self::Notice(notice.clone()),
            Self::Message(end) => Self::Message(end.clone()),
            Self::Take(end) => Self::Take(end.clone()),
            Self::Room(end) => Self::Room(end.clone()),
            Self::Closed(end) => Self::Closed(end.clone()),
            Self::GivenUp(reply) => Self::GivenUp(reply.clone()),
            Self::Answer(reply) => Self::Answer(reply.clone()),
            Self::Same { word, place, size, value, owner } => {
                let (word, place, size, value) = (*word, *place, *size, *value);
                Self::Same { word, place, size, value, owner: owner.clone() }
            }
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
pub enum Outcome<O> {
    /// With the position in the list of what was ready.
    Ready(usize),
    /// What it waited for was this.
    Message(Message<O>),
    /// There will not be a message, or an answer.
    Closed,
    Interrupted,
    TimedOut,
}

impl<O> fmt::Debug for Outcome<O> {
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
}

#[derive(Debug, PartialEq, Eq)]
pub enum RequeueError {
    /// The word does not have that value.
    Changed,
    OutOfMemory,
}

/// Who makes wait those that wait for a word, from now on.
pub enum Owner<O> {
    Thread(Option<Arc<Waiter<O>>>),
    /// The first one that this wakes up.
    FirstWoken,
}

/// Threads in the order in which they came, with the position of this in their lists.
type Queue<O> = VecDeque<(Arc<Waiter<O>>, usize)>;

const WORD_QUEUES: usize = 256;

pub struct Waits<O, W> {
    pub world: W,
    key: Key,
    /// Those that wait for words. Each word goes to one of them, which it can share with others.
    words: [Queue<O>; WORD_QUEUES],
}

impl<O: Carried, W: World> Waits<O, W> {
    /// # Safety
    /// Whatever is used with this can never be used with another one.
    #[allow(unsafe_code)]
    pub const unsafe fn new(world: W) -> Self {
        // SAFETY: promised by the caller.
        let key = unsafe { Key::new() };
        Self { world, key, words: [const { VecDeque::new() }; WORD_QUEUES] }
    }

    /// The thread exists, with its own importance.
    pub fn start(&mut self, waiter: &Waiter<O>, id: ThreadId) {
        let state = waiter.0.get_mut(&mut self.key);
        state.id = Some(id);
        if state.importance() != state.own {
            self.world.set_importance(id, state.importance());
        }
    }

    /// The thread is about to end.
    pub fn end(&mut self, waiter: &Waiter<O>) {
        waiter.0.get_mut(&mut self.key).id = None;
    }

    /// Starts to wait, unless there is an outcome at once. If `can_wait` is false, there always is.
    /// It must not be waiting for anything else.
    pub fn begin(
        &mut self,
        waiter: &Arc<Waiter<O>>,
        mode: Mode,
        elements: Vec<Element<O>>,
        can_wait: bool,
    ) -> Result<Option<Outcome<O>>, TryReserveError> {
        if self.take_interruption(waiter) {
            return Ok(Some(Outcome::Interrupted));
        }
        let is_different = |element: &Element<O>| match element {
            Element::Same { place, size, value, .. } => self.world.read(*place, *size) != *value,
            element => self.is_ready(element),
        };
        let ready = match mode {
            Mode::Any => elements.iter().position(is_different),
            Mode::All => elements.iter().all(is_different).then_some(0),
        };
        if let Some(index) = ready {
            let outcome = self.take(waiter, mode, &elements, index);
            if let Element::Take(end) = &elements[index] {
                self.settle(&Element::Room(end.other()));
            }
            return Ok(Some(outcome));
        }
        if !can_wait {
            return Ok(Some(Outcome::TimedOut));
        }
        self.enter_queues(waiter, mode, elements)?;
        Ok(None)
    }

    /// How a wait ended, if it did. If it did not, it can end now.
    pub fn finish(&mut self, waiter: &Arc<Waiter<O>>, otherwise: Option<Outcome<O>>) -> Option<Outcome<O>> {
        if waiter.0.get(&self.key).wait.as_ref()?.outcome.is_none() {
            let outcome = otherwise?;
            self.leave_queues(waiter);
            waiter.0.get_mut(&mut self.key).wait = None;
            return Some(outcome);
        }
        waiter.0.get_mut(&mut self.key).wait.take()?.outcome
    }

    /// Ends the wait of a thread or, if it is not waiting, the next one.
    pub fn interrupt(&mut self, waiter: &Arc<Waiter<O>>) {
        let state = waiter.0.get_mut(&mut self.key);
        if matches!(&state.wait, Some(Wait { outcome: None, .. })) {
            self.complete(waiter, Outcome::Interrupted);
        } else {
            state.is_interrupted = true;
        }
    }

    pub fn signal(&mut self, notice: &Arc<Notice<O>>) {
        notice.0.get_mut(&mut self.key).is_active = true;
        self.settle(&Element::Notice(notice.clone()));
    }

    pub fn clear(&mut self, notice: &Notice<O>) {
        notice.0.get_mut(&mut self.key).is_active = false;
    }

    /// Sends a message to the other side. If it cannot, it is still in the parcel.
    pub fn send(&mut self, end: &End<O>, parcel: &mut Parcel<O>) -> Result<(), SendError> {
        self.check_room(end)?;
        // Nobody works on them until somebody receives this.
        parcel.iter().flat_map(Message::replies).for_each(|reply| self.set_holder(reply, None));
        end.opposite().get_mut(&mut self.key).inbox.append(parcel);
        self.settle(&Element::Message(end.other()));
        Ok(())
    }

    fn check_room(&self, end: &End<O>) -> Result<(), SendError> {
        let other = end.opposite().get(&self.key);
        match other.is_open {
            false => Err(SendError::Closed),
            true if other.inbox.len() >= MAX_QUEUED => Err(SendError::Full),
            true => Ok(()),
        }
    }

    /// As if whoever received a message never had. It is the next one again.
    pub fn put_back(&mut self, end: &End<O>, mut parcel: Parcel<O>) {
        parcel.iter().flat_map(Message::replies).for_each(|reply| self.set_holder(reply, None));
        let side = end.this().get_mut(&mut self.key);
        parcel.append(&mut side.inbox);
        side.inbox = parcel;
        self.settle(&Element::Message(end.clone()));
    }

    /// Sends a message and waits for `reply`, which the message must have. If there is an outcome
    /// at once, nothing was sent.
    pub fn call(
        &mut self,
        waiter: &Arc<Waiter<O>>,
        end: &End<O>,
        reply: &Arc<Reply<O>>,
        parcel: &mut Parcel<O>,
        can_wait: bool,
    ) -> Result<Option<Outcome<O>>, SendError> {
        if self.take_interruption(waiter) {
            return Ok(Some(Outcome::Interrupted));
        }
        self.check_room(end)?;
        if !can_wait {
            return Ok(Some(Outcome::TimedOut));
        }
        reply.0.get_mut(&mut self.key).caller = Some(waiter.clone());
        let elements = alloc::vec![Element::Answer(reply.clone())];
        self.enter_queues(waiter, Mode::Any, elements).expect("it is in none");
        self.send(end, parcel)?;
        Ok(None)
    }

    /// Answers a call. If nobody waits for it any more, the message is still in the parcel.
    pub fn answer(&mut self, reply: &Arc<Reply<O>>, parcel: &mut Parcel<O>) -> Result<(), SendError> {
        let caller = reply.0.get(&self.key).caller.clone().ok_or(SendError::Closed)?;
        let message = parcel.pop_front().expect("there is a message");
        message.replies().for_each(|reply| self.set_holder(reply, Some(&caller)));
        self.complete(&caller, Outcome::Message(message));
        Ok(())
    }

    /// There will not be an answer, if there was not.
    pub fn close_reply(&mut self, reply: &Arc<Reply<O>>) {
        if let Some(caller) = reply.0.get(&self.key).caller.clone() {
            self.complete(&caller, Outcome::Closed);
        }
    }

    /// Changes who is working on an answer.
    pub fn set_holder(&mut self, reply: &Reply<O>, holder: Option<&Arc<Waiter<O>>>) {
        if let Some(caller) = reply.0.get(&self.key).caller.clone() {
            self.lend(&caller, holder.cloned());
        }
    }

    /// Closes a side for ever. Returns the messages that nobody will receive.
    pub fn close(&mut self, end: &End<O>) -> LinkedList<Message<O>> {
        let side = end.this().get_mut(&mut self.key);
        side.is_open = false;
        let lost = core::mem::take(&mut side.inbox);
        self.settle(&Element::Closed(end.other()));
        lost
    }

    /// Wakes up those that wait for a word, up to `limit` and in order. Returns how many.
    pub fn wake(&mut self, word: Word, limit: usize, owner: Owner<O>) -> usize {
        let (count, first) = self.wake_first(word, limit);
        self.set_owner(
            word,
            match owner {
                Owner::Thread(owner) => owner,
                Owner::FirstWoken => first,
            },
        );
        count
    }

    fn wake_first(&mut self, word: Word, limit: usize) -> (usize, Option<Arc<Waiter<O>>>) {
        let (mut count, mut first) = (0, None);
        let mut position = 0;
        while count < limit
            && let Some((waiter, index)) = self.words[queue_of(word)].get(position).cloned()
        {
            if self.word_of(&waiter, index) != Some(word) {
                position += 1;
                continue;
            }
            position -= entries_before(&self.words[queue_of(word)], position, &waiter);
            self.complete(&waiter, Outcome::Ready(index));
            first.get_or_insert(waiter);
            count += 1;
        }
        (count, first)
    }

    /// If `from`, which must be a word, still has its value, wakes up the first ones that wait for
    /// it, and makes the next ones wait for `to` instead. Returns how many of each.
    pub fn requeue(
        &mut self,
        from: &Element<O>,
        to: Word,
        wake: usize,
        limit: usize,
        owner: Owner<O>,
    ) -> Result<(usize, usize), RequeueError> {
        let Element::Same { word: from, place, size, value, .. } = *from else { panic!("it is not a word") };
        if self.world.read(place, size) != value {
            return Err(RequeueError::Changed);
        }
        let (source, target) = (queue_of(from), queue_of(to));
        let limit = limit.min(self.words[source].len());
        self.words[target].try_reserve(limit).map_err(|_| RequeueError::OutOfMemory)?;
        let (woken, first) = self.wake_first(from, wake);
        let (mut position, mut unseen, mut moved) = (0, self.words[source].len(), 0);
        while moved < limit && unseen > 0 {
            unseen -= 1;
            let (waiter, index) = self.words[source][position].clone();
            if self.word_of(&waiter, index) != Some(from) {
                position += 1;
                continue;
            }
            moved += 1;
            if from == to {
                position += 1;
                continue;
            }
            let entry = self.words[source].remove(position).expect("it was there");
            self.words[target].push_back(entry);
            let wait = waiter.0.get_mut(&mut self.key).wait.as_mut();
            if let Some(Element::Same { word, .. }) = wait.and_then(|wait| wait.elements.get_mut(index)) {
                *word = to;
            }
        }
        self.set_owner(
            to,
            match owner {
                Owner::Thread(owner) => owner,
                Owner::FirstWoken => first,
            },
        );
        Ok((woken, moved))
    }

    /// The word that a thread waits for in that position of its list.
    fn word_of(&self, waiter: &Waiter<O>, index: usize) -> Option<Word> {
        match waiter.0.get(&self.key).wait.as_ref()?.elements.get(index)? {
            Element::Same { word, .. } => Some(*word),
            _ => None,
        }
    }

    /// Everybody who only waits for that word lends its importance to another thread.
    fn set_owner(&mut self, word: Word, owner: Option<Arc<Waiter<O>>>) {
        let mut position = 0;
        while let Some((waiter, index)) = self.words[queue_of(word)].get(position).cloned() {
            position += 1;
            let is_alone = waiter.0.get(&self.key).wait.as_ref().is_some_and(|wait| wait.elements.len() == 1);
            if is_alone && self.word_of(&waiter, index) == Some(word) {
                self.lend(&waiter, owner.clone());
            }
        }
    }
    fn take_interruption(&mut self, waiter: &Waiter<O>) -> bool {
        let state = waiter.0.get_mut(&mut self.key);
        assert!(state.wait.is_none(), "it was waiting");
        core::mem::take(&mut state.is_interrupted)
    }

    /// Whether there is any reason not to wait for that. Words only are at the beginning.
    fn is_ready(&self, element: &Element<O>) -> bool {
        let is_closed = |end: &End<O>| !end.opposite().get(&self.key).is_open;
        match element {
            Element::Notice(notice) => notice.0.get(&self.key).is_active,
            Element::Message(end) | Element::Take(end) => {
                !end.this().get(&self.key).inbox.is_empty() || is_closed(end)
            }
            Element::Room(end) => self.check_room(end) != Err(SendError::Full),
            Element::Closed(end) => is_closed(end),
            Element::GivenUp(reply) => reply.0.get(&self.key).caller.is_none(),
            Element::Answer(_) | Element::Same { .. } => false,
        }
    }

    /// Takes what ends a wait: the element at `index`, or all of them.
    fn take(
        &mut self,
        waiter: &Arc<Waiter<O>>,
        mode: Mode,
        elements: &[Element<O>],
        index: usize,
    ) -> Outcome<O> {
        let taken = if mode == Mode::Any { &elements[index..=index] } else { elements };
        for element in taken {
            match element {
                Element::Notice(notice) => {
                    let state = notice.0.get_mut(&mut self.key);
                    state.is_active &= !state.clears;
                }
                Element::Take(end) => {
                    let message = end.this().get_mut(&mut self.key).inbox.pop_front();
                    let Some(message) = message else { return Outcome::Closed };
                    message.replies().for_each(|reply| self.set_holder(reply, Some(waiter)));
                    return Outcome::Message(message);
                }
                _ => (),
            }
        }
        Outcome::Ready(index)
    }

    /// Where a thread is while it waits for that.
    fn queue<'a>(&'a mut self, element: &'a Element<O>) -> Option<&'a mut Queue<O>> {
        match element {
            Element::Notice(notice) => Some(&mut notice.0.get_mut(&mut self.key).queue),
            Element::Message(end) | Element::Take(end) | Element::Room(end) | Element::Closed(end) => {
                Some(&mut end.this().get_mut(&mut self.key).queue)
            }
            Element::GivenUp(reply) => Some(&mut reply.0.get_mut(&mut self.key).queue),
            Element::Answer(_) => None,
            Element::Same { word, .. } => Some(&mut self.words[queue_of(*word)]),
        }
    }

    fn enter_queues(
        &mut self,
        waiter: &Arc<Waiter<O>>,
        mode: Mode,
        elements: Vec<Element<O>>,
    ) -> Result<(), TryReserveError> {
        for (index, element) in elements.iter().enumerate() {
            let Some(queue) = self.queue(element) else { continue };
            if let Err(e) = queue.try_reserve(1) {
                self.leave_those(waiter, &elements[..index]);
                return Err(e);
            }
            queue.push_back((waiter.clone(), index));
        }
        let owner = match &elements[..] {
            [Element::Same { word, owner, .. }] => Some((*word, owner.clone())),
            _ => None,
        };
        waiter.0.get_mut(&mut self.key).wait = Some(Wait { mode, elements, outcome: None });
        if let Some((word, owner)) = owner {
            self.set_owner(word, owner);
        }
        Ok(())
    }

    fn leave_those(&mut self, waiter: &Arc<Waiter<O>>, elements: &[Element<O>]) {
        for element in elements {
            if let Some(queue) = self.queue(element) {
                queue.retain(|(other, _)| !Arc::ptr_eq(other, waiter));
            }
        }
    }

    /// The thread does not wait for anything any more, nor lends anything.
    fn leave_queues(&mut self, waiter: &Arc<Waiter<O>>) -> Vec<Element<O>> {
        let wait = waiter.0.get_mut(&mut self.key).wait.as_mut().expect("it is waiting");
        let elements = core::mem::take(&mut wait.elements);
        self.leave_those(waiter, &elements);
        self.lend(waiter, None);
        if let [Element::Answer(reply)] = &elements[..] {
            reply.0.get_mut(&mut self.key).caller = None;
            self.settle(&Element::GivenUp(reply.clone()));
        }
        elements
    }

    /// Ends a wait, and tells the thread.
    fn complete(&mut self, waiter: &Arc<Waiter<O>>, outcome: Outcome<O>) {
        self.leave_queues(waiter);
        self.set_outcome(waiter, outcome);
    }

    fn set_outcome(&mut self, waiter: &Waiter<O>, outcome: Outcome<O>) {
        let state = waiter.0.get_mut(&mut self.key);
        state.wait.as_mut().expect("it is waiting").outcome = Some(outcome);
        if let Some(id) = state.id {
            self.world.wake(id);
        }
    }

    /// Something is ready, perhaps: ends the waits that were only missing that. The queue is the
    /// one where `element` would be. If somebody gets a message here, there were none before, so
    /// that does not make room for more.
    fn settle(&mut self, element: &Element<O>) {
        let mut position = 0;
        while let Some((waiter, index)) = self.queue(element).and_then(|queue| queue.get(position).cloned()) {
            let wait = waiter.0.get(&self.key).wait.as_ref().expect("it is in a queue");
            let mode = wait.mode;
            let is_ready = match mode {
                Mode::Any => self.is_ready(&wait.elements[index]),
                Mode::All => wait.elements.iter().all(|element| self.is_ready(element)),
            };
            if !is_ready {
                position += 1;
                continue;
            }
            let queue = self.queue(element).expect("it is there");
            position -= entries_before(queue, position, &waiter);
            let elements = self.leave_queues(&waiter);
            let outcome = self.take(&waiter, mode, &elements, if mode == Mode::Any { index } else { 0 });
            self.set_outcome(&waiter, outcome);
        }
    }

    /// `from`, which is waiting, makes important whoever `to` is, instead of who it was.
    fn lend(&mut self, from: &Waiter<O>, to: Option<Arc<Waiter<O>>>) {
        let state = from.0.get_mut(&mut self.key);
        let old = core::mem::replace(&mut state.lends_to, to.clone());
        if state.importance() == Importance::Normal {
            // In this order, so that who is in both does not change twice.
            self.change_lenders(to, true);
            self.change_lenders(old, false);
        }
    }

    /// A thread has one more that lends to it, or one less. If that changes its importance, the
    /// same happens to the one that makes it wait.
    fn change_lenders(&mut self, mut next: Option<Arc<Waiter<O>>>, is_more: bool) {
        while let Some(waiter) = next {
            let state = waiter.0.get_mut(&mut self.key);
            let before = state.importance();
            state.lenders = if is_more { state.lenders + 1 } else { state.lenders - 1 };
            let importance = state.importance();
            if importance == before {
                return;
            }
            if let Some(id) = state.id {
                self.world.set_importance(id, importance);
            }
            next = state.lends_to.clone();
        }
    }
}

/// How many times a thread is in the queue before `position`.
fn entries_before<O>(queue: &Queue<O>, position: usize, waiter: &Arc<Waiter<O>>) -> usize {
    queue.iter().take(position).filter(|(other, _)| Arc::ptr_eq(other, waiter)).count()
}

fn queue_of(word: Word) -> usize {
    // Neighbours go to different queues.
    let mixed = (word.memory << 32 ^ word.offset).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    (mixed >> 56) as usize % WORD_QUEUES
}
