//! Disk-file utilities: how much room there is, and copying a disk file with progress (an APFS clone where the
//! file system has them).
//!
//! The QEMU backend copies its qcow2 disks with `qemu-img convert` (see `backend::qemu::img`); what is here
//! serves any backend whose disk is a plain file (the Virtualization framework's raw image, MAC-E7) and the
//! free-space check both use.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use crate::error::{Error, Result};

/// How a file was copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyKind {
    /// An APFS clone (`clonefile(2)`): instant, and the two files share blocks until one of them changes.
    Clone,
    /// Every byte was read and written.
    Copy,
}

/// The bytes free for a new file under `path` (the nearest directory that exists, when `path` does not yet).
pub fn free_space(path: &Path) -> Result<u64> {
    let mut at = path;
    while !at.exists() {
        match at.parent() {
            Some(p) if !p.as_os_str().is_empty() => at = p,
            _ => {
                at = Path::new(".");
                break;
            }
        }
    }
    fs4::available_space(at).map_err(|e| Error::io(at, e))
}

/// Refuses with [`Error::InsufficientSpace`] when the drive holding `path` has less than `needed` bytes free.
pub fn ensure_space(path: &Path, needed: u64) -> Result<()> {
    check_space(path, needed, free_space(path)?)
}

/// [`ensure_space`] with the free bytes given (the comparison and the message, apart from the drive).
pub(crate) fn check_space(path: &Path, needed: u64, available: u64) -> Result<()> {
    if available < needed {
        return Err(Error::InsufficientSpace {
            path: path.to_path_buf(),
            needed,
            available,
        });
    }
    Ok(())
}

/// Copies `src` to the new file `dst`, by APFS clone when that works and otherwise byte by byte, reporting the
/// fraction done (0 to 1) as it goes. The plain copy first checks that there is room. A failure leaves no `dst`.
pub fn clone_or_copy(src: &Path, dst: &Path, progress: &dyn Fn(f64)) -> Result<CopyKind> {
    #[cfg(target_os = "macos")]
    if clone_file(src, dst).is_ok() {
        progress(1.0);
        return Ok(CopyKind::Clone);
    }
    let len = fs::metadata(src).map_err(|e| Error::io(src, e))?.len();
    if let Some(dir) = dst.parent() {
        ensure_space(dir, len)?;
    }
    copy_with_progress(src, dst, progress)?;
    Ok(CopyKind::Copy)
}

/// `clonefile(2)`: a copy-on-write clone of `src` at the new path `dst`. Fails where the file system cannot
/// (not APFS, or `dst` on another volume) or `dst` exists.
#[cfg(target_os = "macos")]
pub fn clone_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int};
    use std::os::unix::ffi::OsStrExt;

    extern "C" {
        fn clonefile(src: *const c_char, dst: *const c_char, flags: u32) -> c_int;
    }
    let to_c = |p: &Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
    };
    let (src, dst) = (to_c(src)?, to_c(dst)?);
    // SAFETY: both are valid NUL-terminated paths that outlive the call; `clonefile` only reads them.
    if unsafe { clonefile(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// A byte-by-byte copy that reports its progress. A failure removes the partial `dst`.
pub fn copy_with_progress(src: &Path, dst: &Path, progress: &dyn Fn(f64)) -> Result<()> {
    let result = copy_inner(src, dst, progress);
    if result.is_err() {
        let _ = fs::remove_file(dst);
    }
    result
}

fn copy_inner(src: &Path, dst: &Path, progress: &dyn Fn(f64)) -> Result<()> {
    let mut input = fs::File::open(src).map_err(|e| Error::io(src, e))?;
    let total = input.metadata().map_err(|e| Error::io(src, e))?.len();
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| Error::io(dst, e))?;
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    progress(0.0);
    loop {
        let n = input.read(&mut buf).map_err(|e| Error::io(src, e))?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n]).map_err(|e| Error::io(dst, e))?;
        done += n as u64;
        progress(if total == 0 {
            1.0
        } else {
            (done as f64 / total as f64).min(1.0)
        });
    }
    output.sync_all().map_err(|e| Error::io(dst, e))?;
    progress(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn a_copy_reports_progress_and_matches() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("a.img"), dir.path().join("b.img"));
        let bytes: Vec<u8> = (0..(3 << 20) + 17).map(|i| (i % 251) as u8).collect();
        fs::write(&src, &bytes).unwrap();
        let seen = RefCell::new(Vec::new());
        let kind = clone_or_copy(&src, &dst, &|f| seen.borrow_mut().push(f)).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), bytes);
        let seen = seen.into_inner();
        assert_eq!(seen.last(), Some(&1.0));
        assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
        if kind == CopyKind::Copy {
            assert!(seen.len() >= 4, "{seen:?}");
        }
    }

    #[test]
    fn a_failed_copy_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("b.img");
        assert!(copy_with_progress(&dir.path().join("missing"), &dst, &|_| {}).is_err());
        assert!(!dst.exists());
        // An existing destination is never overwritten (and so never removed on failure either).
        fs::write(&dst, b"keep").unwrap();
        fs::write(dir.path().join("a"), b"x").unwrap();
        assert!(copy_with_progress(&dir.path().join("a"), &dst, &|_| {}).is_err());
    }

    #[test]
    fn space_is_checked_against_what_is_free() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_space(&dir.path().join("not/yet/there")).unwrap() > 0);
        ensure_space(dir.path(), 1).unwrap();
        let err = ensure_space(dir.path(), u64::MAX).unwrap_err();
        assert!(matches!(err, Error::InsufficientSpace { .. }), "{err}");
        let msg = check_space(dir.path(), 5 << 30, 1 << 30)
            .unwrap_err()
            .to_string();
        assert!(msg.contains("5.0 GiB") && msg.contains("1.0 GiB"), "{msg}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn clonefile_clones_or_the_copy_takes_over() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("a.img"), dir.path().join("b.img"));
        fs::write(&src, vec![7u8; 1 << 20]).unwrap();
        // A second clone onto an existing file must fail, never overwrite.
        let kind = clone_or_copy(&src, &dst, &|_| {}).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), fs::read(&src).unwrap());
        assert!(clone_file(&src, &dst).is_err());
        // Whichever way it went, the two files are independent.
        fs::write(&dst, b"changed").unwrap();
        assert_eq!(fs::read(&src).unwrap().len(), 1 << 20, "{kind:?}");
    }
}
