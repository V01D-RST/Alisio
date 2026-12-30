//! The kernel's log in a piece of RAM that survives a warm restart, so that the loader
//! can save it after a crash, or after a start without problems if somebody wants to see its
//! log. RAM keeps garbage as happily as text, hence the checksum.
//!
//! A header and then the text, which wraps around over its oldest part when it is full.
//! Header, in little-endian 64-bit numbers: the mark of a [`Reason`], bytes ever written, checksum.

const HEADER: usize = 24;

/// Why there is a log for the loader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Crash,
    /// All went well, and the command line asked for the log.
    Requested,
}

impl Reason {
    /// Tells a log that the kernel has finished from anything else that RAM may hold.
    const fn mark(self) -> u64 {
        u64::from_le_bytes(match self {
            Self::Crash => *b"ALISIOCR",
            Self::Requested => *b"ALISIOOK",
        })
    }
}

/// A log that the kernel has finished.
#[derive(Debug, PartialEq, Eq)]
pub struct Sealed<'a> {
    pub reason: Reason,
    /// Oldest part first.
    pub text: [&'a [u8]; 2],
}

/// The log while the kernel writes it.
pub struct CrashLog<'a> {
    memory: &'a mut [u8],
    written: u64,
}

impl<'a> CrashLog<'a> {
    /// Starts an empty log. `None` if `memory` has no room for text.
    pub fn new(memory: &'a mut [u8]) -> Option<Self> {
        erase(memory);
        (memory.len() > HEADER).then_some(Self { memory, written: 0 })
    }

    pub fn append(&mut self, mut bytes: &[u8]) {
        let text = &mut self.memory[HEADER..];
        while !bytes.is_empty() {
            let at = (self.written % text.len() as u64) as usize;
            let (now, later) = bytes.split_at(bytes.len().min(text.len() - at));
            text[at..at + now.len()].copy_from_slice(now);
            self.written += now.len() as u64;
            bytes = later;
        }
    }

    /// Marks the log as finished. Without this the loader ignores it.
    pub fn seal(self, reason: Reason) {
        let (header, text) = self.memory.split_at_mut(HEADER);
        let checksum = checksum(self.written, in_use(text, self.written));
        for (field, value) in
            header.as_chunks_mut::<8>().0.iter_mut().zip([reason.mark(), self.written, checksum])
        {
            *field = value.to_le_bytes();
        }
    }
}

/// The log in `memory`, if the kernel finished it and it is intact.
pub fn sealed(memory: &[u8]) -> Option<Sealed<'_>> {
    let (header, text) = memory.split_at_checked(HEADER)?;
    let field = |i: usize| u64::from_le_bytes(header[i * 8..][..8].try_into().expect("8 bytes"));
    let reason = [Reason::Crash, Reason::Requested].into_iter().find(|r| r.mark() == field(0))?;
    let written = field(1);
    let used = in_use(text, written);
    if text.is_empty() || field(2) != checksum(written, used) {
        return None;
    }
    // Until the text wraps around, its oldest part is at the start.
    let oldest = if written > text.len() as u64 { (written % text.len() as u64) as usize } else { 0 };
    Some(Sealed { reason, text: [&used[oldest..], &used[..oldest]] })
}

/// Forgets a log, so that it is not reported twice.
pub fn erase(memory: &mut [u8]) {
    let header = memory.len().min(HEADER);
    memory[..header].fill(0);
}

fn in_use(text: &[u8], written: u64) -> &[u8] {
    &text[..written.min(text.len() as u64) as usize]
}

/// 64-bit FNV-1a (RFC 9923): against accidents, not against attackers.
fn checksum(written: u64, text: &[u8]) -> u64 {
    written.to_le_bytes().iter().chain(text).fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn read(memory: &[u8]) -> Option<Vec<u8>> {
        sealed(memory).map(|log| log.text.concat())
    }

    fn write(memory: &mut [u8], texts: &[&[u8]]) {
        let mut log = CrashLog::new(memory).unwrap();
        texts.iter().for_each(|t| log.append(t));
        log.seal(Reason::Crash);
    }

    #[test]
    fn a_sealed_log_is_read_back() {
        let mut memory = [0xaa; HEADER + 16];
        write(&mut memory, &[b"one\n", b"", b"two\n"]);
        assert_eq!(read(&memory).unwrap(), b"one\ntwo\n");
        write(&mut memory, &[b"exactly 16 bytes"]);
        assert_eq!(read(&memory).unwrap(), b"exactly 16 bytes");
        write(&mut memory, &[]);
        assert_eq!(read(&memory).unwrap(), b"");
    }

    #[test]
    fn a_log_says_why_it_was_left() {
        for reason in [Reason::Crash, Reason::Requested] {
            let mut memory = [0; HEADER + 16];
            let mut log = CrashLog::new(&mut memory).unwrap();
            log.append(b"text");
            log.seal(reason);
            assert_eq!(sealed(&memory), Some(Sealed { reason, text: [b"text", b""] }));
        }
    }

    #[test]
    fn a_full_log_keeps_the_end() {
        let mut memory = [0; HEADER + 8];
        write(&mut memory, &[b"abcdef", b"ghijk"]);
        assert_eq!(read(&memory).unwrap(), b"defghijk");
        write(&mut memory, &[b"0123456789abcdefghijkl"]);
        assert_eq!(read(&memory).unwrap(), b"efghijkl");
    }

    #[test]
    fn a_run_that_did_not_crash_leaves_nothing() {
        let mut memory = [0; HEADER + 16];
        write(&mut memory, &[b"old crash"]);
        let mut log = CrashLog::new(&mut memory).unwrap();
        log.append(b"all well");
        assert_eq!(read(&memory), None);
    }

    #[test]
    fn a_report_is_read_only_once() {
        let mut memory = [0; HEADER + 16];
        write(&mut memory, &[b"crash"]);
        assert!(read(&memory).is_some());
        erase(&mut memory);
        assert_eq!(read(&memory), None);
    }

    #[test]
    fn memory_that_changed_during_the_restart_is_not_trusted() {
        let mut memory = [0; HEADER + 16];
        write(&mut memory, &[b"some text"]);
        assert!(read(&memory).is_some());
        // Any single bit of the header or of the text in use.
        for bit in 0..(HEADER + 9) * 8 {
            memory[bit / 8] ^= 1 << (bit % 8);
            assert_eq!(read(&memory), None, "bit {bit}");
            memory[bit / 8] ^= 1 << (bit % 8);
        }
        for garbage in [&[0; 64][..], &[0xff; 64], &[], &memory[..HEADER], &memory[..HEADER + 1]] {
            assert_eq!(read(garbage), None);
        }
    }

    #[test]
    fn memory_too_small_for_text_is_refused() {
        assert!(CrashLog::new(&mut [0; HEADER]).is_none());
        assert!(CrashLog::new(&mut []).is_none());
        assert!(CrashLog::new(&mut [0; HEADER + 1]).is_some());
    }
}
