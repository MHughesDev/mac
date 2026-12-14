//! Where the QEMU programs and the UEFI firmware are, and how long to wait for things.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::accel::Accelerator;
use crate::error::{Error, Result};

/// Overrides the directory the QEMU programs are taken from. Without it they are looked up on `PATH`.
pub const QEMU_DIR_ENV: &str = "MACOS_EMULATOR_QEMU_DIR";
/// Overrides the UEFI firmware code (read-only, for example OVMF's `OVMF_CODE_4M.fd`).
pub const FIRMWARE_CODE_ENV: &str = "MACOS_EMULATOR_FIRMWARE_CODE";
/// Overrides the template the firmware variables of each new device are copied from (for example `OVMF_VARS_4M.fd`).
pub const FIRMWARE_VARS_ENV: &str = "MACOS_EMULATOR_FIRMWARE_VARS";
/// Forces an accelerator: `kvm`, `whpx`, `hvf` or `tcg`.
pub const ACCEL_ENV: &str = "MACOS_EMULATOR_ACCEL";
/// Overrides the `-cpu` value.
pub const CPU_ENV: &str = "MACOS_EMULATOR_QEMU_CPU";

/// The QEMU system emulator's program name.
pub const QEMU_SYSTEM: &str = "qemu-system-x86_64";
/// The disk tool's program name.
pub const QEMU_IMG: &str = "qemu-img";

/// How QMP, QEMU's control channel, is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QmpTransport {
    /// A Unix socket in the device's directory (Linux and macOS).
    Unix,
    /// A random loopback TCP port (Windows, where Unix sockets are awkward).
    Tcp,
}

impl QmpTransport {
    /// Unix sockets on Linux and macOS, loopback TCP on Windows.
    pub fn for_host() -> Self {
        if cfg!(unix) {
            QmpTransport::Unix
        } else {
            QmpTransport::Tcp
        }
    }
}

/// UEFI firmware: the code (read-only, shared) and the template of each device's variables store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Firmware {
    pub code: PathBuf,
    pub vars_template: PathBuf,
}

/// Everything the QEMU backend can be told.
#[derive(Clone, Debug)]
pub struct QemuConfig {
    /// Take the QEMU programs from this directory only. `None`: look them up on `PATH`.
    pub qemu_dir: Option<PathBuf>,
    /// The UEFI firmware. `None`: look in the usual places (see [`Firmware::search`]).
    pub firmware: Option<Firmware>,
    /// Use this accelerator instead of detecting one.
    pub accel: Option<Accelerator>,
    /// The `-cpu` value. `None`: the backend's choice for the accelerator (see `machine::cpu_model`).
    pub cpu: Option<String>,
    /// How QMP is reached.
    pub qmp: QmpTransport,
    /// How long QEMU has to open QMP after it is started.
    pub start_timeout: Duration,
    /// How long the guest has to power off after the ACPI power button, before the backend asks QEMU to quit.
    pub powerdown_timeout: Duration,
    /// How long QEMU has to exit after `quit`, before it is killed.
    pub quit_timeout: Duration,
    /// How long one QMP command may take (a snapshot of a large VM can take minutes).
    pub command_timeout: Duration,
}

impl Default for QemuConfig {
    fn default() -> Self {
        QemuConfig {
            qemu_dir: None,
            firmware: None,
            accel: None,
            cpu: None,
            qmp: QmpTransport::for_host(),
            start_timeout: Duration::from_secs(30),
            powerdown_timeout: Duration::from_secs(60),
            quit_timeout: Duration::from_secs(10),
            command_timeout: Duration::from_secs(900),
        }
    }
}

impl QemuConfig {
    /// The defaults, with the `MACOS_EMULATOR_*` environment overrides applied. An unknown accelerator name in
    /// [`ACCEL_ENV`] is ignored (detection runs instead).
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let mut cfg = QemuConfig {
            qemu_dir: var(QEMU_DIR_ENV).map(PathBuf::from),
            accel: var(ACCEL_ENV).and_then(|v| v.to_str().and_then(Accelerator::parse)),
            cpu: var(CPU_ENV).and_then(|v| v.into_string().ok()),
            ..Default::default()
        };
        if let (Some(code), Some(vars)) = (var(FIRMWARE_CODE_ENV), var(FIRMWARE_VARS_ENV)) {
            cfg.firmware = Some(Firmware {
                code: code.into(),
                vars_template: vars.into(),
            });
        }
        cfg
    }

    /// The path of a QEMU program, or [`Error::MissingTool`] saying where it looked.
    pub fn tool(&self, name: &str) -> Result<PathBuf> {
        let file = exe_name(name);
        match &self.qemu_dir {
            Some(dir) => {
                let path = dir.join(&file);
                if path.is_file() {
                    Ok(path)
                } else {
                    Err(Error::MissingTool {
                        tool: name.to_string(),
                        hint: format!(
                            "{} does not exist; install QEMU there or change the configured QEMU directory",
                            path.display()
                        ),
                    })
                }
            }
            None => find_on_path(&file).ok_or_else(|| Error::MissingTool {
                tool: name.to_string(),
                hint: format!(
                    "it is not on PATH; install QEMU (for example `apt install qemu-system-x86 qemu-utils`, \
                     `brew install qemu` or the QEMU installer for Windows) or set {QEMU_DIR_ENV} to the \
                     directory that holds it"
                ),
            }),
        }
    }

    /// The firmware to use: the configured one, or the first found in the usual places.
    pub fn firmware(&self) -> Result<Firmware> {
        if let Some(fw) = &self.firmware {
            for p in [&fw.code, &fw.vars_template] {
                if !p.is_file() {
                    return Err(Error::MissingTool {
                        tool: "UEFI firmware".into(),
                        hint: format!("{} does not exist", p.display()),
                    });
                }
            }
            return Ok(fw.clone());
        }
        let qemu_share = self
            .tool(QEMU_SYSTEM)
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        Firmware::search(qemu_share.as_deref()).ok_or_else(|| Error::MissingTool {
            tool: "UEFI firmware (OVMF)".into(),
            hint: format!(
                "none in the usual places; install OVMF (for example `apt install ovmf`) or set \
                 {FIRMWARE_CODE_ENV} and {FIRMWARE_VARS_ENV}"
            ),
        })
    }
}

impl Firmware {
    /// The first OVMF build found among the usual install locations: the Linux distributions' OVMF packages,
    /// and the `edk2-x86_64-code.fd` that QEMU's own Windows and Homebrew builds ship next to (or near) the binary.
    /// Secure-boot builds are skipped: they need SMM, and macOS does not boot with Microsoft's keys.
    pub fn search(qemu_bin_dir: Option<&Path>) -> Option<Firmware> {
        let mut candidates: Vec<(PathBuf, PathBuf)> = [
            (
                "/usr/share/OVMF/OVMF_CODE_4M.fd",
                "/usr/share/OVMF/OVMF_VARS_4M.fd",
            ),
            (
                "/usr/share/OVMF/OVMF_CODE.fd",
                "/usr/share/OVMF/OVMF_VARS.fd",
            ),
            (
                "/usr/share/edk2/x64/OVMF_CODE.4m.fd",
                "/usr/share/edk2/x64/OVMF_VARS.4m.fd",
            ),
            (
                "/usr/share/edk2/ovmf/OVMF_CODE.fd",
                "/usr/share/edk2/ovmf/OVMF_VARS.fd",
            ),
            (
                "/usr/share/qemu/ovmf-x86_64-code.bin",
                "/usr/share/qemu/ovmf-x86_64-vars.bin",
            ),
        ]
        .into_iter()
        .map(|(c, v)| (PathBuf::from(c), PathBuf::from(v)))
        .collect();
        let mut shares: Vec<PathBuf> = Vec::new();
        if let Some(bin) = qemu_bin_dir {
            // Windows installer: <dir>\\share; Homebrew and source builds: <prefix>/share/qemu.
            shares.push(bin.join("share"));
            if let Some(prefix) = bin.parent() {
                shares.push(prefix.join("share").join("qemu"));
            }
        }
        shares.push(PathBuf::from("/usr/local/share/qemu"));
        shares.push(PathBuf::from("/opt/homebrew/share/qemu"));
        shares.push(PathBuf::from("/usr/share/qemu"));
        for share in shares {
            candidates.push((
                share.join("edk2-x86_64-code.fd"),
                share.join("edk2-i386-vars.fd"),
            ));
        }
        candidates
            .into_iter()
            .find(|(c, v)| c.is_file() && v.is_file())
            .map(|(code, vars_template)| Firmware {
                code,
                vars_template,
            })
    }
}

/// `name` with the platform's executable suffix (`.exe` on Windows).
pub fn exe_name(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn find_on_path(file: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(file))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_directory_without_qemu_is_reported_clearly() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = QemuConfig {
            qemu_dir: Some(tmp.path().to_path_buf()),
            ..Default::default()
        };
        let err = cfg.tool(QEMU_IMG).unwrap_err();
        assert!(matches!(err, Error::MissingTool { .. }), "{err}");
        let msg = err.to_string();
        assert!(msg.starts_with("qemu-img was not found"), "{msg}");
        assert!(
            msg.contains(&tmp.path().display().to_string()),
            "names the directory: {msg}"
        );

        std::fs::write(tmp.path().join(exe_name(QEMU_IMG)), b"").unwrap();
        assert_eq!(
            cfg.tool(QEMU_IMG).unwrap(),
            tmp.path().join(exe_name(QEMU_IMG))
        );
    }

    #[test]
    fn configured_firmware_must_exist() {
        let cfg = QemuConfig {
            firmware: Some(Firmware {
                code: "/nonexistent/code.fd".into(),
                vars_template: "/nonexistent/vars.fd".into(),
            }),
            ..Default::default()
        };
        let msg = cfg.firmware().unwrap_err().to_string();
        assert!(msg.contains("/nonexistent/code.fd"), "{msg}");
    }

    #[test]
    fn firmware_is_found_next_to_a_windows_style_qemu() {
        let tmp = tempfile::tempdir().unwrap();
        let share = tmp.path().join("share");
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("edk2-x86_64-code.fd"), b"c").unwrap();
        std::fs::write(share.join("edk2-i386-vars.fd"), b"v").unwrap();
        let fw = Firmware::search(Some(tmp.path())).unwrap();
        // A host OVMF package, when installed, comes first; otherwise the one next to QEMU.
        assert!(fw.code.is_file() && fw.vars_template.is_file());
    }
}
