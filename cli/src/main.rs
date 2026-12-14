//! `macos-emulator`: the macOS Emulator without its window.
//!
//! DeviceLab runs `macos-emulator --headless` and drives it over `devicelab-emu/1` (ADR-0030). Headless mode uses
//! the same core as the window, so no VM logic lives here: the protocol is in `devicelab_emu`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use macos_emulator_core::{BackendKind, VERSION};

use macos_emulator_cli::devicelab_emu::{self, launch};

#[derive(Debug, Parser)]
#[command(
    name = "macos-emulator",
    version,
    about = "macOS Emulator, headless: the command DeviceLab drives over devicelab-emu/1",
    long_about = None
)]
struct Args {
    /// Print the protocols this build speaks as one JSON line, and exit.
    #[arg(long)]
    protocols: bool,
    /// Run without a window and serve devicelab-emu/1 to DeviceLab.
    #[arg(long)]
    headless: bool,
    /// The data directory holding the devices (default: MACOS_EMULATOR_DATA_DIR, else the per-user data directory).
    #[arg(long, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    /// Read the control token from this file (else it is in DEVICELAB_EMU_TOKEN; never on the command line).
    #[arg(long, value_name = "PATH")]
    token_file: Option<PathBuf>,
    /// The loopback port to listen on (default: any free one).
    #[arg(long, value_name = "N", default_value_t = 0)]
    port: u16,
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
    // An installed copy carries its own QEMU and guest agent package (MAC-E6): used unless MACOS_EMULATOR_QEMU_DIR / MACOS_EMULATOR_AGENT_PKG say otherwise. Done
    // first, while the process is still single-threaded.
    macos_emulator_core::bundled::use_bundled_resources();
    // clap ends an unknown option with status 2 and a sentence on standard error, as the protocol asks.
    let args = Args::parse();
    if args.protocols {
        println!("{}", launch::protocols_line());
        return ExitCode::SUCCESS;
    }
    if !args.headless {
        println!("{}", banner());
        println!("Run with --headless to serve DeviceLab, or open the macOS Emulator app for its window.");
        return ExitCode::SUCCESS;
    }
    ExitCode::from(launch::run(launch::Options {
        token_file: args.token_file,
        port: args.port,
        data_dir: args.data_dir,
    }))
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
    fn parses_the_headless_options() {
        let a = Args::try_parse_from([
            "macos-emulator",
            "--headless",
            "--data-dir",
            "/x",
            "--token-file",
            "/t",
            "--port",
            "7",
        ])
        .unwrap();
        assert!(a.headless);
        assert_eq!(a.data_dir, Some(PathBuf::from("/x")));
        assert_eq!(a.token_file, Some(PathBuf::from("/t")));
        assert_eq!(a.port, 7);
        let a = Args::try_parse_from(["macos-emulator"]).unwrap();
        assert!(!a.headless && a.port == 0);
        assert!(Args::try_parse_from(["macos-emulator", "--nope"]).is_err());
        assert!(Args::try_parse_from(["macos-emulator", "--token", "x"]).is_err());
    }

    #[test]
    fn banner_names_version_protocol_and_backend() {
        assert!(banner().starts_with(&format!(
            "macos-emulator {VERSION} (devicelab-emu/1; backend "
        )));
    }
}
