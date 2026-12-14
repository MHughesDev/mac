//! Process and socket helpers that differ per platform.

use std::net::{Ipv4Addr, TcpListener};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// On Windows, starts console programs (QEMU, qemu-img) without a console window popping up.
pub fn hide_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Kills a process this process did not start (QEMU left by an earlier run of the emulator).
pub fn kill_pid(pid: u32) -> bool {
    let pid = pid.to_string();
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("taskkill");
        c.args(["/F", "/T", "/PID", &pid]);
        c
    } else {
        let mut c = Command::new("kill");
        c.args(["-KILL", &pid]);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_console(&mut cmd);
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

/// Waits up to `timeout` for a child to exit; true when it has.
pub fn wait_child(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => return false,
            Err(_) => return true,
        }
    }
}

/// A loopback TCP port that was free a moment ago.
pub fn free_loopback_port() -> std::io::Result<u16> {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    Ok(l.local_addr()?.port())
}

/// A random string of letters and digits, from the operating system's random source (through `uuid`).
pub fn random_secret(len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut out = String::with_capacity(len);
    while out.len() < len {
        // Bytes 6 and 8 of a version-4 UUID carry its version and variant bits; the other 14 are random.
        for (i, b) in uuid::Uuid::new_v4().into_bytes().into_iter().enumerate() {
            if i == 6 || i == 8 {
                continue;
            }
            if out.len() == len {
                break;
            }
            // 57 characters: reject the top of the byte range so every character is equally likely.
            if usize::from(b) < 256 - 256 % CHARS.len() {
                out.push(CHARS[usize::from(b) % CHARS.len()] as char);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_random_and_alphanumeric() {
        let a = random_secret(8);
        let b = random_secret(8);
        assert_eq!(a.len(), 8);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_eq!(random_secret(40).len(), 40);
    }

    #[test]
    fn a_free_port_is_on_loopback() {
        let p = free_loopback_port().unwrap();
        assert!(p > 0);
        TcpListener::bind((Ipv4Addr::LOCALHOST, p)).unwrap();
    }
}
