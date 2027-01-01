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

//! Builds, runs and tests Alisio: `cargo xtask <command>`. Standard library only.

mod build;
mod codes;
mod image;
mod keyboard;
mod measure;
mod names;
mod notice;
mod qemu;
mod release;
mod scenarios;
mod screen;

use std::process::ExitCode;

const USAGE: &str = "\
Usage: cargo xtask <command>
  test    unit tests, then build and boot every QEMU scenario (the one command to rule them all)
  boot    only the QEMU scenarios; more words select those with that text in their name
  run     boot once in QEMU and show the serial output; more words go to the kernel command line
  check   formatting, lints and licence notices, then everything in `test`; what CI runs
  measure measure how long things take in QEMU, and add it to its history in docs/rendimiento;
          with a computer and a file, add what a boot wrote there: `measure lenovo photo.txt`
  image   build the disk image only (target/alisio/alisio.img)
  release prepare the image and the notes of a version for a test on a laptop, in target/alisio:
          `release v0.0.1-preview.2 01-lenovo.md`";

fn main() -> ExitCode {
    let command = std::env::args().nth(1).unwrap_or_default();
    let arguments: Vec<_> = std::env::args().skip(2).collect();
    let words = arguments.join(" ");
    let result = match command.as_str() {
        "test" => build::unit_tests().and_then(|()| scenarios::run_all("")),
        "check" => build::lints().and_then(|()| build::unit_tests()).and_then(|()| scenarios::run_all("")),
        "boot" => scenarios::run_all(&words),
        "run" => scenarios::run_interactive(&words),
        "measure" => measure::run(&arguments),
        "image" => scenarios::write_release_image(),
        "release" => release::prepare(&arguments),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
