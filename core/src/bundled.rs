//! The QEMU that the installers carry (MAC-E6).
//!
//! The installers put QEMU (the `qemu-system-x86_64` and `qemu-img` programs, their libraries and the UEFI firmware)
//! in a `qemu` folder next to the app, in the place each platform's bundle keeps resources:
//!
//! | Host | Where `qemu` is, relative to the folder of the running program |
//! |---|---|
//! | Windows | `qemu` beside the `.exe` files (the programs and DLLs are directly in it) |
//! | Linux (deb, AppImage) | `../lib/<product>/qemu/bin` (`/usr/lib/macOS Emulator/qemu/bin`) |
//! | macOS | `../Resources/qemu/bin` (inside the `.app`) |
//!
//! The guest agent package (`devicelab-guest-agent-<version>-macos-universal.pkg`) is carried the same way, in an
//! `agent` folder beside `qemu`. [`use_bundled_resources`] points both at what the installation carries, and the
//! agent lookup then reads, in order: `MACOS_EMULATOR_AGENT_PKG` (set by the person, or here), then the data
//! directory's `cache/agent/*.pkg`.
//!
//! [`use_bundled_qemu`] points the QEMU backend at it with `MACOS_EMULATOR_QEMU_DIR`, unless the person already set
//! that variable. A QEMU on `PATH` stays the fallback when this build carries none (a developer build, or Apple
//! silicon, which does not use QEMU).

use std::path::{Path, PathBuf};

use crate::backend::qemu::config::{exe_name, QEMU_DIR_ENV, QEMU_SYSTEM};

/// The variable the macOS guest setup reads the agent package path from (also set by [`use_bundled_resources`]).
pub const AGENT_PKG_ENV: &str = "MACOS_EMULATOR_AGENT_PKG";

/// Folder names the Linux bundle may use under `lib`.
const LINUX_RESOURCE_DIRS: [&str; 3] = ["macOS Emulator", "macos-emulator-app", "macos-emulator"];

/// The folder with the bundled QEMU programs, for a program that lives in `exe_dir`.
pub fn locate_in(exe_dir: &Path) -> Option<PathBuf> {
    let mut candidates = vec![exe_dir.join("qemu"), exe_dir.join("qemu").join("bin")];
    if let Some(prefix) = exe_dir.parent() {
        candidates.push(prefix.join("Resources").join("qemu").join("bin"));
        for product in LINUX_RESOURCE_DIRS {
            let base = prefix.join("lib").join(product).join("qemu");
            candidates.push(base.join("bin"));
            candidates.push(base);
        }
    }
    candidates
        .into_iter()
        .find(|dir| dir.join(exe_name(QEMU_SYSTEM)).is_file())
}

/// The folder with the QEMU that came with this installation, if there is one.
pub fn bundled_qemu_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // `current_exe` resolves symlinks on Linux, so `/usr/bin/macos-emulator` finds `/usr/lib/...`.
    locate_in(exe.parent()?)
}

/// Makes the QEMU backend use the bundled QEMU, unless `MACOS_EMULATOR_QEMU_DIR` is already set. Call it once,
/// before any other thread starts (it sets an environment variable). Returns the folder it chose, if any.
pub fn use_bundled_qemu() -> Option<PathBuf> {
    if std::env::var_os(QEMU_DIR_ENV).is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let dir = bundled_qemu_dir()?;
    std::env::set_var(QEMU_DIR_ENV, &dir);
    Some(dir)
}

/// The guest agent package that came with this installation, for a program that lives in `exe_dir`.
pub fn locate_agent_pkg_in(exe_dir: &Path) -> Option<PathBuf> {
    let mut dirs = vec![exe_dir.join("agent")];
    if let Some(prefix) = exe_dir.parent() {
        dirs.push(prefix.join("Resources").join("agent"));
        for product in LINUX_RESOURCE_DIRS {
            dirs.push(prefix.join("lib").join(product).join("agent"));
        }
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut pkgs: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "pkg"))
            .collect();
        pkgs.sort();
        if let Some(pkg) = pkgs.pop() {
            return Some(pkg);
        }
    }
    None
}

/// Points the QEMU backend and the guest setup at what this installation carries: QEMU (unless
/// `MACOS_EMULATOR_QEMU_DIR` is set) and the guest agent package (unless `MACOS_EMULATOR_AGENT_PKG` is set).
/// Call it once at startup, before any other thread starts.
pub fn use_bundled_resources() {
    use_bundled_qemu();
    if std::env::var_os(AGENT_PKG_ENV).is_some_and(|v| !v.is_empty()) {
        return;
    }
    let pkg = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().and_then(locate_agent_pkg_in));
    if let Some(pkg) = pkg {
        std::env::set_var(AGENT_PKG_ENV, pkg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    #[test]
    fn finds_the_windows_layout_beside_the_executables() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("macOS Emulator");
        touch(&exe_dir.join("qemu").join(exe_name(QEMU_SYSTEM)));
        assert_eq!(locate_in(&exe_dir), Some(exe_dir.join("qemu")));
    }

    #[test]
    fn finds_the_linux_layout_under_lib() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("usr").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let qemu_bin = tmp.path().join("usr/lib/macOS Emulator/qemu/bin");
        touch(&qemu_bin.join(exe_name(QEMU_SYSTEM)));
        assert_eq!(locate_in(&bin), Some(qemu_bin));
    }

    #[test]
    fn finds_the_macos_layout_in_resources() {
        let tmp = tempfile::tempdir().unwrap();
        let macos = tmp.path().join("macOS Emulator.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        let qemu_bin = tmp
            .path()
            .join("macOS Emulator.app/Contents/Resources/qemu/bin");
        touch(&qemu_bin.join(exe_name(QEMU_SYSTEM)));
        assert_eq!(locate_in(&macos), Some(qemu_bin));
    }

    #[test]
    fn finds_the_agent_package_in_each_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let win = tmp.path().join("win");
        touch(&win.join("agent/devicelab-guest-agent-0.1.0-macos-universal.pkg"));
        assert_eq!(
            locate_agent_pkg_in(&win),
            Some(win.join("agent/devicelab-guest-agent-0.1.0-macos-universal.pkg"))
        );
        let macos = tmp.path().join("A.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        let pkg = tmp
            .path()
            .join("A.app/Contents/Resources/agent/x-macos-universal.pkg");
        touch(&pkg);
        assert_eq!(locate_agent_pkg_in(&macos), Some(pkg));
        let bin = tmp.path().join("usr/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let pkg = tmp.path().join("usr/lib/macOS Emulator/agent/y.pkg");
        touch(&pkg);
        touch(&tmp.path().join("usr/lib/macOS Emulator/agent/notes.txt"));
        assert_eq!(locate_agent_pkg_in(&bin), Some(pkg));
        assert_eq!(locate_agent_pkg_in(&tmp.path().join("empty")), None);
    }

    #[test]
    fn a_folder_without_the_qemu_program_is_not_a_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("app");
        touch(&exe_dir.join("qemu").join("README.txt"));
        assert_eq!(locate_in(&exe_dir), None);
    }
}
