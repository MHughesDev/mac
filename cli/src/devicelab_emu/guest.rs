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
//! **The bridge** ([`Bridge`], for `guest_connect`) accepts a loopback client and forwards its guest requests.
//! It also routes the emulator's own replies separately so both callers can use the single guest connection.
//!
//! **The client** ([`call`]) is the emulator speaking `devicelab-guest/1` itself, for setup health, display changes
//! and opening URLs. [`Channel`] borrows an authenticated bridge when one exists. No host can use the emulator's
//! credentials to skip its own hello.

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
    Channel::new(port).call(token, method, params, timeout)
}

fn call_direct(
    stream: TcpStream,
    token: &str,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let started = std::time::Instant::now();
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
            let left = timeout.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Err("the guest agent did not answer in time".into());
            }
            reader
                .get_ref()
                .set_read_timeout(Some(left))
                .map_err(|e| e.to_string())?;
            let mut buf = String::new();
            match (&mut reader)
                .take((MAX_LINE + 1) as u64)
                .read_line(&mut buf)
            {
                Ok(0) => return Err("the guest agent closed the connection".into()),
                Ok(_) if !buf.ends_with('\n') => return Err("incomplete guest reply".into()),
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

/// One channel for one run of one device. A handle borrowed by a setup probe
/// cannot open another connection after that run has ended.
#[derive(Clone)]
pub struct Channel {
    pub(super) port: u16,
    stopped: Arc<AtomicBool>,
    active: Arc<Mutex<Option<Arc<Session>>>>,
    // Shutdown must be able to interrupt a direct call while it holds active.
    direct: Arc<Mutex<Option<TcpStream>>>,
}

impl Channel {
    pub(super) fn new(port: u16) -> Self {
        Self {
            port,
            active: Arc::default(),
            stopped: Arc::default(),
            direct: Arc::default(),
        }
    }

    pub(crate) fn call(
        &self,
        token: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let started = std::time::Instant::now();
        let active = lock(&self.active);
        if self.stopped.load(Ordering::Acquire) {
            return Err("the guest channel closed".into());
        }
        if let Some(session) = active.as_ref().cloned() {
            drop(active);
            return session.call(method, params, timeout.saturating_sub(started.elapsed()));
        }
        // Do not let a bridge attach in the middle of a direct hello + call.
        let left = timeout.saturating_sub(started.elapsed());
        let stream = TcpStream::connect_timeout(&loopback(self.port), left.min(CONNECT_TIMEOUT))
            .map_err(|e| format!("the guest channel does not accept connections: {e}"))?;
        {
            let mut direct = lock(&self.direct);
            if self.stopped.load(Ordering::Acquire) {
                return Err("the guest channel closed".into());
            }
            *direct = Some(stream.try_clone().map_err(|e| e.to_string())?);
        }
        let result = call_direct(
            stream,
            token,
            method,
            params,
            timeout.saturating_sub(started.elapsed()),
        );
        lock(&self.direct).take();
        result
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The listener is created only when DeviceLab requests guest_connect.
pub struct Bridge {
    pub port: u16,
    pub(crate) channel: Channel,
    accept: Option<JoinHandle<()>>,
}

impl Bridge {
    pub(crate) fn new(port: u16) -> Self {
        Self {
            port: 0,
            channel: Channel::new(port),
            accept: None,
        }
    }

    pub fn start(channel: u16) -> std::io::Result<Bridge> {
        let mut bridge = Self::new(channel);
        bridge.listen()?;
        Ok(bridge)
    }

    pub(crate) fn listen(&mut self) -> std::io::Result<u16> {
        if self.accept.is_some() {
            return Ok(self.port);
        }
        let listener = TcpListener::bind(loopback(0))?;
        self.port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let channel = self.channel.clone();
        self.accept = Some(std::thread::spawn(move || {
            while !channel.stopped.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((client, _)) => {
                        // A second connection waits in the listen queue. It must
                        // never inherit the first connection's successful hello.
                        let _ = relay(client, &channel);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        }));
        Ok(self.port)
    }

    pub fn close(&mut self) {
        self.channel.stopped.store(true, Ordering::Release);
        if let Some(socket) = lock(&self.channel.direct).take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        if let Some(t) = self.accept.take() {
            if let Some(session) = lock(&self.channel.active).as_ref() {
                session.close();
            }
            let _ = t.join();
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.close();
    }
}

const MAX_LINE: usize = 4 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
// Bound memory when a broken guest never answers. Its host requests can
// still go through even if all of the emulator's slots are occupied.
const MAX_LOCAL: usize = 32;

/// Frames are observed, never re-encoded. The host may pipeline requests
/// including negative ids, and the agent may answer in any order.
#[derive(Default)]
struct Traffic {
    up: Vec<u8>,
    down: Vec<u8>,
    hello: Option<i64>,
    authenticated: bool,
    outstanding: std::collections::HashSet<i64>,
    local: std::collections::HashMap<i64, std::sync::mpsc::SyncSender<Value>>,
    next: i64,
}

impl Traffic {
    fn request(&mut self, part: &[u8]) -> std::io::Result<()> {
        append(&mut self.up, part)?;
        if part.ends_with(b"\n") {
            if let Ok(v) = serde_json::from_slice::<Value>(&self.up) {
                if let Some(id) = v["id"].as_i64() {
                    // An arbitrary host might choose a negative id still in
                    // use by the emulator. Fail closed before forwarding the
                    // ambiguous request. DeviceLab uses increasing positive ids.
                    if self.local.contains_key(&id)
                        || self.outstanding.len() >= 4096
                        || !self.outstanding.insert(id)
                    {
                        return Err(std::io::ErrorKind::InvalidData.into());
                    }
                    if !self.authenticated && v["method"] == "hello" {
                        self.hello = Some(id);
                    }
                }
            }
            self.up.clear();
        }
        Ok(())
    }

    /// Unmodified host bytes normally pass through immediately, even before
    /// a newline. Only hold a frame when it might be the emulator's response.
    fn response(&mut self, part: &[u8]) -> std::io::Result<Vec<u8>> {
        append(&mut self.down, part)?;
        let hold = !self.local.is_empty();
        if !part.ends_with(b"\n") {
            return Ok(if hold { Vec::new() } else { part.to_vec() });
        }
        let line = std::mem::take(&mut self.down);
        if let Ok(v) = serde_json::from_slice::<Value>(&line) {
            if let Some(id) = v["id"].as_i64() {
                if let Some(tx) = self.local.remove(&id) {
                    // A timed-out receiver has been dropped. Its reply is
                    // still private, including when split across reads.
                    let _ = tx.send(v);
                    return Ok(Vec::new());
                }
                self.outstanding.remove(&id);
                if self.hello == Some(id) {
                    self.authenticated =
                        v["result"]["protocol"] == GUEST_PROTOCOL && v.get("error").is_none();
                    self.hello = None;
                }
            }
        } else if hold {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(if hold { line } else { part.to_vec() })
    }
}

fn append(buf: &mut Vec<u8>, part: &[u8]) -> std::io::Result<()> {
    if buf.len() + part.len() > MAX_LINE + 1 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    buf.extend_from_slice(part);
    Ok(())
}

struct Session {
    client: TcpStream,
    guest: TcpStream,
    writer: Mutex<TcpStream>,
    traffic: Mutex<Traffic>,
}

impl Session {
    fn close(&self) {
        let _ = self.client.shutdown(Shutdown::Both);
        let _ = self.guest.shutdown(Shutdown::Both);
        lock(&self.traffic).local.clear();
    }

    fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let started = std::time::Instant::now();
        let mut writer = lock(&self.writer);
        if started.elapsed() >= timeout {
            return Err("the guest channel was busy".into());
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let id = {
            let mut flow = lock(&self.traffic);
            if !flow.authenticated {
                return Err("the guest bridge is waiting for hello".into());
            }
            if !flow.up.is_empty() || !flow.down.is_empty() {
                return Err("the guest bridge is between frame boundaries".into());
            }
            if flow.local.len() >= MAX_LOCAL {
                return Err("the guest has too many unanswered emulator calls".into());
            }
            loop {
                flow.next -= 1;
                if !flow.outstanding.contains(&flow.next) {
                    break;
                }
            }
            let id = flow.next;
            flow.local.insert(id, tx);
            id
        };
        let request = json!({"id":id,"method":method,"params":params});
        let mut bytes = request.to_string().into_bytes();
        bytes.push(b'\n');
        if writer.write_all(&bytes).is_err() {
            self.close();
            return Err("writing to the guest channel failed".into());
        }
        // Release the writer immediately so DeviceLab can keep sending.
        // On timeout leave the sender reserved until its reply or shutdown.
        drop(writer);
        let Ok(v) = rx.recv_timeout(timeout.saturating_sub(started.elapsed())) else {
            return Err("the guest did not answer on the shared channel".into());
        };
        v.get("result")
            .cloned()
            .ok_or_else(|| format!("the guest agent refused {method}"))
    }
}

fn pump(mut from: &TcpStream, session: &Session, upload: bool) -> std::io::Result<()> {
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        if upload {
            let mut writer = lock(&session.writer);
            for part in buf[..n].split_inclusive(|b| *b == b'\n') {
                lock(&session.traffic).request(part)?;
            }
            writer.write_all(&buf[..n])?;
        } else {
            for part in buf[..n].split_inclusive(|b| *b == b'\n') {
                let forward = lock(&session.traffic).response(part)?;
                (&session.client).write_all(&forward)?;
            }
        }
    }
}

fn relay(client: TcpStream, channel: &Channel) -> std::io::Result<()> {
    let session = {
        let mut active = lock(&channel.active);
        if channel.stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        let guest = TcpStream::connect_timeout(&loopback(channel.port), CONNECT_TIMEOUT)?;
        client.set_nonblocking(false)?;
        guest.set_write_timeout(Some(WRITE_TIMEOUT))?;
        client.set_write_timeout(Some(WRITE_TIMEOUT))?;
        let _ = client.set_nodelay(true);
        let _ = guest.set_nodelay(true);
        let session = Arc::new(Session {
            writer: Mutex::new(guest.try_clone()?),
            client,
            guest,
            traffic: Mutex::default(),
        });
        *active = Some(session.clone());
        session
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _ = pump(&session.client, &session, true);
            session.close();
        });
        let _ = pump(&session.guest, &session, false);
        session.close();
    });
    lock(&channel.active).take();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAX_WAIT: Duration = Duration::from_secs(5);

    fn read_frame(from: &mut BufReader<TcpStream>) -> String {
        let mut line = String::new();
        assert!(from.read_line(&mut line).unwrap() > 0);
        line
    }

    fn pair() -> (Bridge, BufReader<TcpStream>, BufReader<TcpStream>) {
        let listener = TcpListener::bind(loopback(0)).unwrap();
        let bridge = Bridge::start(listener.local_addr().unwrap().port()).unwrap();
        let host = TcpStream::connect(loopback(bridge.port)).unwrap();
        let (guest, _) = listener.accept().unwrap();
        for socket in [&host, &guest] {
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
        }
        (bridge, BufReader::new(host), BufReader::new(guest))
    }

    fn handshake(host: &mut BufReader<TcpStream>, guest: &mut BufReader<TcpStream>) {
        let hello = serde_json::json!({"id": 1, "method": "hello", "params": {
            "protocol": GUEST_PROTOCOL, "token": "test-device"}})
        .to_string()
            + "\n";
        host.get_mut().write_all(hello.as_bytes()).unwrap();
        assert_eq!(read_frame(guest), hello);
        let answer = "{ \"id\": 1, \"result\":{\"protocol\":\"devicelab-guest/1\"}}\n";
        guest.get_mut().write_all(answer.as_bytes()).unwrap();
        assert_eq!(read_frame(host), answer);
    }

    #[test]
    fn lab_and_emulator_share_one_authenticated_stream() {
        let (bridge, mut host, mut guest) = pair();
        handshake(&mut host, &mut guest);
        // DeviceLab has a slow outstanding request. It can choose negative ids too.
        let first = "{ \"id\":-1, \"method\":\"exec\", \"params\":{} }\n";
        host.get_mut().write_all(first.as_bytes()).unwrap();
        assert_eq!(read_frame(&mut guest), first);
        let channel = bridge.channel.clone();
        let local = std::thread::spawn(move || {
            channel.call(
                "test-device",
                "set_display_size",
                json!({"width":800,"height":600}),
                MAX_WAIT,
            )
        });
        let req: Value = serde_json::from_str(&read_frame(&mut guest)).unwrap();
        assert_eq!(req["method"], "set_display_size");
        assert_ne!(req["id"], -1);
        assert_eq!(req["params"]["width"], 800);
        let next = "{\"id\":2,\"method\":\"health\",\"params\":{}}\n";
        host.get_mut().write_all(next.as_bytes()).unwrap();
        assert_eq!(read_frame(&mut guest), next);
        let slow = "{\"id\":-1,\"result\":{\"stdout\":\"ready\"}}\n";
        guest.get_mut().write_all(slow.as_bytes()).unwrap();
        assert_eq!(read_frame(&mut host), slow);
        let reply = json!({"id":req["id"],"result":{"width":800}}).to_string() + "\n";
        for part in reply.as_bytes().chunks(3) {
            guest.get_mut().write_all(part).unwrap();
        }
        assert_eq!(local.join().unwrap().unwrap()["width"], 800);
        let health = "{\"id\":2,\"result\":{\"ok\":true}}\n";
        guest.get_mut().write_all(health.as_bytes()).unwrap();
        assert_eq!(read_frame(&mut host), health);
    }

    #[test]
    fn a_bridge_client_never_inherits_an_emulator_hello_or_partial_frame() {
        let (mut bridge, mut host, mut guest) = pair();
        let local = || {
            bridge
                .channel
                .call("test-device", "health", json!({}), MAX_WAIT)
        };
        assert!(local().unwrap_err().contains("hello"));
        handshake(&mut host, &mut guest);
        host.get_mut().write_all(b"{\"id\":").unwrap();
        let mut buf = [0; 6];
        guest.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"{\"id\":");
        assert!(local().is_err());
        host.get_mut()
            .write_all(b"3,\"method\":\"health\"}\n")
            .unwrap();
        assert_eq!(read_frame(&mut guest), "3,\"method\":\"health\"}\n");
        let channel = bridge.channel.clone();
        bridge.close();
        assert!(channel
            .call("test-device", "health", json!({}), MAX_WAIT)
            .is_err());
    }

    #[test]
    fn timeout_keeps_host_calls_alive_and_discards_only_the_late_reply() {
        let (bridge, mut host, mut guest) = pair();
        handshake(&mut host, &mut guest);
        let slow = "{\"id\":2,\"method\":\"exec\",\"params\":{}}\n";
        host.get_mut().write_all(slow.as_bytes()).unwrap();
        assert_eq!(read_frame(&mut guest), slow);
        let result = bridge.channel.call(
            "test-device",
            "open_url",
            json!({}),
            Duration::from_millis(50),
        );
        assert!(result.is_err());
        let pending: Value = serde_json::from_str(&read_frame(&mut guest)).unwrap();
        assert_eq!(pending["method"], "open_url");
        let done = "{\"id\":2,\"result\":{\"exit_code\":0}}\n";
        guest.get_mut().write_all(done.as_bytes()).unwrap();
        assert_eq!(read_frame(&mut host), done);

        let channel = bridge.channel.clone();
        let retry =
            std::thread::spawn(move || channel.call("test-device", "health", json!({}), MAX_WAIT));
        let current: Value = serde_json::from_str(&read_frame(&mut guest)).unwrap();
        assert_ne!(current["id"], pending["id"]);
        let late = json!({"id":pending["id"],"result":{"old":true}}).to_string() + "\n";
        for part in late.as_bytes().chunks(3) {
            guest.get_mut().write_all(part).unwrap();
        }
        writeln!(
            guest.get_mut(),
            "{}",
            json!({"id":current["id"],"result":{"ok":true}})
        )
        .unwrap();
        assert_eq!(retry.join().unwrap().unwrap(), json!({"ok":true}));
        // The original id is now free. Nothing from the old request can
        // have been received as the reply for this new host request.
        let again = json!({"id":pending["id"],"method":"health"}).to_string() + "\n";
        host.get_mut().write_all(again.as_bytes()).unwrap();
        assert_eq!(read_frame(&mut guest), again);
        let fresh = json!({"id":pending["id"],"result":{"ok":true}}).to_string() + "\n";
        guest.get_mut().write_all(fresh.as_bytes()).unwrap();
        assert_eq!(read_frame(&mut host), fresh);
    }

    #[test]
    fn a_still_reserved_id_cannot_be_reused_by_the_host() {
        let (bridge, mut host, mut guest) = pair();
        handshake(&mut host, &mut guest);
        assert!(bridge
            .channel
            .call(
                "test-device",
                "health",
                json!({}),
                Duration::from_millis(50)
            )
            .is_err());
        let pending: Value = serde_json::from_str(&read_frame(&mut guest)).unwrap();
        writeln!(
            host.get_mut(),
            "{}",
            json!({"id":pending["id"],"method":"health"})
        )
        .unwrap();
        // A TCP fragment may already have been forwarded. The newline
        // completing the ambiguous request must never reach the guest.
        let mut bytes = Vec::new();
        guest.read_to_end(&mut bytes).unwrap();
        assert!(!bytes.contains(&b'\n'));
        assert_eq!(host.read(&mut [0; 1]).unwrap(), 0);
    }

    #[test]
    fn stop_interrupts_direct_and_shared_calls() {
        for shared in [false, true] {
            let listener = TcpListener::bind(loopback(0)).unwrap();
            let mut bridge = Bridge::new(listener.local_addr().unwrap().port());
            let mut host = None;
            let mut guest = None;
            if shared {
                let mut client =
                    BufReader::new(TcpStream::connect(loopback(bridge.listen().unwrap())).unwrap());
                let mut stream = BufReader::new(listener.accept().unwrap().0);
                handshake(&mut client, &mut stream);
                host = Some(client);
                guest = Some(stream);
            }
            let channel = bridge.channel.clone();
            let pending = std::thread::spawn(move || {
                channel.call("test-device", "health", json!({}), Duration::from_secs(15))
            });
            let mut guest = guest.unwrap_or_else(|| BufReader::new(listener.accept().unwrap().0));
            guest.get_ref().set_read_timeout(Some(MAX_WAIT)).unwrap();
            let _ = read_frame(&mut guest);
            let started = std::time::Instant::now();
            bridge.close();
            assert!(pending.join().unwrap().is_err());
            assert!(started.elapsed() < MAX_WAIT);
            drop(host);
        }
    }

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
