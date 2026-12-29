//! Calls without any sense. The program remembers what each of its handles is, so it knows which
//! mistake the kernel must find.

use core::sync::atomic::{AtomicU32, Ordering};

use alisio_abi::program::*;
use system::objects::{close, create_memory, create_process, create_space, map, unmap};
use system::{call, log};

use crate::objects::{RW, RX, start_second};

struct Random(u64);

impl Random {
    /// SplitMix64, in the public domain.
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    /// Any of them, or almost any number.
    fn one_of<const N: usize>(&mut self, usual: [u64; N]) -> u64 {
        match self.below(8) {
            0 => self.next() >> self.below(64),
            1 => (1 << self.below(64)) - self.below(2),
            _ => usual[self.below(N as u64) as usize],
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Memory,
    Space,
    Process,
    Thread,
}

#[derive(Clone, Copy)]
struct Known {
    handle: u64,
    kind: Kind,
    rights: Rights,
}

const CALLS: u32 = 10_000;
const MOST: usize = 64;
const CLOSED: usize = 16;

struct State {
    random: Random,
    open: [Known; MOST],
    count: usize,
    closed: [u64; CLOSED],
}

impl State {
    /// A number for a handle, which can be right, closed, nearly right or anything. Half of the
    /// times, if it is right, it is also of that kind.
    fn handle(&mut self, kind: Kind) -> u64 {
        let any = self.random.below(self.count.max(1) as u64) as usize;
        let mut following = self.open[any..self.count].iter();
        let open = match following.find(|known| known.kind == kind) {
            Some(known) if self.random.below(2) == 0 => known.handle,
            _ => self.open[any].handle,
        };
        match self.random.below(16) {
            0 => self.closed[self.random.below(CLOSED as u64) as usize],
            1 => open ^ 1 << self.random.below(64),
            2 => self.random.next() >> self.random.below(64),
            _ => open,
        }
    }

    /// What the kernel must find in a handle for something that needs all that.
    fn check(&self, handle: u64, kinds: &[Kind], needed: Rights) -> Result<(), Error> {
        let known = self.open[..self.count].iter().find(|known| known.handle == handle);
        let known = known.ok_or(Error::BAD_HANDLE)?;
        if !kinds.contains(&known.kind) {
            return Err(Error::WRONG_OBJECT);
        }
        if known.rights.include(needed) { Ok(()) } else { Err(Error::NO_PERMISSION) }
    }

    fn add(&mut self, handle: u64, kind: Kind, rights: Rights) {
        assert!(handle != 0 && self.open[..self.count].iter().all(|known| known.handle != handle));
        for closed in &mut self.closed {
            if *closed == handle {
                *closed = 0;
            }
        }
        self.open[self.count] = Known { handle, kind, rights };
        self.count += 1;
    }

    fn remove(&mut self, handle: u64) {
        let position = self.open[..self.count].iter().position(|known| known.handle == handle);
        let position = position.expect("it was open");
        self.count -= 1;
        self.open[position] = self.open[self.count];
        self.closed[self.random.below(CLOSED as u64) as usize] = handle;
    }
}

const PAGE: u64 = 4096;
const HERE: u64 = 0x5000_0000;
const MOST_MEMORY: u64 = 4 << 20;

pub fn call_anything(seed: u64, process: Handle, space: Handle) {
    // What this program is made of is out of its own reach.
    close(process).and_then(|()| close(space)).expect("they are its own");
    let nothing = Known { handle: 0, kind: Kind::Memory, rights: Rights::NONE };
    let mut state = State {
        random: Random(seed),
        open: [nothing; MOST],
        count: 0,
        closed: [process.0.into(), space.0.into(), 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    };
    let mut successes = [0u32; STATUS as usize + 1];
    for step in 0..CALLS {
        if state.count > MOST - 2 {
            for _ in 0..MOST / 2 {
                let handle = state.open[state.random.below(state.count as u64) as usize].handle;
                close(Handle(handle as u32)).expect("it is open");
                state.remove(handle);
            }
        }
        let number = loop {
            match 1 + state.random.below(STATUS) {
                EXIT | LOG | EXIT_THREAD => (),
                // It ends in a report in the log.
                START_THREAD if state.random.below(20) > 0 => (),
                number => break number,
            }
        };
        one_call(&mut state, number, step, &mut successes);
    }
    for number in [CLOSE, COPY, CREATE_MEMORY, CREATE_SPACE, MAP, UNMAP, CREATE_PROCESS, KILL, STATUS] {
        assert!(successes[number as usize] > 15, "call {number}: {successes:?}");
    }
    log!("{CALLS} calls, and {} did something", successes.iter().sum::<u32>());
}

fn one_call(state: &mut State, number: u64, step: u32, successes: &mut [u32]) {
    let kind = match number {
        MAP | UNMAP | CREATE_PROCESS => Kind::Space,
        _ => Kind::Process,
    };
    let handles = [state.handle(kind), state.handle(Kind::Memory)];
    let address = state.random.one_of([HERE, HERE + PAGE, HERE + 3 * PAGE, ADDRESSES.start, 0]);
    let size = state.random.one_of([PAGE, 2 * PAGE, 5 * PAGE, 600 * PAGE, 0]);
    let offset = state.random.one_of([0, 0, PAGE, 2 * PAGE]);
    let rights = match state.random.below(4) {
        0 => state.random.next() >> state.random.below(64),
        1 => Rights::ALL.0.into(),
        _ => state.random.below(1 << 8),
    };
    let access = state.random.one_of([1, 1, 3, 3, 5, 7]);
    let [first, second] = handles;
    let are_known = |rights: u64| rights <= Rights::ALL.0.into();
    let as_rights = |rights: u64| Rights(rights as u32);
    // Too much for all, but that they could have: the others would be left without any.
    let memory_size = if (MOST_MEMORY..2 << 30).contains(&size) { size % MOST_MEMORY } else { size };
    let is_size = memory_size != 0 && memory_size.is_multiple_of(PAGE);
    let mut can_have_ended = false;
    // What the handles deserve, if the arguments are not wrong by themselves.
    let (arguments, expected) = match number {
        CLOSE => ([first, 0, 0, 0, 0, 0], state.check(first, &ALL_KINDS, Rights::NONE)),
        COPY if !are_known(rights) => ([first, rights, 0, 0, 0, 0], Err(Error::BAD_ARGUMENT)),
        COPY => {
            let needed = as_rights(rights).and(Rights::COPY);
            ([first, rights, 0, 0, 0, 0], state.check(first, &ALL_KINDS, needed))
        }
        CREATE_MEMORY => {
            ([memory_size, 0, 0, 0, 0, 0], if is_size { Ok(()) } else { Err(Error::BAD_ARGUMENT) })
        }
        CREATE_SPACE => ([0; 6], Ok(())),
        MAP => {
            let expected = if !are_known(access) {
                Err(Error::BAD_ARGUMENT)
            } else if address.checked_add(size).is_none() {
                Err(Error::BAD_ADDRESS)
            } else {
                let needed = as_rights(access).and(Rights::READ);
                let space = state.check(first, &[Kind::Space], Rights::CONTROL);
                space.and_then(|()| state.check(second, &[Kind::Memory], needed))
            };
            ([first, address, second, offset, size, access], expected)
        }
        UNMAP if address.checked_add(size).is_none() => {
            ([first, address, size, 0, 0, 0], Err(Error::BAD_ADDRESS))
        }
        UNMAP => ([first, address, size, 0, 0, 0], state.check(first, &[Kind::Space], Rights::CONTROL)),
        CREATE_PROCESS => ([first, 0, 0, 0, 0, 0], state.check(first, &[Kind::Space], Rights::CONTROL)),
        START_THREAD => {
            let given = if size == 0 { 0 } else { second };
            let mut expected = state.check(first, &[Kind::Process], Rights::CONTROL);
            if expected.is_ok() && given != 0 {
                expected = state.check(given, &ALL_KINDS, Rights::SEND);
                // The process had ended, and that comes before.
                can_have_ended = true;
            }
            ([first, address, size, 0, given, 0], expected)
        }
        KILL => ([first, 0, 0, 0, 0, 0], state.check(first, &[Kind::Process], Rights::CONTROL)),
        STATUS => ([first, 0, 0, 0, 0, 0], state.check(first, &[Kind::Process, Kind::Thread], Rights::WAIT)),
        _ => unreachable!("call {number}"),
    };
    // SAFETY: this program does not have its own space nor its own process.
    let answer = unsafe { call(number, arguments) };
    let is_right = match (expected, answer) {
        (Err(expected), Err(error)) => error == expected || can_have_ended && error == Error::ENDED,
        (Err(_), Ok(_)) => false,
        (Ok(()), Ok(_)) => true,
        // The handles were right, but not the rest.
        (Ok(()), Err(error)) => match number {
            MAP | UNMAP => [Error::BAD_ARGUMENT, Error::BAD_ADDRESS].contains(&error),
            START_THREAD => error == Error::ENDED,
            // Too much, or too many programs with memory at the same time.
            CREATE_MEMORY => error == Error::OUT_OF_MEMORY,
            _ => false,
        },
    };
    assert!(is_right, "step {step}, call {number} {arguments:x?}: {answer:?}, not {expected:?}");
    let Ok(value) = answer else { return };
    successes[number as usize] += 1;
    match number {
        CLOSE => state.remove(first),
        COPY => {
            let known =
                state.open[..state.count].iter().find(|known| known.handle == first).expect("it was right");
            state.add(value, known.kind, as_rights(rights));
        }
        CREATE_MEMORY => state.add(value, Kind::Memory, first_rights::MEMORY),
        CREATE_SPACE => state.add(value, Kind::Space, first_rights::SPACE),
        CREATE_PROCESS => state.add(value, Kind::Process, first_rights::PROCESS),
        START_THREAD => {
            state.add(value, Kind::Thread, first_rights::THREAD);
            if arguments[4] != 0 {
                state.remove(arguments[4]);
            }
        }
        STATUS => assert!(value >> 32 <= 3, "{value:#x}"),
        _ => assert_eq!(value, 0),
    }
}

const ALL_KINDS: [Kind; 4] = [Kind::Memory, Kind::Space, Kind::Process, Kind::Thread];

/// Handles that all the threads use. Any of them can close one while another uses it.
static SHARED: [AtomicU32; 32] = [const { AtomicU32::new(0) }; 32];

/// mov ecx, 5000000; dec ecx; jnz -2; mov eax, EXIT; xor edi, edi; syscall
const CHILD: [u8; 18] =
    [0xb9, 0x40, 0x4b, 0x4c, 0, 0xff, 0xc9, 0x75, 0xfc, 0xb8, EXIT as u8, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05];

/// Threads of this program, besides the first one.
const THREADS: u64 = 5;

pub fn call_at_once(seed: u64, process: Handle, space: Handle) {
    // Programs that only exist for a few milliseconds, in a space where they can lose their code at
    // any moment. They do not last more because nobody could end them after this one.
    let code = create_memory(4 * PAGE).expect("there is memory");
    map(space, HERE, code, 0, PAGE, RW).expect("nothing uses these addresses");
    // SAFETY: it is there, and nothing else uses it.
    unsafe {
        (HERE as *mut [u8; CHILD.len()]).write(CHILD);
        unmap(space, HERE, PAGE).expect("it is there");
    }
    let child_space = create_space().expect("there is memory");
    map(child_space, HERE, code, 0, PAGE, RX).expect("the space is empty");
    let children = [(); 4].map(|()| create_process(child_space).expect("there is memory"));
    for (place, handle) in SHARED.iter().zip([code, child_space].into_iter().chain(children)) {
        place.store(handle.0, Ordering::Relaxed);
    }
    for number in 1..=THREADS {
        let stack = HERE + number * 2 * STACK_SIZE;
        start_second(process, space, stack, call_without_end, seed << 8 | number);
    }
    // Sometimes, some thread ends the program, or starts another one where there is nothing.
    if seed.is_multiple_of(2) {
        SHARED[30].store(process.0, Ordering::Relaxed);
    }
    close(space).expect("it is its own");
    call_without_end(seed << 8, 0)
}

extern "sysv64" fn call_without_end(seed: u64, _: u64) -> ! {
    let mut random = Random(seed);
    loop {
        let any = |random: &mut Random| &SHARED[random.below(SHARED.len() as u64) as usize];
        let [first, second] = [(); 2].map(|()| u64::from(any(&mut random).load(Ordering::Relaxed)));
        let address = HERE + random.below(4) * PAGE;
        let size = (1 + random.below(600)) * PAGE;
        let access = random.one_of([1, 3, 5]);
        let number = match 1 + random.below(STATUS) {
            EXIT | LOG | EXIT_THREAD => continue,
            // Only a few: those that can create others would be left without any.
            CLOSE | KILL if random.below(8) > 0 => continue,
            START_THREAD if random.below(4) > 0 => continue,
            number => number,
        };
        let arguments = match number {
            COPY => [first, Rights::ALL.without(Rights::SIGNAL).0.into(), 0, 0, 0, 0],
            CREATE_MEMORY => [size, 0, 0, 0, 0, 0],
            MAP => [first, address, second, 0, size.min(4 * PAGE), access],
            UNMAP => [first, address, size, 0, 0, 0],
            START_THREAD => [first, HERE, 0, 0, if size > 300 * PAGE { second } else { 0 }, 0],
            _ => [first, 0, 0, 0, 0, 0],
        };
        // SAFETY: at worst, the program ends.
        let answer = unsafe { call(number, arguments) };
        let gives_handle = !matches!(number, CLOSE | MAP | UNMAP | KILL | STATUS);
        if let (Ok(handle), true) = (answer, gives_handle) {
            let old = any(&mut random).swap(handle as u32, Ordering::Relaxed);
            close(Handle(old)).ok();
        }
    }
}
