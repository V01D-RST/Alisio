//! The first program. For now it only shows that programs can talk to each other, and that one can
//! fail without the others. Afterwards, it measures them.
#![no_std]
#![no_main]

use alisio_abi::program::*;
use system::log;
use system::messages::{ask, receive_own, send};
use system::objects::{Owned, status};
use system::programs::{self, Child, Limits, StartError};
use system::waits::{after, wait_for};

system::entry!(main);

/// Addresses that nothing else uses.
const ARCHIVE: u64 = 0x1_0000_0000;
const PLACE: u64 = 0x2_0000_0000;

/// What each program can have: more than it needs, and much less than what there is.
const ADDER: Limits = Limits { memory: 2 << 20, threads: 4 };
const MEASURE: Limits = Limits { memory: 64 << 20, threads: 200 };

const PAGE_FAULT: u8 = 14;

/// Nothing here takes this long. If something does, it is better to say so than to wait for ever.
fn soon() -> u64 {
    after(10_000_000_000)
}

fn main(_: u64, channel: Handle) -> u32 {
    log!("hello from outside the kernel");
    let own = receive_own(channel).expect("the kernel left them there");
    let archive = programs::archive(&own, ARCHIVE);
    let start = |name, number, limits| programs::start(own.space, PLACE, archive?, name, number, limits);
    let start_adder = || start("adder", 0, ADDER);
    if let Err(error) = start_adder().and_then(|first| talk(first, start_adder)) {
        log!("another program cannot start: {error}");
        return 1;
    }
    let cpus = own.first.map_or(1, |first| first.cpus);
    match measure(|number| start("measure", number, MEASURE), cpus) {
        Ok(Status::ENDED) => (),
        result => log!("the kernel could not be measured: {result:?}"),
    }
    0
}

/// STUB: in each boot, until there is a way to ask for it. Nothing depends on how it ends.
fn measure(start: impl Fn(u64) -> Result<Child, StartError>, cpus: u64) -> Result<Status, StartError> {
    /// It takes much less.
    const LIMIT: u64 = 60_000_000_000;
    let (peer, child) = (start(0)?, start(cpus)?);
    let mut letter = Letter::EMPTY;
    letter.write(&[], &[peer.channel.get()]);
    send(child.channel.get(), &letter)?;
    // When that one ends, the other one sees that nobody can ask it anything, and it ends too.
    peer.channel.release();
    // If it takes longer, both end with this.
    wait_for(ConditionKind::ENDED, child.process.get(), after(LIMIT))?;
    Ok(status(child.process.get())?)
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
    let Child { group: _group, process, channel } = second;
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
