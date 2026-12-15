//! `qemu-img`: making, growing, inspecting and snapshotting qcow2 files.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::error::{Error, Result};

/// What `qemu-img info --output=json` says about an image (the parts the backend uses).
#[derive(Clone, Debug, Deserialize)]
pub struct ImageInfo {
    #[serde(rename = "virtual-size")]
    pub virtual_size: u64,
    pub format: String,
    /// Bytes the file occupies on the host (a sparse file's allocated size).
    #[serde(rename = "actual-size", default)]
    pub actual_size: u64,
    #[serde(default)]
    pub snapshots: Vec<ImageSnapshot>,
    /// The file this image is an overlay on, when it is one.
    #[serde(rename = "backing-filename", default)]
    pub backing_filename: Option<String>,
}

/// One internal snapshot of a qcow2 file.
#[derive(Clone, Debug, Deserialize)]
pub struct ImageSnapshot {
    pub name: String,
    #[serde(rename = "vm-state-size", default)]
    pub vm_state_size: u64,
    #[serde(rename = "date-sec", default)]
    pub date_sec: u64,
}

impl ImageInfo {
    pub fn snapshot(&self, name: &str) -> Option<&ImageSnapshot> {
        self.snapshots.iter().find(|s| s.name == name)
    }
}

/// The `qemu-img` program.
#[derive(Clone, Debug)]
pub struct QemuImg {
    pub path: PathBuf,
}

impl QemuImg {
    fn run<I, S>(&self, args: I) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<_> = args
            .into_iter()
            .map(|a| a.as_ref().to_os_string())
            .collect();
        let mut cmd = Command::new(&self.path);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        super::process::hide_console(&mut cmd);
        let out = cmd
            .output()
            .map_err(|e| Error::backend("qemu", format!("{}: {e}", self.path.display())))?;
        if !out.status.success() {
            let what = args
                .first()
                .map(|a| a.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Err(Error::backend(
                "qemu",
                format!(
                    "qemu-img {what} failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// A new qcow2 file of `size` bytes, optionally on top of a backing image of the given format.
    pub fn create(&self, file: &Path, size: u64, backing: Option<(&Path, &str)>) -> Result<()> {
        let mut args: Vec<&OsStr> = vec![
            "create".as_ref(),
            "-q".as_ref(),
            "-f".as_ref(),
            "qcow2".as_ref(),
        ];
        if let Some((path, format)) = backing {
            args.extend::<[&OsStr; 4]>([
                "-b".as_ref(),
                path.as_os_str(),
                "-F".as_ref(),
                format.as_ref(),
            ]);
        }
        let size = size.to_string();
        args.push(file.as_os_str());
        args.push(size.as_ref());
        self.run(args).map(drop)
    }

    /// A qcow2 copy of a raw file.
    pub fn convert_raw_to_qcow2(&self, src: &Path, dst: &Path) -> Result<()> {
        let args: [&OsStr; 7] = [
            "convert".as_ref(),
            "-f".as_ref(),
            "raw".as_ref(),
            "-O".as_ref(),
            "qcow2".as_ref(),
            src.as_os_str(),
            dst.as_os_str(),
        ];
        self.run(args).map(drop)
    }

    /// Converts a macOS recovery `.dmg` to a qcow2 image (QEMU reads the DMG's partitions as one disk).
    pub fn convert_dmg_to_qcow2(&self, src: &Path, dst: &Path) -> Result<()> {
        let args: [&OsStr; 7] = [
            "convert".as_ref(),
            "-f".as_ref(),
            "dmg".as_ref(),
            "-O".as_ref(),
            "qcow2".as_ref(),
            src.as_os_str(),
            dst.as_os_str(),
        ];
        self.run(args).map(drop).map_err(|e| {
            Error::backend(
                "qemu",
                format!(
                    "{e}; QEMU could not read the recovery image. Its DMG reader needs a QEMU built with DMG \
                     support (zlib and bzip2; lzfse-compressed images need the optional dmg-lzfse module); \
                     convert the .dmg with `dmg2img` and give the device the result as a disk image instead"
                ),
            )
        })
    }

    /// A full, independent qcow2 copy of a qcow2 file: no backing file (an overlay's chain is flattened into the
    /// copy) and no internal snapshots (`convert` leaves them behind unless given `-l`). `progress` gets the
    /// fraction done (0 to 1) as `-p` reports it.
    pub fn convert_qcow2_copy(&self, src: &Path, dst: &Path, progress: &dyn Fn(f64)) -> Result<()> {
        let mut cmd = Command::new(&self.path);
        cmd.args(["convert", "-p", "-f", "qcow2", "-O", "qcow2"])
            .arg(src)
            .arg(dst)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        super::process::hide_console(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::backend("qemu", format!("{}: {e}", self.path.display())))?;
        let mut stderr = child.stderr.take();
        let err_reader = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(e) = stderr.as_mut() {
                let _ = std::io::Read::read_to_string(e, &mut text);
            }
            text
        });
        if let Some(mut out) = child.stdout.take() {
            // `-p` rewrites one line with carriage returns: `    (12.34/100%)`.
            let mut line = Vec::new();
            let mut buf = [0u8; 256];
            while let Ok(n) = std::io::Read::read(&mut out, &mut buf) {
                if n == 0 {
                    break;
                }
                for &b in &buf[..n] {
                    if b == b'\r' || b == b'\n' {
                        if let Some(f) = parse_progress(&String::from_utf8_lossy(&line)) {
                            progress(f);
                        }
                        line.clear();
                    } else {
                        line.push(b);
                    }
                }
            }
        }
        let status = child
            .wait()
            .map_err(|e| Error::backend("qemu", format!("{}: {e}", self.path.display())))?;
        let stderr = err_reader.join().unwrap_or_default();
        if !status.success() {
            return Err(Error::backend(
                "qemu",
                format!("qemu-img convert failed: {}", stderr.trim()),
            ));
        }
        Ok(())
    }

    /// What the image is. `format`: the format to assume (`None` lets qemu-img probe, only for images the person
    /// chose). `-U` lets it read an image a running QEMU holds.
    pub fn info(&self, file: &Path, format: Option<&str>) -> Result<ImageInfo> {
        let mut args: Vec<&OsStr> = vec!["info".as_ref(), "-U".as_ref(), "--output=json".as_ref()];
        if let Some(f) = format {
            args.extend::<[&OsStr; 2]>(["-f".as_ref(), f.as_ref()]);
        }
        args.push(file.as_os_str());
        let out = self.run(args)?;
        serde_json::from_str(&out)
            .map_err(|e| Error::backend("qemu", format!("qemu-img info {}: {e}", file.display())))
    }

    /// Grows a qcow2 file to `size` bytes (never shrinks: qemu-img refuses without `--shrink`).
    pub fn resize(&self, file: &Path, size: u64) -> Result<()> {
        let size = size.to_string();
        let args: [&OsStr; 6] = [
            "resize".as_ref(),
            "-q".as_ref(),
            "-f".as_ref(),
            "qcow2".as_ref(),
            file.as_os_str(),
            size.as_ref(),
        ];
        self.run(args).map(drop)
    }

    /// An offline snapshot operation on a qcow2 file that no QEMU has open: `-c` create, `-a` apply, `-d` delete.
    pub fn snapshot(&self, op: SnapshotOp, name: &str, file: &Path) -> Result<()> {
        // `qemu-img snapshot` takes no -f; it only ever sees the device's own qcow2 files.
        let args: [&OsStr; 4] = [
            "snapshot".as_ref(),
            op.flag().as_ref(),
            name.as_ref(),
            file.as_os_str(),
        ];
        self.run(args).map(drop)
    }
}

/// The fraction in a `qemu-img -p` line (`    (12.34/100%)`), 0 to 1.
fn parse_progress(line: &str) -> Option<f64> {
    let inner = line.trim().strip_prefix('(')?.strip_suffix("/100%)")?;
    let percent: f64 = inner.parse().ok()?;
    Some((percent / 100.0).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines_parse() {
        assert_eq!(parse_progress("    (12.50/100%)"), Some(0.125));
        assert_eq!(parse_progress("(100.00/100%)"), Some(1.0));
        assert_eq!(parse_progress("something else"), None);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotOp {
    Create,
    Apply,
    Delete,
}

impl SnapshotOp {
    fn flag(self) -> &'static str {
        match self {
            SnapshotOp::Create => "-c",
            SnapshotOp::Apply => "-a",
            SnapshotOp::Delete => "-d",
        }
    }
}
