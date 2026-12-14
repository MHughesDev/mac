//! The QEMU version, and what depends on it.
//!
//! QMP runs on a Unix-domain socket on every host. On Windows that needs QEMU 7.1 or newer, the first release whose
//! `-qmp unix:` works there (AF_UNIX sockets). Older QEMUs would leave only a loopback TCP port, which the emulator
//! does not use: any program or user on the machine could connect to it and run QMP commands. So on Windows the
//! backend refuses to start such a QEMU, with an error that says what to install.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct QemuVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

/// The first QEMU whose Windows build can listen for QMP on a Unix-domain socket.
pub const WINDOWS_UNIX_QMP: QemuVersion = QemuVersion {
    major: 7,
    minor: 1,
    patch: 0,
};

impl std::fmt::Display for QemuVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Parses the first line of `qemu-system-x86_64 --version`: `QEMU emulator version 8.2.2 (Debian ...)`.
pub fn parse_version(output: &str) -> Option<QemuVersion> {
    let rest = output.lines().next()?.split("version ").nth(1)?;
    let token = rest.split(|c: char| c.is_whitespace() || c == '(').next()?;
    let mut parts = token.split('.').map(|p| {
        p.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<u32>()
            .ok()
    });
    Some(QemuVersion {
        major: parts.next()??,
        minor: parts.next().flatten().unwrap_or(0),
        patch: parts.next().flatten().unwrap_or(0),
    })
}

/// Runs `qemu --version`.
pub fn query(qemu: &Path) -> Option<QemuVersion> {
    let mut cmd = Command::new(qemu);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    super::process::hide_console(&mut cmd);
    let out = cmd.output().ok()?;
    parse_version(&String::from_utf8_lossy(&out.stdout))
}

/// Whether this QEMU can serve QMP on a Unix-domain socket on this host. Only Windows can say no.
///
/// `windows` is a parameter so the rule is tested on every host; callers pass `cfg!(windows)`.
pub fn check_unix_qmp(version: Option<QemuVersion>, windows: bool) -> Result<()> {
    if !windows {
        return Ok(());
    }
    match version {
        Some(v) if v >= WINDOWS_UNIX_QMP => Ok(()),
        Some(v) => Err(Error::backend(
            "qemu",
            format!(
                "QEMU {v} is too old on Windows: QMP needs a Unix-domain socket (`-qmp unix:`), which \
                 QEMU {WINDOWS_UNIX_QMP} and later support. Install a newer QEMU from qemu.org; the \
                 emulator does not fall back to a TCP port"
            ),
        )),
        None => Err(Error::backend(
            "qemu",
            format!(
                "could not read QEMU's version (`qemu-system-x86_64 --version`); on Windows the emulator \
                 needs QEMU {WINDOWS_UNIX_QMP} or later for QMP on a Unix-domain socket"
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(major: u32, minor: u32, patch: u32) -> QemuVersion {
        QemuVersion {
            major,
            minor,
            patch,
        }
    }

    #[test]
    fn versions_are_parsed() {
        for (text, want) in [
            (
                "QEMU emulator version 8.2.2 (Debian 1:8.2.2+ds-0ubuntu1)\nCopyright",
                v(8, 2, 2),
            ),
            ("QEMU emulator version 7.1.0\n", v(7, 1, 0)),
            (
                "QEMU emulator version 9.0.50 (v9.0.0-1234-gabc)\n",
                v(9, 0, 50),
            ),
            ("QEMU emulator version 10.1\n", v(10, 1, 0)),
            ("QEMU emulator version 8.1.0-rc2\n", v(8, 1, 0)),
        ] {
            assert_eq!(parse_version(text), Some(want), "{text}");
        }
        assert_eq!(parse_version("not qemu"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn windows_needs_qemu_7_1() {
        assert!(check_unix_qmp(Some(v(7, 1, 0)), true).is_ok());
        assert!(check_unix_qmp(Some(v(8, 2, 2)), true).is_ok());
        assert!(check_unix_qmp(Some(v(10, 0, 0)), true).is_ok());
        for old in [v(7, 0, 0), v(7, 0, 9), v(6, 2, 0), v(2, 12, 0)] {
            let err = check_unix_qmp(Some(old), true).unwrap_err().to_string();
            assert!(err.contains(&format!("QEMU {old} is too old")), "{err}");
            assert!(err.contains("7.1.0") && err.contains("TCP"), "{err}");
        }
        let err = check_unix_qmp(None, true).unwrap_err().to_string();
        assert!(err.contains("7.1.0"), "{err}");
    }

    #[test]
    fn other_hosts_are_never_refused() {
        assert!(check_unix_qmp(Some(v(2, 0, 0)), false).is_ok());
        assert!(check_unix_qmp(None, false).is_ok());
    }
}
