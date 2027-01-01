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

//! Programs that are running, and the objects that they can use (docs/adr/0007).
//!
//! An object goes on while something needs it: a handle, a thread that runs in it, or a region of a
//! space. When a process ends, all its handles are closed, even if somebody else can still ask
//! how it ended.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use alisio_abi::boot::BootPartition;
use alisio_abi::program::{Error, Rights, Status, first_rights};
use alisio_arch::gateway::{CALL, Registers, Stop};
use alisio_kcore::exception::{Exception, PAGE_FAULT};
use alisio_kcore::handles::HandleTable;
use alisio_kcore::scheduler::{Importance, ThreadId};

use crate::accounts::{self, AccountId};
use crate::calls::{self, Caller};
use crate::console::println;
use crate::devices::{self, Device, Interrupt, Loan};
use crate::groups::{Group, OpenGroup};
use crate::lock::Lock;
use crate::program::{self, Others, Presence};
use crate::space::{Memory, Space};
use crate::threads::{self, SpawnError};
use crate::view::View;
use crate::waits;
use crate::waits::{Channel, End, Event, Message, Parcel, Reply, Waiter};
use crate::{cpus, interrupts};

/// What a handle can lead to.
#[derive(Clone)]
pub enum Object {
    Memory(Arc<Memory>),
    Space(Arc<Space>),
    Process(Arc<Process>),
    Thread(Arc<Thread>),
    Event(Arc<Event>),
    Channel(Arc<Channel>),
    Reply(Arc<Reply>),
    Group(Arc<OpenGroup>),
    /// What only the first program has, and those to which it gives it: see `alisio_abi::program::LOG`.
    Machine,
    Device(Arc<Device>),
    Interrupt(Arc<Interrupt>),
    /// It is only here to be dropped.
    Loan(#[expect(dead_code, reason = "nobody can do anything with it")] Arc<Loan>),
}

/// How a program ended.
#[derive(Clone)]
pub enum Ending {
    /// By itself, with this code.
    Exit(u32),
    /// Because of a mistake.
    Fault { cause: Exception, registers: Registers },
    /// Another one decided it.
    Killed,
    /// It wrote in a page that it shared with a copy, and there was none for it.
    OutOfMemory,
    /// One of its devices tried something that it cannot do.
    BadDevice,
}

impl Ending {
    fn status(&self) -> Status {
        match self {
            Self::Exit(code) => Status::exited(*code),
            Self::Fault { cause, .. } => Status::failed(cause.vector as u8),
            Self::Killed => Status::KILLED,
            Self::OutOfMemory => Status::OUT_OF_MEMORY,
            Self::BadDevice => Status::DEVICE_FAILED,
        }
    }
}

impl fmt::Display for Ending {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Exit(code) => write!(f, "ended with code {code}"),
            Self::Fault { cause, registers } => {
                let stop = Stop { vector: cause.vector, error_code: cause.error_code };
                write!(f, "failed: {cause}\n{}", stop.frame(registers))
            }
            Self::Killed => write!(f, "was ended by another program"),
            Self::OutOfMemory => write!(f, "ended because there was no memory for what it wrote"),
            Self::BadDevice => write!(f, "ended because its device tried something that it cannot do"),
        }
    }
}

/// For the log.
#[derive(Clone, Copy)]
pub struct Name {
    /// That of the program that the kernel started.
    pub family: &'static str,
    /// 0 for that one, and another number for each of those that come from it.
    pub number: u64,
}

impl Name {
    /// For a process that this one creates.
    pub fn next(self) -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self { number: LAST.fetch_add(1, Ordering::Relaxed) + 1, ..self }
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.number {
            0 => write!(f, "{}", self.family),
            number => write!(f, "{}-{number}", self.family),
        }
    }
}

pub struct Process {
    /// Never repeated.
    pub id: u64,
    pub name: Name,
    /// It pays for all that the process needs.
    pub group: Arc<Group>,
    pub handles: Lock<HandleTable<Object>>,
    /// Those that it drives. They stop when it ends.
    pub devices: Lock<Vec<Arc<Device>>>,
    state: Lock<State>,
    /// So that its threads find out soon.
    is_ending: AtomicBool,
    /// Active once it is over.
    pub over: Arc<Event>,
}

struct State {
    /// Until it ends.
    space: Option<Arc<Space>>,
    /// Those that have not ended, even if they have not started yet.
    threads: usize,
    /// Those that have started. There is always room here for all of them.
    running: Vec<ThreadId>,
    /// Whether any thread has ended. A process without threads that never had one is waiting for
    /// the first.
    has_run: bool,
    /// Decided, but there may still be threads.
    ending: Option<Ending>,
    is_over: bool,
    /// A thread of the kernel that waits until it is over.
    waiter: Option<ThreadId>,
}

/// One of the threads of a process, for itself and for those that want to know about it.
pub struct Thread {
    pub importance: Importance,
    pub waiter: Arc<Waiter>,
    has_ended: AtomicBool,
    /// Active once it has ended.
    pub over: Arc<Event>,
}

impl Thread {
    pub fn new(importance: Importance) -> Self {
        Self {
            importance,
            waiter: Arc::new(Waiter::new(importance)),
            has_ended: AtomicBool::new(false),
            over: Arc::new(Event::new(false)),
        }
    }

    pub fn status(&self) -> Status {
        if self.has_ended.load(Ordering::Acquire) { Status::ENDED } else { Status::NOT_ENDED }
    }
}

impl Process {
    /// Without threads nor handles, but with room for the first ones. The current account must be that of
    /// the group.
    pub fn new(name: Name, space: Arc<Space>, group: Arc<Group>) -> Result<Arc<Self>, Error> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let id = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        let mut handles = HandleTable::new(id);
        handles.reserve(1)?;
        let mut running = Vec::new();
        running.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let state = State {
            space: Some(space),
            threads: 0,
            running,
            has_run: false,
            ending: None,
            is_over: false,
            waiter: None,
        };
        let (is_ending, over) = (AtomicBool::new(false), Arc::new(Event::new(false)));
        let (handles, devices, state) = (Lock::new(handles), Lock::new(Vec::new()), Lock::new(state));
        let process = Arc::new(Self { id, name, group, handles, devices, state, is_ending, over });
        process.group.add_process(&process)?;
        Ok(process)
    }

    /// Who pays for what it needs.
    pub fn account(&self) -> AccountId {
        self.group.account
    }

    /// Whether it was decided. Its threads must do nothing more for it.
    pub fn is_ending(&self) -> bool {
        self.is_ending.load(Ordering::Acquire)
    }

    pub fn status(&self) -> Status {
        let state = self.state.lock();
        match &state.ending {
            Some(ending) if state.is_over => ending.status(),
            _ => Status::NOT_ENDED,
        }
    }

    /// Ends it, unless it was already decided how. Its threads stop waiting, or stop the next time
    /// that they enter the kernel: at the latest, when the timer interrupts them.
    pub fn end(&self, ending: Ending) {
        let mut state = self.state.lock();
        if state.ending.is_some() {
            return;
        }
        state.ending = Some(ending.clone());
        self.is_ending.store(true, Ordering::Release);
        let has_threads = state.threads > 0;
        drop(state);
        if !has_threads {
            self.finish();
        }
        // From the last one, because when one leaves, the last one takes its place. None can come.
        let mut next = self.state.lock().running.len();
        while let Some(position) = next.checked_sub(1) {
            let thread = self.state.lock().running.get(position).copied();
            thread.into_iter().for_each(threads::wake);
            next = position;
        }
        // Whoever started the first one tells how it ended.
        let is_strange = matches!(ending, Ending::Fault { .. } | Ending::OutOfMemory | Ending::BadDevice);
        if is_strange && self.name.number != 0 {
            println!("{} {ending}", self.name);
        }
    }

    /// Whether its threads see that space.
    pub fn is_in(&self, space: &Arc<Space>) -> bool {
        self.state.lock().space.as_ref().is_some_and(|own| Arc::ptr_eq(own, space))
    }

    /// Announces a thread. Until [`Self::leave`], the process is not over.
    pub fn join(&self) -> Result<Arc<Space>, Error> {
        let mut state = self.state.lock();
        if state.ending.is_some() {
            return Err(Error::ENDED);
        }
        // As many as can be in there at once.
        let missing = state.threads + 1 - state.running.len();
        state.running.try_reserve(missing).map_err(|_| Error::OUT_OF_MEMORY)?;
        state.threads += 1;
        Ok(state.space.clone().expect("it stays until the process ends"))
    }

    /// A thread that was announced has ended, or could not start.
    pub fn leave(&self, has_run: bool) {
        let mut state = self.state.lock();
        state.threads -= 1;
        state.has_run |= has_run;
        if state.threads == 0 && (state.has_run || state.ending.is_some()) {
            state.ending.get_or_insert(Ending::Exit(0));
            drop(state);
            self.finish();
        }
    }

    /// Only once: no thread can start any more, and there are none.
    fn finish(&self) {
        let space = self.state.lock().space.take().expect("this is the first time");
        let handles = core::mem::replace(&mut *self.handles.lock(), HandleTable::new(0));
        let devices = core::mem::take(&mut *self.devices.lock());
        // Before anybody can know that it has ended, or have its memory.
        devices::stop(&devices, &space);
        // This frees objects, which can take a while, and end up here for another process.
        drop((space, handles));
        devices::leave(&devices);
        let mut state = self.state.lock();
        state.is_over = true;
        let waiter = state.waiter.take();
        drop(state);
        waits::with(|waits| waits.signal(&self.over));
        if let Some(waiter) = waiter {
            threads::wake(waiter);
        }
        self.group.remove_process(self.id);
    }

    /// Waits until it is over. Only one thread of the kernel can do this.
    pub fn wait(&self) -> Ending {
        loop {
            let mut state = self.state.lock();
            if let (true, Some(ending)) = (state.is_over, &state.ending) {
                return ending.clone();
            }
            state.waiter = Some(threads::current());
            drop(state);
            threads::park(None);
        }
    }

    /// Starts a thread with those registers, after [`Self::join`].
    pub fn start_thread(
        self: Arc<Self>,
        space: Arc<Space>,
        registers: Registers,
        thread: Arc<Thread>,
    ) -> Result<(), Error> {
        let process = self.clone();
        let importance = thread.importance;
        let job = move || {
            process.run(space, registers, &thread);
            process.leave(true);
        };
        // If there cannot be another thread, everything that the job had is dropped.
        threads::spawn_for(self.account(), self.group.share, importance, job).map(drop).map_err(|error| {
            match error {
                SpawnError::OutOfMemory => Error::OUT_OF_MEMORY,
                SpawnError::TooMany => Error::FULL,
            }
        })
    }

    /// Runs the program in this thread until it does not have to go on. `thread` is this one.
    fn run(self: &Arc<Self>, space: Arc<Space>, mut registers: Registers, thread: &Thread) {
        let id = threads::current();
        self.state.lock().running.push(id);
        waits::with(|waits| waits.start(&thread.waiter, id));
        let mut presence = Presence::new(&space);
        let presence = &raw mut presence;
        // SAFETY: it stays where it is until this thread says that it has gone, and nothing uses
        // it in any other way. The tables have all of the kernel, and `view` keeps them.
        let mut view = unsafe {
            threads::enter_program(presence);
            View::new(presence, space)
        };
        while !self.is_ending() {
            let (stop, fault_address) = view.resume(&mut registers);
            match stop.vector {
                CALL => {
                    let caller = Caller { process: self, view: &mut view, thread };
                    if calls::answer(caller, &mut registers).is_break() {
                        break;
                    }
                }
                vector if interrupts::is_interrupt(vector) => (),
                vector => {
                    let error_code = stop.error_code;
                    let result = match vector {
                        PAGE_FAULT => view.solve(fault_address, error_code),
                        _ => Err(Error::BAD_ARGUMENT),
                    };
                    match result {
                        Ok(()) => (),
                        Err(Error::OUT_OF_MEMORY) => self.end(Ending::OutOfMemory),
                        Err(_) => {
                            let cause = Exception { vector, error_code, fault_address, stack_guard: 0..0 };
                            self.end(Ending::Fault { cause, registers: registers.clone() });
                        }
                    }
                }
            }
        }
        threads::leave_program();
        drop(view);
        waits::with(|waits| waits.end(&thread.waiter));
        let running = &mut self.state.lock().running;
        let position = running.iter().position(|running| *running == id);
        running.swap_remove(position.expect("it is there since it started"));
        thread.has_ended.store(true, Ordering::Release);
        waits::with(|waits| waits.signal(&thread.over));
    }

    /// Runs the first thread in this one, and waits for the rest. There is nobody else to give the
    /// program anything, so it gets a channel with the message that `alisio_abi::program` explains, maybe
    /// without the archive.
    pub fn run_first(self: Arc<Self>, registers: Registers, others: Option<Others>) -> Ending {
        accounts::under(self.account(), || self.clone().prepare_and_run(registers, others));
        self.wait()
    }

    fn prepare_and_run(self: Arc<Self>, mut registers: Registers, others: Option<Others>) {
        // It may have been ended before it could start.
        let Ok(space) = self.join() else { return };
        let [own, other] = End::pair().map(|end| Arc::new(Channel(end)));
        let mut objects = alloc::vec![
            (Object::Process(self.clone()), first_rights::PROCESS),
            (Object::Space(space.clone()), first_rights::SPACE),
            (Object::Machine, first_rights::MACHINE),
        ];
        let len = others.as_ref().map_or(0, |(_, len)| *len);
        let partition = program::BOOT_PARTITION.get().unwrap_or(&BootPartition::NONE).to_numbers();
        let numbers = [cpus::working().count() as u64, len].into_iter().chain(partition);
        let bytes = numbers.flat_map(u64::to_le_bytes).collect();
        let only_read = first_rights::MEMORY.without(Rights::WRITE.and(Rights::EXECUTE));
        objects.extend(others.map(|(memory, _)| (Object::Memory(memory), only_read)));
        let mut parcel = Parcel::from([Message { bytes, objects, reply: None }]);
        waits::with(|waits| waits.send(&other.0, &mut parcel)).expect("there is room for one");
        drop(other);
        let handle = self.handles.lock().insert(Object::Channel(own), first_rights::CHANNEL);
        registers.rsi = handle.map_err(|(_, e)| e).expect("there is room for one").0.into();
        self.run(space, registers, &Thread::new(Importance::Normal));
        self.leave(true);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // It may never have started.
        self.group.remove_process(self.id);
    }
}
