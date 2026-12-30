//! The first program. For now it only shows that programs can talk to each other, and that one can
//! fail without the others.
#![no_std]
#![no_main]

use alisio_abi::program::*;
use system::log;
use system::messages::{ask, receive_own};
use system::objects::{Owned, status};
use system::programs::{self, Child, StartError};
use system::waits::{after, wait_for};

system::entry!(main);

/// Addresses that nothing else uses.
const ARCHIVE: u64 = 0x1_0000_0000;
const PLACE: u64 = 0x2_0000_0000;

const PAGE_FAULT: u8 = 14;

/// Nothing here takes this long. If something does, it is better to say so than to wait for ever.
fn soon() -> u64 {
    after(10_000_000_000)
}

fn main(_: u64, channel: Handle) -> u32 {
    log!("hello from outside the kernel");
    let own = receive_own(channel).expect("the kernel left them there");
    let archive = programs::archive(&own, ARCHIVE);
    let start = || programs::start(own.space, PLACE, archive?, "adder", 0);
    match start().and_then(|first| talk(first, start)) {
        Ok(()) => 0,
        Err(error) => {
            log!("another program cannot start: {error}");
            1
        }
    }
}

fn talk(first: Child, start: impl Fn() -> Result<Child, StartError>) -> Result<(), StartError> {
    let total = add(&first, 2).and_then(|_| add(&first, 40));
    log!("another program says that 2 and 40 are {}", total.expect("it answers"));

    // It never answers this, so there is an error instead of a wait without an end.
    let answer = ask(first.channel.get(), &mut Letter::EMPTY.clone(), soon());
    assert_eq!(answer, Err(Error::CLOSED));
    assert_eq!(ending(first.process), Status::failed(PAGE_FAULT));
    log!("that program failed, and this one goes on");

    // Another one knows nothing about what the first one did.
    let second = start()?;
    let total = add(&second, 5).and_then(|_| add(&second, 6));
    log!("a new one says that 5 and 6 are {}", total.expect("it answers"));
    let Child { process, channel } = second;
    drop(channel);
    assert_eq!(ending(process), Status::exited(0));
    log!("it ended when nobody needed it");
    Ok(())
}

/// What the program has added up so far.
fn add(adder: &Child, number: u64) -> Result<u64, Error> {
    let mut letter = Letter::EMPTY;
    letter.write(&number.to_le_bytes(), &[]);
    ask(adder.channel.get(), &mut letter, soon())?;
    Ok(u64::from_le_bytes(letter.bytes().try_into().expect("it answers with a number")))
}

fn ending(process: Owned) -> Status {
    wait_for(ConditionKind::ENDED, process.get(), soon()).expect("it can be asked");
    status(process.get()).expect("it can be asked")
}
