//! Groups of programs, which have limits and end together, and how much they use: see [`CREATE_GROUP`].

use alisio_abi::program::*;

use crate::call;
use crate::objects::to_handle;

/// That of this program, for the calls that get a group.
pub const OWN: Handle = Handle(0);

pub fn create_group(parent: Handle) -> Result<Handle, Error> {
    // SAFETY: there is nothing in it yet.
    unsafe { call(CREATE_GROUP, [parent.0.into()]) }.map(to_handle)
}

/// Of [`MEMORY`] or [`THREADS`].
pub fn set_limit(group: Handle, resource: u64, limit: u64) -> Result<(), Error> {
    // SAFETY: at most, others get errors.
    unsafe { call(SET_LIMIT, [group.0.into(), resource, limit]) }.map(drop)
}

/// How much of [`MEMORY`] or [`THREADS`] it has now.
pub fn used(group: Handle, resource: u64) -> Result<u64, Error> {
    look_at(group, resource, USED)
}

pub fn limit(group: Handle, resource: u64) -> Result<u64, Error> {
    look_at(group, resource, LIMIT)
}

fn look_at(group: Handle, resource: u64, what: u64) -> Result<u64, Error> {
    // SAFETY: nothing changes.
    unsafe { call(LOOK_AT_GROUP, [group.0.into(), resource, what]) }
}

/// Of [`ALL_MEMORY`] or [`FREE_MEMORY`] of the computer. `machine` must allow it.
pub fn look_at_machine(machine: Handle, what: u64) -> Result<u64, Error> {
    // SAFETY: nothing changes.
    unsafe { call(LOOK_AT_MACHINE, [machine.0.into(), what]) }
}
