//! Runs programs. Each one is a thread of the kernel, that lets the program use the CPU and
//! attends to whatever makes it stop.

use core::fmt;
use core::sync::atomic::Ordering;

use alisio_abi::boot::PAGE_SIZE;
use alisio_abi::program::{ADDRESSES, STACK_END, STACK_SIZE};
use alisio_arch::cpu;
use alisio_arch::extended::ExtendedState;
use alisio_arch::gateway::{self, CALL, Registers, Settings, Stop};
use alisio_elf::image::{self, ImageError};
use alisio_elf::{Elf, ElfError};
use alisio_kcore::cpu::Feature;
use alisio_kcore::exception::Exception;
use alisio_paging::MapError;

use crate::console::println;
use crate::space::{self, Space};
use crate::{calls, cpus, interrupts, memory, threads};

/// What the CPU must have. All those of the last ten years do.
const NEEDED: [(Feature, &str); 2] = [(Feature::Xsave, "xsave"), (Feature::Fsgsbase, "fsgsbase")];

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
    /// Page tables for the thread, while it is in the kernel.
    pub root: u64,
}

impl Presence {
    /// Before another thread uses the CPU.
    ///
    /// # Safety
    /// Interrupts must be off, on the CPU where the thread is.
    pub unsafe fn leave(&mut self) {
        if core::mem::take(&mut self.is_loaded) {
            // SAFETY: promised by the caller, and only CPUs that are ready run programs.
            unsafe { self.extended.save() };
        }
    }

    /// Before the program runs.
    ///
    /// # Safety
    /// As [`Self::leave`].
    unsafe fn enter(&mut self) {
        if !core::mem::replace(&mut self.is_loaded, true) {
            // SAFETY: as in `leave`.
            unsafe { self.extended.restore() };
        }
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

impl From<MapError> for LoadError {
    fn from(e: MapError) -> Self {
        // `image::check` rules out the other reasons.
        assert_eq!(e, MapError::OutOfMemory);
        Self::OutOfMemory
    }
}

/// How a program ended.
pub enum Ending {
    /// By itself, with this code.
    Exit(u64),
    /// Because of a mistake.
    Fault { cause: Exception, registers: Registers },
}

impl fmt::Display for Ending {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Exit(code) => write!(f, "ended with code {code}"),
            Self::Fault { cause, registers } => {
                let stop = Stop { vector: cause.vector, error_code: cause.error_code };
                write!(f, "failed: {cause}\n{}", registers.frame(stop))
            }
        }
    }
}

pub struct Program {
    /// For the log.
    pub name: &'static str,
    pub space: Space,
    pub registers: Registers,
}

impl Program {
    /// Copies the executable in `file` to a new space, ready to start with `argument`.
    pub fn load(name: &'static str, file: &[u8], argument: u64) -> Result<Self, LoadError> {
        let elf = Elf::parse(file).map_err(LoadError::Corrupt)?;
        let stack = STACK_END - STACK_SIZE..STACK_END;
        // With a page in between that is never mapped.
        let allowed = ADDRESSES.start..stack.start - PAGE_SIZE;
        image::check(&elf, allowed).map_err(LoadError::Refused)?;
        let mut space = Space::new()?;
        for segment in elf.segments().filter(|s| s.mem_size > 0) {
            let end = (segment.vaddr + segment.mem_size).next_multiple_of(PAGE_SIZE);
            space.add(segment.vaddr..end, segment.writable, segment.executable)?;
            space.fill(segment.vaddr, segment.data).expect("it has just been added");
        }
        space.add(stack, true, false)?;
        let registers = Registers { rip: elf.entry(), rsp: STACK_END, rdi: argument, ..Registers::default() };
        Ok(Self { name, space, registers })
    }

    /// Runs the program in this thread until it ends.
    pub fn run(mut self) -> Ending {
        let is_hidden = space::is_kernel_hidden();
        let root = if is_hidden { memory::kernel_root() } else { self.space.root() };
        let mut presence = Presence { extended: ExtendedState::INITIAL, is_loaded: false, root };
        let presence = &raw mut presence;
        // SAFETY: it stays where it is until this thread says that it has gone, and nothing uses
        // it in any other way. The tables have all of the kernel.
        unsafe { threads::enter_program(presence) };
        let ending = loop {
            // SAFETY: as above.
            let (stop, fault_address) = unsafe { self.resume(presence) };
            match stop.vector {
                CALL => {
                    if let Some(ending) = calls::answer(&mut self) {
                        break ending;
                    }
                }
                vector if interrupts::is_interrupt(vector) => (),
                vector => {
                    let error_code = stop.error_code;
                    let cause = Exception { vector, error_code, fault_address, stack_guard: 0..0 };
                    break Ending::Fault { cause, registers: self.registers.clone() };
                }
            }
        };
        threads::leave_program();
        ending
    }

    /// Lets the program run until it needs something. Returns what, and the address that it
    /// could not use, if that was the reason. Interrupts have already been attended to.
    ///
    /// # Safety
    /// Only from [`Self::run`].
    unsafe fn resume(&mut self, presence: *mut Presence) -> (Stop, u64) {
        // From here on, this thread stays on this CPU.
        cpu::disable_interrupts();
        let this = cpus::current();
        let roots = space::is_kernel_hidden().then(|| (self.space.root(), memory::kernel_root()));
        // SAFETY: promised by the caller, and interrupts are off. The CPU has gone through
        // `prepare_this_cpu`, or `start` would have stopped. The space only has memory for the
        // program, and `space::prepare` has added what is necessary.
        let (stop, fault_address) = unsafe {
            (*presence).enter();
            let is_another = this.last_space.swap(self.space.id(), Ordering::Relaxed) != self.space.id();
            if is_another && this.protection.get().is_some_and(|p| p.barrier) {
                cpu::forget_jumps();
            }
            let stop = gateway::run(&mut self.registers, roots);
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
