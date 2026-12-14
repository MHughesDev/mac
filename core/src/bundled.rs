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
//! [`use_bundled_qemu`] points the QEMU backend at it with `MACOS_EMULATOR_QEMU_DIR`, unless the person already set
//! that variable. A QEMU on `PATH` stays the fallback when this build carries none (a developer build, or Apple
//! silicon, which does not use QEMU).

use std::path::{Path, PathBuf};

use crate::backend::qemu::config::{exe_name, QEMU_DIR_ENV, QEMU_SYSTEM};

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
    fn a_folder_without_the_qemu_program_is_not_a_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("app");
        touch(&exe_dir.join("qemu").join("README.txt"));
        assert_eq!(locate_in(&exe_dir), None);
    }
}
