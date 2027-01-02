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

//! Events, words of memory, and waiting for anything.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::{offset_of, size_of};

use alisio_abi::program::*;
use alisio_arch::cpu;
use alisio_kcore::waits::{Mode, WordSize};

use super::{Answer, Caller, find_room, to_handle};
use crate::memory::Room;
use crate::process::{Object, Thread};
use crate::time;
use crate::waits::{self, Element, Entry, Event, Outcome, Owner, Waiter};

const CONDITION: usize = size_of::<Condition>();
const _: () = assert!(
    offset_of!(Condition, handle) == 4 && offset_of!(Condition, address) == 8 && CONDITION == 24,
    "`read_condition` expects it like this"
);

impl Caller<'_> {
    pub(super) fn create_event(&self, options: u64) -> Answer {
        let clears = match options {
            0 => true,
            MANUAL => false,
            _ => return Err(Error::BAD_ARGUMENT),
        };
        let _room = find_room()?;
        self.give(Object::Event(Arc::new(Event::new(clears))), first_rights::EVENT)
    }

    pub(super) fn signal(&self, event: u64) -> Answer {
        let event = self.object::<Event>(event, Rights::SIGNAL)?;
        waits::with(|waits| waits.signal(&event));
        Ok(0)
    }

    pub(super) fn clear(&self, event: u64) -> Answer {
        let event = self.object::<Event>(event, Rights::SIGNAL)?;
        waits::with(|waits| waits.clear(&event));
        Ok(0)
    }

    pub(super) fn interrupt(&self, thread: u64) -> Answer {
        let thread = self.object::<Thread>(thread, Rights::CONTROL)?;
        waits::with(|waits| waits.interrupt(&thread.waiter));
        Ok(0)
    }

    pub(super) fn wait(&self, mode: u64, address: u64, count: u64, limit: u64) -> Answer {
        let mode = match mode {
            ANY => Mode::Any,
            ALL if count > 0 => Mode::All,
            _ => return Err(Error::BAD_ARGUMENT),
        };
        if count > MAX_CONDITIONS as u64 {
            return Err(Error::BAD_ARGUMENT);
        }
        // Each word can need a page, in the worst case.
        let room = Room::new(Room::SMALL + count).ok_or(Error::OUT_OF_MEMORY)?;
        let mut list = Vec::with_capacity(count as usize);
        // What has to exist until the end: the sides of the channels, so that they are open, and
        // the memory of the words.
        let mut kept = Vec::with_capacity(count as usize);
        for index in 0..count {
            let address = address.checked_add(index * CONDITION as u64).ok_or(Error::BAD_ADDRESS)?;
            let element = self.read_condition(address, count == 1, &mut kept)?;
            if matches!(element, Element::Same { .. }) && mode == Mode::All {
                return Err(Error::BAD_ARGUMENT);
            }
            list.push(Entry::from(element));
        }
        match self.wait_for(mode, list, limit, room) {
            Outcome::Ready(index) => Ok(index as u64),
            Outcome::Interrupted => Err(Error::INTERRUPTED),
            Outcome::TimedOut => Err(Error::TIMED_OUT),
            Outcome::Message(_) | Outcome::Closed => unreachable!("it did not ask for a message"),
        }
    }

    pub(super) fn wait_for(&self, mode: Mode, list: Vec<Entry>, limit: u64, room: Room) -> Outcome {
        let (until, waiter) = (time::instant(limit), &self.thread.waiter);
        let can_wait = !time::has_come(until);
        let outcome = waits::with(|waits| waits.begin(waiter, mode, list, can_wait));
        drop(room);
        outcome.unwrap_or_else(|| waits::block(waiter, self.process, until))
    }

    /// The program can change it at any moment, so it is only read once.
    fn read_condition(&self, address: u64, is_alone: bool, kept: &mut Vec<Object>) -> Result<Element, Error> {
        let mut bytes = [0; CONDITION];
        self.view.read(address, &mut bytes)?;
        let small = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let large = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let (kind, handle) = (ConditionKind(small(0)), u64::from(small(4)));
        let (address, value) = (large(8), large(16));
        if let Some(size) = size_of_word(kind) {
            if handle != 0 && !is_alone {
                return Err(Error::BAD_ARGUMENT);
            }
            let owner = self.owner(handle)?;
            return self.word(address, size, value, owner, kept);
        }
        if (address, value) != (0, 0) || kind.0 == 0 || kind.0 > ConditionKind::CLOSED.0 {
            return Err(Error::BAD_ARGUMENT);
        }
        // Otherwise the CPU could go on for a moment with a kind that does not exist.
        cpu::wait_for_checks();
        let mut interrupt = None;
        let pick = |object: &Object| {
            Some(match (kind, object) {
                (ConditionKind::ACTIVE, Object::Event(event)) => Element::Notice(event.clone()),
                (ConditionKind::ACTIVE, Object::Interrupt(line)) => {
                    interrupt = Some(line.clone());
                    Element::Notice(line.event.clone())
                }
                (ConditionKind::ENDED, Object::Process(process)) => Element::Notice(process.over.clone()),
                (ConditionKind::ENDED, Object::Thread(thread)) => Element::Notice(thread.over.clone()),
                (ConditionKind::ENDED, Object::Group(group)) => Element::Notice(group.0.over.clone()),
                (ConditionKind::CLOSED, Object::Reply(reply)) => Element::GivenUp(reply.0.clone()),
                (kind, Object::Channel(channel)) => {
                    let end = channel.0.clone();
                    match kind {
                        ConditionKind::MESSAGE => Element::Message(end),
                        ConditionKind::ROOM => Element::Room(end),
                        ConditionKind::CLOSED => Element::Closed(end),
                        _ => return None,
                    }
                }
                _ => return None,
            })
        };
        let handle = to_handle(handle)?;
        let handles = self.process.handles.lock();
        let element = handles.get(handle, Rights::WAIT, pick)?;
        let keep = |object: &Object| Some(matches!(object, Object::Channel(_)).then(|| object.clone()));
        kept.extend(handles.get(handle, Rights::NONE, keep)?);
        drop(handles);
        cpu::wait_for_checks();
        if let Some(interrupt) = interrupt {
            interrupt.prepare_to_wait();
        }
        Ok(element)
    }

    /// The threads that wait for a word lend their importance to this one, if there is one.
    fn owner(&self, handle: u64) -> Result<Option<Arc<Waiter>>, Error> {
        match handle {
            0 => Ok(None),
            handle => Ok(Some(self.object::<Thread>(handle, Rights::WAIT)?.waiter.clone())),
        }
    }

    fn next_owner(&self, number: u64) -> Result<Owner, Error> {
        match number {
            FIRST_WOKEN => Ok(Owner::FirstWoken),
            handle => self.owner(handle).map(Owner::Thread),
        }
    }

    fn word(
        &self,
        address: u64,
        size: WordSize,
        value: u64,
        owner: Option<Arc<Waiter>>,
        kept: &mut Vec<Object>,
    ) -> Result<Element, Error> {
        if !address.is_multiple_of(size as u64) {
            return Err(Error::BAD_ADDRESS);
        }
        let (word, place, memory) = self.view.find_word(address)?;
        kept.push(Object::Memory(memory));
        Ok(Element::Same { word, place, size, value, owner })
    }

    pub(super) fn wake(&self, address: u64, count: u64, owner: u64) -> Answer {
        let owner = self.next_owner(owner)?;
        let (word, _, _memory) = self.view.find_word(address)?;
        Ok(waits::with(|waits| waits.wake(word, count as usize, owner)) as u64)
    }

    pub(super) fn requeue(&self, [address, value, size, counts, to, owner]: [u64; 6]) -> Answer {
        let size = match size {
            1 => WordSize::One,
            2 => WordSize::Two,
            4 => WordSize::Four,
            8 => WordSize::Eight,
            _ => return Err(Error::BAD_ARGUMENT),
        };
        let owner = self.next_owner(owner)?;
        let _room = find_room()?;
        let mut kept = Vec::with_capacity(1);
        let from = self.word(address, size, value, None, &mut kept)?;
        let (to, _, _memory) = self.view.find_word(to)?;
        let (wake, limit) = (counts as u32 as usize, (counts >> 32) as usize);
        let result = waits::with(|waits| waits.requeue(&from, to, wake, limit, owner));
        let (woken, moved) = result.map_err(|_| Error::CHANGED)?;
        Ok(woken as u64 | (moved as u64) << 32)
    }
}

fn size_of_word(kind: ConditionKind) -> Option<WordSize> {
    match kind {
        ConditionKind::NOT_SAME_1 => Some(WordSize::One),
        ConditionKind::NOT_SAME_2 => Some(WordSize::Two),
        ConditionKind::NOT_SAME_4 => Some(WordSize::Four),
        ConditionKind::NOT_SAME_8 => Some(WordSize::Eight),
        _ => None,
    }
}
