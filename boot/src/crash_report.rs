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

//! Saving the log that the kernel left in RAM before a warm restart: the report of a crash, or what
//! a start without problems wrote.

use core::fmt::{self, Write};

use alisio_abi::boot::{PAGE_SIZE, PhysSlice};
use alisio_abi::crash_log::{self, COPIES, Found, Reason, SIZE};

use crate::firmware::{Firmware, UsbDrive};
use crate::notes::Notes;
use crate::uefi::Status;

/// Where the copies of the log are: they have to be in the same places after a restart. Ordinary
/// RAM on any PC, far from where firmware usually works, but nobody promises it, so they are far
/// from each other too. The last place is above what 32-bit code of the firmware can reach; a
/// computer without that much memory does without it.
const PLACES: [u64; COPIES] = [128 << 20, 256 << 20, 512 << 20, 1 << 30, 6 << 30];
const PAGES: usize = SIZE / PAGE_SIZE as usize;

/// Saves the log that the last start left, if there is one, and returns places for the next one.
/// `notes` gets what happened to the memory meanwhile.
pub fn recover(firmware: Firmware, drive: UsbDrive, notes: &mut Notes) -> [PhysSlice; COPIES] {
    let places = PLACES.map(|place| firmware.allocate_at(place, PAGES));
    let found = places.each_ref().map(|pages| {
        // SAFETY: the pages are ours and identity-mapped, and nothing writes to them until all of
        // this has been used for the last time.
        pages.as_ref().map(|p| crash_log::look(unsafe { core::slice::from_raw_parts(p.as_ptr(), SIZE) }))
    });
    let _ = write!(notes, "the log of the last start, in RAM:");
    for (i, (place, found)) in PLACES.iter().zip(&found).enumerate() {
        let what = match found {
            None => "not free",
            Some(Found::Log(_)) => "intact",
            Some(Found::DamagedLog) => "damaged",
            Some(Found::Zeros) => "zeros",
            Some(Found::Other) => "something else",
        };
        let _ = write!(notes, "{} {what} at {} MiB", if i > 0 { "," } else { "" }, place >> 20);
    }
    let _ = match firmware.memory_overwrite_request() {
        Ok(value) => writeln!(notes, "\nrequest to erase the RAM in the next start: {value:#04x}"),
        Err(Status::NOT_FOUND) => writeln!(notes, "\nrequest to erase the RAM in the next start: none"),
        Err(e) => writeln!(notes, "\nrequest to erase the RAM in the next start: {e}"),
    };
    for (i, copy) in found.iter().enumerate() {
        // They are all the same, unless one comes from an earlier start that could not be saved.
        if let Some(Found::Log(log)) = copy
            && !found[..i].contains(copy)
        {
            announce(firmware, log.reason, save(drive, log.reason, log.text));
        }
    }
    for pages in places.iter().flatten() {
        // SAFETY: as above, and `found` is not used again.
        crash_log::erase(unsafe { core::slice::from_raw_parts_mut(pages.as_ptr(), SIZE) });
    }
    places.map(|pages| pages.map_or(PhysSlice::EMPTY, |p| PhysSlice { addr: p.address, len: SIZE as u64 }))
}

enum SaveError {
    TooManyReports,
    Firmware(Status),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyReports => write!(f, "there are {} already, delete some", Report::LAST),
            Self::Firmware(status) => write!(f, "{status}"),
        }
    }
}

/// File for the log with this number.
#[derive(Clone, Copy)]
struct Report(Reason, u8);

impl Report {
    const LAST: u8 = 99;
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self.0 {
            Reason::Crash => "CRASH",
            Reason::Requested => "LOG",
        };
        write!(f, "\\ALISIO\\{name}{:02}.TXT", self.1)
    }
}

/// Never replaces an earlier one.
fn save(drive: UsbDrive, reason: Reason, text: [&[u8]; 2]) -> Result<Report, SaveError> {
    for report in (1..=Report::LAST).map(|number| Report(reason, number)) {
        if !drive.exists(report).map_err(SaveError::Firmware)? {
            return drive.create(report, &text).map(|()| report).map_err(SaveError::Firmware);
        }
    }
    Err(SaveError::TooManyReports)
}

/// Waits for the user, so that a crash on every start does not restart the computer forever.
fn announce(mut firmware: Firmware, reason: Reason, saved: Result<Report, SaveError>) {
    let (last_time, what) = match reason {
        Reason::Crash => ("Alisio crashed the last time it ran.", "report"),
        Reason::Requested => ("Alisio ran without problems the last time.", "log"),
    };
    let _ = writeln!(firmware, "\n{last_time}");
    let _ = match saved {
        Ok(report) => writeln!(firmware, "The {what} is in {report}, on the USB drive."),
        Err(e) => writeln!(firmware, "The {what} could not be saved on the USB drive: {e}."),
    };
    firmware.ask_for_key(
        "Press any key to start again.\n\
         Or hold the power button for 10 seconds to turn the computer off.",
    );
}
