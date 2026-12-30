//! Bootable disk image: GPT with one FAT32 EFI system partition.
//!
//! GPT from UEFI 2.10, section 5.3. FAT32 from Microsoft's "FAT32 File System
//! Specification" 1.03. Output is deterministic: same input, same bytes.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::process::Command;

pub const IMAGE_SIZE: u64 = 64 * 1024 * 1024;

const SECTOR: usize = 512;
const TOTAL_SECTORS: u64 = IMAGE_SIZE / SECTOR as u64;
/// 1 MiB, the usual alignment for flash media.
const PARTITION_START: u64 = 2048;
/// 128 entries of 128 bytes.
const GPT_ENTRY_SECTORS: u64 = 32;
/// The backup entries and header take the last 33 sectors.
const PARTITION_END: u64 = TOTAL_SECTORS - GPT_ENTRY_SECTORS - 1;

/// Writes a disk image holding `files`, given as (`/DIR/NAME.EXT`, contents).
/// Names must be upper-case 8.3.
pub fn write(path: &Path, files: &[(&str, &[u8])]) -> Result<(), String> {
    let partition = fat32(files)?;
    let entries = gpt_entries();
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

/// Checks what a machine did to a disk that held `before`: `added` lists the files that must
/// have appeared, with texts they must contain. Anything else must be as it was.
pub fn check_changes(disk: &Path, before: &[u8], added: &[(&str, &[&str])]) -> Result<(), String> {
    let after = std::fs::read(disk).map_err(|e| format!("{}: {e}", disk.display()))?;
    if added.is_empty() {
        return if after == before { Ok(()) } else { Err("the disk was changed".into()) };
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
    let result = check_files(&old, &new, added);
    let _ = std::fs::remove_file(&old);
    let _ = std::fs::remove_file(&new);
    result
}

fn check_files(old: &Path, new: &Path, added: &[(&str, &[&str])]) -> Result<(), String> {
    tool("fsck.fat", &["-n".as_ref(), new.as_ref()])?;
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
    expected.extend(added.iter().map(|(name, _)| format!("::{name}")));
    expected.sort();
    let found = list(new)?;
    if found != expected {
        return Err(format!("files on the disk: {found:?}, expected {expected:?}"));
    }
    for name in kept.iter().filter(|name| !name.ends_with('/')) {
        if read(old, name)? != read(new, name)? {
            return Err(format!("{name} was changed"));
        }
    }
    for (name, texts) in added {
        let contents = read(new, &format!("::{name}"))?;
        let contents = String::from_utf8_lossy(&contents);
        if let Some(text) = texts.iter().find(|t| !contents.contains(**t)) {
            return Err(format!("{name} does not contain {text:?}:\n{contents}"));
        }
    }
    Ok(())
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

fn gpt_entries() -> Vec<u8> {
    let system_partition = guid(0xc12a7328, 0xf81f, 0x11d2, [0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b]);
    // Arbitrary but fixed, to keep the output reproducible.
    let unique = guid(0xa1151001, 0x0001, 0x4000, *b"\x80ALISIO\0");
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
                let child = self.add(&[0; SECTOR]);
                let inside: Vec<_> =
                    files.iter().filter(|(p, _)| p[0] == name).map(|(p, c)| (p[1..].to_vec(), *c)).collect();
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
    for (path, contents) in files {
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
        write(&disk, &files).unwrap();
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
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_that_fat_cannot_store_directly_are_refused() {
        let path = std::env::temp_dir().join(format!("alisio-bad-{}.img", std::process::id()));
        for name in ["/kernel.elf", "/TOOLONGNAME.ELF", "/A.LONG", "NOSLASH", "/A//B"] {
            assert!(write(&path, &[(name, b"x")]).is_err(), "{name}");
        }
        assert!(!path.exists());
    }
}
