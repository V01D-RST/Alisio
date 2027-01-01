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

//! Measures how long the kernel takes to do what programs ask for the most. Somebody asks for it by typing
//! `medir`: see `system::shell`.
//!
//! It writes the lines that `cargo xtask measure` looks for, and their names are explained in
//! docs/rendimiento/README.md. For some of them it needs another program, which is this same file: it starts
//! it, and that one only answers.
#![no_std]
#![no_main]

use core::hint::spin_loop;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::*;
use system::birth::{Given, receive_own};
use system::doors::connect;
use system::guests::enter;
use system::messages::{answer, ask, create_channel, receive};
use system::names::Name;
use system::objects::{Owned, clone_space, close, create_memory, create_space, map, map_as, unmap};
use system::programs::{Limits, start_one};
use system::server::{Event, Server, give_door};
use system::threads::{self, Own, Team};
use system::waits::{after, create_event, now, signal, wait_any, wait_for};
use system::{call, log};

system::entry!(main);

const MS: u64 = 1_000_000;

/// Nothing here takes this long. If something does, it is better to say so than to wait for ever.
fn soon() -> u64 {
    after(30_000 * MS)
}

/// What the other one starts with.
const PARTNER: u64 = 1;

fn main(number: u64, channel: Handle) -> u32 {
    let own = receive_own(channel).expect("whoever started this left them there");
    if number == PARTNER {
        return serve(channel);
    }
    let limits = Limits { memory: 4 << 20, threads: 4 };
    let partner = start_one(&own, "measure", PARTNER, limits, Given::default());
    let partner = partner.expect("whoever started this lets it start others");
    let [door, side] = create_channel().expect("there is memory").map(Owned::new);
    give_door(partner.channel.get(), Name::new("measure"), side.get()).expect("it has just started");
    let peer = connect(door.get(), soon()).expect("it is there");
    // It may not be ready yet.
    let peer = peer.get();
    ask(peer, &mut Letter::EMPTY.clone(), soon()).expect("it answers everything");
    let cpus = (own.cpus as usize).min(threads::MOST / 2);

    // SAFETY: it does nothing.
    let nothing = || unsafe { call(LAST_CALL + 1, []) };
    let one_call = fastest(|| _ = nothing());
    log!("measured: call {one_call} ns, guest call {} ns", guest_call(own.space));
    let (clone, first_write) = clone_of(own.space);
    log!("measured: clone {clone} ns, first write {first_write} ns");
    let mut team = Team::new(own.process, own.space, 2 * cpus);
    let (one_switch, message) = with_partner(&mut team, peer);
    log!("measured: idle switch {one_switch} ns, idle message {message} ns");
    // The kernel would choose the other CPUs while they have nothing to do.
    IS_BUSY.store(true, Ordering::Relaxed);
    (1..cpus).for_each(|_| _ = team.start(keep_busy, 0));
    let (one_switch, message) = with_partner(&mut team, peer);
    log!("measured: switch {one_switch} ns, message {message} ns");
    IS_BUSY.store(false, Ordering::Relaxed);
    team.join();
    log!("measured: full switch {} ns", switch_everywhere(&mut team, cpus));
    0
}

fn serve(channel: Handle) -> u32 {
    let mut server = Server::new(channel);
    loop {
        match server.wait() {
            Event::Opened(client) => answer_everything(server.channel(client).expect("it has just come")),
            Event::Request(..) | Event::Closed(_) | Event::Own => (),
            Event::Finish => return 0,
        }
    }
}

/// Until the connection is closed. Looking at anything else would also be measured.
fn answer_everything(connection: Handle) {
    let mut letter = Letter::EMPTY;
    while let Ok(reply) = receive(connection, &mut letter, NEVER) {
        reply.into_iter().for_each(|reply| _ = answer(reply, &letter));
    }
}

/// Nanoseconds that `job` takes, in the best of several attempts: something disturbs the others.
fn fastest(mut job: impl FnMut()) -> u64 {
    /// Long enough for what asking for the time takes not to matter, and shorter than the turn of a
    /// thread.
    const ATTEMPT: u64 = MS / 2;
    const ATTEMPTS: u32 = 20;
    let mut measure = |count| {
        let start = now();
        (0..count).for_each(|_| job());
        now() - start
    };
    let mut count = 1;
    while measure(count) < ATTEMPT {
        count *= 2;
    }
    (0..ATTEMPTS).map(|_| measure(count)).min().expect("there are several") / count
}

/// How long a call of a program of another system takes, if its translator does nothing: the program
/// calls, and its translator hears it and lets it go on.
fn guest_call(own_space: Handle) -> u64 {
    /// syscall; jmp -4
    const CODE: [u8; 4] = [0x0f, 0x05, 0xeb, 0xfc];
    const PLACE: u64 = 0x40_0000;
    let (read, write) = (Rights::READ, Rights::WRITE);
    let memory = create_memory(PAGE_SIZE).expect("there is memory");
    map(own_space, PLACE, memory, 0, PAGE_SIZE, read.and(write)).expect("nothing is there");
    // SAFETY: it is there, and nothing else uses it.
    unsafe {
        (PLACE as *mut [u8; CODE.len()]).write(CODE);
        unmap(own_space, PLACE, PAGE_SIZE).expect("it is there");
    }
    let space = create_space().expect("there is memory");
    map(space, PLACE, memory, 0, PAGE_SIZE, read.and(Rights::EXECUTE)).expect("it is empty");
    let mut guest = Guest::default();
    guest.registers.rip = PLACE;
    // SAFETY: this program has nothing below its part of the addresses.
    let result = fastest(|| assert_eq!(unsafe { enter(space, &mut guest) }, Ok(Reason::CALL)));
    [space, memory].into_iter().for_each(|handle| close(handle).expect("it is open"));
    result
}

/// How long it takes to copy a space with [`COPIED_PAGES`] that each copy has for itself, and then to
/// write for the first time in one of them, while the copy is there.
fn clone_of(own_space: Handle) -> (u64, u64) {
    const COPIED_PAGES: u64 = 256;
    const SIZE: u64 = COPIED_PAGES * PAGE_SIZE;
    // Below that, it only sees the program of `guest_call`.
    const PLACE: u64 = UPPER_PART.start + 0x1000_0000;
    const ATTEMPTS: u32 = 20;
    let memory = create_memory(SIZE).expect("there is memory");
    let access = Rights::READ.and(Rights::WRITE);
    map_as(COPIED, own_space, PLACE, memory, 0, SIZE, access).expect("nothing is there");
    close(memory).expect("it is open");
    let attempt = |_| {
        let start = now();
        let copy = clone_space(own_space).expect("there is memory");
        let copied = now();
        for page in 0..COPIED_PAGES {
            // SAFETY: it is there, and nothing else uses it.
            unsafe { ((PLACE + page * PAGE_SIZE) as *mut u64).write_volatile(page) };
        }
        let written = now();
        close(copy).expect("it is open");
        (copied - start, (written - copied) / COPIED_PAGES)
    };
    let best = |best: (u64, u64), new: (u64, u64)| (best.0.min(new.0), best.1.min(new.1));
    let result = (0..ATTEMPTS).map(attempt).reduce(best).expect("there are several");
    // SAFETY: nobody uses it any more.
    unsafe { unmap(own_space, PLACE, SIZE) }.expect("it is there");
    result
}

/// Two threads that hand over to each other. Each one waits for its event.
#[repr(align(64))]
struct Pair {
    events: [AtomicU32; 2],
    /// How many times they have gone there and back.
    rounds: AtomicU64,
}

/// For as many as there can be at once.
static PAIRS: [Pair; threads::MOST / 2] = [const { Pair::new() }; threads::MOST / 2];

/// The pairs have to end.
static ARE_OVER: AtomicBool = AtomicBool::new(false);

impl Pair {
    const fn new() -> Self {
        Self { events: [const { AtomicU32::new(0) }; 2], rounds: AtomicU64::new(0) }
    }

    fn open(&self) {
        for event in &self.events {
            event.store(create_event(0).expect("there is memory").0, Ordering::Relaxed);
        }
    }

    fn close(&self) {
        (0..2).for_each(|side| close(self.event(side)).expect("it is open"));
    }

    fn event(&self, side: usize) -> Handle {
        Handle(self.events[side].load(Ordering::Relaxed))
    }

    fn wait(&self, side: usize, limit: u64) {
        wait_for(ConditionKind::ACTIVE, self.event(side), limit).expect("the other one answers");
    }

    /// There and back: two switches, and two calls for each one.
    fn go_round(&self, limit: u64) {
        signal(self.event(1)).expect("it is open");
        self.wait(0, limit);
        self.rounds.store(self.rounds.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
    }

    /// What the first thread does if it has nothing to measure.
    fn lead(&self) {
        let limit = soon();
        while !ARE_OVER.load(Ordering::Relaxed) {
            self.go_round(limit);
        }
        // The other one has seen it, or sees it now.
        signal(self.event(1)).expect("it is open");
    }

    /// The other thread.
    fn follow(&self) {
        let limit = soon();
        loop {
            self.wait(1, limit);
            let is_over = ARE_OVER.load(Ordering::Relaxed);
            // The first one may be waiting for this, even if it is over.
            signal(self.event(0)).expect("it is open");
            if is_over {
                return;
            }
        }
    }
}

/// How long a switch and a message take with the rest of the computer as it is.
fn with_partner(team: &mut Team, peer: Handle) -> (u64, u64) {
    let (pair, limit) = (&PAIRS[0], soon());
    ARE_OVER.store(false, Ordering::Relaxed);
    pair.open();
    let partner = team.start(|own| PAIRS[own.number as usize].follow(), 0);
    let one_switch = fastest(|| pair.go_round(limit)) / 2;
    let mut letter = Letter::EMPTY;
    letter.write(&[0; 8], &[]);
    let message = fastest(|| ask(peer, &mut letter, limit).expect("it answers"));
    ARE_OVER.store(true, Ordering::Relaxed);
    signal(pair.event(1)).expect("it is open");
    wait_for(ConditionKind::ENDED, partner, limit).expect("it has nothing else to do");
    pair.close();
    (one_switch, message)
}

/// How long a switch takes when every CPU does nothing else. If it is much longer than with only one
/// of them, they are waiting for each other.
fn switch_everywhere(team: &mut Team, cpus: usize) -> u64 {
    const ATTEMPT: u64 = 10 * MS;
    const ATTEMPTS: u32 = 3;
    let pairs = &PAIRS[..cpus];
    ARE_OVER.store(false, Ordering::Relaxed);
    for (number, pair) in pairs.iter().enumerate() {
        pair.open();
        team.start(|own| PAIRS[own.number as usize].follow(), number as u64);
        team.start(|own| PAIRS[own.number as usize].lead(), number as u64);
    }
    let switches = || pairs.iter().map(|pair| 2 * pair.rounds.load(Ordering::Relaxed)).sum::<u64>();
    let attempt = |_| {
        let (start, before) = (now(), switches());
        _ = wait_any(&[], after(ATTEMPT));
        let (elapsed, done) = (now() - start, switches() - before);
        elapsed * cpus as u64 / done.max(1)
    };
    let best = (0..ATTEMPTS).map(attempt).min().expect("there are several");
    ARE_OVER.store(true, Ordering::Relaxed);
    team.join();
    pairs.iter().for_each(Pair::close);
    best
}

/// Whether some threads have to keep the CPUs busy.
static IS_BUSY: AtomicBool = AtomicBool::new(false);

fn keep_busy(_: Own) {
    while IS_BUSY.load(Ordering::Relaxed) {
        spin_loop();
    }
}
