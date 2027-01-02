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

//! Cargo invocations.

use std::path::{Path, PathBuf};
use std::process::Command;

use alisio_abi::archive;

use crate::notice;

const LOADER: [&str; 4] = ["--package=alisio-boot", "--target=x86_64-unknown-uefi", "--release", "--bins"];
const KERNEL: [&str; 3] = ["--package=alisio-kernel", "--target=x86_64-unknown-none", "--release"];
const PROGRAMS: [&str; 4] = ["--package=alisio-user", "--target=x86_64-unknown-none", "--release", "--bins"];
/// Crates whose logic is tested on the development machine.
const TESTABLE: [&str; 10] = [
    "alisio-abi",
    "alisio-arch",
    "alisio-boot",
    "alisio-elf",
    "alisio-fat",
    "alisio-heap",
    "alisio-kcore",
    "alisio-paging",
    "alisio-text",
    "alisio-user",
];

/// Everything that can be put in an image.
pub struct Artifacts {
    pub loader: Vec<u8>,
    pub kernel: Vec<u8>,
    /// The first program.
    pub init: Vec<u8>,
    /// Those that it starts.
    pub log: Vec<u8>,
    pub console: Vec<u8>,
    pub keyboard: Vec<u8>,
    pub usb: Vec<u8>,
    pub usb_keyboard: Vec<u8>,
    pub usb_storage: Vec<u8>,
    pub log_saver: Vec<u8>,
    pub shell: Vec<u8>,
    pub measure: Vec<u8>,
    /// What the tests of the kernel run instead, and something for it to start.
    pub probe: Vec<u8>,
    pub adder: Vec<u8>,
}

impl Artifacts {
    /// The file with what the first program can start.
    pub fn others(&self) -> Vec<u8> {
        self.others_with(Some(&self.measure))
    }

    /// The same, with another program in the place of `measure`, or with none.
    pub fn others_with(&self, measure: Option<&[u8]>) -> Vec<u8> {
        let services: [(&str, &[u8]); 8] = [
            ("log", &self.log),
            ("console", &self.console),
            ("keyboard", &self.keyboard),
            ("usb", &self.usb),
            ("usb-keyboard", &self.usb_keyboard),
            ("usb-storage", &self.usb_storage),
            ("log-saver", &self.log_saver),
            ("shell", &self.shell),
        ];
        pack(&services.into_iter().chain(measure.map(|measure| ("measure", measure))).collect::<Vec<_>>())
    }

    /// The same for [`Self::probe`], which also starts itself.
    pub fn others_for_probe(&self) -> Vec<u8> {
        pack(&[
            ("adder", &self.adder),
            ("log", &self.log),
            ("console", &self.console),
            ("keyboard", &self.keyboard),
            ("usb", &self.usb),
            ("usb-storage", &self.usb_storage),
            ("probe", &self.probe),
        ])
    }
}

fn pack(programs: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = archive::MAGIC.to_vec();
    for (name, contents) in programs {
        archive.extend(archive::header(name, contents.len()));
        archive.extend(*contents);
    }
    archive
}

pub fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask lives inside the workspace")
}

/// Where images and other outputs go.
pub fn output_dir() -> Result<PathBuf, String> {
    let dir = root().join("target/alisio");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// `for_qemu` adds the test-only code that can end the virtual machine.
pub fn artifacts(for_qemu: bool) -> Result<Artifacts, String> {
    cargo(&["build", "--quiet"], &LOADER)?;
    let features: &[&str] = if for_qemu { &["--features=qemu"] } else { &[] };
    cargo(&["build", "--quiet"], &[&KERNEL, features].concat())?;
    cargo_in("user", &["build", "--quiet"], &PROGRAMS)?;
    let read = |path: &str| std::fs::read(root().join(path)).map_err(|e| format!("{path}: {e}"));
    Ok(Artifacts {
        loader: read("target/x86_64-unknown-uefi/release/bootx64.efi")?,
        kernel: read("target/x86_64-unknown-none/release/kernel")?,
        init: read("target/x86_64-unknown-none/release/init")?,
        log: read("target/x86_64-unknown-none/release/log")?,
        console: read("target/x86_64-unknown-none/release/console")?,
        keyboard: read("target/x86_64-unknown-none/release/keyboard")?,
        usb: read("target/x86_64-unknown-none/release/usb")?,
        usb_keyboard: read("target/x86_64-unknown-none/release/usb-keyboard")?,
        usb_storage: read("target/x86_64-unknown-none/release/usb-storage")?,
        log_saver: read("target/x86_64-unknown-none/release/log-saver")?,
        shell: read("target/x86_64-unknown-none/release/shell")?,
        measure: read("target/x86_64-unknown-none/release/measure")?,
        adder: read("target/x86_64-unknown-none/release/adder")?,
        probe: read("target/x86_64-unknown-none/release/probe")?,
    })
}

pub fn unit_tests() -> Result<(), String> {
    println!("== unit tests");
    let packages = packages();
    cargo(&["test", "--quiet", "--lib"], &packages.iter().map(String::as_str).collect::<Vec<_>>())?;
    cargo(&["test", "--quiet"], &["--package=xtask"])
}

pub fn lints() -> Result<(), String> {
    println!("== formatting, lints and licence notices");
    notice::check()?;
    cargo(&["fmt", "--all", "--check"], &[])?;
    let deny = ["--", "--deny=warnings"];
    let packages = packages();
    let host: Vec<&str> =
        packages.iter().map(String::as_str).chain(["--lib", "--tests"]).chain(deny).collect();
    cargo(&["clippy", "--quiet"], &host)?;
    cargo(&["clippy", "--quiet"], &[&["--package=xtask", "--all-targets"][..], &deny].concat())?;
    cargo(&["clippy", "--quiet"], &[&LOADER[..], &deny].concat())?;
    cargo(&["clippy", "--quiet"], &[&KERNEL[..], &deny].concat())?;
    cargo(&["clippy", "--quiet"], &[&KERNEL[..], &["--features=qemu"], &deny].concat())?;
    cargo_in("user", &["clippy", "--quiet"], &[&PROGRAMS[..], &deny].concat())
}

fn packages() -> Vec<String> {
    TESTABLE.iter().map(|name| format!("--package={name}")).collect()
}

fn cargo(command: &[&str], arguments: &[&str]) -> Result<(), String> {
    cargo_in("", command, arguments)
}

/// Programs have some settings of their own, in `user/.cargo`, which cargo only finds from there.
fn cargo_in(directory: &str, command: &[&str], arguments: &[&str]) -> Result<(), String> {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.current_dir(root().join(directory)).args(command).args(arguments).env("ALISIO_COMMIT", commit());
    let status = cargo.status().map_err(|e| format!("cannot run cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("failed: cargo {} {}", command.join(" "), arguments.join(" ")))
    }
}

/// Short commit id shown by the kernel at boot, with `+` for uncommitted changes. CI says which one
/// it is, because it builds a merge that nobody will find later.
fn commit() -> String {
    if let Ok(id) = std::env::var("ALISIO_COMMIT") {
        return id.chars().take(9).collect();
    }
    let git = |args: &[&str]| {
        let out = Command::new("git").current_dir(root()).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    match (git(&["rev-parse", "--short=9", "HEAD"]), git(&["status", "--porcelain"])) {
        (Some(id), Some(changes)) => id + if changes.is_empty() { "" } else { "+" },
        _ => "unknown".into(),
    }
}
