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

//! Channels, and what goes through them.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::{offset_of, size_of};

use alisio_abi::program::*;
use alisio_arch::cpu;
use alisio_kcore::waits::{self as logic, Mode, SendError};

use super::{Answer, Caller, find_room};
use crate::process::Object;
use crate::time;
use crate::waits::{self, Channel, Element, End, Message, Outcome, Parcel, Reply};

/// What goes before the bytes.
const HEADER: usize = offset_of!(Letter, bytes);
const _: () = assert!(HEADER == 4 * (2 + Letter::MAX_HANDLES), "there is something in between");
const LETTER: usize = size_of::<Letter>();

impl Caller<'_> {
    pub(super) fn create_channel(&self) -> Answer {
        let _room = find_room()?;
        let [one, other] = End::pair().map(|end| Object::Channel(Arc::new(Channel(end))));
        let one = self.give(one, first_rights::CHANNEL)?;
        let other = self.give(other, first_rights::CHANNEL).inspect_err(|_| _ = self.close(one))?;
        Ok(one | other << 32)
    }

    pub(super) fn send(&self, channel: u64, letter: u64) -> Answer {
        let channel = self.object::<Channel>(channel, Rights::WRITE)?;
        let _room = find_room()?;
        let (message, handles) = self.pack(letter, Some(&channel))?;
        let mut parcel = Parcel::from([message]);
        let result = waits::with(|waits| waits.send(&channel.0, &mut parcel));
        self.let_go(handles, parcel);
        result.map(|()| 0).map_err(to_error)
    }

    pub(super) fn receive(&self, channel: u64, letter: u64, limit: u64) -> Answer {
        let channel = self.object::<Channel>(channel, Rights::READ)?;
        self.view.check_writable(letter, LETTER)?;
        let room = find_room()?;
        let list = alloc::vec![Element::Take(channel.0.clone()).into()];
        let message = to_message(self.wait_for(Mode::Any, list, limit, room))?;
        self.unpack(message, letter).unwrap_or_else(|message| {
            let mut parcel = Parcel::from([message]);
            waits::with(|waits| waits.put_back(&channel.0, &mut parcel));
            Err(Error::OUT_OF_MEMORY)
        })
    }

    pub(super) fn call(&self, channel: u64, letter: u64, limit: u64) -> Answer {
        let channel = self.object::<Channel>(channel, Rights::WRITE)?;
        self.view.check_writable(letter, LETTER)?;
        let room = find_room()?;
        let (mut message, handles) = self.pack(letter, Some(&channel))?;
        let reply = Arc::new(logic::Reply::new());
        message.reply = Some(Object::Reply(Arc::new(Reply(reply.clone()))));
        let mut parcel = Parcel::from([message]);
        let (until, waiter) = (time::instant(limit), &self.thread.waiter);
        let can_wait = !time::has_come(until);
        let result = waits::with(|waits| waits.call(waiter, &channel.0, &reply, &mut parcel, can_wait));
        self.let_go(handles, parcel);
        drop(room);
        if let Some(outcome) = result.map_err(to_error)? {
            return to_message(outcome).map(|_| unreachable!("nobody has seen the question"));
        }
        let message = to_message(waits::block(waiter, self.process, until));
        let answer = message.and_then(|m| self.unpack(m, letter).unwrap_or(Err(Error::OUT_OF_MEMORY)));
        if answer.is_err() {
            // The question is not there any more. Whoever removes the letter does not want to know.
            self.view.write(letter, &[0; offset_of!(Letter, handles)]).ok();
        }
        answer
    }

    pub(super) fn reply(&self, handle: u64, letter: u64) -> Answer {
        let reply = self.object::<Reply>(handle, Rights::WRITE)?;
        let _room = find_room()?;
        let (message, handles) = self.pack(letter, None)?;
        let mut parcel = Parcel::from([message]);
        let result = waits::with(|waits| waits.answer(&reply.0, &mut parcel));
        self.let_go(handles, parcel);
        result.map_err(to_error)?;
        // It may not be there any more: the program could even send it in the answer.
        self.close(handle).ok();
        Ok(0)
    }

    /// Makes a message with what the program has written, which is only read once. Its handles stop
    /// being valid, until [`Self::let_go`]. It cannot have either side of `channel`.
    fn pack(&self, letter: u64, channel: Option<&Channel>) -> Result<(Message, Vec<Handle>), Error> {
        let mut header = [0; HEADER];
        self.view.read(letter, &mut header)?;
        let mut numbers = header.as_chunks().0.iter().map(|bytes| u32::from_le_bytes(*bytes));
        let mut next = || numbers.next().expect("they are in the header");
        let (len, count) = (next() as usize, next() as usize);
        if len > Letter::MAX_LEN || count > Letter::MAX_HANDLES {
            return Err(Error::BAD_ARGUMENT);
        }
        cpu::wait_for_checks();
        let mut bytes = alloc::vec![0; len];
        self.view.read(letter + HEADER as u64, &mut bytes)?;

        let (mut taken, mut objects) = (Vec::with_capacity(count), Vec::with_capacity(count));
        let mut handles = self.process.handles.lock();
        let mut result = (0..count).try_for_each(|_| {
            let handle = Handle(next());
            objects.push(handles.take(handle, Rights::SEND)?);
            taken.push(handle);
            Ok(())
        });
        drop(handles);
        let is_forbidden = |object: &Object| match (object, channel) {
            (Object::Channel(object), Some(channel)) => object.0.is_same_channel(&channel.0),
            _ => false,
        };
        if result.is_ok() && objects.iter().any(|(object, _)| is_forbidden(object)) {
            result = Err(Error::BAD_ARGUMENT);
        }
        let message = Message { bytes, objects, reply: None };
        match result {
            Ok(()) => Ok((message, taken)),
            Err(e) => {
                self.let_go(taken, Parcel::from([message]));
                Err(e)
            }
        }
    }

    /// After [`Self::pack`]: if the message is still there, the program has its handles again.
    /// Otherwise, they are closed.
    fn let_go(&self, taken: Vec<Handle>, mut parcel: Parcel) {
        let message = parcel.pop_front();
        let (objects, _reply) = message.map_or((None, None), |m| (Some(m.objects), m.reply));
        let mut handles = self.process.handles.lock();
        match objects {
            Some(objects) => {
                let pairs = taken.into_iter().zip(objects);
                pairs.for_each(|(handle, (object, _))| handles.put_back(handle, object));
            }
            None => taken.into_iter().for_each(|handle| handles.release(handle)),
        }
    }

    /// Gives a message to the program, and the handle to answer it. If there is no memory for the
    /// handles, the message comes back.
    fn unpack(&self, message: Message, letter: u64) -> Result<Answer, Message> {
        let Ok(_room) = find_room() else { return Err(message) };
        let count = message.objects.len() + usize::from(message.reply.is_some());
        let mut handles = self.process.handles.lock();
        if handles.reserve(count).is_err() {
            drop(handles);
            return Err(message);
        }
        let mut insert = |object, rights| {
            let handle = handles.insert(object, rights);
            handle.map_err(|(_, e)| e).expect("there is room for all").0
        };
        let Message { bytes, objects, reply } = message;
        let mut header = [0; HEADER];
        let numbers = [bytes.len() as u32, objects.len() as u32].into_iter();
        let numbers = numbers.chain(objects.into_iter().map(|(object, rights)| insert(object, rights)));
        let places = header.as_chunks_mut().0.iter_mut();
        places.zip(numbers).for_each(|(place, number)| *place = number.to_le_bytes());
        let reply = reply.map_or(0, |reply| insert(reply, first_rights::REPLY));
        drop(handles);
        // It could write there before. If it cannot any more, it does not know what it has got, and
        // that only is a problem of its own.
        let result = self.view.write(letter, &header);
        let result = result.and_then(|()| self.view.write(letter + HEADER as u64, &bytes));
        Ok(result.map(|()| reply.into()))
    }
}

fn to_error(error: SendError) -> Error {
    match error {
        SendError::Full => Error::FULL,
        SendError::Closed => Error::CLOSED,
        SendError::Nested => Error::BAD_ARGUMENT,
    }
}

fn to_message(outcome: Outcome) -> Result<Message, Error> {
    match outcome {
        Outcome::Message(message) => Ok(message),
        Outcome::Interrupted => Err(Error::INTERRUPTED),
        Outcome::TimedOut => Err(Error::TIMED_OUT),
        Outcome::Closed => Err(Error::CLOSED),
        Outcome::Ready(_) => unreachable!("it only waited for a message"),
    }
}
