//! Saving the report of a crash, left in RAM by the kernel before a warm restart.

use core::fmt::{self, Write};

use alisio_abi::crash_log;

use crate::firmware::{Firmware, Pages, UsbDrive};
use crate::uefi::Status;

/// Where the log may be: it has to stay in the same place after a restart. Ordinary RAM on
/// any PC, far from where firmware usually works. There are several because any of them may
/// be taken; which one the last start used is not known, so all are searched.
const PLACES: [u64; 4] = [128 << 20, 256 << 20, 512 << 20, 1 << 30];
const PAGES: usize = 16;

/// Saves the report of the last crash, if there is one, and returns memory for the next log.
pub fn recover(firmware: Firmware, drive: UsbDrive) -> Option<Pages> {
    let mut log = None;
    for pages in PLACES.into_iter().filter_map(|place| firmware.allocate_at(place, PAGES)) {
        // SAFETY: the pages are ours and identity-mapped, and there is no other reference.
        let memory = unsafe { core::slice::from_raw_parts_mut(pages.as_ptr::<u8>(), pages.size()) };
        if let Some(text) = crash_log::sealed(memory) {
            announce(firmware, save(drive, text));
        }
        crash_log::erase(memory);
        if log.is_none() {
            log = Some(pages);
        } else {
            // SAFETY: allocated above; `memory` is not used again.
            unsafe { firmware.free_pages(pages) };
        }
    }
    log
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

/// File for the report with this number.
#[derive(Clone, Copy)]
struct Report(u8);

impl Report {
    const LAST: u8 = 99;
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\\ALISIO\\CRASH{:02}.TXT", self.0)
    }
}

/// Never replaces an earlier report.
fn save(drive: UsbDrive, text: [&[u8]; 2]) -> Result<Report, SaveError> {
    for report in (1..=Report::LAST).map(Report) {
        if !drive.exists(report).map_err(SaveError::Firmware)? {
            return drive.create(report, &text).map(|()| report).map_err(SaveError::Firmware);
        }
    }
    Err(SaveError::TooManyReports)
}

/// Waits for the user, so that a crash on every start does not restart the computer forever.
fn announce(mut firmware: Firmware, saved: Result<Report, SaveError>) {
    let _ = writeln!(firmware, "\nAlisio crashed the last time it ran.");
    let _ = match saved {
        Ok(report) => writeln!(firmware, "The report is in {report}, on the USB drive."),
        Err(e) => writeln!(firmware, "The report could not be saved on the USB drive: {e}."),
    };
    firmware.ask_for_key(
        "Press any key to start again.\n\
         Or hold the power button for 10 seconds to turn the computer off.",
    );
}
