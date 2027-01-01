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

//! Bootable disk image: GPT with one FAT32 EFI system partition.
//!
//! GPT from UEFI 2.10, section 5.3. FAT32 from Microsoft's "FAT32 File System
//! Specification" 1.03. Output is deterministic: same input, same bytes.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::process::Command;

pub const IMAGE_SIZE: u64 = 64 * 1024 * 1024;
/// That of all the images for people.
pub const IDENTITY: u16 = 1;

const SECTOR: usize = 512;
const TOTAL_SECTORS: u64 = IMAGE_SIZE / SECTOR as u64;
/// 1 MiB, the usual alignment for flash media.
const PARTITION_START: u64 = 2048;
/// 128 entries of 128 bytes.
const GPT_ENTRY_SECTORS: u64 = 32;
/// The backup entries and header take the last 33 sectors.
const PARTITION_END: u64 = TOTAL_SECTORS - GPT_ENTRY_SECTORS - 1;

/// Where the system saves its log each time that it starts. It never makes a directory longer, so this one has
/// room for all from the start (docs/adr/0019).
pub const LOGS: &str = "/ALISIO/LOGS/";
const LOG_CLUSTERS: usize = 63;

/// Writes a disk image holding `files`, given as (`/DIR/NAME.EXT`, contents), and [`LOGS`], which is empty.
/// Names must be upper-case 8.3. Those with the same `identity` say that they are the same one.
pub fn write(path: &Path, identity: u16, files: &[(&str, &[u8])]) -> Result<(), String> {
    let partition = fat32(files)?;
    let entries = gpt_entries(identity);
    let mut head = protective_mbr();
    head.extend(gpt_header(1, TOTAL_SECTORS - 1, 2, &entries));
    head.extend(&entries);
    let mut tail = entries.clone();
    tail.extend(gpt_header(TOTAL_SECTORS - 1, 1, PARTITION_END, &entries));

    let store = || -> std::io::Result<()> {
        let mut file = File::create(path)?;
        file.set_len(IMAGE_SIZE)?; // everything not written below stays a zero-filled hole
        file.write_all(&head)?;
        file.seek(SeekFrom::Start(PARTITION_START * SECTOR as u64))?;
        file.write_all(&partition)?;
        file.seek(SeekFrom::Start(PARTITION_END * SECTOR as u64))?;
        file.write_all(&tail)
    };
    store().map_err(|e| format!("{}: {e}", path.display()))
}

/// Makes `disk` four times larger, with something that is not zero in the new part.
pub fn enlarge(disk: &Path) -> Result<(), String> {
    let store = || -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().append(true).open(disk)?;
        let old_data = vec![0x5a; IMAGE_SIZE as usize];
        (0..3).try_for_each(|_| file.write_all(&old_data))
    };
    store().map_err(|e| format!("{}: {e}", disk.display()))
}

/// What a machine has to do to a disk. Anything else must be as it was.
#[derive(Clone, Copy, Default)]
pub struct Changes<'a> {
    /// Files that must have appeared, with texts they must contain.
    pub added: &'a [(&'a str, &'a [&'a str])],
    /// The same for what is in [`LOGS`], in order. There can be others after them: a machine can be stopped at
    /// any moment.
    pub logs: Option<&'a [&'a [&'a str]]>,
    /// All that the machine said, if it is known. What it saves has to be a part of it.
    pub output: Option<&'a str>,
}

/// Checks what a machine did to a disk that held `before`.
pub fn check_changes(disk: &Path, before: &[u8], changes: &Changes) -> Result<(), String> {
    let after = std::fs::read(disk).map_err(|e| format!("{}: {e}", disk.display()))?;
    if after == before && changes.added.is_empty() && changes.logs.is_none_or(<[_]>::is_empty) {
        return Ok(());
    }
    if changes.added.is_empty() && changes.logs.is_none() {
        return Err("the disk was changed".into());
    }
    let partition = PARTITION_START as usize * SECTOR..PARTITION_END as usize * SECTOR;
    if after.len() != before.len()
        || after[..partition.start] != before[..partition.start]
        || after[partition.end..] != before[partition.end..]
    {
        return Err("the disk was changed outside its partition".into());
    }
    let (old, new) = (disk.with_extension("old"), disk.with_extension("new"));
    let store = |path: &Path, bytes: &[u8]| std::fs::write(path, bytes).map_err(|e| e.to_string());
    store(&old, &before[partition.clone()])?;
    store(&new, &after[partition])?;
    let result = check_files(&old, &new, changes);
    let _ = std::fs::remove_file(&old);
    let _ = std::fs::remove_file(&new);
    result
}

fn check_files(old: &Path, new: &Path, changes: &Changes) -> Result<(), String> {
    let complaints = tool("fsck.fat", &["-n".as_ref(), new.as_ref()]).err();
    let list = |partition: &Path| -> Result<Vec<String>, String> {
        let names = tool("mdir", &["-/".as_ref(), "-b".as_ref(), "-i".as_ref(), partition.as_ref()])?;
        let mut names: Vec<_> = String::from_utf8_lossy(&names).lines().map(String::from).collect();
        names.sort();
        Ok(names)
    };
    let read =
        |partition: &Path, name: &str| tool("mtype", &["-i".as_ref(), partition.as_ref(), name.as_ref()]);
    let kept = list(old)?;
    let mut expected = kept.clone();
    expected.extend(changes.added.iter().map(|(name, _)| format!("::{name}")));
    let all = list(new)?;
    let count = all.iter().filter(|name| name.contains(LOGS) && !name.ends_with(LOGS)).count();
    let needed = changes.logs.map_or(0, <[_]>::len);
    let count = if changes.logs.is_some() { count.max(needed) } else { 0 };
    let logs: Vec<_> = (1..=count).map(|number| format!("{LOGS}LOG{number:03}.TXT")).collect();
    expected.extend(logs.iter().map(|name| format!("::{name}")));
    expected.sort();
    let found = all;
    if found != expected {
        return Err(format!("files on the disk: {found:?}, expected {expected:?}"));
    }
    for name in kept.iter().filter(|name| !name.ends_with('/')) {
        if read(old, name)? != read(new, name)? {
            return Err(format!("{name} was changed"));
        }
    }
    let mut contents_of_logs = Vec::new();
    let needed = changes.logs.into_iter().flatten().copied().chain(std::iter::repeat(&[][..]));
    let logs = logs.iter().map(|name| (&**name, true)).zip(needed);
    for ((name, is_log), texts) in
        changes.added.iter().map(|(name, texts)| ((*name, false), *texts)).chain(logs)
    {
        let contents = read(new, &format!("::{name}"))?;
        let contents = String::from_utf8_lossy(&contents);
        if let Some(text) = texts.iter().find(|t| !contents.contains(**t)) {
            return Err(format!("{name} does not contain {text:?}:\n{contents}"));
        }
        if is_log && changes.output.is_some_and(|output| !is_part(&contents, output)) {
            return Err(format!("{name} has something that the machine did not say:\n{contents}"));
        }
        if is_log {
            contents_of_logs.push(contents.into_owned());
        }
    }
    let can_complain = changes.logs.is_some() && was_stopped(&contents_of_logs, changes.output);
    match complaints {
        Some(complaints) if !(can_complain && is_harmless(&complaints)) => Err(complaints),
        _ => Ok(()),
    }
}

/// Whether what saves the log could be stopped before it had done all. These are all the files that it made:
/// it makes one each time that it starts, but it can have used the disk before there is any.
fn was_stopped(logs: &[String], output: Option<&str>) -> bool {
    let starts = output.map(|output| output.matches("init: log-saver drives ").count());
    starts != Some(logs.len()) || logs.iter().any(|log| !log.contains(END_OF_LOG))
}

/// The last thing in a log, if the machine was not stopped before.
const END_OF_LOG: &str = "this is the last thing that is saved here";

/// Whether something saved is what the machine said since some moment. If somebody stopped it, nobody has heard
/// the last part.
fn is_part(saved: &str, output: &str) -> bool {
    let output = output.replace("\r\n", "\n");
    let Some(first) = saved.lines().next() else { return false };
    output.match_indices(first).map(|(at, _)| &output[at..]).any(|rest| {
        let len = rest.len().min(saved.len());
        rest.as_bytes()[..len] == saved.as_bytes()[..len]
    })
}

/// Whether all that `fsck.fat` says is what there can be if a machine was stopped while it was saving: clusters
/// that are of nobody yet, or that a log already has but does not say.
fn is_harmless(complaints: &str) -> bool {
    const HARMLESS: [&str; 8] = [
        "fsck.fat: fsck.fat ",
        "FATs differ but appear to be intact.",
        "  Using first FAT.",
        "Reclaimed ",
        "/ALISIO/LOGS/LOG",
        "  File size is ",
        "  Truncating file to ",
        "Leaving filesystem unchanged.",
    ];
    let mut lines = complaints.lines().filter(|line| !line.is_empty()).collect::<Vec<_>>();
    // How many files there are.
    let last = lines.pop();
    last.is_some_and(|line| line.ends_with(" clusters"))
        && lines.iter().all(|line| {
            HARMLESS.iter().any(|start| line.starts_with(start))
                || line.starts_with("Free cluster summary uninit")
        })
}

/// Output of an independent tool that reads our disks.
fn tool(program: &str, args: &[&std::ffi::OsStr]) -> Result<Vec<u8>, String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("{program}: {e}. Install dosfstools, gdisk and mtools."))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let text = [out.stdout, out.stderr].concat();
    Err(format!("{program}: {}", String::from_utf8_lossy(&text).trim()))
}

fn put(buffer: &mut [u8], at: usize, bytes: &[u8]) {
    buffer[at..at + bytes.len()].copy_from_slice(bytes);
}

// --- GPT (UEFI 2.10, 5.2.3 and 5.3) -------------------------------------------

/// GUIDs are stored with their first three fields little-endian (UEFI 2.10, appendix A).
fn guid(a: u32, b: u16, c: u16, rest: [u8; 8]) -> [u8; 16] {
    let mut out = [0; 16];
    put(&mut out, 0, &a.to_le_bytes());
    put(&mut out, 4, &b.to_le_bytes());
    put(&mut out, 6, &c.to_le_bytes());
    put(&mut out, 8, &rest);
    out
}

fn protective_mbr() -> Vec<u8> {
    let mut mbr = vec![0; SECTOR];
    // One partition of type 0xEE from LBA 1 covering the whole disk.
    put(&mut mbr, 446, &[0x00, 0x00, 0x02, 0x00, 0xee, 0xff, 0xff, 0xff]);
    put(&mut mbr, 454, &1u32.to_le_bytes());
    put(&mut mbr, 458, &((TOTAL_SECTORS - 1) as u32).to_le_bytes());
    put(&mut mbr, 510, &[0x55, 0xaa]);
    mbr
}

fn gpt_entries(identity: u16) -> Vec<u8> {
    let system_partition = guid(0xc12a7328, 0xf81f, 0x11d2, [0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b]);
    // Arbitrary but fixed, to keep the output reproducible.
    let unique = guid(0xa1151001, identity, 0x4000, *b"\x80ALISIO\0");
    let mut entries = vec![0; GPT_ENTRY_SECTORS as usize * SECTOR];
    put(&mut entries, 0, &system_partition);
    put(&mut entries, 16, &unique);
    put(&mut entries, 32, &PARTITION_START.to_le_bytes());
    put(&mut entries, 40, &(PARTITION_END - 1).to_le_bytes());
    for (i, unit) in "Alisio EFI".encode_utf16().enumerate() {
        put(&mut entries, 56 + 2 * i, &unit.to_le_bytes());
    }
    entries
}

fn gpt_header(own_lba: u64, other_lba: u64, entries_lba: u64, entries: &[u8]) -> Vec<u8> {
    const HEADER_SIZE: usize = 92;
    let mut header = vec![0; SECTOR];
    put(&mut header, 0, b"EFI PART");
    put(&mut header, 8, &0x0001_0000u32.to_le_bytes());
    put(&mut header, 12, &(HEADER_SIZE as u32).to_le_bytes());
    put(&mut header, 24, &own_lba.to_le_bytes());
    put(&mut header, 32, &other_lba.to_le_bytes());
    put(&mut header, 40, &(2 + GPT_ENTRY_SECTORS).to_le_bytes());
    put(&mut header, 48, &(PARTITION_END - 1).to_le_bytes());
    put(&mut header, 56, &guid(0xa1151000, 0x0001, 0x4000, *b"\x80ALISIO\0"));
    put(&mut header, 72, &entries_lba.to_le_bytes());
    put(&mut header, 80, &128u32.to_le_bytes());
    put(&mut header, 84, &128u32.to_le_bytes());
    put(&mut header, 88, &crc32(entries).to_le_bytes());
    let crc = crc32(&header[..HEADER_SIZE]); // computed with its own field at zero
    put(&mut header, 16, &crc.to_le_bytes());
    header
}

/// CRC-32 as used by GPT: reflected polynomial 0x04C11DB7.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |c, _| if c & 1 != 0 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 })
    })
}

// --- FAT32 --------------------------------------------------------------------

const RESERVED_SECTORS: u32 = 32;
const FAT_COPIES: u32 = 2;
const ROOT_CLUSTER: u32 = 2;
const END_OF_CHAIN: u32 = 0x0fff_ffff;
const DIRECTORY: u8 = 0x10;
const VOLUME_LABEL: u8 = 0x08;
const ARCHIVE: u8 = 0x20;

/// Clusters are one sector, which keeps small volumes above FAT32's minimum of 65525.
struct Volume {
    table: Vec<u32>,
    data: Vec<u8>,
}

impl Volume {
    /// Stores `bytes` in consecutive clusters and returns the first one (0 if empty).
    fn add(&mut self, bytes: &[u8]) -> u32 {
        if bytes.is_empty() {
            return 0;
        }
        let first = self.table.len() as u32;
        let count = bytes.len().div_ceil(SECTOR) as u32;
        self.table.extend(first + 1..first + count);
        self.table.push(END_OF_CHAIN);
        self.data.extend(bytes);
        self.data.resize(self.data.len().next_multiple_of(SECTOR), 0);
        first
    }

    /// Fills the already reserved cluster `own` with a directory holding `files`.
    fn fill_directory(
        &mut self,
        own: u32,
        parent: Option<u32>,
        files: &[(Vec<&str>, &[u8])],
    ) -> Result<(), String> {
        let mut entries = Vec::new();
        match parent {
            None => entries.extend(directory_entry(*b"ALISIO     ", VOLUME_LABEL, 0, 0)),
            Some(parent) => {
                entries.extend(directory_entry(*b".          ", DIRECTORY, own, 0));
                // The root directory is written as cluster 0 here.
                let parent = if parent == ROOT_CLUSTER { 0 } else { parent };
                entries.extend(directory_entry(*b"..         ", DIRECTORY, parent, 0));
            }
        }
        let mut seen: Vec<&str> = Vec::new();
        for (path, contents) in files {
            let name = path[0];
            if seen.contains(&name) {
                continue;
            }
            seen.push(name);
            if path.len() == 1 {
                let first = self.add(contents);
                entries.extend(directory_entry(short_name(name)?, ARCHIVE, first, contents.len() as u32));
            } else {
                let mut inside: Vec<_> =
                    files.iter().filter(|(p, _)| p[0] == name).map(|(p, c)| (p[1..].to_vec(), *c)).collect();
                // The path of a directory ends like this.
                let is_empty = inside.iter().all(|(path, _)| path[0].is_empty());
                let child = self.add(&vec![0; if is_empty { LOG_CLUSTERS * SECTOR } else { SECTOR }]);
                inside.retain(|(path, _)| !path[0].is_empty() || path.len() > 1);
                self.fill_directory(child, Some(own), &inside)?;
                entries.extend(directory_entry(short_name(name)?, DIRECTORY, child, 0));
            }
        }
        if entries.len() > SECTOR {
            return Err("too many files in one directory".into());
        }
        put(&mut self.data, (own - ROOT_CLUSTER) as usize * SECTOR, &entries);
        Ok(())
    }
}

/// Partition contents, without the zeros after the last used cluster.
fn fat32(files: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    let mut parsed = Vec::new();
    for (path, contents) in files.iter().chain([&(LOGS, &[][..])]) {
        let relative = path.strip_prefix('/').ok_or_else(|| format!("{path}: must start with /"))?;
        parsed.push((relative.split('/').collect::<Vec<_>>(), *contents));
    }
    let mut volume = Volume { table: vec![0x0fff_fff8, END_OF_CHAIN], data: Vec::new() };
    let root = volume.add(&[0; SECTOR]);
    assert_eq!(root, ROOT_CLUSTER);
    volume.fill_directory(root, None, &parsed)?;

    let sectors = (PARTITION_END - PARTITION_START) as u32;
    // Specification formula, "FAT Data Structure": (256 * sectors per cluster + copies) / 2.
    let table_sectors = (sectors - RESERVED_SECTORS).div_ceil((256 + FAT_COPIES) / 2);
    let clusters = sectors - RESERVED_SECTORS - FAT_COPIES * table_sectors;
    assert!(clusters >= 65525, "too small for FAT32");
    let used = volume.table.len() as u32 - ROOT_CLUSTER;
    if used > clusters {
        return Err("files do not fit in the image".into());
    }

    let mut boot = vec![0; SECTOR];
    put(&mut boot, 0, &[0xeb, 0x58, 0x90]);
    put(&mut boot, 3, b"ALISIO  ");
    put(&mut boot, 11, &(SECTOR as u16).to_le_bytes());
    boot[13] = 1; // sectors per cluster
    put(&mut boot, 14, &(RESERVED_SECTORS as u16).to_le_bytes());
    boot[16] = FAT_COPIES as u8;
    boot[21] = 0xf8; // fixed media
    put(&mut boot, 24, &63u16.to_le_bytes()); // legacy geometry
    put(&mut boot, 26, &255u16.to_le_bytes());
    put(&mut boot, 28, &(PARTITION_START as u32).to_le_bytes());
    put(&mut boot, 32, &sectors.to_le_bytes());
    put(&mut boot, 36, &table_sectors.to_le_bytes());
    put(&mut boot, 44, &ROOT_CLUSTER.to_le_bytes());
    put(&mut boot, 48, &1u16.to_le_bytes()); // FSInfo sector
    put(&mut boot, 50, &6u16.to_le_bytes()); // backup boot sector
    boot[64] = 0x80;
    boot[66] = 0x29; // the next three fields are present
    put(&mut boot, 67, &0xa115_1000u32.to_le_bytes());
    put(&mut boot, 71, b"ALISIO     ");
    put(&mut boot, 82, b"FAT32   ");
    put(&mut boot, 510, &[0x55, 0xaa]);

    let mut info = vec![0; SECTOR];
    put(&mut info, 0, &0x4161_5252u32.to_le_bytes());
    put(&mut info, 484, &0x6141_7272u32.to_le_bytes());
    put(&mut info, 488, &(clusters - used).to_le_bytes());
    put(&mut info, 492, &(ROOT_CLUSTER + used).to_le_bytes());
    put(&mut info, 508, &0xaa55_0000u32.to_le_bytes());

    let mut table: Vec<u8> = volume.table.iter().flat_map(|entry| entry.to_le_bytes()).collect();
    table.resize(table_sectors as usize * SECTOR, 0);

    let mut out = vec![0; RESERVED_SECTORS as usize * SECTOR];
    for first in [0, 6] {
        put(&mut out, first * SECTOR, &boot);
        put(&mut out, (first + 1) * SECTOR, &info);
    }
    for _ in 0..FAT_COPIES {
        out.extend(&table);
    }
    out.extend(&volume.data);
    Ok(out)
}

fn directory_entry(name: [u8; 11], attributes: u8, cluster: u32, size: u32) -> [u8; 32] {
    const DATE: u16 = (2026 - 1980) << 9 | 1 << 5 | 1; // fixed: 2026-01-01
    let mut entry = [0; 32];
    put(&mut entry, 0, &name);
    entry[11] = attributes;
    for at in [16, 18, 24] {
        put(&mut entry, at, &DATE.to_le_bytes());
    }
    put(&mut entry, 20, &((cluster >> 16) as u16).to_le_bytes());
    put(&mut entry, 26, &(cluster as u16).to_le_bytes());
    put(&mut entry, 28, &size.to_le_bytes());
    entry
}

fn short_name(name: &str) -> Result<[u8; 11], String> {
    let (base, extension) = name.split_once('.').unwrap_or((name, ""));
    let allowed =
        |s: &str| s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if base.is_empty() || base.len() > 8 || extension.len() > 3 || !allowed(base) || !allowed(extension) {
        return Err(format!("{name:?} is not an upper-case 8.3 name"));
    }
    let mut out = [b' '; 11];
    put(&mut out, 0, base.as_bytes());
    put(&mut out, 8, extension.as_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_the_published_check_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    fn run(program: &str, args: &[&str]) -> (bool, String) {
        let out = Command::new(program)
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("{program}: {e}. Install dosfstools, gdisk and mtools."));
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        (out.status.success(), text)
    }

    /// Our writer is only trusted because independent tools read it back.
    #[test]
    fn independent_tools_accept_the_image_and_return_the_same_files() {
        let dir = std::env::temp_dir().join(format!("alisio-image-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (disk, part, back) = (dir.join("disk.img"), dir.join("part.img"), dir.join("back"));
        // Sizes around the 512-byte cluster: empty, partial, exact, and many clusters.
        let big: Vec<u8> = (0..300_001u32).map(|i| (i * 7 + i / 251) as u8).collect();
        let files: [(&str, &[u8]); 4] = [
            ("/EFI/BOOT/BOOTX64.EFI", &big),
            ("/ALISIO/KERNEL.ELF", &big[..1024]),
            ("/ALISIO/CMDLINE.TXT", b"test=x"),
            ("/ALISIO/EMPTY.TXT", b""),
        ];
        write(&disk, IDENTITY, &files).unwrap();
        assert_eq!(std::fs::metadata(&disk).unwrap().len(), IMAGE_SIZE);

        let (ok, text) = run("sgdisk", &["--verify", disk.to_str().unwrap()]);
        assert!(ok && text.contains("No problems found"), "{text}");
        let (_, text) = run("sgdisk", &["--info=1", disk.to_str().unwrap()]);
        assert!(text.contains("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"), "{text}");

        let bytes = std::fs::read(&disk).unwrap();
        std::fs::write(&part, &bytes[1024 * 1024..bytes.len() - 33 * 512]).unwrap();
        let (ok, text) = run("fsck.fat", &["-n", "-v", part.to_str().unwrap()]);
        assert!(ok && text.contains("32 bit entries"), "{text}");
        for (name, contents) in files {
            let _ = std::fs::remove_file(&back);
            let source = format!("::{name}");
            let (ok, text) = run("mcopy", &["-i", part.to_str().unwrap(), &source, back.to_str().unwrap()]);
            assert!(ok, "{name}: {text}");
            assert_eq!(std::fs::read(&back).unwrap(), contents, "{name}");
        }
        // The directory for the logs has room for all of them: no other cluster is used.
        let table = |part: &Path| std::fs::read(part).unwrap()[..1024 * 1024].to_vec();
        let before = table(&part);
        let names: Vec<_> = (1..=999).map(|number| dir.join(format!("LOG{number:03}.TXT"))).collect();
        names.iter().for_each(|name| std::fs::write(name, "").unwrap());
        let sources: Vec<_> = names.iter().map(|name| name.to_str().unwrap()).collect();
        let place = ["::/ALISIO/LOGS/"];
        let (ok, text) = run("mcopy", &[&["-i", part.to_str().unwrap()], &sources[..], &place].concat());
        assert!(ok, "{text}");
        let (_, text) = run("mdir", &["-b", "-i", part.to_str().unwrap(), place[0]]);
        assert_eq!(text.lines().count(), 999, "{text}");
        assert!(table(&part)[512 * 8..] == before[512 * 8..]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_what_a_machine_leaves_when_it_is_stopped_is_harmless() {
        let complain =
            |text: &str| is_harmless(&format!("fsck.fat: fsck.fat 4.2\n{text}\na: 1 files, 7/8 clusters"));
        assert!(complain("Reclaimed 2 unused clusters (1024 bytes).\n\nLeaving filesystem unchanged."));
        assert!(complain("FATs differ but appear to be intact.\n  Using first FAT."));
        let size = "  File size is 3000 bytes, cluster chain length is > 3072 bytes.\n  Truncating file to 3000 bytes.";
        assert!(complain(&format!("/ALISIO/LOGS/LOG001.TXT\n{size}")));
        assert!(!complain(&format!("/ALISIO/KERNEL.ELF\n{size}")));
        assert!(!complain("  File name is not valid."));
        assert!(!is_harmless("fsck.fat: not found"));
    }

    #[test]
    fn whoever_saves_a_log_can_be_stopped_before_there_is_a_file() {
        let whole = format!("one\nlog-saver: {END_OF_LOG}\n");
        let cut = "one\ntw".to_string();
        let started = |times| "init: log-saver drives partition 1\n".repeat(times);
        for (logs, times, expected) in [
            (vec![], 0, false),
            (vec![], 1, true),
            (vec![whole.clone()], 1, false),
            (vec![whole.clone()], 2, true),
            (vec![cut.clone()], 1, true),
            (vec![cut, whole.clone()], 2, true),
            (vec![whole.clone(), whole.clone()], 2, false),
        ] {
            assert_eq!(was_stopped(&logs, Some(&started(times))), expected, "{logs:?}, {times}");
        }
        assert!(was_stopped(&[whole], None), "nobody knows");
    }

    #[test]
    fn what_is_saved_is_what_was_said() {
        let output = "Loader\r\nAlisio 1\r\none\r\nLoader\r\nAlisio 1\r\ntwo\r\nthr";
        for saved in ["Alisio 1\none\n", "Alisio 1\ntwo\n", "Alisio 1\ntwo\nthree\n", "one\nLoader\n"] {
            assert!(is_part(saved, output), "{saved}");
        }
        for saved in ["", "Alisio 2\n", "Alisio 1\none\ntwo\n", "Alisio 1\nthree\n"] {
            assert!(!is_part(saved, output), "{saved}");
        }
    }

    #[test]
    fn names_that_fat_cannot_store_directly_are_refused() {
        let path = std::env::temp_dir().join(format!("alisio-bad-{}.img", std::process::id()));
        for name in ["/kernel.elf", "/TOOLONGNAME.ELF", "/A.LONG", "NOSLASH", "/A//B"] {
            assert!(write(&path, IDENTITY, &[(name, b"x")]).is_err(), "{name}");
        }
        assert!(!path.exists());
    }
}
