//! Programs that are running, and the objects that they can use (docs/adr/0007).
//!
//! An object goes on while something needs it: a handle, a thread that runs in it, or a region of a
//! space. When a process ends, all its handles are closed, even if somebody else can still ask
//! how it ended.

use alloc::sync::Arc;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use alisio_abi::program::{Error, Status, first_rights};
use alisio_arch::gateway::{CALL, Registers, Stop};
use alisio_kcore::exception::Exception;
use alisio_kcore::handles::HandleTable;
use alisio_kcore::scheduler::{Importance, ThreadId};

use crate::calls::{self, Caller};
use crate::console::println;
use crate::interrupts;
use crate::lock::Lock;
use crate::program::Presence;
use crate::space::{Memory, Space};
use crate::threads;

/// What a handle can lead to.
#[derive(Clone)]
pub enum Object {
    Memory(Arc<Memory>),
    Space(Arc<Space>),
    Process(Arc<Process>),
    Thread(Arc<Thread>),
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
}

impl Ending {
    fn status(&self) -> Status {
        match self {
            Self::Exit(code) => Status::exited(*code),
            Self::Fault { cause, .. } => Status::failed(cause.vector as u8),
            Self::Killed => Status::KILLED,
        }
    }
}

impl fmt::Display for Ending {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Exit(code) => write!(f, "ended with code {code}"),
            Self::Fault { cause, registers } => {
                let stop = Stop { vector: cause.vector, error_code: cause.error_code };
                write!(f, "failed: {cause}\n{}", registers.frame(stop))
            }
            Self::Killed => write!(f, "was ended by another program"),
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
    pub name: Name,
    pub handles: Lock<HandleTable<Object>>,
    state: Lock<State>,
    /// So that its threads find out soon.
    is_ending: AtomicBool,
}

struct State {
    /// Until it ends.
    space: Option<Arc<Space>>,
    /// Those that have not ended, even if they have not started yet.
    threads: usize,
    /// Whether any thread has ended. A process without threads that never had one is waiting for
    /// the first.
    has_run: bool,
    /// Decided, but there may still be threads.
    ending: Option<Ending>,
    is_over: bool,
    /// A thread of the kernel that waits until it is over.
    waiter: Option<ThreadId>,
}

/// One of the threads of a process, for those that want to know about it.
#[derive(Default)]
pub struct Thread {
    has_ended: AtomicBool,
}

impl Thread {
    pub fn status(&self) -> Status {
        if self.has_ended.load(Ordering::Acquire) { Status::ENDED } else { Status::NOT_ENDED }
    }
}

impl Process {
    /// Without threads nor handles, but with room for the first two.
    pub fn new(name: Name, space: Arc<Space>) -> Result<Self, Error> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let mut handles = HandleTable::new(LAST.fetch_add(1, Ordering::Relaxed));
        handles.reserve(2)?;
        let state = State {
            space: Some(space),
            threads: 0,
            has_run: false,
            ending: None,
            is_over: false,
            waiter: None,
        };
        let is_ending = AtomicBool::new(false);
        Ok(Self { name, handles: Lock::new(handles), state: Lock::new(state), is_ending })
    }

    pub fn status(&self) -> Status {
        let state = self.state.lock();
        match &state.ending {
            Some(ending) if state.is_over => ending.status(),
            _ => Status::NOT_ENDED,
        }
    }

    /// Ends it, unless it was already decided how. Its threads stop the next time that they enter
    /// the kernel: at the latest, when the timer interrupts them.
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
        // Whoever started the first one tells how it ended.
        if matches!(ending, Ending::Fault { .. }) && self.name.number != 0 {
            println!("{} {ending}", self.name);
        }
    }

    /// Announces a thread. Until [`Self::leave`], the process is not over.
    pub fn join(&self) -> Result<Arc<Space>, Error> {
        let mut state = self.state.lock();
        if state.ending.is_some() {
            return Err(Error::ENDED);
        }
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
        let space = self.state.lock().space.take();
        let handles = core::mem::replace(&mut *self.handles.lock(), HandleTable::new(0));
        // This frees objects, which can take a while, and end up here for another process.
        drop((space, handles));
        let mut state = self.state.lock();
        state.is_over = true;
        let waiter = state.waiter.take();
        drop(state);
        if let Some(waiter) = waiter {
            threads::wake(waiter);
        }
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
        let job = move || {
            process.run(space, registers);
            thread.has_ended.store(true, Ordering::Release);
            process.leave(true);
        };
        // If there is no memory, everything that the job had is dropped.
        threads::spawn(Importance::Normal, job).map(drop).map_err(|_| Error::OUT_OF_MEMORY)
    }

    /// Runs the program in this thread until it does not have to go on.
    pub fn run(&self, space: Arc<Space>, mut registers: Registers) {
        let mut presence = Presence::new(&space);
        let presence = &raw mut presence;
        // SAFETY: it stays where it is until this thread says that it has gone, and nothing uses
        // it in any other way. The tables have all of the kernel, and `space` stays too.
        unsafe { threads::enter_program(presence) };
        while !self.is_ending.load(Ordering::Acquire) {
            // SAFETY: as above, and this is where that program is.
            let (stop, fault_address) = unsafe { Presence::resume(presence, &mut registers) };
            match stop.vector {
                CALL => {
                    let caller = Caller { process: self, space: &space };
                    if calls::answer(caller, &mut registers).is_break() {
                        break;
                    }
                }
                vector if interrupts::is_interrupt(vector) => (),
                vector => {
                    let error_code = stop.error_code;
                    let cause = Exception { vector, error_code, fault_address, stack_guard: 0..0 };
                    self.end(Ending::Fault { cause, registers: registers.clone() });
                }
            }
        }
        threads::leave_program();
    }

    /// Runs the first thread in this one, and waits for the rest. The program gets its own
    /// process and its own space, because there is nobody else to give it anything.
    pub fn run_first(self: Arc<Self>, mut registers: Registers) -> Ending {
        // It may have been ended before it could start.
        let Ok(space) = self.join() else { return self.wait() };
        for (object, rights, register) in [
            (Object::Process(self.clone()), first_rights::PROCESS, &mut registers.rsi),
            (Object::Space(space.clone()), first_rights::SPACE, &mut registers.rdx),
        ] {
            let handle = self.handles.lock().insert(object, rights).map_err(|(_, e)| e);
            *register = handle.expect("there is room for two").0.into();
        }
        self.run(space, registers);
        self.leave(true);
        self.wait()
    }
}
