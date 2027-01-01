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

//! Events, words of memory, and waiting: see `alisio_abi::program` for what each call needs and
//! gives.

use core::sync::atomic::AtomicU32;

use alisio_abi::program::*;

use crate::call;
use crate::objects::to_handle;

/// See [`TIME`].
pub fn now() -> u64 {
    // SAFETY: nothing changes.
    unsafe { call(TIME, []) }.expect("it never fails")
}

/// That long from now, as a limit for something that waits.
pub fn after(nanoseconds: u64) -> u64 {
    now().saturating_add(nanoseconds)
}

/// `options` are 0 or [`MANUAL`].
pub fn create_event(options: u64) -> Result<Handle, Error> {
    // SAFETY: nobody sees it yet.
    unsafe { call(CREATE_EVENT, [options]) }.map(to_handle)
}

pub fn signal(event: Handle) -> Result<(), Error> {
    // SAFETY: whoever gave the handle allows it, as in all those that follow.
    unsafe { call(SIGNAL, [event.0.into()]) }.map(drop)
}

pub fn clear(event: Handle) -> Result<(), Error> {
    // SAFETY: as above.
    unsafe { call(CLEAR, [event.0.into()]) }.map(drop)
}

pub fn interrupt(thread: Handle) -> Result<(), Error> {
    // SAFETY: as above.
    unsafe { call(INTERRUPT, [thread.0.into()]) }.map(drop)
}

/// Waits for something that is not a word.
pub fn on(kind: ConditionKind, handle: Handle) -> Condition {
    Condition { kind, handle, address: 0, value: 0 }
}

/// Waits until `word` is not `value`, or for [`wake`]. If `owner` is not 0, it is the thread that
/// makes everybody wait there.
pub fn not_same(word: &AtomicU32, value: u32, owner: Handle) -> Condition {
    let address = word.as_ptr() as u64;
    Condition { kind: ConditionKind::NOT_SAME_4, handle: owner, address, value: value.into() }
}

fn wait(mode: u64, list: &[Condition], limit: u64) -> Result<usize, Error> {
    // SAFETY: the kernel only reads the list, and the words that it names.
    unsafe { call(WAIT, [mode, list.as_ptr() as u64, list.len() as u64, limit]) }.map(|index| index as usize)
}

/// Until something in the list is ready. Gives which.
pub fn wait_any(list: &[Condition], limit: u64) -> Result<usize, Error> {
    wait(ANY, list, limit)
}

/// Until something in the list is ready or it is that time, for those that then look at how everything is.
pub fn until_any(list: &[Condition], limit: u64) {
    match wait_any(list, limit) {
        Ok(_) | Err(Error::TIMED_OUT | Error::INTERRUPTED) => (),
        Err(Error::OUT_OF_MEMORY) => pause(),
        // It would never wait, and use a CPU all the time without anybody noticing.
        Err(error) => panic!("it cannot wait for that: {error:?}"),
    }
}

/// Something is wrong at this moment, like a lack of memory, and maybe not in a while.
pub fn pause() {
    const PAUSE: u64 = 10_000_000;
    _ = wait_any(&[], after(PAUSE));
}

/// Until everything in the list is ready at the same instant.
pub fn wait_all(list: &[Condition], limit: u64) -> Result<(), Error> {
    wait(ALL, list, limit).map(drop)
}

pub fn wait_for(kind: ConditionKind, handle: Handle, limit: u64) -> Result<(), Error> {
    wait_any(&[on(kind, handle)], limit).map(drop)
}

/// Those that still wait for a word will wait for `owner`: 0, a thread, or [`FIRST_WOKEN`].
pub fn wake(word: &AtomicU32, count: u64, owner: u64) -> Result<u64, Error> {
    // SAFETY: whoever waits for a word is ready for this.
    unsafe { call(WAKE, [word.as_ptr() as u64, count, owner]) }
}

/// If `from` still is `value`, wakes up some of those that wait there, and makes others wait for
/// `to`. Gives how many of each.
pub fn requeue(
    from: &AtomicU32,
    value: u32,
    to: &AtomicU32,
    [woken, moved]: [u32; 2],
    owner: u64,
) -> Result<[u32; 2], Error> {
    let counts = u64::from(woken) | u64::from(moved) << 32;
    let arguments = [from.as_ptr() as u64, value.into(), 4, counts, to.as_ptr() as u64, owner];
    // SAFETY: as above.
    unsafe { call(REQUEUE, arguments) }.map(|counts| [counts as u32, (counts >> 32) as u32])
}
