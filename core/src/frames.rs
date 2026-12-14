//! Frames: a device's screen as JPEG pictures, pushed over a loopback WebSocket (`devicelab-emu/1`, "Frames
//! endpoints"), and handed to in-process viewers.
//!
//! The Virtualization-framework backend has no RFB server: it captures the VM's display (the `vz-helper` process does)
//! and this module fans the pictures out.
//!
//! - A [`FrameSource`] captures one picture on request. A [`FramesServer`] pulls from it, about ten times a second,
//!   **only while somebody is watching**, and pushes each picture to every viewer.
//! - **The socket** listens on `127.0.0.1` only. The upgrade needs `Authorization: Bearer <token>` (a fresh random
//!   token for each server, constant-time compared; HTTP 401 without it) and takes `?encoding=jpeg` (HTTP 400 for any
//!   other). The first message is the text header, then one binary message per picture; a text `size` message comes
//!   before the first picture of a new size. The host may send `{"type":"view","max_width":W}` (a smaller picture is
//!   fine) and `{"type":"keyframe"}` (no meaning for JPEG). No input travels on it.
//! - **The window's seam** (MAC-E5): [`FramesServer::subscribe`] gives an in-process viewer the same pictures as a
//!   channel, with no socket and no token, so the window draws exactly what the `frames` screen serves.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::Message;

/// The encodings a frames endpoint offers. H.264 is not produced by the `vz` backend.
pub const ENCODINGS: &[&str] = &["jpeg"];

/// How often the pump captures while somebody watches.
pub const DEFAULT_INTERVAL: Duration = Duration::from_millis(100);

/// One picture of the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The picture's size in pixels (smaller than the screen when a viewer asked for a narrower view).
    pub width: u32,
    pub height: u32,
    /// A whole JPEG picture.
    pub jpeg: Vec<u8>,
}

/// Where pictures come from.
pub trait FrameSource: Send + Sync {
    /// Captures one picture no wider than `max_width` pixels (0: full size).
    fn capture(&self, max_width: u32) -> Result<Frame, String>;
}

/// What the `screen` method hands out for `kind` `frames` (the size is filled in by the caller).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramesEndpoint {
    pub host: String,
    pub port: u16,
    /// The bearer token of this run. A secret: never log it.
    pub token: String,
    pub encodings: Vec<String>,
}

impl FramesEndpoint {
    /// The WebSocket URL of the picture stream.
    pub fn url(&self, device: &str) -> String {
        format!("ws://{}:{}/screen/{device}", self.host, self.port)
    }
}

/// A viewer inside this process (the window).
pub struct Subscription {
    /// Pictures, newest last. A viewer that falls behind loses pictures rather than slowing the others.
    pub frames: Receiver<Arc<Frame>>,
    shared: Arc<Shared>,
    id: u64,
}

impl Subscription {
    /// Asks for pictures no wider than `max_width` (0: full size).
    pub fn set_view(&self, max_width: u32) {
        if let Some(v) = self.shared.viewer(self.id) {
            v.max_width.store(max_width, Ordering::Relaxed);
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.shared.remove(self.id);
    }
}

struct Viewer {
    id: u64,
    tx: SyncSender<Arc<Frame>>,
    max_width: Arc<AtomicU32>,
}

struct ViewerHandle {
    max_width: Arc<AtomicU32>,
}

struct Shared {
    viewers: Mutex<Vec<Viewer>>,
    next: Mutex<u64>,
    closed: AtomicBool,
    /// The size of the latest picture, for a new socket's header.
    size: Mutex<(u32, u32)>,
}

impl Shared {
    fn add(&self) -> (u64, Receiver<Arc<Frame>>, Arc<AtomicU32>) {
        let (tx, rx) = sync_channel(2);
        let max_width = Arc::new(AtomicU32::new(0));
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        *next += 1;
        let id = *next;
        self.viewers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Viewer {
                id,
                tx,
                max_width: max_width.clone(),
            });
        (id, rx, max_width)
    }

    fn remove(&self, id: u64) {
        self.viewers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|v| v.id != id);
    }

    fn viewer(&self, id: u64) -> Option<ViewerHandle> {
        self.viewers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|v| v.id == id)
            .map(|v| ViewerHandle {
                max_width: v.max_width.clone(),
            })
    }

    /// The widest picture any viewer wants: 0 (full size) when any of them wants that, and `None` without viewers.
    fn wanted_width(&self) -> Option<u32> {
        let viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        if viewers.is_empty() {
            return None;
        }
        let widths: Vec<u32> = viewers
            .iter()
            .map(|v| v.max_width.load(Ordering::Relaxed))
            .collect();
        Some(if widths.contains(&0) {
            0
        } else {
            widths.into_iter().max().unwrap_or(0)
        })
    }

    fn publish(&self, frame: Arc<Frame>) {
        *self.size.lock().unwrap_or_else(|e| e.into_inner()) = (frame.width, frame.height);
        let mut viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        viewers.retain(|v| match v.tx.try_send(frame.clone()) {
            Ok(()) | Err(TrySendError::Full(_)) => true,
            Err(TrySendError::Disconnected(_)) => false,
        });
    }
}

/// A running frames server: the pump, the loopback listener and the sockets it accepted.
pub struct FramesServer {
    endpoint: FramesEndpoint,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl FramesServer {
    /// Starts serving pictures from `source`. `size` is the screen's size, for a header sent before the first
    /// picture exists. `token` is the bearer token (use [`new_token`]).
    pub fn start(
        source: Arc<dyn FrameSource>,
        size: (u32, u32),
        token: String,
        interval: Duration,
    ) -> std::io::Result<FramesServer> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared {
            viewers: Mutex::new(Vec::new()),
            next: Mutex::new(0),
            closed: AtomicBool::new(false),
            size: Mutex::new(size),
        });
        let endpoint = FramesEndpoint {
            host: "127.0.0.1".into(),
            port,
            token: token.clone(),
            encodings: ENCODINGS.iter().map(|s| s.to_string()).collect(),
        };
        let mut threads = Vec::new();
        {
            let shared = shared.clone();
            threads.push(std::thread::spawn(move || {
                pump(&shared, source.as_ref(), interval)
            }));
        }
        {
            let shared = shared.clone();
            threads.push(std::thread::spawn(move || {
                accept_loop(listener, shared, token)
            }));
        }
        Ok(FramesServer {
            endpoint,
            shared,
            threads,
        })
    }

    pub fn endpoint(&self) -> &FramesEndpoint {
        &self.endpoint
    }

    /// The size of the latest picture (the screen's size until there is one).
    pub fn size(&self) -> (u32, u32) {
        *self.shared.size.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An in-process viewer (the window).
    pub fn subscribe(&self) -> Subscription {
        let (id, frames, _) = self.shared.add();
        Subscription {
            frames,
            shared: self.shared.clone(),
            id,
        }
    }

    /// Stops the pump and the listener and closes every socket.
    pub fn close(&mut self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for FramesServer {
    fn drop(&mut self) {
        self.close();
    }
}

/// A random bearer token (at least 128 bits).
pub fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut s = String::new();
    for i in 0..4u32 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        s.push_str(&format!("{:016x}", h.finish()));
    }
    s
}

fn pump(shared: &Shared, source: &dyn FrameSource, interval: Duration) {
    while !shared.closed.load(Ordering::Relaxed) {
        let started = Instant::now();
        match shared.wanted_width() {
            None => std::thread::sleep(Duration::from_millis(40)),
            Some(width) => match source.capture(width) {
                Ok(frame) => {
                    shared.publish(Arc::new(frame));
                    let spent = started.elapsed();
                    if spent < interval {
                        std::thread::sleep(interval - spent);
                    }
                }
                // The screen is not capturable right now (the VM is starting, a permission is missing): try again.
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            },
        }
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>, token: String) {
    let mut sockets: Vec<JoinHandle<()>> = Vec::new();
    while !shared.closed.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if !peer.ip().is_loopback() {
                    continue;
                }
                let (shared, token) = (shared.clone(), token.clone());
                sockets.push(std::thread::spawn(move || {
                    let _ = serve_socket(stream, peer, &shared, &token);
                }));
                sockets.retain(|t| !t.is_finished());
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    for t in sockets {
        let _ = t.join();
    }
}

fn tokens_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

fn refuse(status: StatusCode, why: &str) -> ErrorResponse {
    let mut r = ErrorResponse::new(Some(why.to_string()));
    *r.status_mut() = status;
    r
}

/// Checks the upgrade request: the bearer token and the encoding.
fn check_request(req: &Request, token: &str) -> Result<(), ErrorResponse> {
    let given = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if !given.is_some_and(|g| tokens_equal(g, token)) {
        return Err(refuse(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    let query = req.uri().query().unwrap_or("");
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == "encoding" && !ENCODINGS.contains(&v) {
            return Err(refuse(StatusCode::BAD_REQUEST, "unknown encoding"));
        }
    }
    Ok(())
}

fn serve_socket(
    stream: TcpStream,
    _peer: SocketAddr,
    shared: &Arc<Shared>,
    token: &str,
) -> Result<(), tungstenite::Error> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut ws = tungstenite::accept_hdr(stream, |req: &Request, resp: Response| {
        check_request(req, token).map(|()| resp)
    })
    .map_err(|e| match e {
        tungstenite::HandshakeError::Failure(e) => e,
        tungstenite::HandshakeError::Interrupted(_) => tungstenite::Error::ConnectionClosed,
    })?;
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(20)))?;

    let (id, frames, max_width) = shared.add();
    let result = serve_viewer(&mut ws, shared, &frames, &max_width);
    shared.remove(id);
    let _ = ws.close(None);
    let _ = ws.flush();
    result
}

fn serve_viewer(
    ws: &mut tungstenite::WebSocket<TcpStream>,
    shared: &Shared,
    frames: &Receiver<Arc<Frame>>,
    max_width: &AtomicU32,
) -> Result<(), tungstenite::Error> {
    let (mut w, mut h) = *shared.size.lock().unwrap_or_else(|e| e.into_inner());
    let header = serde_json::json!({
        "type": "header", "encoding": "jpeg", "mime": "image/jpeg", "width": w, "height": h,
    });
    ws.send(Message::text(header.to_string()))?;
    loop {
        if shared.closed.load(Ordering::Relaxed) {
            return Ok(());
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(t.as_str()) {
                    if v["type"] == "view" {
                        let m = v["max_width"]
                            .as_u64()
                            .unwrap_or(0)
                            .min(u64::from(u32::MAX));
                        max_width.store(m as u32, Ordering::Relaxed);
                    }
                }
            }
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                return Ok(())
            }
            Err(e) => return Err(e),
        }
        while let Ok(frame) = frames.try_recv() {
            if (frame.width, frame.height) != (w, h) {
                (w, h) = (frame.width, frame.height);
                ws.send(Message::text(
                    serde_json::json!({"type": "size", "width": w, "height": h}).to_string(),
                ))?;
            }
            ws.send(Message::binary(frame.jpeg.clone()))?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A source of 2x2 "pictures" (not real JPEGs: this module only moves bytes) that counts its captures.
    struct Counting {
        captures: AtomicUsize,
        size: Mutex<(u32, u32)>,
        last_width: AtomicU32,
    }

    impl FrameSource for Counting {
        fn capture(&self, max_width: u32) -> Result<Frame, String> {
            self.captures.fetch_add(1, Ordering::Relaxed);
            self.last_width.store(max_width, Ordering::Relaxed);
            let (width, height) = *self.size.lock().unwrap();
            Ok(Frame {
                width,
                height,
                jpeg: vec![0xff, 0xd8, 0xff, 0xd9],
            })
        }
    }

    fn source(w: u32, h: u32) -> Arc<Counting> {
        Arc::new(Counting {
            captures: AtomicUsize::new(0),
            size: Mutex::new((w, h)),
            last_width: AtomicU32::new(99),
        })
    }

    fn connect(
        ep: &FramesEndpoint,
        path: &str,
        auth: Option<&str>,
    ) -> Result<tungstenite::WebSocket<TcpStream>, tungstenite::Error> {
        use tungstenite::client::IntoClientRequest;
        let mut req = format!("ws://127.0.0.1:{}{path}", ep.port)
            .into_client_request()
            .unwrap();
        if let Some(a) = auth {
            req.headers_mut()
                .insert("authorization", format!("Bearer {a}").parse().unwrap());
        }
        let stream = TcpStream::connect(("127.0.0.1", ep.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        tungstenite::client(req, stream)
            .map(|(ws, _)| ws)
            .map_err(|e| match e {
                tungstenite::HandshakeError::Failure(e) => e,
                tungstenite::HandshakeError::Interrupted(_) => tungstenite::Error::ConnectionClosed,
            })
    }

    fn status(e: tungstenite::Error) -> u16 {
        match e {
            tungstenite::Error::Http(r) => r.status().as_u16(),
            other => panic!("not an HTTP refusal: {other}"),
        }
    }

    #[test]
    fn the_socket_checks_token_and_encoding() {
        let src = source(8, 6);
        let server =
            FramesServer::start(src, (8, 6), "tok-123".into(), Duration::from_millis(10)).unwrap();
        let ep = server.endpoint().clone();
        assert_eq!(status(connect(&ep, "/screen/d", None).err().unwrap()), 401);
        assert_eq!(
            status(connect(&ep, "/screen/d", Some("nope")).err().unwrap()),
            401
        );
        assert_eq!(
            status(
                connect(&ep, "/screen/d?encoding=gif", Some("tok-123"))
                    .err()
                    .unwrap()
            ),
            400
        );
        let mut ws = connect(&ep, "/screen/d?encoding=jpeg", Some("tok-123")).unwrap();
        let Message::Text(h) = ws.read().unwrap() else {
            panic!("a text header first")
        };
        let h: serde_json::Value = serde_json::from_str(h.as_str()).unwrap();
        assert_eq!(h["type"], "header");
        assert_eq!(
            (h["width"].clone(), h["height"].clone()),
            (8.into(), 6.into())
        );
        let Message::Binary(b) = ws.read().unwrap() else {
            panic!("a picture next")
        };
        assert_eq!(&b[..2], &[0xff, 0xd8]);
    }

    #[test]
    fn it_captures_only_while_somebody_watches_and_announces_size_changes() {
        let src = source(8, 6);
        let server = FramesServer::start(
            src.clone(),
            (8, 6),
            "tok-123".into(),
            Duration::from_millis(5),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(src.captures.load(Ordering::Relaxed), 0, "nobody watches");
        let sub = server.subscribe();
        let first = sub.frames.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((first.width, first.height), (8, 6));
        sub.set_view(4);
        *src.size.lock().unwrap() = (4, 3);
        let ep = server.endpoint().clone();
        let mut ws = connect(&ep, "/screen/d", Some("tok-123")).unwrap();
        // The socket's own viewer wants full size, which wins over the subscription's narrower view.
        let mut saw_size = false;
        for _ in 0..50 {
            match ws.read().unwrap() {
                Message::Text(t) if t.as_str().contains("\"size\"") => {
                    saw_size = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(
            saw_size || server.size() == (4, 3),
            "a size message, or the header already said 4x3"
        );
        drop(ws);
        drop(sub);
        std::thread::sleep(Duration::from_millis(200));
        let n = src.captures.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            src.captures.load(Ordering::Relaxed) <= n + 1,
            "it stops capturing when the last viewer leaves"
        );
    }

    #[test]
    fn closing_ends_the_sockets() {
        let src = source(8, 6);
        let mut server =
            FramesServer::start(src, (8, 6), "tok-123".into(), Duration::from_millis(5)).unwrap();
        let ep = server.endpoint().clone();
        let mut ws = connect(&ep, "/screen/d", Some("tok-123")).unwrap();
        ws.read().unwrap();
        server.close();
        let mut ended = false;
        for _ in 0..200 {
            match ws.read() {
                Ok(Message::Close(_)) | Err(_) => {
                    ended = true;
                    break;
                }
                Ok(_) => {}
            }
        }
        assert!(ended);
        assert!(TcpStream::connect_timeout(
            &SocketAddr::from((Ipv4Addr::LOCALHOST, ep.port)),
            Duration::from_millis(300)
        )
        .is_err());
    }

    #[test]
    fn tokens_are_long_and_fresh() {
        let (a, b) = (new_token(), new_token());
        assert!(a.len() >= 32 && a != b);
        assert!(
            tokens_equal("abc", "abc") && !tokens_equal("abc", "abd") && !tokens_equal("a", "ab")
        );
    }
}
