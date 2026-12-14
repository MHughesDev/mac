//! Runs the built `macos-emulator` binary.

use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_macos-emulator"))
}

#[test]
fn version_flag_prints_the_version() {
    let out = bin().arg("--version").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout.trim(),
        format!("macos-emulator {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn headless_prints_the_version_and_says_the_protocol_is_not_there_yet() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let out = bin()
        .args(["--headless", "--data-dir"])
        .arg(&data)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with(&format!(
            "macos-emulator {} (devicelab-emu/1;",
            env!("CARGO_PKG_VERSION")
        )),
        "{stdout}"
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("devicelab-emu/1 is not implemented yet"),
        "{stderr}"
    );
    // Headless mode opened (created) the device store in the given data directory.
    assert!(data.join("devices").is_dir());
}
