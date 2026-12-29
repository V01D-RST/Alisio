//! Channels, and what goes through them: see `alisio_abi::program` for what each call needs and
//! gives.

use alisio_abi::program::*;

use crate::call;
use crate::objects::to_handle;

/// The two sides of a channel.
pub fn create_channel() -> Result<[Handle; 2], Error> {
    // SAFETY: nobody sees it yet.
    let sides = unsafe { call(CREATE_CHANNEL, []) }?;
    Ok([sides & u64::from(u32::MAX), sides >> 32].map(to_handle))
}

/// If it works, the handles of the letter are not of this program any more.
pub fn send(channel: Handle, letter: &Letter) -> Result<(), Error> {
    // SAFETY: the kernel only reads the letter.
    unsafe { call(SEND, [channel.0.into(), letter as *const Letter as u64]) }.map(drop)
}

/// Gives what is needed to answer, if the sender waits for that.
pub fn receive(channel: Handle, letter: &mut Letter, limit: u64) -> Result<Option<Handle>, Error> {
    // SAFETY: the kernel only writes in the letter, and anything is valid there.
    let reply = unsafe { call(RECEIVE, [channel.0.into(), letter as *mut Letter as u64, limit]) }?;
    Ok(Some(reply).filter(|reply| *reply != 0).map(to_handle))
}

/// Sends the letter and waits for the answer, which takes its place.
pub fn ask(channel: Handle, letter: &mut Letter, limit: u64) -> Result<(), Error> {
    // SAFETY: as above.
    unsafe { call(CALL, [channel.0.into(), letter as *mut Letter as u64, limit]) }.map(drop)
}

pub fn answer(reply: Handle, letter: &Letter) -> Result<(), Error> {
    // SAFETY: the kernel only reads the letter.
    unsafe { call(REPLY, [reply.0.into(), letter as *const Letter as u64]) }.map(drop)
}

/// The process and the space of this program, which the first one gets in its channel.
pub fn receive_own(channel: Handle) -> Result<[Handle; 2], Error> {
    let mut letter = Letter::EMPTY;
    receive(channel, &mut letter, NOW)?;
    Ok(letter.handles().try_into().expect("it has both"))
}
