//! Launch and lifetime (emulator-protocol.md, Launch): the token, the data directory, the ready line, and what ends
//! the process.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::sync::mpsc;

use macos_emulator_core::{BackendKind, DeviceStore, Emulator, VERSION};

use super::{Cause, Server, ServerConfig, PROTOCOL};

/// The environment variable that carries the control token.
pub const TOKEN_ENV: &str = "DEVICELAB_EMU_TOKEN";

/// The environment variable that picks the backend, for development and tests (`qemu` or `vz`). Without it the host
/// decides: `vz` on Apple-silicon Macs, `qemu` everywhere else.
pub const BACKEND_ENV: &str = "MACOS_EMULATOR_BACKEND";

fn backend_kind() -> Result<BackendKind, Failure> {
    match std::env::var(BACKEND_ENV).ok().as_deref() {
        None | Some("") => Ok(BackendKind::for_host()),
        Some("qemu") => Ok(BackendKind::Qemu),
        Some("vz") => Ok(BackendKind::Vz),
        Some(other) => fail(
            EXIT_USAGE,
            format!("{BACKEND_ENV} must be qemu or vz, not {other:?}"),
        ),
    }
}

/// How the process ends.
pub const EXIT_OK: u8 = 0;
pub const EXIT_START: u8 = 1;
pub const EXIT_USAGE: u8 = 2;

/// What `--protocols` prints.
pub fn protocols_line() -> String {
    serde_json::json!({"name": "macos-emulator", "version": VERSION, "protocols": [PROTOCOL]})
        .to_string()
}

/// The options of `--headless`.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub token_file: Option<PathBuf>,
    pub port: u16,
    pub data_dir: Option<PathBuf>,
}

/// An end with a status and the one sentence for standard error.
#[derive(Debug)]
pub struct Failure {
    pub status: u8,
    pub message: String,
}

fn fail<T>(status: u8, message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure {
        status,
        message: message.into(),
    })
}

/// Whether `t` is a well-formed control token: 22 to 256 characters from `A-Z a-z 0-9 - _`.
pub fn token_is_well_formed(t: &str) -> bool {
    (22..=256).contains(&t.len())
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The control token, from the environment or the file, and nowhere else. The variable is removed from this
/// process's environment (and with it from QEMU's and every helper's).
pub fn read_token(file: Option<&PathBuf>) -> Result<String, Failure> {
    let from_env = std::env::var_os(TOKEN_ENV);
    if from_env.is_some() {
        std::env::remove_var(TOKEN_ENV);
    }
    let token = match (from_env, file) {
        (Some(_), Some(_)) => {
            return fail(
                EXIT_USAGE,
                format!("give the control token in {TOKEN_ENV} or in --token-file, not both"),
            )
        }
        (None, None) => {
            return fail(
                EXIT_USAGE,
                format!("no control token: set {TOKEN_ENV} or pass --token-file"),
            )
        }
        (Some(v), None) => v.to_string_lossy().into_owned(),
        (None, Some(path)) => match std::fs::read_to_string(path) {
            Ok(t) => t
                .strip_suffix("\r\n")
                .or_else(|| t.strip_suffix('\n'))
                .unwrap_or(&t)
                .to_string(),
            Err(e) => {
                return fail(
                    EXIT_START,
                    format!("the token file {} cannot be read: {e}", path.display()),
                )
            }
        },
    };
    if !token_is_well_formed(&token) {
        return fail(
            EXIT_USAGE,
            "the control token must be 22 to 256 characters from A-Z a-z 0-9 - _",
        );
    }
    Ok(token)
}

/// Runs `--headless` to the end of the process; the status to exit with.
pub fn run(opts: Options) -> u8 {
    match serve(opts) {
        Ok(()) => EXIT_OK,
        Err(f) => {
            eprintln!("macos-emulator: {}", f.message);
            f.status
        }
    }
}

fn serve(opts: Options) -> Result<(), Failure> {
    // The token first: a usage error must come before anything else is touched.
    let token = read_token(opts.token_file.as_ref())?;
    let store = match &opts.data_dir {
        Some(dir) => DeviceStore::open(dir),
        None => DeviceStore::open_default(),
    };
    let store = match store {
        Ok(s) => s,
        Err(e) => {
            return fail(
                EXIT_START,
                format!("the data directory cannot be used: {e}"),
            )
        }
    };
    let emulator = Emulator::new(store, backend_kind()?.instantiate());
    let server = Server::new(ServerConfig::new(token, emulator)).map_err(|e| Failure {
        status: EXIT_START,
        message: e,
    })?;
    if let Some(problem) = server.backend_problem() {
        return fail(EXIT_START, problem);
    }
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, opts.port)) {
        Ok(l) => l,
        Err(e) => {
            return fail(
                EXIT_START,
                format!("cannot listen on 127.0.0.1:{}: {e}", opts.port),
            )
        }
    };
    let port = listener
        .local_addr()
        .map_err(|e| Failure {
            status: EXIT_START,
            message: e.to_string(),
        })?
        .port();

    let (tx, rx) = mpsc::channel::<Cause>();
    server.on_end(tx.clone());
    {
        let tx = tx.clone();
        if let Err(e) = ctrlc::set_handler(move || {
            let _ = tx.send(Cause::Signal);
        }) {
            return fail(
                EXIT_START,
                format!("cannot watch for a termination signal: {e}"),
            );
        }
    }
    // End of standard input is how the emulator learns DeviceLab went away.
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let mut buf = [0u8; 4096];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            let _ = tx.send(Cause::StdinClosed);
        });
    }
    server.start_monitor();
    {
        let server = server.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                server.serve_connection(stream);
            }
        });
    }

    let ready = serde_json::json!({"protocol": PROTOCOL, "host": "127.0.0.1", "port": port});
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{ready}").and_then(|()| out.flush()).is_err() {
        // DeviceLab is gone already.
        server.shut_down();
        return Ok(());
    }
    drop(out);

    let cause = rx.recv().unwrap_or(Cause::StdinClosed);
    eprintln!("macos-emulator: ending ({cause:?}); stopping the devices");
    server.shut_down();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_checked_for_form() {
        assert!(token_is_well_formed(&"a".repeat(22)));
        assert!(token_is_well_formed(&"Az09-_".repeat(4)));
        assert!(!token_is_well_formed(&"a".repeat(21)));
        assert!(!token_is_well_formed(&"a".repeat(257)));
        assert!(!token_is_well_formed(&format!("{}!", "a".repeat(30))));
    }

    #[test]
    fn protocols_names_this_protocol() {
        let v: serde_json::Value = serde_json::from_str(&protocols_line()).unwrap();
        assert_eq!(v["name"], "macos-emulator");
        assert_eq!(v["protocols"][0], PROTOCOL);
    }
}
