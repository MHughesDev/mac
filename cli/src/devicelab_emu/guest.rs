//! The guest channel: what the emulator does with the byte stream to the guest agent.
//!
//! **The channel.** On the QEMU backend a macOS guest has no vsock or virtio-serial driver, so the agent dials out over
//! the guest's own network (vmxnet3) to `10.0.2.100:7070`, an address QEMU's user-mode network answers for
//! (`guestfwd`, ADR-0030). QEMU hands that connection's bytes to a chardev it serves on a loopback TCP port, the same
//! on Windows, Linux and macOS hosts; the emulator is the client of that port. The agent never speaks first: the
//! emulator (or DeviceLab, through the bridge) sends `hello` with the token. Bytes written before the guest has
//! dialed wait in QEMU's socket until it does. One guest connection exists at a time, so the channel serves one TCP
//! connection at a time: the next connection waits in the listen queue until the first ends.
//!
//! **The bridge** ([`Bridge`], for `guest_connect`) is a loopback listener that relays every connection to the
//! channel byte for byte, both ways, closing one side when the other closes.
//!
//! **The client** ([`call`]) is the emulator speaking `devicelab-guest/1` itself, for the one thing it needs from the
//! agent: `set_display_size`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{json, Value};

const GUEST_PROTOCOL: &str = "devicelab-guest/1";

fn loopback(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// Says `hello` to the agent on the channel at `port` and makes one call; the answer's `result`, or a sentence
/// saying why there is none (the agent does not answer, the token is refused, the call failed).
pub fn call(
    port: u16,
    token: &str,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let stream = TcpStream::connect_timeout(&loopback(port), timeout)
        .map_err(|e| format!("the guest channel does not accept connections: {e}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .and_then(|()| stream.set_write_timeout(Some(timeout)))
        .map_err(|e| e.to_string())?;
    let mut writer = stream.try_clone().map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut ask = |id: i64, method: &str, params: Value| -> Result<Value, String> {
        let line = serde_json::to_vec(&json!({"id": id, "method": method, "params": params}))
            .map_err(|e| e.to_string())?;
        writer
            .write_all(&line)
            .and_then(|()| writer.write_all(b"\n"))
            .map_err(|e| format!("writing to the guest agent: {e}"))?;
        loop {
            let mut buf = String::new();
            match reader.read_line(&mut buf) {
                Ok(0) => return Err("the guest agent closed the connection".into()),
                Ok(_) => {}
                Err(e) => return Err(format!("the guest agent did not answer: {e}")),
            }
            let Ok(v) = serde_json::from_str::<Value>(buf.trim()) else {
                continue;
            };
            if v.get("id").and_then(Value::as_i64) != Some(id) {
                continue;
            }
            if let Some(e) = v.get("error") {
                let msg = e
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("it failed");
                return Err(format!("the guest agent refused {method}: {msg}"));
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    };
    ask(
        1,
        "hello",
        json!({"protocol": GUEST_PROTOCOL, "token": token}),
    )?;
    ask(2, method, params)
}

/// A loopback listener that relays each connection to the guest channel.
pub struct Bridge {
    pub port: u16,
    stop: Arc<AtomicBool>,
    open: Arc<Mutex<Vec<TcpStream>>>,
    accept: Option<JoinHandle<()>>,
}

impl Bridge {
    /// Listens on a free loopback port and relays to the channel at `channel`.
    pub fn start(channel: u16) -> std::io::Result<Bridge> {
        let listener = TcpListener::bind(loopback(0))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let open: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
        let (stop2, open2) = (stop.clone(), open.clone());
        let accept = std::thread::spawn(move || {
            while !stop2.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let open = open2.clone();
                        std::thread::spawn(move || relay(client, channel, &open));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        });
        Ok(Bridge {
            port,
            stop,
            open,
            accept: Some(accept),
        })
    }

    /// Closes the listener and every relayed connection.
    pub fn close(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.accept.take() {
            let _ = t.join();
        }
        for s in self
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.close();
    }
}

/// One bridged connection: bytes pass unchanged both ways until either side closes. A channel that does not accept
/// the connection closes the client without data.
fn relay(client: TcpStream, channel: u16, open: &Mutex<Vec<TcpStream>>) {
    let _ = client.set_nonblocking(false);
    let Ok(guest) = TcpStream::connect_timeout(&loopback(channel), Duration::from_secs(2)) else {
        return;
    };
    let _ = client.set_nodelay(true);
    let _ = guest.set_nodelay(true);
    let (Ok(c2), Ok(g2), Ok(c3), Ok(g3)) = (
        client.try_clone(),
        guest.try_clone(),
        client.try_clone(),
        guest.try_clone(),
    ) else {
        return;
    };
    {
        let mut o = open.lock().unwrap_or_else(|e| e.into_inner());
        o.push(c3);
        o.push(g3);
    }
    let up = std::thread::spawn(move || pipe(client, g2));
    pipe(guest, c2);
    let _ = up.join();
}

/// Copies `from` to `to` until `from` ends, then closes both.
fn pipe(mut from: TcpStream, mut to: TcpStream) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
    let _ = from.shutdown(Shutdown::Both);
    let _ = to.shutdown(Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An echo server standing in for the channel.
    fn echo() -> (u16, JoinHandle<()>) {
        let l = TcpListener::bind(loopback(0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            for c in l.incoming().take(2).flatten() {
                std::thread::spawn(move || {
                    let mut c2 = c.try_clone().unwrap();
                    let mut c = c;
                    let _ = std::io::copy(&mut c, &mut c2);
                });
            }
        });
        (port, t)
    }

    #[test]
    fn the_bridge_is_a_transparent_byte_stream() {
        let (channel, _t) = echo();
        let mut bridge = Bridge::start(channel).unwrap();
        let mut c = TcpStream::connect(loopback(bridge.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let payload: Vec<u8> = (0..=255u8).cycle().take(100_000).collect();
        let mut w = c.try_clone().unwrap();
        let p2 = payload.clone();
        let writer = std::thread::spawn(move || w.write_all(&p2).unwrap());
        let mut got = vec![0u8; payload.len()];
        c.read_exact(&mut got).unwrap();
        writer.join().unwrap();
        assert_eq!(got, payload);
        bridge.close();
        // After close nothing answers on the port.
        assert!(
            TcpStream::connect_timeout(&loopback(bridge.port), Duration::from_millis(300)).is_err()
        );
    }

    #[test]
    fn a_channel_nobody_serves_closes_the_connection_without_data() {
        let dead = TcpListener::bind(loopback(0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let bridge = Bridge::start(dead).unwrap();
        let mut c = TcpStream::connect(loopback(bridge.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut buf = [0u8; 8];
        assert_eq!(c.read(&mut buf).unwrap_or(0), 0);
    }

    #[test]
    fn the_client_says_hello_then_calls() {
        let l = TcpListener::bind(loopback(0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let (c, _) = l.accept().unwrap();
            let mut w = c.try_clone().unwrap();
            let mut r = BufReader::new(c);
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let hello: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(hello["params"]["token"], "tok");
            writeln!(
                w,
                r#"{{"id":1,"result":{{"protocol":"devicelab-guest/1"}}}}"#
            )
            .unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(req["method"], "set_display_size");
            writeln!(w, r#"{{"id":2,"result":{{"width":800,"height":600}}}}"#).unwrap();
        });
        let r = call(
            port,
            "tok",
            "set_display_size",
            json!({"width": 800, "height": 600}),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(r["width"], 800);
        t.join().unwrap();
        // Nobody listening: a sentence, not a hang.
        let e = call(port, "tok", "health", json!({}), Duration::from_millis(500)).unwrap_err();
        assert!(
            e.contains("guest channel") || e.contains("guest agent"),
            "{e}"
        );
    }
}
