//! What threads wait for, and who makes them wait: events, messages, answers, and changes in
//! memory (docs/adr/0007). A single lock protects it all, because a thread can wait for several
//! things to be there at the same instant.
//!
//! This only decides. The kernel blocks the threads and wakes them up, and it always looks at
//! [`Waits::finish`] before it believes that a wait is over.
//!
//! Whoever waits keeps what it waits for alive. Nothing that has to do something more when it is
//! dropped is dropped here: messages, and what they carry, go back to the caller.
//!
//! Programs decide how many threads wait and for how many things, and everybody else waits while
//! this works. So those that wait are in lines where any can leave at once, and nothing goes
//! through a line looking for somebody: whoever is the first has what it wanted, or goes away.

mod shared;
#[cfg(test)]
#[allow(unsafe_code)]
mod tests;

use alloc::collections::{BTreeMap, LinkedList};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};

use alisio_abi::program::{MAX_QUEUED, Rights};

use crate::scheduler::{Importance, ThreadId};
use shared::{Key, Shared};

/// What the kernel does for this, with everything locked.
pub trait World {
    /// What a word has now.
    fn read(&self, word: Word, place: u64, size: WordSize) -> u64;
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
pub struct Waiter<O> {
    state: Shared<WaiterState<O>>,
    /// The next wait must end at once. The thread can take it without locking anything.
    is_interrupted: AtomicBool,
}

struct WaiterState<O> {
    /// While it exists.
    id: Option<ThreadId>,
    own: Importance,
    /// How many threads that are important are waiting for this one.
    lenders: usize,
    loan: Loan<O>,
    wait: Option<Wait<O>>,
}

/// To whom a thread lends its importance while it waits.
enum Loan<O> {
    Nobody,
    Thread(Arc<Waiter<O>>),
    /// The owner of the word.
    Word(Word),
}

impl<O> Clone for Loan<O> {
    fn clone(&self) -> Self {
        match self {
            Self::Nobody => Self::Nobody,
            Self::Thread(waiter) => Self::Thread(waiter.clone()),
            Self::Word(word) => Self::Word(*word),
        }
    }
}

struct Wait<O> {
    mode: Mode,
    list: Vec<Entry<O>>,
    /// Once it has one, it is in no line.
    outcome: Option<Outcome<O>>,
}

/// An element in the list of a thread, with its place in the line of those that wait for it.
pub struct Entry<O> {
    element: Element<O>,
    /// If the mode is [`Mode::All`], only one of the elements is: any that is missing.
    is_in_line: bool,
    previous: Option<Spot<O>>,
    next: Option<Spot<O>>,
}

impl<O> From<Element<O>> for Entry<O> {
    fn from(element: Element<O>) -> Self {
        Self { element, is_in_line: false, previous: None, next: None }
    }
}

/// A position in the list of a thread.
struct Spot<O> {
    waiter: Arc<Waiter<O>>,
    index: usize,
}

impl<O> Clone for Spot<O> {
    fn clone(&self) -> Self {
        Self { waiter: self.waiter.clone(), index: self.index }
    }
}

/// Those that wait for the same thing, in the order in which they came.
struct Line<O> {
    first: Option<Spot<O>>,
    last: Option<Spot<O>>,
}

impl<O> Line<O> {
    const fn new() -> Self {
        Self { first: None, last: None }
    }
}

/// A word that somebody waits for.
struct Place<O> {
    line: Line<O>,
    /// Who makes them wait.
    owner: Option<Arc<Waiter<O>>>,
    /// How many of them are important and do not wait for anything else.
    lenders: usize,
}

impl<O> WaiterState<O> {
    fn importance(&self) -> Importance {
        if self.lenders > 0 { Importance::Normal } else { self.own }
    }
}

impl<O> Waiter<O> {
    pub const fn new(importance: Importance) -> Self {
        let state = WaiterState { id: None, own: importance, lenders: 0, loan: Loan::Nobody, wait: None };
        Self { state: Shared::new(state), is_interrupted: AtomicBool::new(false) }
    }

    /// Whether somebody interrupted this thread, which is not waiting. The next wait will not know.
    pub fn take_interruption(&self) -> bool {
        // Most times there is nothing, and looking is cheaper.
        self.is_interrupted.load(Ordering::Relaxed) && self.is_interrupted.swap(false, Ordering::Acquire)
    }
}

/// Something that can be active. It is what events are, and how others know that something ended.
pub struct Notice<O>(Shared<NoticeState<O>>);

struct NoticeState<O> {
    is_active: bool,
    /// By itself, for the first one that receives it.
    clears: bool,
    line: Line<O>,
}

impl<O> Notice<O> {
    pub const fn new(clears: bool) -> Self {
        Self(Shared::new(NoticeState { is_active: false, clears, line: Line::new() }))
    }
}

struct Channel<O>([Shared<Side<O>>; 2]);

struct Side<O> {
    is_open: bool,
    /// What it can receive.
    inbox: LinkedList<Message<O>>,
    /// Who waits, on this side, for a message, for room, or for the other one to be closed.
    messages: Line<O>,
    room: Line<O>,
    closed: Line<O>,
}

impl<O> Side<O> {
    const fn new() -> Self {
        let inbox = LinkedList::new();
        Self { is_open: true, inbox, messages: Line::new(), room: Line::new(), closed: Line::new() }
    }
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
        let channel = Arc::new(Channel([Shared::new(Side::new()), Shared::new(Side::new())]));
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
    given_up: Line<O>,
}

impl<O> Reply<O> {
    pub const fn new() -> Self {
        Self(Shared::new(ReplyState { caller: None, given_up: Line::new() }))
    }
}

impl<O> Default for Reply<O> {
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

/// The word does not have that value any more.
#[derive(Debug, PartialEq, Eq)]
pub struct Changed;

/// Who makes wait those that wait for a word, from now on.
pub enum Owner<O> {
    Thread(Option<Arc<Waiter<O>>>),
    /// The first one that this wakes up.
    FirstWoken,
}

impl<O> Owner<O> {
    fn known(self, first_woken: Option<Arc<Waiter<O>>>) -> Option<Arc<Waiter<O>>> {
        match self {
            Self::Thread(owner) => owner,
            Self::FirstWoken => first_woken,
        }
    }
}

pub struct Waits<O, W> {
    pub world: W,
    key: Key,
    /// Only those that somebody waits for.
    words: BTreeMap<Word, Place<O>>,
}

impl<O: Carried, W: World> Waits<O, W> {
    /// # Safety
    /// Whatever is used with this can never be used with another one.
    #[allow(unsafe_code)]
    pub const unsafe fn new(world: W) -> Self {
        // SAFETY: promised by the caller.
        let key = unsafe { Key::new() };
        Self { world, key, words: BTreeMap::new() }
    }

    /// The thread exists, with its own importance.
    pub fn start(&mut self, waiter: &Waiter<O>, id: ThreadId) {
        let state = waiter.state.get_mut(&mut self.key);
        state.id = Some(id);
        if state.importance() != state.own {
            self.world.set_importance(id, state.importance());
        }
    }

    /// The thread is about to end.
    pub fn end(&mut self, waiter: &Waiter<O>) {
        waiter.state.get_mut(&mut self.key).id = None;
    }

    /// Starts to wait, unless there is an outcome at once. If `can_wait` is false, there always is.
    /// It must not be waiting for anything else. This uses memory for the words of the list.
    pub fn begin(
        &mut self,
        waiter: &Arc<Waiter<O>>,
        mode: Mode,
        list: Vec<Entry<O>>,
        can_wait: bool,
    ) -> Option<Outcome<O>> {
        assert!(waiter.state.get(&self.key).wait.is_none(), "it was waiting");
        if waiter.take_interruption() {
            return Some(Outcome::Interrupted);
        }
        let is_different = |entry: &Entry<O>| match &entry.element {
            Element::Same { word, place, size, value, .. } => self.world.read(*word, *place, *size) != *value,
            element => self.is_ready(element),
        };
        let ready = match mode {
            Mode::Any => list.iter().position(is_different),
            Mode::All => list.iter().all(is_different).then_some(0),
        };
        if let Some(index) = ready {
            let outcome = match mode {
                Mode::Any => self.take(waiter, &list[index].element),
                Mode::All => list.iter().find_map(|entry| self.take(waiter, &entry.element)),
            };
            if let Element::Take(end) = &list[index].element {
                self.settle(&Element::Room(end.other()));
            }
            return Some(outcome.unwrap_or(Outcome::Ready(index)));
        }
        if !can_wait {
            return Some(Outcome::TimedOut);
        }
        self.enter_lines(waiter, mode, list);
        None
    }

    /// How a wait ended, if it did. If it did not, it can end now.
    pub fn finish(&mut self, waiter: &Arc<Waiter<O>>, otherwise: Option<Outcome<O>>) -> Option<Outcome<O>> {
        if waiter.state.get(&self.key).wait.as_ref()?.outcome.is_none() {
            let outcome = otherwise?;
            self.leave_lines(waiter);
            self.wait_of(waiter).outcome = Some(outcome);
        }
        waiter.state.get_mut(&mut self.key).wait.take()?.outcome
    }

    /// Ends the wait of a thread or, if it is not waiting, the next one.
    pub fn interrupt(&mut self, waiter: &Arc<Waiter<O>>) {
        if matches!(&waiter.state.get(&self.key).wait, Some(Wait { outcome: None, .. })) {
            self.complete(waiter, Outcome::Interrupted);
        } else {
            waiter.is_interrupted.store(true, Ordering::Release);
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
        assert!(waiter.state.get(&self.key).wait.is_none(), "it was waiting");
        if waiter.take_interruption() {
            return Ok(Some(Outcome::Interrupted));
        }
        self.check_room(end)?;
        if !can_wait {
            return Ok(Some(Outcome::TimedOut));
        }
        reply.0.get_mut(&mut self.key).caller = Some(waiter.clone());
        self.enter_lines(waiter, Mode::Any, alloc::vec![Element::Answer(reply.clone()).into()]);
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
            self.lend(&caller, holder.map_or(Loan::Nobody, |holder| Loan::Thread(holder.clone())));
        }
    }

    /// Closes a side for ever. Returns the messages that nobody will receive.
    pub fn close(&mut self, end: &End<O>) -> LinkedList<Message<O>> {
        let side = end.this().get_mut(&mut self.key);
        side.is_open = false;
        let lost = core::mem::take(&mut side.inbox);
        for element in [Element::Message, Element::Room, Element::Closed] {
            self.settle(&element(end.other()));
        }
        lost
    }

    /// Wakes up those that wait for a word, up to `limit` and in order. Returns how many.
    pub fn wake(&mut self, word: Word, limit: usize, owner: Owner<O>) -> usize {
        let (count, first) = self.wake_first(word, limit);
        self.set_owner(word, owner.known(first));
        count
    }

    fn wake_first(&mut self, word: Word, limit: usize) -> (usize, Option<Arc<Waiter<O>>>) {
        let (mut count, mut first) = (0, None);
        while count < limit
            && let Some(Spot { waiter, index }) = self.first_for(word)
        {
            self.complete(&waiter, Outcome::Ready(index));
            first.get_or_insert(waiter);
            count += 1;
        }
        (count, first)
    }

    fn first_for(&self, word: Word) -> Option<Spot<O>> {
        self.words.get(&word)?.line.first.clone()
    }

    /// If `from`, which must be a word, still has its value, wakes up the first ones that wait for
    /// it, and makes the next ones wait for `to` instead. Returns how many of each. This uses
    /// memory for a word.
    pub fn requeue(
        &mut self,
        from: &Element<O>,
        to: Word,
        wake: usize,
        limit: usize,
        owner: Owner<O>,
    ) -> Result<(usize, usize), Changed> {
        let Element::Same { word: from, place, size, value, .. } = *from else { panic!("it is not a word") };
        if self.world.read(from, place, size) != value {
            return Err(Changed);
        }
        let (woken, first) = self.wake_first(from, wake);
        let mut moved = 0;
        // Otherwise the first one would always be there.
        let limit = if from == to { 0 } else { limit };
        while moved < limit
            && let Some(Spot { waiter, index }) = self.first_for(from)
        {
            let is_lending = matches!(waiter.state.get(&self.key).loan, Loan::Word(_));
            self.lend(&waiter, Loan::Nobody);
            self.leave(&waiter, index);
            let Element::Same { word, .. } = &mut self.entry(&waiter, index).element else {
                panic!("it waits for something else")
            };
            *word = to;
            self.enter(&waiter, index);
            if is_lending {
                self.lend(&waiter, Loan::Word(to));
            }
            moved += 1;
        }
        self.set_owner(to, owner.known(first));
        Ok((woken, moved))
    }

    /// Everybody who only waits for that word lends its importance to another thread.
    fn set_owner(&mut self, word: Word, owner: Option<Arc<Waiter<O>>>) {
        let Some(place) = self.words.get_mut(&word) else { return };
        let old = core::mem::replace(&mut place.owner, owner.clone());
        if place.lenders > 0 {
            // In this order, so that who is in both does not change twice.
            owner.into_iter().for_each(|owner| self.change_lenders(Loan::Thread(owner), true));
            old.into_iter().for_each(|old| self.change_lenders(Loan::Thread(old), false));
        }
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

    /// Takes something that is ready. If it had a message, that is the outcome.
    fn take(&mut self, waiter: &Arc<Waiter<O>>, element: &Element<O>) -> Option<Outcome<O>> {
        match element {
            Element::Notice(notice) => {
                let state = notice.0.get_mut(&mut self.key);
                state.is_active &= !state.clears;
                None
            }
            Element::Take(end) => {
                let message = end.this().get_mut(&mut self.key).inbox.pop_front();
                let Some(message) = message else { return Some(Outcome::Closed) };
                message.replies().for_each(|reply| self.set_holder(reply, Some(waiter)));
                Some(Outcome::Message(message))
            }
            _ => None,
        }
    }

    fn wait_of<'a>(&'a mut self, waiter: &'a Waiter<O>) -> &'a mut Wait<O> {
        waiter.state.get_mut(&mut self.key).wait.as_mut().expect("it is waiting")
    }

    fn entry<'a>(&'a mut self, waiter: &'a Waiter<O>, index: usize) -> &'a mut Entry<O> {
        &mut self.wait_of(waiter).list[index]
    }

    /// Where threads are while they wait for that. If it is a word, somebody must be.
    fn line<'a>(&'a mut self, element: &'a Element<O>) -> Option<&'a mut Line<O>> {
        Some(match element {
            Element::Notice(notice) => &mut notice.0.get_mut(&mut self.key).line,
            Element::Message(end) | Element::Take(end) => &mut end.this().get_mut(&mut self.key).messages,
            Element::Room(end) => &mut end.this().get_mut(&mut self.key).room,
            Element::Closed(end) => &mut end.this().get_mut(&mut self.key).closed,
            Element::GivenUp(reply) => &mut reply.0.get_mut(&mut self.key).given_up,
            // `Reply::caller` has it.
            Element::Answer(_) => return None,
            Element::Same { word, .. } => &mut self.words.get_mut(word)?.line,
        })
    }

    /// Goes to the end of the line of one of its elements.
    fn enter(&mut self, waiter: &Arc<Waiter<O>>, index: usize) {
        let element = self.entry(waiter, index).element.clone();
        if let Element::Same { word, .. } = element {
            self.words.entry(word).or_insert(Place { line: Line::new(), owner: None, lenders: 0 });
        }
        let Some(line) = self.line(&element) else { return };
        let spot = Spot { waiter: waiter.clone(), index };
        let last = line.last.replace(spot.clone());
        match &last {
            Some(last) => self.entry(&last.waiter, last.index).next = Some(spot),
            None => line.first = Some(spot),
        }
        let entry = self.entry(waiter, index);
        (entry.is_in_line, entry.previous) = (true, last);
    }

    /// The opposite, if it is there.
    fn leave(&mut self, waiter: &Waiter<O>, index: usize) {
        let entry = self.entry(waiter, index);
        if !core::mem::take(&mut entry.is_in_line) {
            return;
        }
        let (element, previous, next) = (entry.element.clone(), entry.previous.take(), entry.next.take());
        match &previous {
            Some(spot) => self.entry(&spot.waiter, spot.index).next = next.clone(),
            None => self.line(&element).expect("it is in it").first = next.clone(),
        }
        let is_empty = previous.is_none() && next.is_none();
        match next {
            Some(spot) => self.entry(&spot.waiter, spot.index).previous = previous,
            None => self.line(&element).expect("it is in it").last = previous,
        }
        if let Element::Same { word, .. } = element
            && is_empty
        {
            self.words.remove(&word);
        }
    }

    fn enter_lines(&mut self, waiter: &Arc<Waiter<O>>, mode: Mode, list: Vec<Entry<O>>) {
        let places = match mode {
            Mode::Any => 0..list.len(),
            Mode::All => {
                let missing = list.iter().position(|entry| !self.is_ready(&entry.element));
                let missing = missing.expect("otherwise it would not wait");
                missing..missing + 1
            }
        };
        let owner = match &list[..] {
            [Entry { element: Element::Same { word, owner, .. }, .. }] => Some((*word, owner.clone())),
            _ => None,
        };
        waiter.state.get_mut(&mut self.key).wait = Some(Wait { mode, list, outcome: None });
        places.for_each(|index| self.enter(waiter, index));
        if let Some((word, owner)) = owner {
            self.set_owner(word, owner);
            self.lend(waiter, Loan::Word(word));
        }
    }

    /// The thread does not wait for anything any more, nor lends anything.
    fn leave_lines(&mut self, waiter: &Arc<Waiter<O>>) {
        self.lend(waiter, Loan::Nobody);
        for index in 0..self.wait_of(waiter).list.len() {
            self.leave(waiter, index);
        }
        if let Some(Element::Answer(reply)) = self.wait_of(waiter).list.first().map(|entry| &entry.element) {
            let reply = reply.clone();
            reply.0.get_mut(&mut self.key).caller = None;
            self.settle(&Element::GivenUp(reply));
        }
    }

    /// Ends a wait, and tells the thread.
    fn complete(&mut self, waiter: &Arc<Waiter<O>>, outcome: Outcome<O>) {
        self.leave_lines(waiter);
        self.set_outcome(waiter, outcome);
    }

    fn set_outcome(&mut self, waiter: &Waiter<O>, outcome: Outcome<O>) {
        self.wait_of(waiter).outcome = Some(outcome);
        if let Some(id) = waiter.state.get(&self.key).id {
            self.world.wake(id);
        }
    }

    /// Something may be ready: ends the waits that were only missing that. If somebody gets a
    /// message here, there were none before, so that does not make room for more.
    fn settle(&mut self, element: &Element<O>) {
        while self.is_ready(element)
            && let Some(Spot { waiter, index }) = self.line(element).and_then(|line| line.first.clone())
        {
            let Wait { mode, list, .. } = waiter.state.get(&self.key).wait.as_ref().expect("it is in a line");
            if *mode == Mode::Any {
                let element = list[index].element.clone();
                self.leave_lines(&waiter);
                let outcome = self.take(&waiter, &element);
                self.set_outcome(&waiter, outcome.unwrap_or(Outcome::Ready(index)));
                continue;
            }
            if let Some(missing) = list.iter().position(|entry| !self.is_ready(&entry.element)) {
                self.leave(&waiter, index);
                self.enter(&waiter, missing);
                continue;
            }
            self.leave_lines(&waiter);
            for index in 0..self.wait_of(&waiter).list.len() {
                let element = self.entry(&waiter, index).element.clone();
                self.take(&waiter, &element);
            }
            self.set_outcome(&waiter, Outcome::Ready(0));
        }
    }

    /// While it waits, a thread lends its importance to somebody else than until now.
    fn lend(&mut self, waiter: &Waiter<O>, loan: Loan<O>) {
        let state = waiter.state.get_mut(&mut self.key);
        let old = core::mem::replace(&mut state.loan, loan.clone());
        if state.importance() == Importance::Normal {
            // As in `set_owner`.
            self.change_lenders(loan, true);
            self.change_lenders(old, false);
        }
    }

    /// One more lends its importance there, or one less. If that changes the importance of a
    /// thread, the same happens where that one lends it.
    fn change_lenders(&mut self, mut loan: Loan<O>, is_more: bool) {
        let count = |lenders: usize| if is_more { lenders + 1 } else { lenders - 1 };
        loop {
            loan = match loan {
                Loan::Nobody => return,
                Loan::Word(word) => {
                    let place = self.words.get_mut(&word).expect("somebody waits for it");
                    let before = place.lenders;
                    place.lenders = count(before);
                    if (before > 0) == (place.lenders > 0) {
                        return;
                    }
                    place.owner.clone().map_or(Loan::Nobody, Loan::Thread)
                }
                Loan::Thread(waiter) => {
                    let state = waiter.state.get_mut(&mut self.key);
                    let before = state.importance();
                    state.lenders = count(state.lenders);
                    let importance = state.importance();
                    if importance == before {
                        return;
                    }
                    if let Some(id) = state.id {
                        self.world.set_importance(id, importance);
                    }
                    state.loan.clone()
                }
            }
        }
    }
}
