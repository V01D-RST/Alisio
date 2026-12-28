//! Runs one virtual machine with a time limit and reports how it ended.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use alisio_abi::qemu::{EXIT_FAILURE, EXIT_PORT, EXIT_SUCCESS, process_status};

use crate::screen;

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
    /// QEMU itself failed.
    Broken(String),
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
}

/// Runs `command`, collecting its output, until it ends, prints `stop_at` or runs out of time.
pub fn supervise(mut command: Command, stop_at: Option<&str>, limit: Duration, echo: bool) -> (End, String) {
    let deadline = Instant::now() + limit;
    let mut child = match command.stdin(Stdio::null()).stdout(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(e) => return (End::Broken(format!("{:?}: {e}", command.get_program())), String::new()),
    };
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(n @ 1..) = stdout.read(&mut buffer) {
            if sender.send(buffer[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut output = Vec::new();
    let stopped = loop {
        match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(bytes) => {
                if echo {
                    print!("{}", String::from_utf8_lossy(&bytes));
                }
                output.extend(bytes);
                if stop_at.is_some_and(|text| String::from_utf8_lossy(&output).contains(text)) {
                    break Some(End::TextSeen);
                }
            }
            Err(RecvTimeoutError::Timeout) => break Some(End::TimedOut),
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
    let _ = child.kill(); // harmless if it already ended
    let _ = child.wait();
    (end, String::from_utf8_lossy(&output).into_owned())
}

/// Runs a [`machine`] that only has its screen to talk to us, until every text in
/// `expected` is visible at once. Leaves the last picture in `picture`.
pub fn watch_screen(
    mut machine: Command,
    picture: &Path,
    expected: &[&str],
    limit: Duration,
) -> (End, String) {
    let deadline = Instant::now() + limit;
    // Not next to the picture: socket paths are limited to about 100 bytes.
    let name = format!("alisio-{}-{:?}.sock", std::process::id(), std::thread::current().id());
    let socket = std::env::temp_dir().join(name.replace(['(', ')'], ""));
    let _ = std::fs::remove_file(&socket); // left by a run that was killed
    machine
        .args(["-serial", "none", "-monitor"])
        .arg(format!("unix:{},server=on,wait=off", socket.display()));
    let mut child = match machine.stdin(Stdio::null()).spawn() {
        Ok(child) => child,
        Err(e) => return (End::Broken(format!("{:?}: {e}", machine.get_program())), String::new()),
    };
    let mut monitor = None;
    let mut text = String::new();
    let end = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break End::from_status(status.code());
        }
        if Instant::now() >= deadline {
            break End::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(100));
        if monitor.is_none() {
            monitor = Monitor::connect(&socket);
        }
        let taken =
            monitor.as_mut().is_some_and(|m| m.run(&format!("screendump {}", picture.display())).is_ok());
        if let Some(seen) = std::fs::read(picture).ok().filter(|_| taken).and_then(|p| screen::read(&p)) {
            text = seen;
            if expected.iter().all(|e| text.contains(e)) {
                break End::TextSeen;
            }
        }
    };
    let _ = child.kill(); // harmless if it already ended
    let _ = child.wait();
    let _ = std::fs::remove_file(&socket);
    (end, text)
}

/// QEMU's command prompt.
struct Monitor(UnixStream);

impl Monitor {
    fn connect(socket: &Path) -> Option<Self> {
        let stream = UnixStream::connect(socket).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut monitor = Self(stream);
        monitor.wait_for_prompt().ok()?;
        Some(monitor)
    }

    fn run(&mut self, command: &str) -> std::io::Result<()> {
        writeln!(self.0, "{command}")?;
        self.wait_for_prompt()
    }

    fn wait_for_prompt(&mut self) -> std::io::Result<()> {
        let mut byte = [0];
        let mut seen = Vec::new();
        while !seen.ends_with(b"(qemu) ") {
            self.0.read_exact(&mut byte)?;
            seen.push(byte[0]);
        }
        Ok(())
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

/// A PC that boots `image` from a USB stick, like the target laptops will. Use it with
/// [`with_serial`] and [`supervise`], or with [`watch_screen`].
/// `variables` is a private scratch copy of the firmware's variable store.
pub fn machine(image: &Path, variables: &Path, memory_mib: u32, display: Display) -> Result<Command, String> {
    let (code, blank_variables) = firmware()?;
    std::fs::copy(blank_variables, variables).map_err(|e| format!("{}: {e}", variables.display()))?;
    let mut qemu = Command::new("qemu-system-x86_64");
    qemu.args(["-machine", "q35", "-cpu", "max", "-smp", "4", "-accel", accelerator()])
        .args(["-m", &memory_mib.to_string()])
        .args(["-display", "none", "-nic", "none", "-no-reboot", "-vga", "none"])
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,readonly=on,file={}", code.display()))
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,file={}", variables.display()))
        .arg("-drive")
        .arg(format!("if=none,id=stick,format=raw,file={}", image.display()))
        .args(["-device", "qemu-xhci", "-device", "usb-storage,drive=stick,removable=on,bootindex=0"]);
    match display {
        Display::None => &mut qemu,
        Display::Default => qemu.args(["-device", "VGA"]),
        Display::FullHd => qemu.args(["-device", "VGA,edid=on,xres=1920,yres=1080"]),
    };
    Ok(qemu)
}

/// Adds a serial port on standard output, and the device that lets the kernel give a verdict.
pub fn with_serial(mut machine: Command) -> Command {
    machine
        .args(["-monitor", "none", "-serial", "stdio"])
        .args(["-device", &format!("isa-debug-exit,iobase={EXIT_PORT:#x},iosize=4")]);
    machine
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str, stop_at: Option<&str>, limit_ms: u64) -> (End, String) {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        supervise(command, stop_at, Duration::from_millis(limit_ms), false)
    }

    #[test]
    fn only_the_kernel_verdict_counts_as_success() {
        assert_eq!(shell("echo hi; exit 33", None, 5000), (End::Success, "hi\n".into()));
        assert_eq!(shell("exit 35", None, 5000).0, End::Failure);
        assert_eq!(shell("exit 0", None, 5000).0, End::Reset);
        assert!(matches!(shell("exit 1", None, 5000).0, End::Broken(_)));
    }

    #[test]
    fn a_hung_machine_is_stopped_and_its_output_kept() {
        let start = Instant::now();
        assert_eq!(shell("echo stuck; exec sleep 60", None, 300), (End::TimedOut, "stuck\n".into()));
        // Closing the output must not make us wait forever either.
        assert_eq!(shell("exec sleep 60 >&-", None, 300).0, End::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn waiting_for_a_text_ends_as_soon_as_it_appears() {
        let start = Instant::now();
        let (end, _) = shell("printf 'abc'; sleep 0.1; printf 'def'; exec sleep 60", Some("cde"), 30_000);
        assert_eq!(end, End::TextSeen);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_missing_program_is_reported() {
        let (end, _) = supervise(Command::new("/nonexistent/qemu"), None, Duration::from_secs(1), false);
        assert!(matches!(end, End::Broken(_)));
    }
}
