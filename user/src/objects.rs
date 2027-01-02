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

//! Objects of the kernel: see `alisio_abi::program` for what each call needs and gives.

use alisio_abi::program::*;

use crate::call;
use crate::groups::OWN;

pub fn to_handle(value: u64) -> Handle {
    Handle(value.try_into().expect("handles have 32 bits"))
}

pub fn close(handle: Handle) -> Result<(), Error> {
    // SAFETY: at most, others get errors.
    unsafe { call(CLOSE, [handle.0.into()]) }.map(drop)
}

/// A handle that is closed when it is not needed any more.
#[derive(Debug)]
pub struct Owned(Handle);

impl Owned {
    /// Nobody else can close it.
    pub fn new(handle: Handle) -> Self {
        Self(handle)
    }

    pub fn get(&self) -> Handle {
        self.0
    }

    /// Leaves it open, or it already belongs to another program.
    pub fn release(self) -> Handle {
        core::mem::ManuallyDrop::new(self).0
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // If somebody else closed it, there is nothing left to do.
        _ = close(self.0);
    }
}

pub fn copy(handle: Handle, rights: Rights) -> Result<Handle, Error> {
    // SAFETY: nothing else changes.
    unsafe { call(COPY, [handle.0.into(), rights.0.into()]) }.map(to_handle)
}

pub fn create_memory(size: u64) -> Result<Handle, Error> {
    create_memory_in(OWN, size)
}

/// The same, but `group` pays for it.
pub fn create_memory_in(group: Handle, size: u64) -> Result<Handle, Error> {
    // SAFETY: nobody sees it yet.
    unsafe { call(CREATE_MEMORY, [size, group.0.into()]) }.map(to_handle)
}

pub fn create_space() -> Result<Handle, Error> {
    create_space_in(OWN)
}

/// The same, but `group` pays for it.
pub fn create_space_in(group: Handle) -> Result<Handle, Error> {
    // SAFETY: nobody sees it yet.
    unsafe { call(CREATE_SPACE, [group.0.into()]) }.map(to_handle)
}

/// See [`CLONE`].
pub fn clone_space(space: Handle) -> Result<Handle, Error> {
    clone_space_in(OWN, space)
}

/// The same, but `group` pays for it.
pub fn clone_space_in(group: Handle, space: Handle) -> Result<Handle, Error> {
    // SAFETY: nobody sees it yet, and nothing changes in the first one.
    unsafe { call(CLONE, [space.0.into(), group.0.into()]) }.map(to_handle)
}

/// It never goes over something else.
pub fn map(
    space: Handle,
    address: u64,
    memory: Handle,
    offset: u64,
    size: u64,
    access: Rights,
) -> Result<(), Error> {
    map_as(0, space, address, memory, offset, size, access)
}

/// The same, with [`COPIED`], [`OMITTED`] or [`ZEROED`].
pub fn map_as(
    kind: u64,
    space: Handle,
    address: u64,
    memory: Handle,
    offset: u64,
    size: u64,
    access: Rights,
) -> Result<(), Error> {
    let access = kind | u64::from(access.0);
    let arguments = [space.0.into(), address, memory.0.into(), offset, size, access];
    // SAFETY: only what was not there changes.
    unsafe { call(MAP, arguments) }.map(drop)
}

/// # Safety
/// Nothing can be using that memory, if it is in the space of this program.
pub unsafe fn unmap(space: Handle, address: u64, size: u64) -> Result<(), Error> {
    // SAFETY: promised by the caller.
    unsafe { call(UNMAP, [space.0.into(), address, size]) }.map(drop)
}

pub fn create_process(space: Handle) -> Result<Handle, Error> {
    create_process_in(OWN, space)
}

pub fn create_process_in(group: Handle, space: Handle) -> Result<Handle, Error> {
    // SAFETY: nothing runs yet.
    unsafe { call(CREATE_PROCESS, [space.0.into(), group.0.into()]) }.map(to_handle)
}

/// How a thread starts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Start {
    /// Address of its code.
    pub code: u64,
    /// End of its stack.
    pub stack: u64,
    pub number: u64,
    pub given: Option<Handle>,
    /// Nobody is waiting for what it does. Otherwise, it is as important as this one.
    pub is_background: bool,
}

/// # Safety
/// If it is a thread of this program, it must be able to run that code with that stack.
pub unsafe fn start_thread(process: Handle, start: Start) -> Result<Handle, Error> {
    let given = start.given.map_or(0, |handle| handle.0.into());
    let importance = if start.is_background { BACKGROUND } else { 0 };
    let arguments = [process.0.into(), start.code, start.stack, start.number, given, importance];
    // SAFETY: promised by the caller.
    unsafe { call(START_THREAD, arguments) }.map(to_handle)
}

/// Ends this thread, and the program if there are no others.
pub fn exit_thread() -> ! {
    // SAFETY: nothing continues after this.
    let result = unsafe { call(EXIT_THREAD, []) };
    unreachable!("the kernel did not end the thread: {result:?}")
}

/// Ends a process, or a group with all that it has.
pub fn kill(handle: Handle) -> Result<(), Error> {
    // SAFETY: whoever gave the handle allows it.
    unsafe { call(KILL, [handle.0.into()]) }.map(drop)
}

pub fn status(handle: Handle) -> Result<Status, Error> {
    // SAFETY: nothing changes.
    unsafe { call(STATUS, [handle.0.into()]) }.map(Status)
}
