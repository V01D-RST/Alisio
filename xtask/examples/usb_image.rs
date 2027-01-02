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

//! Writes an image like the published one, with a log in it, to a file and from there to a disk, for
//! the test of the instructions on Windows. The rest of `xtask` needs QEMU, and does not build there.

use std::io::Write;

#[allow(dead_code)]
#[path = "../src/image.rs"]
mod image;

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let (Some(path), Some(disk)) = (args.next(), args.next()) else {
        return Err("usage: usb_image FILE DISK, and everything on DISK is lost".into());
    };
    let files: [(&str, &[u8]); 3] = [
        ("/EFI/BOOT/BOOTX64.EFI", b"not a real loader"),
        ("/ALISIO/CMDLINE.TXT", b"report=always"),
        ("/ALISIO/LOG01.TXT", b"boot complete\n"),
    ];
    image::write(path.as_ref(), image::IDENTITY, &files)?;
    let copy = || {
        let image = std::fs::read(&path)?;
        // PowerShell 5.1 refuses to open a disk like this.
        std::fs::OpenOptions::new().write(true).open(&disk)?.write_all(&image)
    };
    copy().map_err(|e| format!("{disk}: {e}"))
}
