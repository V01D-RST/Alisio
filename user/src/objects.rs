//! Objects of the kernel: see `alisio_abi::program` for what each call needs and gives.

use alisio_abi::program::*;

use crate::call;

fn to_handle(value: u64) -> Handle {
    Handle(value.try_into().expect("handles have 32 bits"))
}

pub fn close(handle: Handle) -> Result<(), Error> {
    // SAFETY: at most, others get errors.
    unsafe { call(CLOSE, [handle.0.into()]) }.map(drop)
}

pub fn copy(handle: Handle, rights: Rights) -> Result<Handle, Error> {
    // SAFETY: nothing else changes.
    unsafe { call(COPY, [handle.0.into(), rights.0.into()]) }.map(to_handle)
}

pub fn create_memory(size: u64) -> Result<Handle, Error> {
    // SAFETY: nobody sees it yet.
    unsafe { call(CREATE_MEMORY, [size]) }.map(to_handle)
}

pub fn create_space() -> Result<Handle, Error> {
    // SAFETY: nobody sees it yet.
    unsafe { call(CREATE_SPACE, []) }.map(to_handle)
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
    let arguments = [space.0.into(), address, memory.0.into(), offset, size, access.0.into()];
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
    // SAFETY: nothing runs yet.
    unsafe { call(CREATE_PROCESS, [space.0.into()]) }.map(to_handle)
}

/// # Safety
/// If it is a thread of this program, it must be able to run that code with that stack.
pub unsafe fn start_thread(
    process: Handle,
    code: u64,
    stack: u64,
    number: u64,
    given: Option<Handle>,
) -> Result<Handle, Error> {
    let given = given.map_or(0, |handle| handle.0.into());
    // SAFETY: promised by the caller.
    unsafe { call(START_THREAD, [process.0.into(), code, stack, number, given]) }.map(to_handle)
}

/// Ends this thread, and the program if there are no others.
pub fn exit_thread() -> ! {
    // SAFETY: nothing continues after this.
    let result = unsafe { call(EXIT_THREAD, []) };
    unreachable!("the kernel did not end the thread: {result:?}")
}

pub fn kill(process: Handle) -> Result<(), Error> {
    // SAFETY: whoever gave the handle allows it.
    unsafe { call(KILL, [process.0.into()]) }.map(drop)
}

pub fn status(handle: Handle) -> Result<Status, Error> {
    // SAFETY: nothing changes.
    unsafe { call(STATUS, [handle.0.into()]) }.map(Status)
}
