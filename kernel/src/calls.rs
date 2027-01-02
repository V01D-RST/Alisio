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

//! What programs can ask the kernel for: see `alisio_abi::program`.
//!
//! First come the mistakes that can be seen in the arguments alone, then the handles, in order,
//! and then the rest. Whatever uses memory has a [`Room`] for it, but not while it waits.

mod devices;
mod groups;
mod guests;
mod messages;
mod waits;

use alloc::sync::Arc;
use core::fmt::{self, Write};
use core::ops::ControlFlow;

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::*;
use alisio_arch::cpu;
use alisio_arch::gateway::Registers;
use alisio_kcore::scheduler::Importance;

use crate::accounts::{self, AccountId};
use crate::console::{self, println};
use crate::devices::{Device, Interrupt};
use crate::groups::OpenGroup;
use crate::memory::{self, Room};
use crate::process::{Ending, Object, Process, Thread};
use crate::space::{Memory, Space, WhenCloned};
use crate::time;
use crate::view::View;
use crate::waits::{Channel, Event, Reply};

/// The thread that calls.
pub struct Caller<'a> {
    pub process: &'a Arc<Process>,
    /// What it sees.
    pub view: &'a mut View,
    pub thread: &'a Thread,
}

/// Does what the program asks for, and leaves the answer in its registers. Breaks if this thread
/// must not go on.
pub fn answer(mut caller: Caller, registers: &mut Registers) -> ControlFlow<()> {
    let number = registers.rax;
    let arguments = [registers.rdi, registers.rsi, registers.rdx, registers.r10, registers.r8, registers.r9];
    let [a, b, c, d, e, f] = arguments;
    let result = if number > LAST_CALL {
        Err(Error::UNKNOWN_CALL)
    } else {
        // The number chooses where the CPU jumps to, so it must not be used before that.
        cpu::wait_for_checks();
        match number {
            EXIT => caller.exit(a),
            LOG => caller.log(a, b, c),
            CLOSE => caller.close(a),
            COPY => caller.copy(a, b),
            CREATE_MEMORY => caller.create_memory(a, b),
            CREATE_SPACE => caller.create_space(a),
            MAP => caller.map([a, b, c, d, e, f]),
            UNMAP => caller.unmap(a, b, c),
            CREATE_PROCESS => caller.create_process(a, b),
            START_THREAD => caller.start_thread([a, b, c, d, e, f]),
            EXIT_THREAD => return ControlFlow::Break(()),
            KILL => caller.kill(a),
            STATUS => caller.status(a),
            TIME => Ok(time::now()),
            CREATE_EVENT => caller.create_event(a),
            SIGNAL => caller.signal(a),
            CLEAR => caller.clear(a),
            CREATE_CHANNEL => caller.create_channel(),
            SEND => caller.send(a, b),
            RECEIVE => caller.receive(a, b, c),
            CALL => caller.call(a, b, c),
            REPLY => caller.reply(a, b),
            WAIT => caller.wait(a, b, c, d),
            WAKE => caller.wake(a, b, c),
            REQUEUE => caller.requeue([a, b, c, d, e, f]),
            INTERRUPT => caller.interrupt(a),
            ENTER => caller.enter(a, b),
            CLONE => caller.clone_space(a, b),
            CREATE_GROUP => caller.create_group(a),
            SET_LIMIT => caller.set_limit(a, b, c),
            LOOK_AT_GROUP => caller.look_at_group(a, b, c),
            FIND_DEVICE => caller.find_device(a, b),
            LOOK_AT_DEVICE => caller.look_at_device(a, b),
            DRIVE => caller.drive(a),
            GET_REGISTERS => caller.get_registers(a, b),
            LISTEN => caller.listen(a, b),
            LEND => caller.lend([a, b, c, d, e, f]),
            READ_PORT => caller.read_port(a, b),
            WRITE_PORT => caller.write_port(a, b, c),
            READ_LOG => caller.read_log(a, b, c, d),
            LOOK_AT_MACHINE => caller.look_at_machine(a, b),
            _ => Err(Error::UNKNOWN_CALL),
        }
    };
    let (error, value) = match result {
        Ok(value) => (Error::NONE, value),
        Err(error) => (error, 0),
    };
    (registers.rax, registers.rdx) = (error.0, value);
    ControlFlow::Continue(())
}

type Answer = Result<u64, Error>;

fn to_handle(number: u64) -> Result<Handle, Error> {
    number.try_into().map(Handle).map_err(|_| Error::BAD_HANDLE)
}

fn to_rights(number: u64) -> Result<Rights, Error> {
    let rights = number.try_into().map(Rights).ok();
    rights.filter(|rights| Rights::ALL.include(*rights)).ok_or(Error::BAD_ARGUMENT)
}

/// For the small things that most calls need, from the current account. It must last until the end of the
/// call.
fn find_room() -> Result<Room, Error> {
    Room::new(Room::SMALL).ok_or(Error::OUT_OF_MEMORY)
}

/// Which kind of object a call needs.
trait Kind: Sized {
    fn pick(object: &Object) -> Option<&Arc<Self>>;
}

macro_rules! kinds {
    ($($kind:ident)*) => {
        $(impl Kind for $kind {
            fn pick(object: &Object) -> Option<&Arc<Self>> {
                if let Object::$kind(object) = object { Some(object) } else { None }
            }
        })*
    };
}
kinds!(Memory Space Process Thread Event Channel Reply Device Interrupt);

impl Kind for OpenGroup {
    fn pick(object: &Object) -> Option<&Arc<Self>> {
        if let Object::Group(group) = object { Some(group) } else { None }
    }
}

/// Runs something that uses memory for another program, or maybe for this one.
fn on_account_of<R>(account: AccountId, job: impl FnOnce() -> Result<R, Error>) -> Result<R, Error> {
    if account == accounts::current() {
        return job();
    }
    accounts::under(account, || {
        let _room = find_room()?;
        job()
    })
}

impl Caller<'_> {
    fn object<T: Kind>(&self, handle: u64, needed: Rights) -> Result<Arc<T>, Error> {
        let object = self.process.handles.lock().get(to_handle(handle)?, needed, T::pick).cloned();
        // Otherwise the CPU could go on for a moment as if it were of another kind.
        cpu::wait_for_checks();
        object
    }

    /// Gives a new object to the program.
    fn give(&self, object: Object, rights: Rights) -> Answer {
        // If it does not fit, it is not dropped until nothing is locked.
        let result = self.process.handles.lock().insert(object, rights);
        result.map(|handle| handle.0.into()).map_err(|(_, e)| e)
    }

    fn exit(&self, code: u64) -> Answer {
        let code = code.try_into().map_err(|_| Error::BAD_ARGUMENT)?;
        self.process.end(Ending::Exit(code));
        Ok(0)
    }

    fn log(&self, machine: u64, address: u64, len: u64) -> Answer {
        if len > LOG_LIMIT {
            return Err(Error::BAD_ARGUMENT);
        }
        // The programs of the tests have nobody else to tell.
        let is_test = cfg!(feature = "qemu") && machine == 0;
        if !is_test {
            self.check_machine(machine, Rights::WRITE)?;
        }
        let mut text = [0; LOG_LIMIT as usize];
        let text = &mut text[..len as usize];
        self.view.read(address, text)?;
        let text = str::from_utf8(text).map_err(|_| Error::BAD_ARGUMENT)?;
        match is_test {
            true => println!("{}: {}", self.process.name, OneLine(text)),
            false => println!("{}", OneLine(text)),
        }
        Ok(0)
    }

    fn read_log(&self, machine: u64, from: u64, address: u64, size: u64) -> Answer {
        if size > LOG_PIECE {
            return Err(Error::BAD_ARGUMENT);
        }
        self.check_machine(machine, Rights::READ)?;
        let mut text = [0; LOG_PIECE as usize];
        let part = console::read_log(from, &mut text[..size as usize]);
        let len = part.end - part.start;
        self.view.write(address, &text[..len as usize])?;
        Ok(len << 48 | part.start)
    }

    fn look_at_machine(&self, machine: u64, what: u64) -> Answer {
        let look = match what {
            ALL_MEMORY => memory::all,
            FREE_MEMORY => memory::free_now,
            _ => return Err(Error::BAD_ARGUMENT),
        };
        self.check_machine(machine, Rights::READ)?;
        Ok(look())
    }

    /// Whether the program can do that, which almost nobody can.
    fn check_machine(&self, machine: u64, needed: Rights) -> Result<(), Error> {
        let pick = |object: &Object| matches!(object, Object::Machine).then_some(());
        self.process.handles.lock().get(to_handle(machine)?, needed, pick)
    }

    fn close(&self, handle: u64) -> Answer {
        let object = self.process.handles.lock().close(to_handle(handle)?);
        // It is dropped here, with nothing locked.
        object.map(|_| 0)
    }

    fn copy(&self, handle: u64, rights: u64) -> Answer {
        let (rights, handle) = (to_rights(rights)?, to_handle(handle)?);
        let handles = &self.process.handles;
        handles.lock().get(handle, rights.and(Rights::COPY), |_| Some(()))?;
        let _room = find_room()?;
        let copy = handles.lock().copy(handle, rights);
        copy.map(|handle| handle.0.into())
    }

    fn create_memory(&self, size: u64, group: u64) -> Answer {
        if size == 0 || !size.is_multiple_of(PAGE_SIZE) {
            return Err(Error::BAD_ARGUMENT);
        }
        self.create(group, first_rights::MEMORY, |_| Ok(Object::Memory(Arc::new(Memory::new(size)?))))
    }

    fn create_space(&self, group: u64) -> Answer {
        self.create(group, first_rights::SPACE, |_| Ok(Object::Space(Arc::new(Space::new()?))))
    }

    fn map(&self, [space, address, memory, offset, size, access]: [u64; 6]) -> Answer {
        let when_cloned = match access & !u64::from(Rights::ALL.0) {
            0 => WhenCloned::Shared,
            COPIED => WhenCloned::Copied,
            OMITTED => WhenCloned::Omitted,
            ZEROED => WhenCloned::Zeroed,
            _ => return Err(Error::BAD_ARGUMENT),
        };
        let access = to_rights(access & u64::from(Rights::ALL.0))?;
        let end = address.checked_add(size).ok_or(Error::BAD_ADDRESS)?;
        let space = self.object::<Space>(space, Rights::CONTROL)?;
        // Nobody writes in the memory itself if there is a copy.
        let is_copied = when_cloned == WhenCloned::Copied;
        let needed = if is_copied { access.without(Rights::WRITE) } else { access };
        let memory = self.object::<Memory>(memory, needed.and(Rights::READ))?;
        if memory.is_of_device() && !self.process.is_in(&space) {
            return Err(Error::NO_PERMISSION);
        }
        let _room = find_room()?;
        space.map(address..end, &memory, offset, access, when_cloned).map(|()| 0)
    }

    fn clone_space(&self, space: u64, group: u64) -> Answer {
        let space = self.object::<Space>(space, Rights::CONTROL)?;
        self.create(group, first_rights::SPACE, |_| Ok(Object::Space(Arc::new(space.copy()?))))
    }

    fn unmap(&self, space: u64, address: u64, size: u64) -> Answer {
        let end = address.checked_add(size).ok_or(Error::BAD_ADDRESS)?;
        let space = self.object::<Space>(space, Rights::CONTROL)?;
        space.unmap(address..end).map(|()| 0)
    }

    fn create_process(&self, space: u64, group: u64) -> Answer {
        let space = self.object::<Space>(space, Rights::CONTROL)?;
        let name = self.process.name.next();
        self.create(group, first_rights::PROCESS, |group| {
            Process::new(name, space, group.clone()).map(Object::Process)
        })
    }

    fn start_thread(&self, [process, code, stack, number, given, importance]: [u64; 6]) -> Answer {
        let importance = match importance {
            0 => self.thread.importance,
            BACKGROUND => Importance::Background,
            _ => return Err(Error::BAD_ARGUMENT),
        };
        let process = self.object::<Process>(process, Rights::CONTROL)?;
        let given = if given == 0 { None } else { Some(to_handle(given)?) };
        let _room = find_room()?;
        // What could be wrong with the other handle comes after this.
        let space = on_account_of(process.account(), || process.join())?;
        let mut registers = Registers { rip: code, rsp: stack, rdi: number, ..Registers::default() };
        // Whoever waits for the answer needs what the new thread does, even before it starts.
        let pick = |object: &Object| Reply::pick(object).map(|reply| reply.0.clone());
        let reply = given.and_then(|given| self.process.handles.lock().get(given, Rights::SEND, pick).ok());
        let set_holder = |holder: &Thread| {
            if let Some(reply) = &reply {
                crate::waits::with(|waits| waits.set_holder(reply, Some(&holder.waiter)));
            }
        };
        let result = self.hand_over(&process, given, |handle| {
            registers.rsi = handle.map_or(0, |handle| handle.0.into());
            let account = process.account();
            let thread = on_account_of(account, || Ok(Arc::new(Thread::new(importance))))?;
            let handle = self.give(Object::Thread(thread.clone()), first_rights::THREAD)?;
            set_holder(&thread);
            let start = || process.clone().start_thread(space, registers, thread);
            if let Err(e) = on_account_of(account, start) {
                set_holder(self.thread);
                self.close(handle).ok();
                return Err(e);
            }
            Ok(handle)
        });
        if result.is_err() {
            process.leave(false);
        }
        result
    }

    /// Moves a handle, if there is one, to another process, or even to the same one. There it gets
    /// another number, for `job`. If that fails, the handle stays where it was.
    fn hand_over(
        &self,
        to: &Process,
        handle: Option<Handle>,
        job: impl FnOnce(Option<Handle>) -> Answer,
    ) -> Answer {
        let Some(handle) = handle else { return job(None) };
        let (object, rights) = self.process.handles.lock().take(handle, Rights::SEND)?;
        // The caller has room for this, wherever it is charged.
        let inserted = accounts::under(to.account(), || to.handles.lock().insert(object, rights));
        let result = match inserted {
            Ok(there) => job(Some(there)).map_err(|e| {
                // The other process may have closed it, if it guessed the number.
                (to.handles.lock().close(there).ok(), e)
            }),
            Err((object, e)) => Err((Some(object), e)),
        };
        let mut handles = self.process.handles.lock();
        match result {
            Err((Some(object), e)) => {
                handles.put_back(handle, object);
                Err(e)
            }
            Err((None, e)) => {
                handles.release(handle);
                Err(e)
            }
            Ok(value) => {
                handles.release(handle);
                Ok(value)
            }
        }
    }

    fn kill(&self, handle: u64) -> Answer {
        let pick =
            |object: &Object| matches!(object, Object::Process(_) | Object::Group(_)).then(|| object.clone());
        let object = self.process.handles.lock().get(to_handle(handle)?, Rights::CONTROL, pick)?;
        // As in `object`.
        cpu::wait_for_checks();
        match object {
            Object::Group(group) => group.0.close(),
            Object::Process(process) => process.end(Ending::Killed),
            _ => unreachable!("nothing else was picked"),
        }
        Ok(0)
    }

    fn status(&self, handle: u64) -> Answer {
        let pick = |object: &Object| match object {
            Object::Process(process) => Some(process.status()),
            Object::Thread(thread) => Some(thread.status()),
            Object::Group(group) => Some(group.0.status()),
            _ => None,
        };
        self.process.handles.lock().get(to_handle(handle)?, Rights::WAIT, pick).map(|status| status.0)
    }
}

/// So that a program cannot write what looks like lines of the kernel.
struct OneLine<'a>(&'a str);

impl fmt::Display for OneLine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.chars().try_for_each(|c| f.write_char(if c.is_control() { ' ' } else { c }))
    }
}
