//! The launch contract of `macos-emulator` that needs no QEMU: `--protocols`, the token rules, the exit statuses
//! before a ready line. (The ready line, the lifetime and the protocol itself are played against a fake QEMU in
//! `conformance.rs`.)

use std::process::{Command, Output};

const GOOD_TOKEN: &str = "launch-test-token-0123456789abcdef";

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_macos-emulator"));
    c.env_remove("DEVICELAB_EMU_TOKEN");
    c
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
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
fn protocols_prints_one_json_line_without_a_token_or_a_socket() {
    let out = bin().arg("--protocols").output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(v["name"], "macos-emulator");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["protocols"], serde_json::json!(["devicelab-emu/1"]));
}

#[test]
fn no_token_and_two_tokens_and_a_malformed_token_are_usage_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let file = tmp.path().join("token");
    std::fs::write(&file, GOOD_TOKEN).unwrap();

    let neither = bin()
        .args(["--headless", "--data-dir"])
        .arg(&data)
        .output()
        .unwrap();
    assert_eq!(neither.status.code(), Some(2), "{}", stderr(&neither));
    assert!(neither.stdout.is_empty(), "no ready line");

    let both = bin()
        .args(["--headless", "--data-dir"])
        .arg(&data)
        .arg("--token-file")
        .arg(&file)
        .env("DEVICELAB_EMU_TOKEN", GOOD_TOKEN)
        .output()
        .unwrap();
    assert_eq!(both.status.code(), Some(2), "{}", stderr(&both));
    assert!(both.stdout.is_empty());
    assert!(!stderr(&both).contains(GOOD_TOKEN));

    for bad in [
        "short",
        "has spaces in it 0123456789abc",
        &"a".repeat(257),
        "",
    ] {
        let out = bin()
            .args(["--headless", "--data-dir"])
            .arg(&data)
            .env("DEVICELAB_EMU_TOKEN", bad)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{bad:?}: {}", stderr(&out));
        assert!(out.stdout.is_empty());
    }
    // Nothing was created: a usage error comes before the data directory is touched.
    assert!(!data.exists());
}

#[test]
fn an_unreadable_token_file_is_a_start_error() {
    let tmp = tempfile::tempdir().unwrap();
    let out = bin()
        .args(["--headless", "--data-dir"])
        .arg(tmp.path().join("data"))
        .arg("--token-file")
        .arg(tmp.path().join("no-such-file"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(out.stdout.is_empty());
}

#[test]
fn an_unknown_option_and_a_token_on_the_command_line_are_usage_errors() {
    for args in [
        vec!["--headless", "--nope"],
        vec!["--headless", "--token", GOOD_TOKEN],
    ] {
        let out = bin().args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
        assert!(!stderr(&out).is_empty());
    }
}

#[test]
fn a_missing_backend_is_a_start_error_with_no_ready_line() {
    let tmp = tempfile::tempdir().unwrap();
    let empty = tmp.path().join("no-qemu-here");
    std::fs::create_dir(&empty).unwrap();
    let out = bin()
        .args(["--headless", "--data-dir"])
        .arg(tmp.path().join("data"))
        .env("DEVICELAB_EMU_TOKEN", GOOD_TOKEN)
        .env("MACOS_EMULATOR_QEMU_DIR", &empty)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        out.stdout.is_empty(),
        "nothing on standard output before a ready line"
    );
    assert!(!stderr(&out).trim().is_empty());
}

#[test]
fn without_headless_it_prints_the_banner_and_ends() {
    let out = bin().output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("--headless"));
}
