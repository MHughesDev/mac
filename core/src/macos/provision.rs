//! The provisioning disk: how the guest agent and the device's token get into the guest.
//!
//! The emulator cannot write into a macOS guest's disk, so it gives the guest a second, small disk (a FAT32 volume
//! named `DEVICELAB`, as a qcow2 file) that holds:
//!
//! | File | What |
//! | --- | --- |
//! | `DeviceLabGuestAgent.pkg` | the guest agent's installer package (when the emulator has one) |
//! | `guest-token` | the device's token, from the device record |
//! | `guest-dialout` | `host:port` the agent dials out to (`10.0.2.100:7070`, QEMU's `guestfwd` address; see below) |
//! | `install-agent.sh`, `install-agent.command` | the **manual fallback**: run it in the guest |
//! | `stage-for-first-boot.sh`, `first-boot.sh`, `dev.devicelab.firstboot.plist` | the **auto-install path** |
//! | `README.txt` | the two paths in words |
//!
//! ## The auto-install path
//!
//! macOS has no hook that runs a file from an attached disk, so the closest to automatic is: while the installer is
//! still running (after "Installing macOS" and before the restart), open Terminal from the installer's Utilities
//! menu and run `sh /Volumes/DEVICELAB/stage-for-first-boot.sh`. It copies the package, the token and a launch
//! daemon onto the new system; at the first boot the daemon installs the package, puts the token at
//! `/Library/Application Support/DeviceLab/guest-token` (root, mode 0600) and removes itself. One command typed on
//! DeviceLab's screen (or by the person) and no click after that. Driving that command through the screen
//! automatically is the automation goal (see `docs/macos-setup.md`).
//!
//! ## The manual fallback
//!
//! After the first start, double-click `install-agent.command` on the `DEVICELAB` volume (or run
//! `sudo sh /Volumes/DEVICELAB/install-agent.sh`). It does what the launch daemon does.
//!
//! ## How the agent reaches DeviceLab
//!
//! A macOS guest under QEMU has no vsock or virtio-serial driver, so the agent does not listen: it dials out over
//! the guest's own network (vmxnet3) to `guest-dialout`'s address. QEMU's user-mode network answers for that address
//! and relays the connection to the emulator (`machine::GUEST_FWD_ADDR`). The scripts put `guest-dialout` next to the
//! token in `/Library/Application Support/DeviceLab/`. It is not a secret; the token is, and goes in its own file.
//!
//! The token comes from the device record. It is written only to this disk, which the emulator deletes when setup
//! is done; it is never logged or put in an error message. The disk is the only place it exists outside the record.

use std::fs;
use std::path::Path;

use super::diskimage::{self, PartitionType};
use super::secret::Secret;
use crate::backend::qemu::img::QemuImg;
use crate::backend::qemu::machine::{GUEST_FWD_ADDR, GUEST_FWD_PORT};
use crate::error::{Error, Result};

/// The volume name the guest sees.
pub const VOLUME_LABEL: &str = "DEVICELAB";
pub const PKG_FILE: &str = "DeviceLabGuestAgent.pkg";
pub const TOKEN_FILE: &str = "guest-token";
pub const DIALOUT_FILE: &str = "guest-dialout";

const INSTALL_SH: &str = include_str!("../../data/guest/install-agent.sh");
const INSTALL_COMMAND: &str = include_str!("../../data/guest/install-agent.command");
const STAGE_SH: &str = include_str!("../../data/guest/stage-for-first-boot.sh");
const FIRST_BOOT_SH: &str = include_str!("../../data/guest/first-boot.sh");
const FIRST_BOOT_PLIST: &str = include_str!("../../data/guest/dev.devicelab.firstboot.plist");

const MIN_BYTES: u64 = 64 << 20;

fn readme(pkg: bool) -> String {
    let pkg_note = if pkg {
        ""
    } else {
        "\nNOTE: this disk has no DeviceLabGuestAgent.pkg (the emulator was not given one), so only the token is\nstaged. Install the agent package yourself, then run the steps below again.\n"
    };
    format!(
        "DeviceLab guest agent provisioning disk\n\
         =======================================\n\
         {pkg_note}\n\
         Automatic (during the macOS installation)\n\
         -----------------------------------------\n\
         After \"Installing macOS\" finishes and before the restart, open Utilities > Terminal and run:\n\
         \n\
             sh /Volumes/DEVICELAB/stage-for-first-boot.sh\n\
         \n\
         The agent installs itself at the first boot.\n\
         \n\
         Manual (after macOS has started)\n\
         --------------------------------\n\
         Double-click install-agent.command on this volume, or run in Terminal:\n\
         \n\
             sudo sh /Volumes/DEVICELAB/install-agent.sh\n"
    )
}

/// The files of the provisioning disk.
pub fn files(token: &Secret, agent_pkg: Option<&Path>) -> Result<Vec<(String, Vec<u8>)>> {
    let mut out: Vec<(String, Vec<u8>)> = vec![
        (
            "README.txt".into(),
            readme(agent_pkg.is_some()).into_bytes(),
        ),
        (
            TOKEN_FILE.into(),
            format!("{}\n", token.expose()).into_bytes(),
        ),
        (
            DIALOUT_FILE.into(),
            format!("{GUEST_FWD_ADDR}:{GUEST_FWD_PORT}\n").into_bytes(),
        ),
        ("install-agent.sh".into(), INSTALL_SH.as_bytes().to_vec()),
        (
            "install-agent.command".into(),
            INSTALL_COMMAND.as_bytes().to_vec(),
        ),
        (
            "stage-for-first-boot.sh".into(),
            STAGE_SH.as_bytes().to_vec(),
        ),
        ("first-boot.sh".into(), FIRST_BOOT_SH.as_bytes().to_vec()),
        (
            "dev.devicelab.firstboot.plist".into(),
            FIRST_BOOT_PLIST.as_bytes().to_vec(),
        ),
    ];
    if let Some(pkg) = agent_pkg {
        let bytes = fs::read(pkg).map_err(|e| Error::io(pkg, e))?;
        out.push((PKG_FILE.into(), bytes));
    }
    Ok(out)
}

/// Builds the provisioning disk as a qcow2 file at `out`. Returns whether the agent package is on it.
pub fn build_disk(
    token: &Secret,
    agent_pkg: Option<&Path>,
    img: &QemuImg,
    out: &Path,
) -> Result<bool> {
    let files = files(token, agent_pkg)?;
    let payload: u64 = files.iter().map(|(_, b)| b.len() as u64).sum();
    // Room for the files and FAT overhead, rounded up to whole MiB.
    let size = (MIN_BYTES.max(payload * 2 + (34 << 20))).div_ceil(1 << 20) << 20;
    let raw = out.with_extension("raw.tmp");
    let built =
        diskimage::write_fat_image(&raw, size, PartitionType::BasicData, VOLUME_LABEL, |root| {
            for (path, bytes) in &files {
                diskimage::write_file(root, path, bytes)?;
            }
            Ok(())
        });
    let result = built.and_then(|()| {
        if out.exists() {
            fs::remove_file(out).map_err(|e| Error::io(out, e))?;
        }
        img.convert_raw_to_qcow2(&raw, out)
    });
    let _ = fs::remove_file(&raw);
    result.map(|()| agent_pkg.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_holds_the_token_the_scripts_and_the_package() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path().join("agent.pkg");
        fs::write(&pkg, b"PKG-BYTES").unwrap();
        let token = Secret::new("t0ken-for-a-test");
        let list = files(&token, Some(&pkg)).unwrap();
        let get = |n: &str| list.iter().find(|(p, _)| p == n).map(|(_, b)| b.clone());
        assert_eq!(get(PKG_FILE).unwrap(), b"PKG-BYTES");
        assert_eq!(get(TOKEN_FILE).unwrap(), b"t0ken-for-a-test\n");
        assert_eq!(get(DIALOUT_FILE).unwrap(), b"10.0.2.100:7070\n");
        for f in [
            "install-agent.sh",
            "install-agent.command",
            "stage-for-first-boot.sh",
            "first-boot.sh",
            "dev.devicelab.firstboot.plist",
            "README.txt",
        ] {
            assert!(get(f).is_some(), "{f}");
        }
        // The token is in exactly one file.
        let with_token: Vec<&str> = list
            .iter()
            .filter(|(_, b)| String::from_utf8_lossy(b).contains("t0ken-for-a-test"))
            .map(|(p, _)| p.as_str())
            .collect();
        assert_eq!(with_token, [TOKEN_FILE]);
        let readme = String::from_utf8(get("README.txt").unwrap()).unwrap();
        assert!(!readme.contains("has no DeviceLabGuestAgent.pkg"));
        let none = files(&token, None).unwrap();
        assert!(none.iter().all(|(p, _)| p != PKG_FILE));
        let readme = none.iter().find(|(p, _)| p == "README.txt").unwrap();
        assert!(String::from_utf8_lossy(&readme.1).contains("no DeviceLabGuestAgent.pkg"));
    }

    #[test]
    fn the_scripts_are_valid_shell_and_agree_on_the_paths() {
        for (name, src) in [
            ("install-agent.sh", INSTALL_SH),
            ("install-agent.command", INSTALL_COMMAND),
            ("stage-for-first-boot.sh", STAGE_SH),
            ("first-boot.sh", FIRST_BOOT_SH),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let p = tmp.path().join(name);
            fs::write(&p, src).unwrap();
            // `sh -n` parses without running. Skipped where there is no sh (Windows).
            if let Ok(out) = std::process::Command::new("sh").arg("-n").arg(&p).output() {
                assert!(
                    out.status.success(),
                    "{name}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
        // The token's home is the one the agent reads (agent/README.md).
        for src in [INSTALL_SH, FIRST_BOOT_SH] {
            assert!(src.contains("/Library/Application Support/DeviceLab"));
            assert!(src.contains("0600"));
            assert!(src.contains("guest-dialout"));
        }
        // The launch daemon runs the script the stage script copies, from where it copies it.
        assert!(FIRST_BOOT_PLIST.contains("/Library/DeviceLab/first-boot.sh"));
        assert!(STAGE_SH.contains("$vol/Library/DeviceLab"));
        assert!(FIRST_BOOT_SH.contains("STAGE=/Library/DeviceLab"));
    }
}
