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

//! Runs one virtual machine with a time limit and reports how it ended.

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use alisio_abi::qemu::{EXIT_FAILURE, EXIT_PORT, EXIT_SUCCESS, process_status};

use crate::screen::{self, Picture};

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// The kernel reported success.
    Success,
    /// The kernel reported failure.
    Failure,
    /// The machine reset: a triple fault, or the firmware gave up.
    Reset,
    /// The text to wait for appeared and the machine was stopped.
    TextSeen,
    TimedOut,
    /// KVM could not go on, because of something of its own: this says nothing about the system in the machine.
    HostFailed,
    /// QEMU itself failed.
    Broken(String),
}

/// What is left of a machine.
pub struct Ended {
    pub end: End,
    /// What the machine said.
    pub output: String,
    /// What QEMU said about it.
    pub complaints: String,
}

impl Ended {
    fn without_starting(machine: &Command, error: &std::io::Error) -> Self {
        let end = End::Broken(format!("{:?}: {error}", machine.get_program()));
        Self { end, output: String::new(), complaints: String::new() }
    }
}

/// Reads what QEMU says about a machine while it runs.
struct Complaints {
    said: Arc<Mutex<Said>>,
    reader: JoinHandle<()>,
}

#[derive(Default)]
struct Said {
    text: String,
    /// How the machine has ended, if nothing in it will ever run again. QEMU does not end by itself then.
    end: Option<End>,
}

impl Complaints {
    /// Whoever started it must have asked for a pipe.
    fn of(machine: &mut Child, echo: bool) -> Self {
        let mut lines = BufReader::new(machine.stderr.take().expect("stderr is piped"));
        let said = Arc::new(Mutex::new(Said::default()));
        let shared = said.clone();
        let reader = std::thread::spawn(move || {
            let mut line = Vec::new();
            while let Ok(1..) = lines.read_until(b'\n', &mut line) {
                let text = String::from_utf8_lossy(&line);
                if echo {
                    eprint!("{text}");
                }
                let mut said = shared.lock().unwrap();
                said.end = said.end.take().or_else(|| End::from_complaint(&text));
                said.text.push_str(&text);
                line.clear();
            }
        });
        Self { said, reader }
    }

    /// How the machine has ended, if QEMU has said that it will not go on.
    fn end(&self) -> Option<End> {
        let end = self.said.lock().unwrap().end.take();
        if end.is_some() {
            // What the CPU was doing comes next.
            std::thread::sleep(Duration::from_millis(500));
        }
        end
    }

    /// All of them, when it has ended.
    fn all(self) -> String {
        let _ = self.reader.join(); // it only fails if it could not write them for the user
        std::mem::take(&mut self.said.lock().unwrap().text)
    }
}

impl End {
    fn from_status(code: Option<i32>) -> Self {
        const SUCCESS: i32 = process_status(EXIT_SUCCESS);
        const FAILURE: i32 = process_status(EXIT_FAILURE);
        match code {
            Some(SUCCESS) => Self::Success,
            Some(FAILURE) => Self::Failure,
            // `-no-reboot` makes QEMU quit normally when the machine resets.
            Some(0) => Self::Reset,
            other => Self::Broken(format!("QEMU ended with status {other:?}")),
        }
    }

    /// If that line is the last one before QEMU stops the machine, without ending itself: `kvm_cpu_exec` and
    /// `kvm_arch_handle_exit`, in its code. After others the machine can go on, such as "KVM internal error".
    fn from_complaint(line: &str) -> Option<Self> {
        const LAST: [&str; 3] =
            ["KVM: entry failed, hardware error ", "error: kvm run failed ", "KVM: unknown exit"];
        /// What an Intel CPU answers if the control fields, which only KVM writes, are not valid:
        /// "VM entry with invalid control field(s)", among the VM-instruction errors of the Intel SDM, volume 3.
        /// If it is the state of the machine, which may be because of the system in it, KVM gives the exit
        /// reason of that instead, which is at least 0x80000000.
        const OF_ITS_OWN: &str = "KVM: entry failed, hardware error 0x7";
        let line = line.trim_end();
        let is_last = LAST.iter().any(|start| line.starts_with(start));
        is_last.then(|| if line == OF_ITS_OWN { Self::HostFailed } else { Self::Broken(line.into()) })
    }
}

/// What to do with the output of a machine while it runs.
#[derive(Default)]
pub struct Watch<'a> {
    /// Stop the machine when all these texts have appeared, each one after the one before. If there are none, it
    /// ends by itself.
    pub stop_after: &'a [&'a str],
    /// Press a key every time this text appears.
    pub press_key_at: Option<&'a str>,
    /// Call each of these every time its text appears.
    pub calls: &'a [(&'a str, &'a dyn Fn())],
    /// Call each of these once, when its text appears after that of the one before.
    pub steps: &'a [(&'a str, &'a dyn Fn())],
    /// Show the output as it comes.
    pub echo: bool,
    /// When the time is over and the machine has not ended, this asks it why. What it gives goes after the
    /// output, with what the machine still has to say.
    pub ask_why: Option<&'a dyn Fn() -> String>,
}

/// Makes the kernel stop and say what it was doing: a note in the serial port, in the register that it does not
/// use for anything, and an interrupt that the CPUs cannot ignore. See `kernel/src/selftest/stuck.rs`.
pub const ASK_THE_KERNEL: [&str; 2] = ["o /b 0x3ff 0x57", "nmi"];

/// Looks for a text in an output that grows, without going over the same part again.
struct Search<'a> {
    text: &'a str,
    done: usize,
}

impl<'a> Search<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, done: 0 }
    }

    /// Whether it appears once more.
    fn finds_in(&mut self, output: &[u8]) -> bool {
        let len = self.text.len();
        let found = output[self.done..].windows(len).position(|part| part == self.text.as_bytes());
        // The beginning may be there already.
        self.done =
            found.map_or((output.len() + 1).saturating_sub(len).max(self.done), |at| self.done + at + len);
        found.is_some()
    }
}

/// Texts that have to appear one after another.
struct InOrder<'a> {
    left: std::vec::IntoIter<&'a str>,
    /// What to look for now.
    next: Option<Search<'a>>,
}

impl<'a> InOrder<'a> {
    fn new(texts: impl Iterator<Item = &'a str>) -> Self {
        let mut left = texts.collect::<Vec<_>>().into_iter();
        Self { next: left.next().map(Search::new), left }
    }

    /// Whether the next one has appeared.
    fn goes_on_in(&mut self, output: &[u8]) -> bool {
        let Some(search) = &mut self.next else { return false };
        let is_there = search.finds_in(output);
        if is_there {
            let done = search.done;
            self.next = self.left.next().map(|text| Search { text, done });
        }
        is_there
    }

    fn is_over(&self) -> bool {
        self.next.is_none()
    }
}

/// Runs `command`, collecting its output, until it ends, `watch` says so or runs out of time.
pub fn supervise(mut command: Command, watch: Watch, limit: Duration) -> Ended {
    /// How often to look at what QEMU says.
    const GLANCE: Duration = Duration::from_millis(100);
    let deadline = Instant::now() + limit;
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => return Ended::without_starting(&command, &e),
    };
    let complaints = Complaints::of(&mut child, watch.echo);
    let mut keyboard = child.stdin.take().expect("stdin is piped");
    let mut stdout = child.stdout.take().expect("stdout is piped");
    // A machine that writes faster than this reads has to wait.
    let (sender, receiver) = sync_channel(64);
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(n @ 1..) = stdout.read(&mut buffer) {
            if sender.send(buffer[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut output = Vec::new();
    let mut stop_after = InOrder::new(watch.stop_after.iter().copied());
    let mut steps = InOrder::new(watch.steps.iter().map(|(text, _)| *text));
    let mut step_calls = watch.steps.iter().map(|(_, call)| call);
    let mut press_key_at = watch.press_key_at.map(Search::new);
    let mut calls: Vec<_> = watch.calls.iter().map(|(text, call)| (Search::new(text), call)).collect();
    let stopped = 'watching: loop {
        if Instant::now() >= deadline {
            break Some(End::TimedOut);
        }
        if let Some(end) = complaints.end() {
            output.extend(receiver.try_iter().flatten());
            break Some(end);
        }
        match receiver.recv_timeout(GLANCE.min(deadline.saturating_duration_since(Instant::now()))) {
            Ok(bytes) => {
                if watch.echo {
                    print!("{}", String::from_utf8_lossy(&bytes));
                }
                output.extend(bytes);
                while stop_after.goes_on_in(&output) {
                    if stop_after.is_over() {
                        break 'watching Some(End::TextSeen);
                    }
                }
                while steps.goes_on_in(&output) {
                    step_calls.next().expect("each one has its text")();
                }
                while press_key_at.as_mut().is_some_and(|text| text.finds_in(&output)) {
                    let _ = keyboard.write_all(b"\r"); // fails only if the machine has just ended
                }
                for (text, call) in &mut calls {
                    while text.finds_in(&output) {
                        call();
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break None, // output closed: it is ending
        }
    };
    let end = stopped.unwrap_or_else(|| {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => break End::from_status(status.code()),
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
                Ok(None) => break End::TimedOut,
                Err(e) => break End::Broken(e.to_string()),
            }
        }
    });
    if let Some(ask) = watch.ask_why.filter(|_| end == End::TimedOut) {
        /// It can be very busy, and this is the last thing that is asked.
        const SILENCE: Duration = Duration::from_secs(10);
        const MOST: usize = 1 << 20;
        let why = ask();
        let start = output.len();
        while output.len() - start < MOST
            && let Ok(bytes) = receiver.recv_timeout(SILENCE)
        {
            output.extend(bytes);
        }
        output.extend(format!("\n{why}").into_bytes());
    }
    let _ = child.kill(); // harmless if it already ended
    let _ = child.wait();
    Ended { end, output: String::from_utf8_lossy(&output).into_owned(), complaints: complaints.all() }
}

/// Runs a [`machine`] that only has its screen to talk to us, until every text in
/// `expected` is visible at once, or one of `never` is. Leaves the last picture in `picture`. Gives each of
/// those lists of commands to QEMU the first time that its text can be seen.
pub fn watch_screen(
    mut machine: Command,
    picture: &Path,
    expected: &[&str],
    never: &[&str],
    commands: &[(&str, Vec<String>)],
    limit: Duration,
) -> Ended {
    let deadline = Instant::now() + limit;
    let socket = MonitorSocket::new();
    machine.args(["-serial", "none", "-monitor", &socket.option()]);
    let mut child = match machine.stdin(Stdio::null()).stderr(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(e) => return Ended::without_starting(&machine, &e),
    };
    let complaints = Complaints::of(&mut child, false);
    let mut monitor = None;
    let mut text = String::new();
    let mut waiting: Vec<_> = commands.iter().collect();
    let end = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break End::from_status(status.code());
        }
        if let Some(end) = complaints.end() {
            break end;
        }
        if Instant::now() >= deadline {
            break End::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(100));
        if monitor.is_none() {
            monitor = socket.connect();
        }
        let taken =
            monitor.as_mut().is_some_and(|m| m.run(&format!("screendump {}", picture.display())).is_ok());
        let file = std::fs::read(picture).ok().filter(|_| taken);
        if let Some(seen) = file.as_deref().and_then(Picture::parse) {
            text = screen::read(&seen);
            if let Some(wrong) = never.iter().find(|wrong| text.contains(**wrong)) {
                break End::Broken(format!("{wrong:?} was on the screen"));
            }
            if expected.iter().all(|e| text.contains(e)) {
                break End::TextSeen;
            }
            // If it does not get them, nothing of what is expected will happen.
            for (_, commands) in waiting.extract_if(.., |(when, _)| text.contains(when)) {
                _ = monitor.as_mut().map(|m| commands.iter().try_for_each(|command| m.run(command)));
            }
        }
    };
    let _ = child.kill(); // harmless if it already ended
    let _ = child.wait();
    Ended { end, output: text, complaints: complaints.all() }
}

/// Where a machine of this thread listens to QEMU commands.
pub struct MonitorSocket(PathBuf);

impl MonitorSocket {
    pub fn new() -> Self {
        // Not next to the disk images: socket paths are limited to about 100 bytes.
        let name = format!("alisio-{}-{:?}.sock", std::process::id(), std::thread::current().id());
        let path = std::env::temp_dir().join(name.replace(['(', ')'], ""));
        let _ = std::fs::remove_file(&path); // left by a run that was killed
        Self(path)
    }

    /// For the command line of QEMU.
    fn option(&self) -> String {
        format!("unix:{},server=on,wait=off", self.0.display())
    }

    /// `None` if the machine has just started or ended.
    pub fn connect(&self) -> Option<Monitor> {
        let stream = UnixStream::connect(&self.0).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut monitor = Monitor(stream);
        monitor.wait_for_prompt().ok()?;
        Some(monitor)
    }
}

impl Drop for MonitorSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0); // QEMU may have removed it
    }
}

/// QEMU's command prompt.
pub struct Monitor(UnixStream);

impl Monitor {
    const PROMPT: &str = "(qemu) ";

    pub fn run(&mut self, command: &str) -> std::io::Result<()> {
        self.ask(command).map(drop)
    }

    /// Gives the lines that it answers.
    pub fn ask(&mut self, command: &str) -> std::io::Result<String> {
        writeln!(self.0, "{command}")?;
        let answer = self.wait_for_prompt()?;
        // First it repeats the command, moving the cursor for each letter.
        let (_, answer) = answer.split_once('\n').unwrap_or_default();
        Ok(answer.trim_end_matches(Self::PROMPT).replace('\r', ""))
    }

    fn wait_for_prompt(&mut self) -> std::io::Result<String> {
        let mut byte = [0];
        let mut seen = Vec::new();
        while !seen.ends_with(Self::PROMPT.as_bytes()) {
            self.0.read_exact(&mut byte)?;
            seen.push(byte[0]);
        }
        Ok(String::from_utf8_lossy(&seen).into_owned())
    }

    /// Whether a machine goes on, what its CPUs are doing, and which interrupts they have not attended to. Then the kernel
    /// has to say what it knows.
    pub fn ask_why(&mut self) -> std::io::Result<String> {
        const USEFUL: [&str; 9] = ["CPU#", "RAX", "RSI", "R8", "R12", "RIP", "CR0", "CS", "GS"];
        let status = self.ask("info status")?;
        let registers = self.ask("info registers -a")?;
        let is_useful = |line: &&str| USEFUL.iter().any(|start| line.trim_start().starts_with(start));
        let cpus = registers.lines().filter(|line| line.starts_with("CPU#")).count();
        let mut why = vec![status];
        why.extend(registers.lines().filter(is_useful).map(String::from));
        for cpu in 0..cpus {
            why.push(self.ask(&format!("info lapic {cpu}"))?);
        }
        why.push(self.ask("info pic")?);
        ASK_THE_KERNEL.iter().try_for_each(|command| self.run(command))?;
        Ok(why.join("\n"))
    }
}

/// UEFI firmware for QEMU, as packaged by common distributions.
fn firmware() -> Result<(PathBuf, PathBuf), String> {
    let known = [
        ("/usr/share/OVMF/OVMF_CODE_4M.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd"),
        ("/usr/share/edk2/x64/OVMF_CODE.4m.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd"),
        ("/usr/share/edk2/ovmf/OVMF_CODE.fd", "/usr/share/edk2/ovmf/OVMF_VARS.fd"),
    ];
    let found = known.into_iter().find(|(code, vars)| Path::new(code).exists() && Path::new(vars).exists());
    found
        .map(|(c, v)| (c.into(), v.into()))
        .ok_or_else(|| "UEFI firmware not found: install the ovmf package".into())
}

/// Hardware virtualization if this user may use it, emulation otherwise.
pub fn accelerator() -> &'static str {
    let usable = OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok();
    if usable { "kvm" } else { "tcg" }
}

#[derive(Clone, Copy)]
pub enum Display {
    None,
    /// Whatever the firmware prefers.
    Default,
    /// 1920x1080, like the laptops.
    FullHd,
}

/// How the disk with the system is connected.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Drive {
    /// A USB stick, as in the target laptops.
    Usb,
    /// With room after the image, as any real one.
    LargerUsb,
    WriteProtectedUsb,
    /// A SATA disk inside the computer.
    Internal,
}

pub struct Hardware<'a> {
    /// In QEMU's words: a model, perhaps with changes.
    pub cpu: &'a str,
    /// How many, and perhaps how they are grouped.
    pub cpus: &'a str,
    pub memory_mib: u32,
    pub display: Display,
    pub drive: Drive,
    /// The one that checks what the others do, in QEMU's words.
    pub iommu: Option<&'a str>,
    /// Others, in QEMU's words.
    pub devices: &'a [&'a str],
    /// The one that is not USB.
    pub has_keyboard: bool,
    /// An NVMe disk to leave alone.
    pub other_disk: Option<&'a Path>,
    /// More USB drives: `stick1`, `stick2`... Nobody connects them but some of the devices, or a command.
    pub sticks: &'a [PathBuf],
    /// Whether the machine may restart; otherwise that ends it.
    pub restarts: bool,
}

/// A PC that boots `image`. Use it with [`with_serial`] and [`supervise`], or with
/// [`watch_screen`]. `variables` is a private scratch copy of the firmware's variable store.
pub fn machine(image: &Path, variables: &Path, hardware: &Hardware) -> Result<Command, String> {
    let (code, blank_variables) = firmware()?;
    std::fs::copy(blank_variables, variables).map_err(|e| format!("{}: {e}", variables.display()))?;
    let mut qemu = Command::new("qemu-system-x86_64");
    // An IOMMU can only check the interrupts of the devices that KVM leaves to QEMU.
    let is_split = hardware.iommu.is_some() && accelerator() == "kvm";
    let kind = [
        "q35,memory-backend=ram",
        if is_split { ",kernel-irqchip=split" } else { "" },
        if hardware.has_keyboard { "" } else { ",i8042=off" },
    ]
    .concat();
    qemu.args(["-machine", &kind, "-cpu", hardware.cpu, "-smp", hardware.cpus])
        .args(["-accel", accelerator(), "-m", &hardware.memory_mib.to_string()])
        .arg("-object")
        // It can be more than this computer has: only what is used takes any.
        .arg(format!("memory-backend-ram,id=ram,size={}M,reserve=off", hardware.memory_mib))
        .args(["-display", "none", "-nic", "none", "-vga", "none"])
        // For whatever has sound.
        .args(["-audiodev", "none,id=silence"]);
    // Before all the others, or it would not look after them.
    if let Some(iommu) = hardware.iommu {
        qemu.args(["-device", iommu]);
    }
    qemu.arg("-drive")
        .arg(format!("if=pflash,format=raw,readonly=on,file={}", code.display()))
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,file={}", variables.display()));
    let is_protected = hardware.drive == Drive::WriteProtectedUsb;
    let sticks = hardware.sticks.iter().zip(1..).map(|(path, number)| (format!("stick{number}"), &**path));
    for (name, path) in [("system".into(), image)].into_iter().chain(sticks) {
        let read_only = if is_protected { "on" } else { "off" };
        // Unlike with `-drive`, it is still there if somebody disconnects the device, to connect it again.
        qemu.arg("-blockdev").arg(format!(
            "driver=raw,node-name={name},read-only={read_only},file.driver=file,file.filename={}",
            path.display()
        ));
    }
    match hardware.drive {
        Drive::Usb | Drive::LargerUsb | Drive::WriteProtectedUsb => {
            qemu.args(["-device", "qemu-xhci"])
                .args(["-device", "usb-storage,id=start,drive=system,removable=on,bootindex=0"]);
        }
        Drive::Internal => {
            qemu.args(["-device", "ide-hd,drive=system,bootindex=0"]);
        }
    }
    for device in hardware.devices {
        qemu.args(["-device", device]);
    }
    if let Some(disk) = hardware.other_disk {
        qemu.arg("-drive")
            .arg(format!("if=none,id=other,format=raw,file={}", disk.display()))
            .args(["-device", "nvme,drive=other,serial=other"]);
    }
    if !hardware.restarts {
        qemu.arg("-no-reboot");
    }
    match hardware.display {
        Display::None => &mut qemu,
        Display::Default => qemu.args(["-device", "VGA"]),
        Display::FullHd => qemu.args(["-device", "VGA,edid=on,xres=1920,yres=1080"]),
    };
    Ok(qemu)
}

/// Adds a serial port on standard input and output.
pub fn with_serial(mut machine: Command, monitor: &MonitorSocket) -> Command {
    machine.args(["-monitor", &monitor.option(), "-serial", "stdio"]);
    machine
}

/// Adds the device that lets the kernel end the machine with a verdict.
pub fn with_verdict(mut machine: Command) -> Command {
    machine.args(["-device", &format!("isa-debug-exit,iobase={EXIT_PORT:#x},iosize=4")]);
    machine
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str, stop_after: &[&str], limit_ms: u64) -> (End, String) {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let watch = Watch { stop_after, ..Watch::default() };
        let ended = supervise(command, watch, Duration::from_millis(limit_ms));
        (ended.end, ended.output)
    }

    #[test]
    fn only_the_kernel_verdict_counts_as_success() {
        assert_eq!(shell("echo hi; exit 33", &[], 5000), (End::Success, "hi\n".into()));
        assert_eq!(shell("exit 35", &[], 5000).0, End::Failure);
        assert_eq!(shell("exit 0", &[], 5000).0, End::Reset);
        assert!(matches!(shell("exit 1", &[], 5000).0, End::Broken(_)));
    }

    #[test]
    fn a_hung_machine_is_stopped_and_its_output_kept() {
        let start = Instant::now();
        assert_eq!(shell("echo stuck; exec sleep 60", &[], 300), (End::TimedOut, "stuck\n".into()));
        // Closing the output must not make us wait forever either.
        assert_eq!(shell("exec sleep 60 >&-", &[], 300).0, End::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_hung_machine_is_asked_why() {
        let flag = std::env::temp_dir().join(format!("alisio-why-{}", std::process::id()));
        let waits = format!(
            "echo stuck; until [ -e {0} ]; do sleep 0.05; done; echo a lock; exec sleep 60",
            flag.display()
        );
        let ends = |script: &str, limit_ms| {
            let calls = std::cell::Cell::new(0);
            let ask = || {
                calls.set(calls.get() + 1);
                std::fs::write(&flag, "").unwrap();
                "its registers".to_string()
            };
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            let watch = Watch { ask_why: Some(&ask), ..Watch::default() };
            let ended = supervise(command, watch, Duration::from_millis(limit_ms));
            (ended.end, ended.output, calls.get())
        };
        assert_eq!(ends(&waits, 300), (End::TimedOut, "stuck\na lock\n\nits registers".into(), 1));
        std::fs::remove_file(&flag).unwrap();
        // Those that end do not have to explain anything.
        assert_eq!(ends("exit 35", 10_000), (End::Failure, String::new(), 0));
    }

    #[test]
    fn a_machine_that_never_stops_writing_is_stopped_too() {
        let start = Instant::now();
        assert_eq!(shell("exec yes", &[], 500).0, End::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn waiting_for_a_text_ends_as_soon_as_it_appears() {
        let start = Instant::now();
        let (end, _) = shell("printf 'abc'; sleep 0.1; printf 'def'; exec sleep 60", &["cde"], 30_000);
        assert_eq!(end, End::TextSeen);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn several_texts_have_to_appear_in_order() {
        let ends_at = |texts: &[&str]| shell("echo a b; sleep 0.1; echo a c b; exit 33", texts, 10_000);
        assert_eq!(ends_at(&["a", "a"]).0, End::TextSeen);
        assert_eq!(ends_at(&["c", "b"]).0, End::TextSeen);
        assert_eq!(ends_at(&["a", "b", "a", "b"]).0, End::TextSeen);
        assert_eq!(ends_at(&["a", "a", "a"]).0, End::Success);
        assert_eq!(ends_at(&["c", "a"]).0, End::Success);
        assert_eq!(ends_at(&["b", "a", "b"]), (End::TextSeen, "a b\na c b\n".into()));
    }

    #[test]
    fn something_can_be_done_each_time_a_text_appears() {
        let calls = std::cell::Cell::new(0);
        let call = || calls.set(calls.get() + 1);
        let mut command = Command::new("sh");
        command.args(["-c", "echo ready; echo ready; sleep 0.1; echo ready; exit 33"]);
        let watch = Watch { calls: &[("ready", &call)], ..Watch::default() };
        assert_eq!(supervise(command, watch, Duration::from_secs(10)).end, End::Success);
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn steps_are_taken_once_and_in_order() {
        let taken = std::cell::RefCell::new(String::new());
        let (first, second) = (|| taken.borrow_mut().push('1'), || taken.borrow_mut().push('2'));
        let mut command = Command::new("sh");
        command.args(["-c", "echo b a b; sleep 0.1; echo a; sleep 0.1; echo b; exit 33"]);
        let steps: [(&str, &dyn Fn()); 5] =
            [("a", &first), ("b", &second), ("a", &first), ("b", &second), ("b", &first)];
        let watch = Watch { steps: &steps, ..Watch::default() };
        assert_eq!(supervise(command, watch, Duration::from_secs(10)).end, End::Success);
        assert_eq!(*taken.borrow(), "1212");
    }

    #[test]
    fn a_key_is_pressed_each_time_it_is_asked_for() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo key?; head -c1 | od -c; echo key?; head -c1 | od -c; exit 33"]);
        let watch = Watch { press_key_at: Some("key?"), ..Watch::default() };
        let Ended { end, output, .. } = supervise(command, watch, Duration::from_secs(10));
        assert_eq!((end, output.matches("\\r").count()), (End::Success, 2), "{output}");
    }

    #[test]
    fn a_missing_program_is_reported() {
        let missing = || Command::new("/nonexistent/qemu");
        let ended = supervise(missing(), Watch::default(), Duration::from_secs(1));
        assert!(matches!(ended.end, End::Broken(_)));
        let ended = watch_screen(missing(), Path::new("none"), &[], &[], &[], Duration::from_secs(1));
        assert!(matches!(ended.end, End::Broken(_)));
    }

    #[test]
    fn what_qemu_says_is_kept_apart() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo one; echo a warning >&2; echo two; printf 'and why' >&2; exit 1"]);
        let ended = supervise(command, Watch::default(), Duration::from_secs(10));
        assert!(matches!(ended.end, End::Broken(_)));
        assert_eq!((&*ended.output, &*ended.complaints), ("one\ntwo\n", "a warning\nand why"));
    }

    /// As it did twice in the computers of GitHub: QEMU goes on, but nothing runs in the machine.
    #[test]
    fn a_machine_that_kvm_gives_up_is_not_waited_for() {
        let machine = |complaint: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", "echo hi; echo \"$0\" >&2; echo RAX=0 >&2; exec sleep 60", complaint]);
            command
        };
        let limit = Duration::from_secs(20);
        let on_serial = |complaint: &str| supervise(machine(complaint), Watch::default(), limit);
        let on_screen =
            |complaint: &str| watch_screen(machine(complaint), Path::new("none"), &["hi"], &[], &[], limit);
        let start = Instant::now();
        let its_own = "KVM: entry failed, hardware error 0x7";
        let ended = on_serial(its_own);
        assert_eq!((ended.end, &*ended.output), (End::HostFailed, "hi\n"));
        assert_eq!(ended.complaints, format!("{its_own}\nRAX=0\n"));
        assert_eq!(on_screen(its_own).end, End::HostFailed);
        // The system in the machine can be to blame for these.
        for other in [
            "KVM: entry failed, hardware error 0x80000021",
            "KVM: entry failed, hardware error 0x77",
            "error: kvm run failed Bad address",
            "KVM: unknown exit, hardware reason 1f",
        ] {
            assert_eq!(on_serial(other).end, End::Broken(other.into()));
            assert_eq!(on_screen(other).end, End::Broken(other.into()));
        }
        assert!(start.elapsed() < limit);
        // It goes on after these.
        let goes_on = "echo 'KVM internal error. Suberror: 1' >&2; echo 'a warning: KVM: entry failed' >&2; \
                       sleep 0.3; exit 33";
        assert_eq!(shell(goes_on, &[], 10_000).0, End::Success);
    }
}
