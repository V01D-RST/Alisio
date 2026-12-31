//! Where somebody asks the system for what they want, by typing it (docs/adr/0017). What it understands and
//! what it says is in `system::shell`.
#![no_std]
#![no_main]

use core::fmt;
use core::mem::ManuallyDrop;

use alisio_abi::program::*;
use system::birth::{LOG_SERVICE, receive_own};
use system::children::{Children, Plan, Running};
use system::console::{CONSOLE, Console, DONE};
use system::doors::Failure;
use system::groups::used;
use system::log;
use system::manager::requests::{self, Answer, INIT, Init, Request, State};
use system::messages::{answer, ask, create_channel, receive};
use system::names::Name;
use system::programs::{ARCHIVE_ADDRESS, Ending, Limits, PLACE, Starter};
use system::server::Order as FromInit;
use system::shell::{Order, parse, spanish};
use system::threads::{self, Team};
use system::waits::{after, on, wait_any};

system::entry!(main);

const MEASURE: Plan = Plan {
    name: Name::new("measure"),
    program: "measure",
    number: 0,
    uses: &[LOG_SERVICE],
    starts_programs: true,
    limits: Limits { memory: 64 << 20, threads: 200 },
};

fn main(_: u64, channel: Handle) -> u32 {
    let own = receive_own(channel).expect("whoever started this left them there");
    let console = own.find(CONSOLE).expect("it is in the table");
    let starter = match Starter::new(&own, ARCHIVE_ADDRESS, PLACE) {
        Ok(starter) => starter,
        Err(error) => {
            log!("the other programs cannot start: {error}");
            return 1;
        }
    };
    let [lines, its_side] = create_channel().expect("there is memory");
    // That thread waits for somebody to type, so nobody can wait for it: it ends with this program.
    let mut team = ManuallyDrop::new(Team::new(own.process, own.space, 1));
    team.start_with(read_lines, console.0.into(), Some(its_side), false);
    let mut shell = Shell {
        init: Init::new(own.find(INIT).expect("it is in the table")),
        children: Children::new(starter, &own, &[LOG_SERVICE]),
        out: Out::new(console),
    };
    shell.out.say(spanish::WELCOME);
    shell.out.flush();
    log!("ready");
    while !FromInit::is_to_finish(channel) {
        let mut letter = Letter::EMPTY;
        match receive(lines, &mut letter, NOW) {
            Ok(reply) => {
                let Some(line) = letter.bytes().strip_prefix(&[DONE]) else {
                    log!("there is no console, so nobody can ask for anything");
                    return 0;
                };
                shell.obey(str::from_utf8(line).expect("the console only gives texts"));
                shell.out.flush();
                // Now somebody can type the next one.
                reply.into_iter().for_each(|reply| _ = answer(reply, &letter));
            }
            Err(Error::TIMED_OUT) => shell.wait(&[channel, lines]),
            Err(error) => panic!("the thread that reads ended: {error:?}"),
        }
        shell.look_after_children();
    }
    0
}

/// Asks for the next line when the last one has been attended to, so what is said about each one is after it.
fn read_lines(own: threads::Own) {
    let mut console = Console::new(Handle(own.number as u32));
    let mut letter = Letter::EMPTY;
    loop {
        match console.read(spanish::PROMPT, &mut letter, NEVER) {
            Ok(_) => (),
            // There is none, and there will not be one.
            Err(Failure::Gone) => letter.write(&[], &[]),
            Err(_) => {
                // Maybe there is no memory now.
                _ = wait_any(&[], after(1_000_000_000));
                continue;
            }
        }
        if ask(own.given, &mut letter, NEVER).is_err() {
            return;
        }
    }
}

struct Shell {
    init: Init,
    children: Children<'static>,
    out: Out,
}

impl Shell {
    fn obey(&mut self, line: &str) {
        let out = &mut self.out;
        // What cannot be written is lost: there is nobody else to tell.
        _ = match parse(line) {
            None => Ok(()),
            Some(Err(mistake)) => spanish::mistake(out, mistake),
            Some(Ok(Order::Help)) => spanish::help(out),
            Some(Ok(Order::Programs)) => {
                let own = self.children.iter().map(describe);
                if self.init.ask(Request::Memory).is_err() {
                    out.say(spanish::INIT_DOES_NOT_ANSWER);
                }
                spanish::programs(out, self.init.programs(), own)
            }
            Some(Ok(Order::End(name))) => self.end(name),
            Some(Ok(Order::Memory)) => match self.init.ask(Request::Memory) {
                Ok(Answer::Memory(memory)) => spanish::memory(out, memory),
                _ => {
                    out.say(spanish::INIT_DOES_NOT_ANSWER);
                    Ok(())
                }
            },
            Some(Ok(Order::Devices)) => spanish::devices(out, self.init.devices()),
            Some(Ok(Order::Measure)) => self.measure(),
            Some(Ok(Order::Restart)) => {
                let is_accepted = self.init.ask(Request::Restart) == Ok(Answer::Done);
                out.say(if is_accepted { spanish::RESTARTING } else { spanish::CANNOT_RESTART });
                Ok(())
            }
        };
    }

    fn end(&mut self, name: Name) -> fmt::Result {
        if self.children.end(name) {
            // It will say so when it has ended.
            return Ok(());
        }
        match self.init.ask(Request::End(name)) {
            Ok(Answer::Done) => spanish::ended(&mut self.out, name),
            Ok(_) if self.init.programs().any(|program| program.name == name) => {
                spanish::not_running(&mut self.out, name)
            }
            Ok(_) => spanish::no_such_program(&mut self.out, name.as_str()),
            Err(_) => {
                self.out.say(spanish::INIT_DOES_NOT_ANSWER);
                Ok(())
            }
        }
    }

    fn measure(&mut self) -> fmt::Result {
        // Two at once would disturb each other.
        if self.children.iter().any(|running| running.name == MEASURE.name) {
            self.out.say(spanish::ALREADY_MEASURING);
            return Ok(());
        }
        match self.children.start(&MEASURE) {
            Ok(_) => self.out.say(spanish::MEASURING),
            Err(error) => {
                log!("{} cannot start: {error}", MEASURE.name);
                spanish::cannot_start(&mut self.out, MEASURE.name)?;
            }
        }
        Ok(())
    }

    fn look_after_children(&mut self) {
        self.children.look_after_doors();
        while let Some((name, status)) = self.children.next_ended() {
            log!("{name} {}", Ending(status));
            if name == MEASURE.name && status == Status::exited(0) {
                self.out.say(spanish::MEASURED);
            } else {
                _ = spanish::child_ended(&mut self.out, name, status);
            }
            self.out.flush();
        }
    }

    /// Until something comes through one of those channels, or something happens to what this has started.
    fn wait(&self, channels: &[Handle]) {
        let mut list = [Condition::default(); 2 + Children::MOST_CONDITIONS];
        let messages = channels.iter().map(|channel| on(ConditionKind::MESSAGE, *channel));
        let all = messages.chain(self.children.conditions());
        let count = list.iter_mut().zip(all).map(|(place, condition)| *place = condition).count();
        // However it ends, what matters is how everything is then.
        _ = wait_any(&list[..count], self.children.limit());
    }
}

/// As `init` says how its own are.
fn describe(running: &Running) -> requests::Program {
    let has = |resource| used(running.group(), resource).unwrap_or(0);
    let (memory, threads) = (has(MEMORY), has(THREADS));
    let Running { name, limits, .. } = *running;
    requests::Program { name, state: State::Running, starts: 1, memory, threads, limits }
}

/// What this says. It goes to the console in pieces, not in letters.
struct Out {
    console: Console,
    text: [u8; 2048],
    len: usize,
}

impl Out {
    fn new(console: Handle) -> Self {
        Self { console: Console::new(console), text: [0; _], len: 0 }
    }

    fn say(&mut self, text: &str) {
        _ = fmt::Write::write_str(self, text);
    }

    fn flush(&mut self) {
        /// Nobody waits for a console that does not do its work.
        const LONGEST_WAIT: u64 = 3_000_000_000;
        let text = str::from_utf8(&self.text[..self.len]).expect("it only has whole texts");
        _ = self.console.write(text, after(LONGEST_WAIT));
        self.len = 0;
    }
}

impl fmt::Write for Out {
    fn write_str(&mut self, mut text: &str) -> fmt::Result {
        while !text.is_empty() {
            let part;
            (part, text) = text.split_at(text.floor_char_boundary(self.text.len() - self.len));
            self.text[self.len..self.len + part.len()].copy_from_slice(part.as_bytes());
            self.len += part.len();
            if !text.is_empty() {
                self.flush();
            }
        }
        Ok(())
    }
}
