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

//! Loads the first program, and lets the threads of all of them use the CPU: see also
//! `process`.

use alloc::sync::Arc;
use core::fmt;
use core::sync::atomic::Ordering;

use alisio_abi::boot::{BootPartition, PAGE_SIZE};
use alisio_abi::program::{Error, STACK_END};
use alisio_arch::cpu;
use alisio_arch::extended::{self, ExtendedState};
use alisio_arch::gateway::{self, Registers, Settings, Stop};
use alisio_elf::image::{self, ImageError, Part};
use alisio_elf::{Elf, ElfError};
use alisio_kcore::cpu::Feature;

use crate::accounts;
use crate::console::println;
use crate::groups::OpenGroup;
use crate::memory::Room;
use crate::once::Once;
use crate::process::{Ending, Name, Process};
use crate::space::{self, Memory, Space, WhenCloned};
use crate::{cpus, interrupts, memory};

/// What the CPU must have. All those of the last ten years do.
const NEEDED: [(Feature, &str); 2] = [(Feature::Xsave, "xsave"), (Feature::Fsgsbase, "fsgsbase")];

/// For the first program: it decides who can write there. This only passes it on.
pub static BOOT_PARTITION: Once<BootPartition> = Once::new();

/// Lets this CPU run programs, if it can.
///
/// # Safety
/// After `crash::catch_exceptions_here`, and with nothing running that could be using floating
/// point.
pub unsafe fn prepare_this_cpu() {
    let this = cpus::current();
    let processor = this.processor.get().expect("it was the first thing to find out");
    let protection = this.protection.get().expect("it was found out at the same time");
    if NEEDED.iter().any(|(feature, _)| !processor.has(*feature)) {
        return;
    }
    let settings = Settings {
        speculation_in_kernel: protection.in_kernel,
        speculation_in_programs: protection.in_programs,
        clear_buffers: protection.clear_buffers,
        smep: processor.has(Feature::Smep),
        smap: processor.has(Feature::Smap),
        umip: processor.has(Feature::Umip),
        avx: processor.has(Feature::Avx),
    };
    // SAFETY: promised by the caller, and the CPU has all of that.
    unsafe { gateway::open(settings) };
}

/// Prepares what all programs share. Only once, after all the CPUs have started and gone through
/// [`prepare_this_cpu`].
pub fn start() {
    let first = cpus::current();
    let processor = first.processor.get().expect("it was the first thing to find out");
    // Those that lack something that the first one has are not used.
    if let Some((_, name)) = NEEDED.iter().find(|(feature, _)| !processor.has(*feature)) {
        panic!("this CPU is too old to run programs: it lacks {name}");
    }
    let protection = |cpu: &'static cpus::PerCpu| cpu.protection.get().expect("it was found out");
    println!("protection: {}", protection(first));
    for cpu in cpus::working().filter(|cpu| protection(cpu) != protection(first)) {
        println!("protection on CPU {}: {}", cpu.number, protection(cpu));
    }
    let hide_kernel = cpus::working().any(|cpu| protection(cpu).hide_kernel);
    space::prepare(hide_kernel).expect("there must be memory for a few page tables");
    match hide_kernel {
        true => println!("programs: only {} pages of the kernel in reach", space::necessary_pages().count()),
        false => println!("programs: the CPU keeps them out of the kernel"),
    }
}

/// What a program has in the CPU while its thread runs, besides the stack of the thread.
pub struct Presence {
    extended: ExtendedState,
    /// The CPU has `extended`, and may be changing it.
    is_loaded: bool,
    /// Page tables of the program.
    program_root: u64,
    /// The numbers of the spaces that they lead to: that of its process, and that of the program of
    /// another system that it has below, or 0. While that one runs, they are the same.
    spaces: [u64; 2],
    /// Page tables for the thread, while it is in the kernel.
    pub root: u64,
}

impl Presence {
    /// For a thread that starts in `space`.
    pub fn new(space: &Space) -> Self {
        let program_root = space.root();
        let root = Self::root_in_kernel(program_root);
        let spaces = [space.id(), 0];
        Self { extended: ExtendedState::INITIAL, is_loaded: false, program_root, spaces, root }
    }

    fn root_in_kernel(program_root: u64) -> u64 {
        if space::is_kernel_hidden() { memory::kernel_root() } else { program_root }
    }

    /// Before this CPU uses the page tables of the program, if another thread was here.
    ///
    /// # Safety
    /// Interrupts must be off, on the CPU where the thread is going to run.
    pub unsafe fn arrive(&self) {
        let this = cpus::current();
        // From here on, `Space::unmap` tells this CPU.
        let is_new = |index: usize| {
            let space: u64 = self.spaces[index];
            this.last_spaces[index].swap(space, Ordering::SeqCst) != space && space != 0
        };
        // Both must change. A program and those that it runs can guess things of each other: see
        // docs/adr/0008.
        let is_another = is_new(0) | is_new(1);
        if is_another && this.protection.get().is_some_and(|p| p.barrier) {
            // SAFETY: ring 0, and the CPU has it.
            unsafe { cpu::forget_jumps() };
        }
    }

    /// Before another thread uses the CPU.
    ///
    /// # Safety
    /// As [`Self::arrive`].
    pub unsafe fn leave(&mut self) {
        if core::mem::take(&mut self.is_loaded) {
            // SAFETY: promised by the caller, and only CPUs that are ready run programs.
            unsafe { self.extended.save() };
        }
    }

    /// Before the program runs.
    ///
    /// # Safety
    /// As [`Self::arrive`].
    unsafe fn enter(&mut self) {
        if !core::mem::replace(&mut self.is_loaded, true) {
            // SAFETY: as in `leave`.
            unsafe { self.extended.restore() };
        }
    }

    /// What runs from here on is what `program_root` leads to, which is in `spaces`. If there are
    /// `bases`, its segments start there, and those that there were go in their place.
    ///
    /// # Safety
    /// As [`Self::resume`], also for the new tables. They must have the same of the kernel as those of
    /// any space.
    pub unsafe fn change(
        presence: *mut Self,
        program_root: u64,
        spaces: [u64; 2],
        bases: Option<&mut [u64; 2]>,
    ) {
        // This thread stays on this CPU until the end.
        let interrupts_were_on = cpu::disable_interrupts();
        assert!(interrupts_were_on, "nothing can be locked");
        // SAFETY: promised by the caller, and interrupts are off.
        unsafe {
            let this = &mut *presence;
            let has_same_spaces = this.spaces == spaces;
            (this.program_root, this.spaces) = (program_root, spaces);
            this.root = Self::root_in_kernel(program_root);
            // Otherwise the CPU already knows.
            if !has_same_spaces {
                this.arrive();
            }
            if this.root != cpu::page_tables() {
                cpu::use_page_tables(this.root);
            }
            if let Some(bases) = bases {
                this.enter();
                *bases = extended::swap_segments(*bases);
            }
            cpu::enable_interrupts();
        }
    }

    /// Lets the program run until it needs something. Returns what, and the address that it
    /// could not use, if that was the reason. Interrupts have already been attended to.
    ///
    /// # Safety
    /// Between `threads::enter_program`, with the same `presence`, and `threads::leave_program`.
    /// The space must still exist.
    pub unsafe fn resume(presence: *mut Self, registers: &mut Registers) -> (Stop, u64) {
        // From here on, this thread stays on this CPU.
        cpu::disable_interrupts();
        // SAFETY: promised by the caller, and interrupts are off. The CPU has gone through
        // `prepare_this_cpu`, or `start` would have stopped. The space only has memory for the
        // program, and `space::prepare` has added what is necessary.
        let (stop, fault_address) = unsafe {
            (*presence).enter();
            let roots = space::is_kernel_hidden().then(|| ((*presence).program_root, memory::kernel_root()));
            let stop = gateway::run(registers, roots);
            (stop, cpu::fault_address())
        };
        if interrupts::is_interrupt(stop.vector) {
            // Another thread may run before this returns.
            interrupts::handle(stop.vector as u8);
        }
        // SAFETY: they have handlers, and nothing is locked.
        unsafe { cpu::enable_interrupts() };
        (stop, fault_address)
    }
}

/// Why a program cannot run.
#[derive(Debug)]
pub enum LoadError {
    Corrupt(ElfError),
    Refused(ImageError),
    OutOfMemory,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Corrupt(e) => write!(f, "it is not a valid program: {e:?}"),
            Self::Refused(e) => write!(f, "it is not safe to run: {e:?}"),
            Self::OutOfMemory => write!(f, "there is not enough memory"),
        }
    }
}

impl From<Error> for LoadError {
    fn from(e: Error) -> Self {
        // `image::parts` rules out the other reasons.
        assert_eq!(e, Error::OUT_OF_MEMORY);
        Self::OutOfMemory
    }
}

/// A program that has not started yet.
pub struct Program {
    pub process: Arc<Process>,
    pub space: Arc<Space>,
    /// What its first thread starts with.
    pub registers: Registers,
    /// Of this program, and of all those that it starts.
    pub group: OpenGroup,
    others: Option<Others>,
}

/// The archive that the first program gets, and its length.
pub type Others = (Arc<Memory>, u64);

impl Program {
    /// Copies the executable in `file` to a new space, ready to start with `argument`.
    pub fn load(name: &'static str, file: &[u8], argument: u64) -> Result<Self, LoadError> {
        let elf = Elf::parse(file).map_err(LoadError::Corrupt)?;
        let parts = image::parts(&elf).map_err(LoadError::Refused)?;
        let _room = Room::new(Room::SMALL).ok_or(LoadError::OutOfMemory)?;
        let group = OpenGroup::new(None)?;
        accounts::under(group.0.account, || Self::load_in(name, &elf, parts, argument, group))
    }

    fn load_in<'a>(
        name: &'static str,
        elf: &Elf,
        parts: impl Iterator<Item = Part<'a>>,
        argument: u64,
        group: OpenGroup,
    ) -> Result<Self, LoadError> {
        let _room = Room::new(Room::SMALL).ok_or(LoadError::OutOfMemory)?;
        let space = Space::new()?;
        for Part { addresses, contents, rights } in parts {
            let mut memory = Memory::new(addresses.end - addresses.start)?;
            memory.fill(contents);
            space.map(addresses, &Arc::new(memory), 0, rights, WhenCloned::Shared)?;
        }
        let registers = Registers { rip: elf.entry(), rsp: STACK_END, rdi: argument, ..Registers::default() };
        let space = Arc::new(space);
        let process = Process::new(Name { family: name, number: 0 }, space.clone(), group.0.clone())?;
        Ok(Self { process, space, registers, group, others: None })
    }

    /// Gives it the archive with other programs, for it to start them.
    pub fn with_others(self, archive: &[u8]) -> Result<Self, LoadError> {
        let len = archive.len() as u64;
        let memory = accounts::under(self.group.0.account, || {
            let mut memory = Memory::new(len.next_multiple_of(PAGE_SIZE))?;
            memory.fill(archive);
            Ok::<_, Error>(Arc::new(memory))
        });
        Ok(Self { others: Some((memory?, len)), ..self })
    }

    /// Runs the program, with its first thread in this one, until it ends. Those that it has started
    /// end then too.
    pub fn run(self) -> Ending {
        let Self { process, space, registers, group, others } = self;
        // So that its memory is free when it ends.
        drop(space);
        let ending = process.run_first(registers, others);
        group.0.close();
        group.0.wait();
        ending
    }
}
