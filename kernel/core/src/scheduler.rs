//! Shares the CPUs among the threads. This only decides: the kernel changes the stacks and
//! interrupts the other CPUs. The reasons are in docs/adr/0006.
//!
//! All times are in ticks of the same clock.

use alloc::collections::TryReserveError;
use alloc::vec::Vec;

/// What a thread is worth when there are not enough CPUs for all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Importance {
    Normal,
    /// Work that nobody is waiting for. It gets a small share, and the cores that use less
    /// energy.
    Background,
}

/// Which CPU this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// Two CPUs with the same number are the same core, and slow each other down.
    pub core: u32,
    /// Whether it is one of the slow cores of a CPU that mixes two kinds.
    pub efficient: bool,
}

/// It is never reused, so a thread cannot be mistaken for another one that came later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThreadId {
    slot: u32,
    generation: u32,
}

#[cfg(test)]
impl ThreadId {
    pub fn for_tests(slot: u32) -> Self {
        Self { slot, generation: 0 }
    }

    pub fn slot(self) -> usize {
        self.slot as usize
    }
}

/// A thread runs this long before another one that deserves it more takes its place.
const TURN_MS: u64 = 3;
/// A thread that has just woken up only interrupts another one if it deserves the CPU this
/// much more, and a CPU has to be free this long before it takes a thread from a worse one.
const PATIENCE_MS: u64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Without a thread, or without a reason to run.
    Blocked,
    /// Blocked, but only until the time in `order`. This CPU will wake it up.
    Sleeping {
        cpu: usize,
    },
    /// In the queue.
    Ready,
    Running,
}

#[derive(Debug)]
struct Thread<T> {
    generation: u32,
    /// `None` if there is no thread here.
    data: Option<T>,
    importance: Importance,
    state: State,
    /// It was woken up before it was blocked, so it must not block.
    keep_going: bool,
    /// CPU time that it has to answer for: see [`Scheduler::contended`].
    used: u64,
    /// The CPU where it was last. It may still remember some of its data.
    cpu: usize,
    /// Its position in the queue where it is, which goes from the lowest `order` to the
    /// highest.
    position: usize,
    order: u64,
}

#[derive(Debug)]
struct Cpu {
    place: Place,
    running: Option<u32>,
    /// Reading of [`Scheduler::contended`] until which `running` has already paid.
    paid_until: u64,
    turn_ends: u64,
    /// An interrupt is on its way, to look for something better to do.
    called: bool,
    sleeping: Queue,
    /// How long it has been free, except for as long as it has been busy, until `changed`.
    /// Something that wakes up all the time only for a moment does not make a CPU busy.
    spare: u64,
    /// When it last started to be free or busy.
    changed: u64,
    /// When to look for a thread that would be better here than where it is.
    look_around_at: Option<u64>,
}

/// `T` is what the kernel keeps about each thread.
#[derive(Debug)]
pub struct Scheduler<T> {
    millisecond: u64,
    threads: Vec<Thread<T>>,
    /// Places in `threads` to use again.
    free: Vec<u32>,
    /// `None` for those that have not joined.
    cpus: Vec<Option<Cpu>>,
    /// Threads that wait for a CPU. There are none while a CPU is free, except for a moment
    /// when two of them exchange their threads.
    ready: Queue,
    /// How long some thread has been waiting for a CPU, until `since`. Threads only pay for
    /// the time that they run while this advances: the rest is of no use to anybody else.
    contended: u64,
    since: Option<u64>,
    /// The most that a thread had used when it was given a CPU after waiting for it. Those
    /// that have used less than this are owed something, and those that have used more, owe.
    level: u64,
}

impl<T> Scheduler<T> {
    /// Without CPUs, until they join.
    pub fn new(millisecond: u64) -> Self {
        Self {
            millisecond,
            threads: Vec::new(),
            free: Vec::new(),
            cpus: Vec::new(),
            ready: Queue(Vec::new()),
            contended: 0,
            since: None,
            level: TURN_MS * millisecond,
        }
    }

    /// From here on, `cpu` runs what [`Self::running`] says.
    pub fn join(&mut self, cpu: usize, place: Place, now: u64) -> Result<(), TryReserveError> {
        let mut sleeping = Queue(Vec::new());
        sleeping.0.try_reserve(self.threads.len())?;
        if self.cpus.len() <= cpu {
            self.cpus.try_reserve(cpu + 1 - self.cpus.len())?;
            self.cpus.resize_with(cpu + 1, || None);
        }
        self.cpus[cpu] = Some(Cpu {
            place,
            running: None,
            paid_until: 0,
            turn_ends: 0,
            called: false,
            sleeping,
            spare: 0,
            changed: now,
            look_around_at: None,
        });
        self.start_next(cpu, now);
        Ok(())
    }

    /// The new thread is blocked. All the memory that it may ever need here is reserved now,
    /// so nothing else can fail.
    pub fn add(&mut self, importance: Importance, data: T) -> Result<ThreadId, TryReserveError> {
        let slot = match self.free.pop() {
            Some(slot) => slot as usize,
            None => {
                let slot = self.threads.len();
                self.threads.try_reserve(1)?;
                self.free.try_reserve(slot + 1)?; // it is empty
                for queue in
                    self.cpus.iter_mut().flatten().map(|cpu| &mut cpu.sleeping).chain([&mut self.ready])
                {
                    queue.0.try_reserve(slot + 1 - queue.0.len())?;
                }
                self.threads.push(Thread {
                    generation: 0,
                    data: None,
                    importance,
                    state: State::Blocked,
                    keep_going: false,
                    used: 0,
                    cpu: 0,
                    position: 0,
                    order: 0,
                });
                slot
            }
        };
        // It pays for its first turn in advance. Otherwise, many short threads in a row would
        // not let the others run: each one would leave without paying.
        let debt = self.level + TURN_MS * self.millisecond;
        let thread = &mut self.threads[slot];
        (thread.data, thread.importance) = (Some(data), importance);
        (thread.state, thread.keep_going, thread.used) = (State::Blocked, false, debt);
        Ok(ThreadId { slot: slot as u32, generation: thread.generation })
    }

    fn find(&self, id: ThreadId) -> Option<usize> {
        let thread = self.threads.get(id.slot as usize)?;
        (thread.generation == id.generation && thread.data.is_some()).then_some(id.slot as usize)
    }

    /// `None` if it has ended.
    pub fn get_mut(&mut self, id: ThreadId) -> Option<&mut T> {
        let thread = self.find(id)?;
        self.threads[thread].data.as_mut()
    }

    /// Whether it waits for a CPU.
    pub fn is_ready(&self, id: ThreadId) -> bool {
        self.find(id).is_some_and(|thread| self.threads[thread].state == State::Ready)
    }

    /// What `cpu` must be doing, `None` if it is free. It changes when that CPU calls anything
    /// here and, if it was free, also when others do. Then they call it.
    pub fn running(&self, cpu: usize) -> Option<ThreadId> {
        let slot = self.cpus.get(cpu)?.as_ref()?.running?;
        Some(ThreadId { slot, generation: self.threads[slot as usize].generation })
    }

    /// When `cpu` has to call [`Self::update`], if nothing else happens before.
    pub fn alarm(&self, cpu: usize) -> Option<u64> {
        let cpu = self.cpus.get(cpu)?.as_ref()?;
        let own = if cpu.running.is_some() { Some(cpu.turn_ends) } else { cpu.look_around_at };
        let sleeping = cpu.sleeping.first().map(|thread| self.threads[thread].order);
        own.into_iter().chain(sleeping).min()
    }

    /// Lets a blocked thread run. If it is not blocked yet, it will not be the next time.
    /// The CPUs given to `call` must be interrupted, to call [`Self::update`].
    pub fn wake(&mut self, id: ThreadId, now: u64, call: &mut dyn FnMut(usize)) {
        let Some(thread) = self.find(id) else { return };
        match self.threads[thread].state {
            State::Blocked => self.make_ready(thread, now, call),
            State::Sleeping { cpu } => {
                self.cpus[cpu].as_mut().expect("it was there").sleeping.remove(&mut self.threads, thread);
                self.make_ready(thread, now, call);
            }
            State::Ready | State::Running => self.threads[thread].keep_going = true,
        }
    }

    /// Blocks the thread that `cpu` is running until somebody wakes it up or, if there is
    /// one, until that time. Returns whether it did: it does not if it was woken up before,
    /// or if it is already time.
    pub fn block(&mut self, cpu: usize, until: Option<u64>, now: u64) -> bool {
        let thread = self.running_in(cpu).expect("only a thread can block");
        if core::mem::take(&mut self.threads[thread].keep_going) || until.is_some_and(|until| until <= now) {
            return false;
        }
        self.pay(cpu, now);
        self.threads[thread].state = State::Blocked;
        if let Some(until) = until {
            self.threads[thread].state = State::Sleeping { cpu };
            let this = self.cpus[cpu].as_mut().expect("it has joined");
            this.sleeping.add(&mut self.threads, thread, until);
        }
        self.start_next(cpu, now);
        true
    }

    /// Changes what a thread is worth. Whoever makes it important needs it now, so it does not
    /// answer any more for what it used before.
    pub fn set_importance(
        &mut self,
        id: ThreadId,
        importance: Importance,
        now: u64,
        call: &mut dyn FnMut(usize),
    ) {
        let Some(thread) = self.find(id) else { return };
        let Thread { state, cpu, importance: before, .. } = self.threads[thread];
        if importance == before {
            return;
        }
        match state {
            State::Running => self.pay(cpu, now),
            State::Ready => self.leave_ready(thread, now),
            State::Blocked | State::Sleeping { .. } => (),
        }
        let level = self.level;
        let changed = &mut self.threads[thread];
        changed.importance = importance;
        if importance == Importance::Normal {
            changed.used = changed.used.min(level);
        }
        if state == State::Ready {
            self.make_ready(thread, now, call);
        } else if state == State::Running && self.better_cpu_for(thread, cpu).is_some() {
            self.cpus[cpu].as_mut().expect("it is running it").called = true;
            call(cpu);
        }
    }

    /// Forgets the thread that `cpu` is running.
    pub fn exit(&mut self, cpu: usize, now: u64) -> T {
        let slot = self.running_in(cpu).expect("only a thread can end");
        let thread = &mut self.threads[slot];
        thread.generation = thread.generation.wrapping_add(1);
        thread.state = State::Blocked;
        let data = thread.data.take().expect("it was running");
        self.free.push(slot as u32);
        self.start_next(cpu, now);
        data
    }

    /// Decides again what `cpu` must be doing, because it was called or its alarm went off.
    pub fn update(&mut self, cpu: usize, now: u64, call: &mut dyn FnMut(usize)) {
        while let Some(this) = self.cpus.get_mut(cpu).and_then(Option::as_mut)
            && let Some(thread) = this.sleeping.first()
            && self.threads[thread].order <= now
        {
            this.sleeping.remove(&mut self.threads, thread);
            self.make_ready(thread, now, call);
        }
        self.pay(cpu, now);
        let Some(this) = self.cpus.get_mut(cpu).and_then(Option::as_mut) else { return };
        let called = core::mem::take(&mut this.called);
        let turn_is_over = now >= this.turn_ends;
        let Some(thread) = this.running else {
            if this.look_around_at.is_some_and(|time| time <= now) {
                this.look_around_at = None;
                if let Some(worse) = self.who_would_be_better_in(cpu) {
                    self.cpus[worse].as_mut().expect("it is running something").called = true;
                    call(worse);
                }
            }
            return;
        };
        let thread = thread as usize;
        let margin = if turn_is_over { 0 } else { PATIENCE_MS * self.millisecond };
        if !(turn_is_over || called) {
            return;
        }
        if called && let Some(better) = self.better_cpu_for(thread, cpu) {
            self.start(better, thread, now);
            call(better);
            self.start_next(cpu, now);
        } else if let Some(next) = self.ready.first()
            && self.threads[next].used + margin <= self.claim(thread)
        {
            self.enqueue(thread, now);
            self.start_next(cpu, now);
        } else if turn_is_over && let Some(other) = self.who_would_exchange(cpu, thread) {
            // This CPU is free until the other one gives it its thread, and takes this one.
            self.enqueue(thread, now);
            self.leave_free(cpu, now);
            self.cpus[other].as_mut().expect("it is running something").called = true;
            call(other);
        } else if turn_is_over {
            self.cpus[cpu].as_mut().expect("as above").turn_ends = now + TURN_MS * self.millisecond;
        }
    }

    fn running_in(&self, cpu: usize) -> Option<usize> {
        Some(self.cpus.get(cpu)?.as_ref()?.running? as usize)
    }

    fn joined(&self) -> impl Iterator<Item = (usize, &Cpu)> {
        self.cpus.iter().enumerate().filter_map(|(number, cpu)| Some((number, cpu.as_ref()?)))
    }

    /// How long somebody has been waiting, in total.
    fn contended(&self, now: u64) -> u64 {
        self.contended + self.since.map_or(0, |since| now.saturating_sub(since))
    }

    /// Charges the thread that `cpu` is running for its time until now.
    fn pay(&mut self, cpu: usize, now: u64) {
        let (contended, least) = (self.contended(now), self.least_used());
        let Some(this) = self.cpus.get_mut(cpu).and_then(Option::as_mut) else { return };
        // The clocks of two CPUs are not exactly the same, so time could seem to go back.
        let time = contended.saturating_sub(this.paid_until);
        this.paid_until = contended;
        if let Some(thread) = this.running {
            let thread = &mut self.threads[thread as usize];
            // One that always has a CPU for itself could use less than its share for years,
            // and nobody else would get any later on.
            thread.used = (thread.used + time * price(thread.importance)).max(least);
        }
    }

    /// Nobody is owed more than one turn, however long it has been sleeping.
    fn least_used(&self) -> u64 {
        self.level - TURN_MS * self.millisecond
    }

    /// What a thread that is running has used, to compare it with one that wants to run.
    /// Those in the background give way sooner.
    fn claim(&self, thread: usize) -> u64 {
        let Thread { used, importance, .. } = self.threads[thread];
        used + if importance == Importance::Background { TURN_MS * self.millisecond } else { 0 }
    }

    fn enqueue(&mut self, thread: usize, now: u64) {
        self.since = self.since.or(Some(now));
        self.threads[thread].state = State::Ready;
        let used = self.threads[thread].used;
        self.ready.add(&mut self.threads, thread, used);
    }

    fn leave_ready(&mut self, thread: usize, now: u64) {
        self.ready.remove(&mut self.threads, thread);
        if self.ready.first().is_none() {
            self.contended = self.contended(now);
            self.since = None;
        }
    }

    /// Gives `cpu` the thread that has used the least, or nothing.
    fn start_next(&mut self, cpu: usize, now: u64) {
        if let Some(thread) = self.ready.first() {
            self.leave_ready(thread, now);
            self.level = self.level.max(self.threads[thread].used);
            return self.start(cpu, thread, now);
        }
        self.leave_free(cpu, now);
    }

    fn leave_free(&mut self, cpu: usize, now: u64) {
        let is_worth_it = self.who_would_be_better_in(cpu).is_some();
        let this = self.cpus[cpu].as_mut().expect("it has joined");
        this.running = None;
        this.spare = this.spare.saturating_sub(now.saturating_sub(this.changed));
        this.changed = now;
        let enough = now + PATIENCE_MS * self.millisecond - this.spare;
        this.look_around_at = is_worth_it.then_some(enough);
    }

    fn start(&mut self, cpu: usize, thread: usize, now: u64) {
        let paid_until = self.contended(now);
        (self.threads[thread].state, self.threads[thread].cpu) = (State::Running, cpu);
        let this = self.cpus[cpu].as_mut().expect("it has joined");
        if this.running.is_none() {
            let free = this.spare + now.saturating_sub(this.changed);
            this.spare = free.min(PATIENCE_MS * self.millisecond);
            this.changed = now;
        }
        (this.running, this.paid_until) = (Some(thread as u32), paid_until);
        this.turn_ends = now + TURN_MS * self.millisecond;
        this.look_around_at = None;
    }

    /// Finds a CPU for a thread that was blocked, or at least tells the one whose thread
    /// deserves it less.
    fn make_ready(&mut self, thread: usize, now: u64, call: &mut dyn FnMut(usize)) {
        let Thread { importance, cpu: last, used, .. } = self.threads[thread];
        let free = self.joined().filter(|(_, cpu)| cpu.running.is_none());
        let best = free.min_by_key(|(number, _)| (self.cost(*number, importance), *number != last));
        if let Some((cpu, _)) = best {
            self.start(cpu, thread, now);
            return call(cpu);
        }
        self.enqueue(thread, now);
        let contended = self.contended(now);
        let claims = self.joined().filter(|(_, cpu)| !cpu.called).filter_map(|(number, cpu)| {
            let running = cpu.running? as usize;
            let time = contended.saturating_sub(cpu.paid_until) * price(self.threads[running].importance);
            Some((self.claim(running) + time, number))
        });
        if let Some((claim, cpu)) = claims.max()
            && used + PATIENCE_MS * self.millisecond <= claim
        {
            self.cpus[cpu].as_mut().expect("it is running something").called = true;
            call(cpu);
        }
    }

    /// How bad `cpu` is for a thread, compared with others. Half a fast core is worse than a
    /// whole slow one, and it also slows down whoever has the other half.
    fn cost(&self, cpu: usize, importance: Importance) -> u32 {
        let place = self.cpus[cpu].as_ref().expect("it has joined").place;
        let is_shared =
            self.joined().any(|(other, c)| other != cpu && c.place.core == place.core && c.running.is_some());
        let prefers_efficient = importance == Importance::Background;
        if is_shared { 2 } else { u32::from(place.efficient != prefers_efficient) }
    }

    /// A free CPU that is better than the one where a thread is running.
    fn better_cpu_for(&self, thread: usize, cpu: usize) -> Option<usize> {
        let importance = self.threads[thread].importance;
        let free = self.joined().filter(|(_, c)| c.running.is_none());
        let (cost, best) = free.map(|(number, _)| (self.cost(number, importance), number)).min()?;
        (cost < self.cost(cpu, importance)).then_some(best)
    }

    /// A CPU whose thread would be better where `thread` is running, and the other way round.
    fn who_would_exchange(&self, cpu: usize, thread: usize) -> Option<usize> {
        let mut others = self.joined().filter(|(_, c)| !c.called);
        let gains = |thread: usize, from, to| {
            let importance = self.threads[thread].importance;
            self.cost(to, importance) < self.cost(from, importance)
        };
        let exchange = others.find(|(other, c)| {
            c.running.is_some_and(|its| gains(its as usize, *other, cpu) && gains(thread, cpu, *other))
        });
        exchange.map(|(other, _)| other)
    }

    /// The CPU whose thread would gain the most by moving to `free`.
    fn who_would_be_better_in(&self, free: usize) -> Option<usize> {
        let others = self.joined().filter(|(_, c)| !c.called);
        let gains = others.filter_map(|(number, c)| {
            let importance = self.threads[c.running? as usize].importance;
            Some((self.cost(number, importance).checked_sub(self.cost(free, importance))?, number))
        });
        gains.max().filter(|(gain, _)| *gain > 0).map(|(_, number)| number)
    }
}

/// How much a thread pays for its time, so how small its share is.
const fn price(importance: Importance) -> u64 {
    match importance {
        Importance::Normal => 1,
        Importance::Background => 16,
    }
}

/// Binary heap of threads, the lowest `order` first. Each thread knows its position, to be
/// able to leave from the middle, so it can only be in one of these at a time.
#[derive(Debug)]
struct Queue(Vec<u32>);

impl Queue {
    fn first(&self) -> Option<usize> {
        self.0.first().map(|thread| *thread as usize)
    }

    /// There must be room, so that this does not need memory.
    fn add<T>(&mut self, threads: &mut [Thread<T>], thread: usize, order: u64) {
        debug_assert!(self.0.len() < self.0.capacity());
        threads[thread].order = order;
        self.0.push(thread as u32);
        self.settle(threads, self.0.len() - 1);
    }

    fn remove<T>(&mut self, threads: &mut [Thread<T>], thread: usize) {
        let position = threads[thread].position;
        assert_eq!(self.0.swap_remove(position), thread as u32, "a thread was not where it said");
        if position < self.0.len() {
            self.settle(threads, position);
        }
    }

    /// Moves the thread at `position` up or down to where it belongs.
    fn settle<T>(&mut self, threads: &mut [Thread<T>], mut position: usize) {
        let queue = &mut self.0;
        let order = |queue: &[u32], position: usize, threads: &[Thread<T>]| {
            queue.get(position).map(|thread| threads[*thread as usize].order)
        };
        let own = order(queue, position, threads);
        while position > 0 && order(queue, (position - 1) / 2, threads) > own {
            let parent = (position - 1) / 2;
            queue.swap(position, parent);
            threads[queue[position] as usize].position = position;
            position = parent;
        }
        loop {
            let children = [2 * position + 1, 2 * position + 2];
            let lowest = children.into_iter().filter_map(|c| Some((order(queue, c, threads)?, c))).min();
            let Some((_, child)) = lowest.filter(|(lowest, _)| Some(*lowest) < own) else { break };
            queue.swap(position, child);
            threads[queue[position] as usize].position = position;
            position = child;
        }
        threads[queue[position] as usize].position = position;
    }
}

#[cfg(test)]
mod tests;
