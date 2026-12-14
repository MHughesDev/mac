//! `macos-emulator`: the macOS Emulator without its window.
//!
//! DeviceLab runs `macos-emulator --headless` and drives it over `devicelab-emu/1` (ADR-0030). Headless mode uses
//! the same core as the window, so no VM logic lives here. The protocol itself is MAC-E4: for now `--headless`
//! opens the device store, prints the version and says the protocol is not implemented.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use macos_emulator_core::{BackendKind, DeviceStore, Emulator, VERSION};

mod devicelab_emu;

/// Exit status of `--headless` while `devicelab-emu/1` is not implemented.
const EXIT_NOT_IMPLEMENTED: u8 = 3;

#[derive(Debug, Parser)]
#[command(
    name = "macos-emulator",
    version,
    about = "macOS Emulator, headless: the command DeviceLab drives over devicelab-emu/1",
    long_about = None
)]
struct Args {
    /// Run without a window and serve devicelab-emu/1 to DeviceLab (not implemented yet).
    #[arg(long)]
    headless: bool,
    /// The data directory holding the devices (default: MACOS_EMULATOR_DATA_DIR, else the per-user data directory).
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,
}

/// The one-line version banner.
fn banner() -> String {
    format!(
        "macos-emulator {VERSION} ({}; backend {})",
        devicelab_emu::PROTOCOL,
        BackendKind::for_host()
    )
}

fn main() -> ExitCode {
    let args = Args::parse();
    if !args.headless {
        println!("{}", banner());
        println!("Run with --headless to serve DeviceLab, or open the macOS Emulator app for its window.");
        return ExitCode::SUCCESS;
    }
    println!("{}", banner());
    let store = match args.data_dir {
        Some(dir) => DeviceStore::open(dir),
        None => DeviceStore::open_default(),
    };
    let store = match store {
        Ok(s) => s,
        Err(e) => {
            eprintln!("macos-emulator: {e}");
            return ExitCode::FAILURE;
        }
    };
    let emulator = Emulator::for_host(store);
    match devicelab_emu::serve(&emulator) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("macos-emulator: {e}");
            ExitCode::from(EXIT_NOT_IMPLEMENTED)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn args_are_well_formed() {
        Args::command().debug_assert();
    }

    #[test]
    fn parses_headless_and_data_dir() {
        let a = Args::try_parse_from(["macos-emulator", "--headless", "--data-dir", "/x"]).unwrap();
        assert!(a.headless);
        assert_eq!(a.data_dir, Some(PathBuf::from("/x")));
        let a = Args::try_parse_from(["macos-emulator"]).unwrap();
        assert!(!a.headless);
        assert!(Args::try_parse_from(["macos-emulator", "--nope"]).is_err());
    }

    #[test]
    fn banner_names_version_protocol_and_backend() {
        let b = banner();
        assert!(b.starts_with(&format!(
            "macos-emulator {VERSION} (devicelab-emu/1; backend "
        )));
    }
}
