//! Small disk images with a GPT and one FAT32 partition, written without mounting anything or needing privileges.
//!
//! The OpenCore disk (an EFI system partition that the UEFI firmware boots) and the provisioning disk (the guest
//! agent installer and token, read by macOS) are both built this way: a raw sparse image, which `qemu-img` then
//! converts to qcow2 (every writable QEMU drive must be qcow2 for `savevm`).
//!
//! Layout, 512-byte sectors: LBA 0 protective MBR, LBA 1 the GPT header, LBA 2 to 33 the 128 partition entries,
//! the partition from LBA 2048 (1 MiB) to the last usable sector, then the backup entries and the backup header.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::error::{Error, Result};

const SECTOR: u64 = 512;
const FIRST_LBA: u64 = 2048;
const ENTRIES: u32 = 128;
const ENTRY_SIZE: u32 = 128;
const ENTRY_SECTORS: u64 = (ENTRIES as u64 * ENTRY_SIZE as u64) / SECTOR;

/// The partition type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartitionType {
    /// An EFI system partition: what UEFI firmware boots from.
    EfiSystem,
    /// A basic data partition: an ordinary FAT volume (macOS and Windows mount it).
    BasicData,
}

impl PartitionType {
    fn guid(self) -> [u8; 16] {
        match self {
            PartitionType::EfiSystem => guid("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"),
            PartitionType::BasicData => guid("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"),
        }
    }
}

/// A GUID in the GPT's mixed-endian byte order.
fn guid(text: &str) -> [u8; 16] {
    let u = uuid::Uuid::parse_str(text).expect("a literal GUID");
    u.to_bytes_le()
}

/// CRC-32 (IEEE), as the GPT uses.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A window onto part of a file: reads, writes and seeks inside `[start, start + len)`.
#[doc(hidden)]
pub struct Slice<T> {
    inner: T,
    start: u64,
    len: u64,
    pos: u64,
}

impl<T: Read + Write + Seek> Read for Slice<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let room = self.len.saturating_sub(self.pos) as usize;
        let n = buf.len().min(room);
        if n == 0 {
            return Ok(0);
        }
        self.inner.seek(SeekFrom::Start(self.start + self.pos))?;
        let n = self.inner.read(&mut buf[..n])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl<T: Read + Write + Seek> Write for Slice<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self.len.saturating_sub(self.pos) as usize;
        if room == 0 && !buf.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "the partition is full",
            ));
        }
        let n = buf.len().min(room);
        self.inner.seek(SeekFrom::Start(self.start + self.pos))?;
        let n = self.inner.write(&buf[..n])?;
        self.pos += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<T: Read + Write + Seek> Seek for Slice<T> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        self.pos = pos;
        Ok(pos)
    }
}

fn io_err(path: &Path, e: io::Error) -> Error {
    Error::io(path, e)
}

fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    buf[at..at + bytes.len()].copy_from_slice(bytes);
}

/// The two GPT headers' common fields.
struct Gpt {
    total_sectors: u64,
    first_usable: u64,
    last_usable: u64,
    disk_guid: [u8; 16],
    entries_crc: u32,
}

impl Gpt {
    fn header(&self, primary: bool) -> [u8; SECTOR as usize] {
        let mut h = [0u8; SECTOR as usize];
        put(&mut h, 0, b"EFI PART");
        put(&mut h, 8, &0x0001_0000u32.to_le_bytes());
        put(&mut h, 12, &92u32.to_le_bytes());
        let (my, other, entries) = if primary {
            (1, self.total_sectors - 1, 2)
        } else {
            (
                self.total_sectors - 1,
                1,
                self.total_sectors - 1 - ENTRY_SECTORS,
            )
        };
        put(&mut h, 24, &my.to_le_bytes());
        put(&mut h, 32, &other.to_le_bytes());
        put(&mut h, 40, &self.first_usable.to_le_bytes());
        put(&mut h, 48, &self.last_usable.to_le_bytes());
        put(&mut h, 56, &self.disk_guid);
        put(&mut h, 72, &entries.to_le_bytes());
        put(&mut h, 80, &ENTRIES.to_le_bytes());
        put(&mut h, 84, &ENTRY_SIZE.to_le_bytes());
        put(&mut h, 88, &self.entries_crc.to_le_bytes());
        let crc = crc32(&h[..92]);
        put(&mut h, 16, &crc.to_le_bytes());
        h
    }
}

fn random_guid() -> [u8; 16] {
    *uuid::Uuid::new_v4().as_bytes()
}

/// Writes a raw image of `size_bytes` at `path`: a GPT with one partition of `kind`, formatted FAT32 with
/// `label` (at most 11 characters), then calls `fill` with the volume's root directory to add files. The image is
/// sparse where the filesystem leaves it empty.
pub fn write_fat_image<F>(
    path: &Path,
    size_bytes: u64,
    kind: PartitionType,
    label: &str,
    fill: F,
) -> Result<()>
where
    F: FnOnce(&fatfs::Dir<'_, Slice<File>>) -> io::Result<()>,
{
    let total_sectors = size_bytes / SECTOR;
    let first_usable = FIRST_LBA;
    let last_usable = total_sectors
        .checked_sub(1 + ENTRY_SECTORS + 1)
        .filter(|l| *l > first_usable + 70_000)
        .ok_or_else(|| {
            Error::Provision(format!("a {size_bytes} byte image is too small for FAT32"))
        })?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|e| io_err(path, e))?;
    file.set_len(total_sectors * SECTOR)
        .map_err(|e| io_err(path, e))?;

    // The partition entry.
    let mut entries = vec![0u8; (ENTRIES * ENTRY_SIZE) as usize];
    put(&mut entries, 0, &kind.guid());
    put(&mut entries, 16, &random_guid());
    put(&mut entries, 32, &first_usable.to_le_bytes());
    put(&mut entries, 40, &last_usable.to_le_bytes());
    let name: Vec<u8> = label.encode_utf16().flat_map(u16::to_le_bytes).collect();
    put(&mut entries, 56, &name[..name.len().min(72)]);
    let gpt = Gpt {
        total_sectors,
        first_usable,
        last_usable,
        disk_guid: random_guid(),
        entries_crc: crc32(&entries),
    };

    let mut write_at = |offset: u64, bytes: &[u8]| -> Result<()> {
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.write_all(bytes))
            .map_err(|e| io_err(path, e))
    };
    // The protective MBR: one partition of type 0xEE covering the disk.
    let mut mbr = [0u8; SECTOR as usize];
    put(&mut mbr, 446 + 2, &[0x02, 0x00]); // starting CHS
    mbr[446 + 4] = 0xEE;
    put(&mut mbr, 446 + 5, &[0xFF, 0xFF, 0xFF]);
    put(&mut mbr, 446 + 8, &1u32.to_le_bytes());
    let covered = u32::try_from(total_sectors - 1).unwrap_or(u32::MAX);
    put(&mut mbr, 446 + 12, &covered.to_le_bytes());
    put(&mut mbr, 510, &[0x55, 0xAA]);
    write_at(0, &mbr)?;
    write_at(SECTOR, &gpt.header(true))?;
    write_at(2 * SECTOR, &entries)?;
    write_at((total_sectors - 1 - ENTRY_SECTORS) * SECTOR, &entries)?;
    write_at((total_sectors - 1) * SECTOR, &gpt.header(false))?;

    // The FAT32 volume inside the partition.
    let part_len = (last_usable - first_usable + 1) * SECTOR;
    let mut slice = Slice {
        inner: file,
        start: first_usable * SECTOR,
        len: part_len,
        pos: 0,
    };
    let mut label_bytes = [b' '; 11];
    for (slot, b) in label_bytes.iter_mut().zip(label.bytes().take(11)) {
        *slot = b.to_ascii_uppercase();
    }
    fatfs::format_volume(
        &mut slice,
        fatfs::FormatVolumeOptions::new()
            .fat_type(fatfs::FatType::Fat32)
            .volume_label(label_bytes),
    )
    .map_err(|e| io_err(path, e))?;
    let fs = fatfs::FileSystem::new(slice, fatfs::FsOptions::new()).map_err(|e| io_err(path, e))?;
    fill(&fs.root_dir()).map_err(|e| io_err(path, e))?;
    fs.unmount().map_err(|e| io_err(path, e))?;
    Ok(())
}

/// Creates the directories of `path` (`a/b/c`) under `dir` and returns the last.
pub fn mkdir_all<'a, T: Read + Write + Seek>(
    dir: &fatfs::Dir<'a, T>,
    path: &str,
) -> io::Result<fatfs::Dir<'a, T>> {
    let mut cur = dir.clone();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        cur = cur.create_dir(part)?;
    }
    Ok(cur)
}

/// Writes `bytes` to `path` (`a/b/file`) under `dir`, creating directories.
pub fn write_file<T: Read + Write + Seek>(
    dir: &fatfs::Dir<'_, T>,
    path: &str,
    bytes: &[u8],
) -> io::Result<()> {
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let d = mkdir_all(dir, parent)?;
    let mut f = d.create_file(name)?;
    f.truncate()?;
    f.write_all(bytes)?;
    f.flush()
}

/// Reads every file of the FAT volume in the first partition of the image at `path`: `(path, bytes)` pairs, for
/// tests and diagnostics.
pub fn read_fat_image(path: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let mut file = File::open(path).map_err(|e| io_err(path, e))?;
    let mut sector = [0u8; 1024];
    file.read_exact(&mut sector).map_err(|e| io_err(path, e))?;
    let total = file.metadata().map_err(|e| io_err(path, e))?.len() / SECTOR;
    let h = &sector[512..];
    if &h[..8] != b"EFI PART" {
        return Err(Error::Provision("no GPT".into()));
    }
    let first = u64::from_le_bytes(h[40..48].try_into().unwrap());
    let last = u64::from_le_bytes(h[48..56].try_into().unwrap());
    if last >= total {
        return Err(Error::Provision(
            "the GPT's partition runs past the disk".into(),
        ));
    }
    let slice = Slice {
        inner: file,
        start: first * SECTOR,
        len: (last - first + 1) * SECTOR,
        pos: 0,
    };
    let fs = fatfs::FileSystem::new(slice, fatfs::FsOptions::new()).map_err(|e| io_err(path, e))?;
    let mut out = Vec::new();
    fn walk<T: Read + Write + Seek>(
        dir: fatfs::Dir<'_, T>,
        prefix: &str,
        out: &mut Vec<(String, Vec<u8>)>,
    ) -> io::Result<()> {
        for entry in dir.iter() {
            let entry = entry?;
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let full = format!("{prefix}{name}");
            if entry.is_dir() {
                walk(entry.to_dir(), &format!("{full}/"), out)?;
            } else {
                let mut bytes = Vec::new();
                entry.to_file().read_to_end(&mut bytes)?;
                out.push((full, bytes));
            }
        }
        Ok(())
    }
    walk(fs.root_dir(), "", &mut out).map_err(|e| io_err(path, e))?;
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_known_answer() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn an_image_has_a_valid_gpt_and_a_readable_fat_volume() {
        let tmp = tempfile::tempdir().unwrap();
        let img = tmp.path().join("t.img");
        write_fat_image(
            &img,
            64 << 20,
            PartitionType::EfiSystem,
            "OPENCORE",
            |root| {
                write_file(root, "EFI/BOOT/BOOTx64.efi", b"boot")?;
                write_file(root, "EFI/OC/config.plist", b"<plist/>")?;
                write_file(root, "EFI/OC/Kexts/Lilu.kext/Contents/Info.plist", b"x")
            },
        )
        .unwrap();
        assert_eq!(std::fs::metadata(&img).unwrap().len(), 64 << 20);
        let bytes = std::fs::read(&img).unwrap();
        // The protective MBR and both headers.
        assert_eq!(&bytes[510..512], &[0x55, 0xAA]);
        assert_eq!(bytes[446 + 4], 0xEE);
        let total = bytes.len() as u64 / SECTOR;
        for (lba, primary) in [(1u64, true), (total - 1, false)] {
            let h = &bytes[(lba * SECTOR) as usize..((lba + 1) * SECTOR) as usize];
            assert_eq!(&h[..8], b"EFI PART");
            let mut copy = h[..92].to_vec();
            copy[16..20].fill(0);
            assert_eq!(crc32(&copy).to_le_bytes(), h[16..20], "header crc");
            let entries_lba = u64::from_le_bytes(h[72..80].try_into().unwrap());
            assert_eq!(
                entries_lba,
                if primary {
                    2
                } else {
                    total - 1 - ENTRY_SECTORS
                }
            );
            let start = (entries_lba * SECTOR) as usize;
            let entries = &bytes[start..start + (ENTRIES * ENTRY_SIZE) as usize];
            assert_eq!(crc32(entries).to_le_bytes(), h[88..92], "entries crc");
            assert_eq!(&entries[..16], &PartitionType::EfiSystem.guid());
        }
        let files = read_fat_image(&img).unwrap();
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "EFI/BOOT/BOOTx64.efi",
                "EFI/OC/Kexts/Lilu.kext/Contents/Info.plist",
                "EFI/OC/config.plist"
            ]
        );
        assert_eq!(files[0].1, b"boot");
    }

    #[test]
    fn a_too_small_image_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let err = write_fat_image(
            &tmp.path().join("s.img"),
            8 << 20,
            PartitionType::BasicData,
            "X",
            |_| Ok(()),
        );
        assert!(err.is_err());
    }
}
