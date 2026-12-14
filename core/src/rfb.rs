//! A small RFB (VNC) client: enough to log in to a device's screen with its VNC password and read the
//! framebuffer. QEMU's VNC server is the device's screen; headless mode hands the same endpoint to DeviceLab
//! (MAC-E4), and the window (MAC-E5) builds on this client.
//!
//! Supported: protocol 3.7 and 3.8, security types None and VNC Authentication, 32-bit true-colour pixels, and the
//! Raw, CopyRect, ZRLE and Tight (without JPEG) encodings plus the DesktopSize and Cursor pseudo-encodings (a
//! resized screen; the guest's pointer shape, MAC-E9), and the Extended Clipboard pseudo-encoding (UTF-8 text both
//! ways, falling back to Latin-1 cut text when the server does not answer it). `connect` asks for
//! Raw only, which is all the one-shot [`RfbClient::update`] needs; the window turns the others on with
//! [`RfbClient::set_encodings`] and streams with [`RfbClient::next_event`].
//!
//! Input goes out through an [`RfbWriter`] (a clone of the socket, so a thread can block reading while another
//! sends keys, pointer moves and clipboard text): key events, pointer events, client cut text and update requests.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use des::cipher::generic_array::GenericArray;
use des::cipher::{BlockEncrypt, KeyInit};
use flate2::write::ZlibEncoder;
use flate2::{Compression, Decompress, FlushDecompress};

use crate::error::{Error, Result};

const SEC_NONE: u8 = 1;
const SEC_VNC_AUTH: u8 = 2;

/// Encoding numbers (RFC 6143 and the registered pseudo-encodings).
pub const ENCODING_RAW: i32 = 0;
pub const ENCODING_COPY_RECT: i32 = 1;
pub const ENCODING_TIGHT: i32 = 7;
pub const ENCODING_ZRLE: i32 = 16;
/// Pseudo-encoding: the server may resize the screen.
pub const ENCODING_DESKTOP_SIZE: i32 = -223;
/// Pseudo-encoding: the server sends the pointer's shape, and the client draws it.
pub const ENCODING_CURSOR: i32 = -239;
/// Pseudo-encoding: the Extended Clipboard (UTF-8 text) extension, `0xC0A1E5CE`.
pub const ENCODING_EXT_CLIPBOARD: i32 = 0xC0A1_E5CEu32 as i32;
/// What the window asks for, best first.
pub const WINDOW_ENCODINGS: [i32; 7] = [
    ENCODING_ZRLE,
    ENCODING_TIGHT,
    ENCODING_COPY_RECT,
    ENCODING_RAW,
    ENCODING_DESKTOP_SIZE,
    ENCODING_CURSOR,
    ENCODING_EXT_CLIPBOARD,
];

/// Extended Clipboard flags: the high byte is the action, the low bits the formats.
const CLIP_TEXT: u32 = 1;
const CLIP_CAPS: u32 = 1 << 24;
const CLIP_REQUEST: u32 = 1 << 25;
const CLIP_NOTIFY: u32 = 1 << 27;
const CLIP_PROVIDE: u32 = 1 << 28;
/// The largest cursor image taken (pixels on a side): bigger is a broken or hostile server.
const MAX_CURSOR: usize = 512;

/// The most pixels one framebuffer may hold (8K by 8K): anything bigger is a broken or hostile server.
const MAX_PIXELS: usize = 8192 * 8192;
/// The most a client cut-text message may carry before it is skipped.
const MAX_CUT_TEXT: usize = 1 << 20;

fn rfb_err(message: impl Into<String>) -> Error {
    Error::backend("rfb", message)
}

/// The screen as the server last sent it: 32-bit pixels, `[blue, green, red, unused]` per pixel, row by row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Framebuffer {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

impl Framebuffer {
    /// Whether every pixel is black (nothing drawn yet).
    pub fn is_blank(&self) -> bool {
        self.pixels
            .chunks_exact(4)
            .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0)
    }

    /// The pixels of `rect` (clipped to the screen) as RGBA, row by row, fully opaque: what a canvas wants.
    pub fn rgba(&self, rect: Rect) -> Vec<u8> {
        let rect = rect.clip(self.width, self.height);
        let fb_w = usize::from(self.width);
        let mut out = Vec::with_capacity(usize::from(rect.w) * usize::from(rect.h) * 4);
        for row in 0..usize::from(rect.h) {
            let start = ((usize::from(rect.y) + row) * fb_w + usize::from(rect.x)) * 4;
            for p in self.pixels[start..start + usize::from(rect.w) * 4].chunks_exact(4) {
                out.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        out
    }

    /// The whole screen as RGBA.
    pub fn rgba_all(&self) -> Vec<u8> {
        self.rgba(Rect {
            x: 0,
            y: 0,
            w: self.width,
            h: self.height,
        })
    }
}

/// A rectangle of the screen, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    /// The part of this rectangle that lies inside a `width` by `height` screen (empty when none does).
    pub fn clip(self, width: u16, height: u16) -> Rect {
        let x = self.x.min(width);
        let y = self.y.min(height);
        Rect {
            x,
            y,
            w: self.w.min(width - x),
            h: self.h.min(height - y),
        }
    }

    pub fn is_empty(self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// The smallest rectangle holding both.
    pub fn union(self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right =
            (u32::from(self.x) + u32::from(self.w)).max(u32::from(other.x) + u32::from(other.w));
        let bottom =
            (u32::from(self.y) + u32::from(self.h)).max(u32::from(other.y) + u32::from(other.h));
        Rect {
            x,
            y,
            w: (right - u32::from(x)).min(u32::from(u16::MAX)) as u16,
            h: (bottom - u32::from(y)).min(u32::from(u16::MAX)) as u16,
        }
    }
}

/// The guest's pointer: `rgba` holds `w * h` pixels, and `(hot_x, hot_y)` is the pixel that sits on the pointer's
/// position. An image of 0x0 pixels hides the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub hot_x: u16,
    pub hot_y: u16,
    pub w: u16,
    pub h: u16,
    pub rgba: Vec<u8>,
}

/// What the server sent, one message at a time ([`RfbClient::next_event`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    /// A framebuffer update was applied. `dirty` is what changed (the whole screen when `resized`).
    Update {
        dirty: Vec<Rect>,
        resized: bool,
        /// The guest's pointer shape, when this update carried one.
        cursor: Option<Cursor>,
    },
    /// The guest copied text: the server's cut text (Latin-1 on the wire, UTF-8 through the Extended Clipboard).
    CutText(String),
    Bell,
    /// A colour-map message, which a true-colour client ignores.
    ColorMap,
}

/// Bytes of a `KeyEvent` (X11 keysym, pressed or released).
pub fn key_event_bytes(keysym: u32, down: bool) -> [u8; 8] {
    let k = keysym.to_be_bytes();
    [4, u8::from(down), 0, 0, k[0], k[1], k[2], k[3]]
}

/// Bytes of a `PointerEvent`: position in screen pixels and the button mask (bit 0 left, 1 middle, 2 right,
/// 3 wheel up, 4 wheel down).
pub fn pointer_event_bytes(x: u16, y: u16, buttons: u8) -> [u8; 6] {
    let (x, y) = (x.to_be_bytes(), y.to_be_bytes());
    [5, buttons, x[0], x[1], y[0], y[1]]
}

/// Bytes of a `ClientCutText`. RFB carries Latin-1; characters outside it become `?`.
pub fn cut_text_bytes(text: &str) -> Vec<u8> {
    let latin1: Vec<u8> = text
        .chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .take(MAX_CUT_TEXT)
        .collect();
    let mut out = vec![6, 0, 0, 0];
    out.extend_from_slice(&(latin1.len() as u32).to_be_bytes());
    out.extend_from_slice(&latin1);
    out
}

/// Bytes of the Extended Clipboard capabilities message a client answers the server's with: it takes and gives
/// text, and it handles every action but peek.
pub fn ext_clipboard_caps_bytes() -> Vec<u8> {
    let mut body = (CLIP_CAPS | CLIP_TEXT | CLIP_REQUEST | CLIP_NOTIFY | CLIP_PROVIDE)
        .to_be_bytes()
        .to_vec();
    body.extend_from_slice(&(MAX_CUT_TEXT as u32).to_be_bytes()); // the most text it takes
    ext_message(&body)
}

/// Bytes of an Extended Clipboard `Provide` carrying `text` (UTF-8, CRLF line ends, NUL-terminated, zlib).
pub fn ext_clipboard_provide_bytes(text: &str) -> Vec<u8> {
    let mut data = text
        .replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .into_bytes();
    data.truncate(MAX_CUT_TEXT);
    // Never cut a character in half.
    while std::str::from_utf8(&data).is_err() {
        data.pop();
    }
    data.push(0);
    let mut plain = (data.len() as u32).to_be_bytes().to_vec();
    plain.extend_from_slice(&data);
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(&plain).expect("writing to a Vec cannot fail");
    let mut body = (CLIP_PROVIDE | CLIP_TEXT).to_be_bytes().to_vec();
    body.extend_from_slice(&z.finish().expect("writing to a Vec cannot fail"));
    ext_message(&body)
}

/// Bytes of an Extended Clipboard `Request` for text.
fn ext_clipboard_request_bytes() -> Vec<u8> {
    ext_message(&(CLIP_REQUEST | CLIP_TEXT).to_be_bytes())
}

/// A `ClientCutText` whose length is negative: the Extended Clipboard's framing.
fn ext_message(body: &[u8]) -> Vec<u8> {
    let mut out = vec![6, 0, 0, 0];
    out.extend_from_slice(&(-(body.len() as i32)).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// Bytes of a `SetEncodings`.
pub fn set_encodings_bytes(encodings: &[i32]) -> Vec<u8> {
    let mut out = vec![2, 0];
    out.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
    for e in encodings {
        out.extend_from_slice(&e.to_be_bytes());
    }
    out
}

/// Bytes of a `FramebufferUpdateRequest`.
pub fn update_request_bytes(incremental: bool, rect: Rect) -> [u8; 10] {
    let (x, y, w, h) = (
        rect.x.to_be_bytes(),
        rect.y.to_be_bytes(),
        rect.w.to_be_bytes(),
        rect.h.to_be_bytes(),
    );
    [
        3,
        u8::from(incremental),
        x[0],
        x[1],
        y[0],
        y[1],
        w[0],
        w[1],
        h[0],
        h[1],
    ]
}

/// The sending half of a session: a clone of the socket, so one thread can sit in
/// [`RfbClient::next_event`] while another sends input.
pub struct RfbWriter {
    stream: TcpStream,
    /// Whether the server speaks the Extended Clipboard (set by the reading side when it answers).
    ext_clipboard: Arc<AtomicBool>,
}

impl RfbWriter {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.stream
            .write_all(bytes)
            .map_err(|e| rfb_err(format!("write: {e}")))
    }

    pub fn key(&mut self, keysym: u32, down: bool) -> Result<()> {
        self.send(&key_event_bytes(keysym, down))
    }

    pub fn pointer(&mut self, x: u16, y: u16, buttons: u8) -> Result<()> {
        self.send(&pointer_event_bytes(x, y, buttons))
    }

    /// Puts text on the guest's clipboard: UTF-8 through the Extended Clipboard when the server speaks it,
    /// Latin-1 cut text (other characters become `?`) when it does not.
    pub fn cut_text(&mut self, text: &str) -> Result<()> {
        if self.ext_clipboard.load(Ordering::Acquire) {
            self.send(&ext_clipboard_provide_bytes(text))
        } else {
            self.send(&cut_text_bytes(text))
        }
    }

    /// Whether the server answered the Extended Clipboard request, so clipboard text is UTF-8.
    pub fn utf8_clipboard(&self) -> bool {
        self.ext_clipboard.load(Ordering::Acquire)
    }

    pub fn request_update(&mut self, incremental: bool, rect: Rect) -> Result<()> {
        self.send(&update_request_bytes(incremental, rect))
    }

    pub fn set_encodings(&mut self, encodings: &[i32]) -> Result<()> {
        self.send(&set_encodings_bytes(encodings))
    }

    /// Closes the connection both ways, which wakes a thread blocked in [`RfbClient::next_event`] with an error.
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// The 16-byte answer to a VNC Authentication challenge: the challenge encrypted with DES, keyed by the first 8
/// bytes of the password with each byte's bits mirrored (the protocol's historical quirk).
pub fn vnc_auth_response(password: &str, challenge: &[u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (k, b) in key.iter_mut().zip(password.bytes()) {
        *k = b.reverse_bits();
    }
    let cipher = des::Des::new_from_slice(&key).expect("DES takes an 8-byte key");
    let mut out = *challenge;
    for block in out.chunks_exact_mut(8) {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    out
}

/// A logged-in RFB session.
pub struct RfbClient {
    stream: TcpStream,
    /// The desktop name the server announced.
    pub name: String,
    pub framebuffer: Framebuffer,
    /// The ZRLE zlib stream: one per connection, so it lives as long as the session.
    zrle: Option<Decompress>,
    /// The four Tight zlib streams, which live as long as the session.
    tight: [Option<Decompress>; 4],
    ext_clipboard: Arc<AtomicBool>,
}

impl RfbClient {
    /// Connects, negotiates the version and security, and asks for 32-bit true-colour pixels in Raw encoding.
    /// `timeout` bounds the connect and every read.
    pub fn connect(
        host: &str,
        port: u16,
        password: Option<&str>,
        timeout: Duration,
    ) -> Result<Self> {
        let addr: SocketAddr = (host, port)
            .to_socket_addrs()
            .map_err(|e| rfb_err(format!("{host}:{port}: {e}")))?
            .next()
            .ok_or_else(|| rfb_err(format!("{host}:{port}: no address")))?;
        let stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| rfb_err(format!("{addr}: {e}")))?;
        stream
            .set_read_timeout(Some(timeout))
            .and_then(|()| stream.set_write_timeout(Some(timeout)))
            .map_err(|e| rfb_err(e.to_string()))?;
        let mut c = RfbClient {
            stream,
            name: String::new(),
            framebuffer: Framebuffer {
                width: 0,
                height: 0,
                pixels: Vec::new(),
            },
            zrle: None,
            tight: [None, None, None, None],
            ext_clipboard: Arc::new(AtomicBool::new(false)),
        };
        c.handshake(password)?;
        Ok(c)
    }

    fn read_exact<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut buf = [0u8; N];
        self.stream
            .read_exact(&mut buf)
            .map_err(|e| rfb_err(format!("read: {e}")))?;
        Ok(buf)
    }

    fn read_vec(&mut self, n: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; n];
        self.stream
            .read_exact(&mut buf)
            .map_err(|e| rfb_err(format!("read: {e}")))?;
        Ok(buf)
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.read_exact()?))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.read_exact()?))
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.stream
            .write_all(bytes)
            .map_err(|e| rfb_err(format!("write: {e}")))
    }

    fn reason(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        let text = self.read_vec(n.min(64 * 1024))?;
        Ok(String::from_utf8_lossy(&text).into_owned())
    }

    fn handshake(&mut self, password: Option<&str>) -> Result<()> {
        let version: [u8; 12] = self.read_exact()?;
        let minor = match &version {
            b"RFB 003.008\n" => 8,
            b"RFB 003.007\n" => 7,
            v if v.starts_with(b"RFB 003.") && v[8..11] > b"008"[..] => 8,
            v => {
                return Err(rfb_err(format!(
                    "unsupported server version {:?}",
                    String::from_utf8_lossy(v).trim()
                )))
            }
        };
        self.write(if minor == 8 {
            b"RFB 003.008\n"
        } else {
            b"RFB 003.007\n"
        })?;
        let [count] = self.read_exact::<1>()?;
        if count == 0 {
            let why = self.reason()?;
            return Err(rfb_err(format!("the server refused the connection: {why}")));
        }
        let types = self.read_vec(count.into())?;
        let chosen = match password {
            Some(_) if types.contains(&SEC_VNC_AUTH) => SEC_VNC_AUTH,
            _ if types.contains(&SEC_NONE) => SEC_NONE,
            None if types.contains(&SEC_VNC_AUTH) => {
                return Err(rfb_err("the server wants a VNC password"))
            }
            _ => {
                return Err(rfb_err(format!(
                    "no supported security type among {types:?}"
                )))
            }
        };
        self.write(&[chosen])?;
        if chosen == SEC_VNC_AUTH {
            let challenge: [u8; 16] = self.read_exact()?;
            let response = vnc_auth_response(password.unwrap_or_default(), &challenge);
            self.write(&response)?;
        }
        // SecurityResult: always in 3.8; in 3.7 only after an authentication.
        if (chosen == SEC_VNC_AUTH || minor == 8) && self.u32()? != 0 {
            let why = if minor == 8 {
                format!(": {}", self.reason()?)
            } else {
                String::new()
            };
            return Err(rfb_err(format!("VNC authentication failed{why}")));
        }
        // ClientInit: share the desktop with other clients.
        self.write(&[1])?;
        let width = self.u16()?;
        let height = self.u16()?;
        let _server_format: [u8; 16] = self.read_exact()?;
        let name_len = self.u32()? as usize;
        self.name = String::from_utf8_lossy(&self.read_vec(name_len.min(64 * 1024))?).into_owned();
        self.framebuffer = Framebuffer {
            width,
            height,
            pixels: vec![0; usize::from(width) * usize::from(height) * 4],
        };
        // SetPixelFormat: 32 bpp, depth 24, little-endian, true colour, 8 bits per channel at shifts 16/8/0.
        let mut fmt = vec![0u8, 0, 0, 0, 32, 24, 0, 1];
        fmt.extend_from_slice(&255u16.to_be_bytes());
        fmt.extend_from_slice(&255u16.to_be_bytes());
        fmt.extend_from_slice(&255u16.to_be_bytes());
        fmt.extend_from_slice(&[16, 8, 0, 0, 0, 0]);
        self.write(&fmt)?;
        // SetEncodings: Raw only.
        self.write(&[2, 0, 0, 1, 0, 0, 0, 0])?;
        Ok(())
    }

    /// Whether the server has answered the Extended Clipboard request.
    pub fn utf8_clipboard(&self) -> bool {
        self.ext_clipboard.load(Ordering::Acquire)
    }

    /// Tells the server which encodings this client takes, best first. [`WINDOW_ENCODINGS`] is the window's list.
    pub fn set_encodings(&mut self, encodings: &[i32]) -> Result<()> {
        self.write(&set_encodings_bytes(encodings))
    }

    /// A second handle on the socket for sending input and update requests from another thread.
    pub fn writer(&self) -> Result<RfbWriter> {
        let stream = self
            .stream
            .try_clone()
            .map_err(|e| rfb_err(format!("clone: {e}")))?;
        Ok(RfbWriter {
            stream,
            ext_clipboard: Arc::clone(&self.ext_clipboard),
        })
    }

    /// Changes how long a read may block (`None`: forever, which a streaming session wants).
    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) -> Result<()> {
        self.stream
            .set_read_timeout(timeout)
            .map_err(|e| rfb_err(e.to_string()))
    }

    /// The screen's size in pixels as the server announced it at login.
    pub fn size(&self) -> (u16, u16) {
        (self.framebuffer.width, self.framebuffer.height)
    }

    /// Presses (`down`) or releases a key. `keysym` is an X11 keysym, as RFB's KeyEvent carries it.
    pub fn key_event(&mut self, keysym: u32, down: bool) -> Result<()> {
        let mut msg = vec![4u8, u8::from(down), 0, 0];
        msg.extend_from_slice(&keysym.to_be_bytes());
        self.write(&msg)
    }

    /// Moves the pointer to `(x, y)` with `buttons` held (bit 0 left, bit 1 middle, bit 2 right, bits 3 and 4 the
    /// wheel up and down): one PointerEvent.
    pub fn pointer_event(&mut self, buttons: u8, x: u16, y: u16) -> Result<()> {
        let mut msg = vec![5u8, buttons];
        msg.extend_from_slice(&x.to_be_bytes());
        msg.extend_from_slice(&y.to_be_bytes());
        self.write(&msg)
    }

    /// Asks for the whole screen (or only what changed, when `incremental`) and reads until one framebuffer update
    /// has arrived. Bells, clipboard text and colour-map messages in between are skipped.
    pub fn update(&mut self, incremental: bool) -> Result<&Framebuffer> {
        let (w, h) = (self.framebuffer.width, self.framebuffer.height);
        self.write(&update_request_bytes(
            incremental,
            Rect { x: 0, y: 0, w, h },
        ))?;
        while !matches!(self.next_event()?, ServerEvent::Update { .. }) {}
        Ok(&self.framebuffer)
    }

    /// Reads one server message, applying a framebuffer update to [`RfbClient::framebuffer`]. Blocks.
    pub fn next_event(&mut self) -> Result<ServerEvent> {
        loop {
            if let Some(event) = self.next_message()? {
                return Ok(event);
            }
        }
    }

    /// Reads one server message; `None` when it was protocol traffic with nothing to report (the Extended
    /// Clipboard's capabilities and notifications).
    fn next_message(&mut self) -> Result<Option<ServerEvent>> {
        let [kind] = self.read_exact::<1>()?;
        match kind {
            0 => {
                let _pad: [u8; 1] = self.read_exact()?;
                let rects = self.u16()?;
                let mut dirty = Vec::new();
                let mut resized = false;
                let mut cursor = None;
                for _ in 0..rects {
                    match self.read_rect()? {
                        RectKind::Dirty(r) => dirty.push(r),
                        RectKind::Resized => resized = true,
                        RectKind::Cursor(c) => cursor = Some(c),
                    }
                }
                if resized {
                    dirty = vec![Rect {
                        x: 0,
                        y: 0,
                        w: self.framebuffer.width,
                        h: self.framebuffer.height,
                    }];
                }
                Ok(Some(ServerEvent::Update {
                    dirty,
                    resized,
                    cursor,
                }))
            }
            1 => {
                let _pad: [u8; 1] = self.read_exact()?;
                let _first = self.u16()?;
                let n = self.u16()?;
                self.read_vec(usize::from(n) * 6)?;
                Ok(Some(ServerEvent::ColorMap))
            }
            2 => Ok(Some(ServerEvent::Bell)),
            3 => {
                let _pad: [u8; 3] = self.read_exact()?;
                let n = self.u32()?;
                // A negative length is the Extended Clipboard's framing.
                let len = (n as i32).unsigned_abs() as usize;
                if len > MAX_CUT_TEXT {
                    return Err(rfb_err(format!("cut text of {len} bytes")));
                }
                let bytes = self.read_vec(len)?;
                if (n as i32) < 0 {
                    return self.ext_clipboard_message(&bytes);
                }
                Ok(Some(ServerEvent::CutText(
                    bytes.iter().map(|&b| b as char).collect(),
                )))
            }
            other => Err(rfb_err(format!("unknown server message {other}"))),
        }
    }

    /// Handles one Extended Clipboard message: the server's capabilities (answered with ours, which turns UTF-8
    /// on), a notification that it has text (answered with a request), or the text itself.
    fn ext_clipboard_message(&mut self, body: &[u8]) -> Result<Option<ServerEvent>> {
        let Some(flags) = body
            .get(..4)
            .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
        else {
            return Ok(None);
        };
        if flags & CLIP_CAPS != 0 {
            self.write(&ext_clipboard_caps_bytes())?;
            self.ext_clipboard.store(true, Ordering::Release);
        } else if flags & CLIP_NOTIFY != 0 {
            if flags & CLIP_TEXT != 0 {
                self.write(&ext_clipboard_request_bytes())?;
            }
        } else if flags & CLIP_PROVIDE != 0 && flags & CLIP_TEXT != 0 {
            let mut plain = Vec::new();
            flate2::read::ZlibDecoder::new(&body[4..])
                .take(MAX_CUT_TEXT as u64 + 8)
                .read_to_end(&mut plain)
                .map_err(|e| rfb_err(format!("clipboard: {e}")))?;
            // Formats come in order, each a length and its bytes; text is the only one asked for.
            if plain.len() < 4 {
                return Ok(None);
            }
            let n = u32::from_be_bytes(plain[..4].try_into().unwrap()) as usize;
            let data = plain.get(4..4 + n.min(plain.len() - 4)).unwrap_or_default();
            let data = data.strip_suffix(&[0]).unwrap_or(data);
            let text = String::from_utf8_lossy(data).replace("\r\n", "\n");
            return Ok(Some(ServerEvent::CutText(text)));
        }
        Ok(None)
    }

    /// Reads one rectangle and applies it.
    fn read_rect(&mut self) -> Result<RectKind> {
        let x = self.u16()?;
        let y = self.u16()?;
        let w = self.u16()?;
        let h = self.u16()?;
        let encoding = i32::from_be_bytes(self.read_exact()?);
        let rect = Rect { x, y, w, h };
        if encoding == ENCODING_DESKTOP_SIZE {
            if usize::from(w) * usize::from(h) > MAX_PIXELS {
                return Err(rfb_err(format!("a {w}x{h} screen is too big")));
            }
            self.framebuffer = Framebuffer {
                width: w,
                height: h,
                pixels: vec![0; usize::from(w) * usize::from(h) * 4],
            };
            return Ok(RectKind::Resized);
        }
        if encoding == ENCODING_CURSOR {
            return Ok(RectKind::Cursor(self.read_cursor(rect)?));
        }
        let (fb_w, fb_h) = (self.framebuffer.width, self.framebuffer.height);
        match encoding {
            ENCODING_RAW => {
                let data = self.read_vec(usize::from(w) * usize::from(h) * 4)?;
                let fb_w = usize::from(fb_w);
                let fb_h = usize::from(fb_h);
                let (x, y, w, h) = (
                    usize::from(x),
                    usize::from(y),
                    usize::from(w),
                    usize::from(h),
                );
                for row in 0..h {
                    if y + row >= fb_h || x >= fb_w {
                        continue;
                    }
                    let n = w.min(fb_w - x) * 4;
                    let dst = ((y + row) * fb_w + x) * 4;
                    self.framebuffer.pixels[dst..dst + n]
                        .copy_from_slice(&data[row * w * 4..row * w * 4 + n]);
                }
            }
            ENCODING_COPY_RECT => {
                let sx = self.u16()?;
                let sy = self.u16()?;
                self.check_inside(rect)?;
                self.check_inside(Rect { x: sx, y: sy, w, h })?;
                let fb_w = usize::from(fb_w);
                let row_bytes = usize::from(w) * 4;
                let mut tmp = vec![0u8; row_bytes * usize::from(h)];
                for row in 0..usize::from(h) {
                    let src = ((usize::from(sy) + row) * fb_w + usize::from(sx)) * 4;
                    tmp[row * row_bytes..(row + 1) * row_bytes]
                        .copy_from_slice(&self.framebuffer.pixels[src..src + row_bytes]);
                }
                for row in 0..usize::from(h) {
                    let dst = ((usize::from(y) + row) * fb_w + usize::from(x)) * 4;
                    self.framebuffer.pixels[dst..dst + row_bytes]
                        .copy_from_slice(&tmp[row * row_bytes..(row + 1) * row_bytes]);
                }
            }
            ENCODING_ZRLE => {
                self.check_inside(rect)?;
                let len = self.u32()? as usize;
                if len > MAX_PIXELS * 4 {
                    return Err(rfb_err(format!("ZRLE data of {len} bytes")));
                }
                let compressed = self.read_vec(len)?;
                let inflater = self.zrle.get_or_insert_with(|| Decompress::new(true));
                let data = inflate(
                    inflater,
                    &compressed,
                    usize::from(w) * usize::from(h) * 4 + 4096,
                )?;
                zrle_decode(&data, rect, &mut self.framebuffer)?;
            }
            ENCODING_TIGHT => {
                self.check_inside(rect)?;
                self.read_tight(rect)?;
            }
            other => return Err(rfb_err(format!("unexpected encoding {other}"))),
        }
        Ok(RectKind::Dirty(rect))
    }

    /// Reads a Cursor pseudo-rectangle: `(x, y)` is the hot spot, then the image in the session's pixel format
    /// and a bitmask (one bit per pixel, rows padded to bytes, most significant bit first) of the pixels drawn.
    fn read_cursor(&mut self, rect: Rect) -> Result<Cursor> {
        let (w, h) = (usize::from(rect.w), usize::from(rect.h));
        if w > MAX_CURSOR || h > MAX_CURSOR {
            return Err(rfb_err(format!("a {w}x{h} cursor is too big")));
        }
        let pixels = self.read_vec(w * h * 4)?;
        let row = w.div_ceil(8);
        let mask = self.read_vec(row * h)?;
        let mut rgba = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let on = mask[y * row + x / 8] & (0x80 >> (x % 8)) != 0;
                rgba.extend_from_slice(&[
                    pixels[i + 2],
                    pixels[i + 1],
                    pixels[i],
                    if on { 255 } else { 0 },
                ]);
            }
        }
        Ok(Cursor {
            hot_x: rect.x,
            hot_y: rect.y,
            w: rect.w,
            h: rect.h,
            rgba,
        })
    }

    /// Reads one Tight rectangle (no JPEG: the client never asks for a quality level, so servers send none).
    /// Pixels are 3 bytes, `[red, green, blue]`, for our 32-bit depth-24 format.
    fn read_tight(&mut self, rect: Rect) -> Result<()> {
        let [control] = self.read_exact::<1>()?;
        for (i, stream) in self.tight.iter_mut().enumerate() {
            if control & (1 << i) != 0 {
                *stream = None;
            }
        }
        let kind = control >> 4;
        let (x, y, w, h) = (
            usize::from(rect.x),
            usize::from(rect.y),
            usize::from(rect.w),
            usize::from(rect.h),
        );
        let fb_w = usize::from(self.framebuffer.width);
        let put = |fb: &mut Framebuffer, px: usize, py: usize, rgb: [u8; 3]| {
            let i = ((y + py) * fb_w + x + px) * 4;
            fb.pixels[i..i + 3].copy_from_slice(&[rgb[2], rgb[1], rgb[0]]);
        };
        if kind == 8 {
            let rgb: [u8; 3] = self.read_exact()?;
            for py in 0..h {
                for px in 0..w {
                    put(&mut self.framebuffer, px, py, rgb);
                }
            }
            return Ok(());
        }
        if kind > 7 {
            return Err(rfb_err(format!("Tight compression type {kind} (JPEG)")));
        }
        let stream = usize::from(kind & 3);
        let filter = if kind & 4 != 0 {
            self.read_exact::<1>()?[0]
        } else {
            0
        };
        let mut palette: Vec<[u8; 3]> = Vec::new();
        let row_bytes = match filter {
            0 | 2 => w * 3,
            1 => {
                let n = usize::from(self.read_exact::<1>()?[0]) + 1;
                for _ in 0..n {
                    palette.push(self.read_exact()?);
                }
                if n <= 2 {
                    w.div_ceil(8)
                } else {
                    w
                }
            }
            other => return Err(rfb_err(format!("Tight filter {other}"))),
        };
        let size = row_bytes * h;
        let data = if size < 12 {
            self.read_vec(size)?
        } else {
            let mut len = usize::from(self.read_exact::<1>()?[0]);
            if len & 0x80 != 0 {
                let b = usize::from(self.read_exact::<1>()?[0]);
                len = (len & 0x7f) | ((b & 0x7f) << 7);
                if b & 0x80 != 0 {
                    len |= usize::from(self.read_exact::<1>()?[0]) << 14;
                }
            }
            if len > MAX_PIXELS * 4 {
                return Err(rfb_err(format!("Tight data of {len} bytes")));
            }
            let compressed = self.read_vec(len)?;
            let inflater = self.tight[stream].get_or_insert_with(|| Decompress::new(true));
            let out = inflate(inflater, &compressed, size)?;
            if out.len() < size {
                return Err(rfb_err("Tight data is short"));
            }
            out
        };
        match filter {
            0 => {
                for py in 0..h {
                    for px in 0..w {
                        let i = (py * w + px) * 3;
                        put(
                            &mut self.framebuffer,
                            px,
                            py,
                            [data[i], data[i + 1], data[i + 2]],
                        );
                    }
                }
            }
            1 => {
                for py in 0..h {
                    for px in 0..w {
                        let idx = if palette.len() <= 2 {
                            usize::from((data[py * row_bytes + px / 8] >> (7 - px % 8)) & 1)
                        } else {
                            usize::from(data[py * row_bytes + px])
                        };
                        let rgb = *palette
                            .get(idx)
                            .ok_or_else(|| rfb_err("Tight palette index out of range"))?;
                        put(&mut self.framebuffer, px, py, rgb);
                    }
                }
            }
            _ => {
                // Gradient: each byte is the difference from left + above - above-left, per channel.
                let mut prev = vec![[0u8; 3]; w];
                for py in 0..h {
                    let mut left = [0u8; 3];
                    let mut up_left = [0u8; 3];
                    for px in 0..w {
                        let mut rgb = [0u8; 3];
                        for (c, out) in rgb.iter_mut().enumerate() {
                            let pred = (i32::from(left[c]) + i32::from(prev[px][c])
                                - i32::from(up_left[c]))
                            .clamp(0, 255);
                            *out = data[(py * w + px) * 3 + c].wrapping_add(pred as u8);
                        }
                        up_left = prev[px];
                        prev[px] = rgb;
                        left = rgb;
                        put(&mut self.framebuffer, px, py, rgb);
                    }
                }
            }
        }
        Ok(())
    }

    fn check_inside(&self, r: Rect) -> Result<()> {
        if u32::from(r.x) + u32::from(r.w) > u32::from(self.framebuffer.width)
            || u32::from(r.y) + u32::from(r.h) > u32::from(self.framebuffer.height)
        {
            return Err(rfb_err(format!(
                "a {}x{} rectangle at {},{} lies outside the {}x{} screen",
                r.w, r.h, r.x, r.y, self.framebuffer.width, self.framebuffer.height
            )));
        }
        Ok(())
    }
}

/// What one rectangle of an update was.
enum RectKind {
    /// Pixels changed here.
    Dirty(Rect),
    /// A DesktopSize pseudo-rectangle: the framebuffer was reallocated.
    Resized,
    Cursor(Cursor),
}

/// Inflates one ZRLE or Tight rectangle's zlib data on the connection's running stream. Each rectangle ends on a sync
/// flush, so everything it holds comes out; `limit` bounds the output.
fn inflate(d: &mut Decompress, input: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(limit.min(1 << 20));
    let mut consumed = 0usize;
    loop {
        if out.capacity() - out.len() < 4096 {
            out.reserve(64 * 1024);
        }
        let (in0, out0) = (d.total_in(), d.total_out());
        d.decompress_vec(&input[consumed..], &mut out, FlushDecompress::Sync)
            .map_err(|e| rfb_err(format!("zlib: {e}")))?;
        consumed += (d.total_in() - in0) as usize;
        if out.len() > limit {
            return Err(rfb_err("compressed data inflates past its rectangle"));
        }
        let progressed = d.total_in() != in0 || d.total_out() != out0;
        if (consumed >= input.len() && out.len() < out.capacity()) || !progressed {
            return Ok(out);
        }
    }
}

/// Decodes inflated ZRLE data for `rect` into the framebuffer. CPIXELs are 3 bytes (`[blue, green, red]`) for our
/// 32-bit, depth-24 format; tiles are 64x64, left to right, top to bottom.
fn zrle_decode(data: &[u8], rect: Rect, fb: &mut Framebuffer) -> Result<()> {
    struct Cur<'a>(&'a [u8]);
    impl Cur<'_> {
        fn take(&mut self, n: usize) -> Result<&[u8]> {
            if self.0.len() < n {
                return Err(rfb_err("ZRLE data ends early"));
            }
            let (a, b) = self.0.split_at(n);
            self.0 = b;
            Ok(a)
        }
        fn byte(&mut self) -> Result<u8> {
            Ok(self.take(1)?[0])
        }
        fn pixel(&mut self) -> Result<[u8; 4]> {
            let p = self.take(3)?;
            Ok([p[0], p[1], p[2], 0])
        }
        fn run(&mut self) -> Result<usize> {
            let mut n = 1usize;
            loop {
                let b = self.byte()?;
                n += usize::from(b);
                if b != 255 {
                    return Ok(n);
                }
            }
        }
    }
    let mut cur = Cur(data);
    let fb_w = usize::from(fb.width);
    let (rx, ry, rw, rh) = (
        usize::from(rect.x),
        usize::from(rect.y),
        usize::from(rect.w),
        usize::from(rect.h),
    );
    for ty in (0..rh).step_by(64) {
        for tx in (0..rw).step_by(64) {
            let (tw, th) = ((rw - tx).min(64), (rh - ty).min(64));
            let mut tile = vec![[0u8; 4]; tw * th];
            let sub = cur.byte()?;
            let rle = sub & 0x80 != 0;
            let psize = usize::from(sub & 0x7f);
            let mut palette = Vec::with_capacity(psize);
            match (rle, psize) {
                (false, 0) => {
                    for px in tile.iter_mut() {
                        *px = cur.pixel()?;
                    }
                }
                (false, 1) => tile.fill(cur.pixel()?),
                (false, 2..=16) => {
                    for _ in 0..psize {
                        palette.push(cur.pixel()?);
                    }
                    let bits = match psize {
                        2 => 1,
                        3..=4 => 2,
                        _ => 4,
                    };
                    let row_bytes = (tw * bits).div_ceil(8);
                    for row in 0..th {
                        let packed = cur.take(row_bytes)?;
                        for col in 0..tw {
                            let bit = col * bits;
                            let v = (packed[bit / 8] >> (8 - bits - bit % 8)) & ((1u8 << bits) - 1);
                            tile[row * tw + col] = *palette
                                .get(usize::from(v))
                                .ok_or_else(|| rfb_err("ZRLE palette index out of range"))?;
                        }
                    }
                }
                (true, 0) => {
                    let mut i = 0;
                    while i < tile.len() {
                        let px = cur.pixel()?;
                        let n = cur.run()?;
                        if i + n > tile.len() {
                            return Err(rfb_err("ZRLE run past its tile"));
                        }
                        tile[i..i + n].fill(px);
                        i += n;
                    }
                }
                (true, 2..=127) => {
                    for _ in 0..psize {
                        palette.push(cur.pixel()?);
                    }
                    let mut i = 0;
                    while i < tile.len() {
                        let b = cur.byte()?;
                        let px = *palette
                            .get(usize::from(b & 0x7f))
                            .ok_or_else(|| rfb_err("ZRLE palette index out of range"))?;
                        let n = if b & 0x80 != 0 { cur.run()? } else { 1 };
                        if i + n > tile.len() {
                            return Err(rfb_err("ZRLE run past its tile"));
                        }
                        tile[i..i + n].fill(px);
                        i += n;
                    }
                }
                _ => return Err(rfb_err(format!("ZRLE subencoding {sub} is not valid"))),
            }
            for row in 0..th {
                let dst = ((ry + ty + row) * fb_w + rx + tx) * 4;
                for col in 0..tw {
                    fb.pixels[dst + col * 4..dst + col * 4 + 4]
                        .copy_from_slice(&tile[row * tw + col]);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vnc_auth_matches_a_known_answer() {
        // The key for "password" is 0e86ceceeef64e26 (each byte mirrored); the expected bytes come from
        // `openssl enc -des-ecb -K 0e86ceceeef64e26 -nopad` over the challenge 00 01 .. 0f.
        let challenge: [u8; 16] = std::array::from_fn(|i| i as u8);
        let want = [
            0xb8, 0x66, 0x92, 0x41, 0x25, 0xc8, 0xee, 0xbb, 0x9d, 0xeb, 0xc1, 0xdb, 0x61, 0xc5,
            0x38, 0xe2,
        ];
        assert_eq!(vnc_auth_response("password", &challenge), want);
        // Only the first 8 bytes of the password count.
        assert_eq!(vnc_auth_response("password-longer", &challenge), want);
        assert_ne!(vnc_auth_response("passwore", &challenge), want);
    }

    #[test]
    fn input_events_are_rfb_messages() {
        use std::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"RFB 003.008\n").unwrap();
            let mut v = [0u8; 12];
            s.read_exact(&mut v).unwrap();
            s.write_all(&[1, SEC_NONE]).unwrap();
            let mut t = [0u8; 1];
            s.read_exact(&mut t).unwrap();
            s.write_all(&0u32.to_be_bytes()).unwrap();
            s.read_exact(&mut t).unwrap();
            let mut init = vec![0, 8, 0, 6];
            init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
            init.extend_from_slice(&1u32.to_be_bytes());
            init.push(b'x');
            s.write_all(&init).unwrap();
            let mut got = vec![0u8; 20 + 8 + 8 + 6];
            s.read_exact(&mut got).unwrap();
            got
        });
        let mut c = RfbClient::connect("127.0.0.1", port, None, Duration::from_secs(5)).unwrap();
        assert_eq!(c.size(), (8, 6));
        c.key_event(0xff0d, true).unwrap();
        c.pointer_event(0b101, 3, 4).unwrap();
        let got = server.join().unwrap();
        // SetPixelFormat (20 bytes) and SetEncodings (8) come first.
        assert_eq!(&got[28..36], &[4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
        assert_eq!(&got[36..42], &[5, 0b101, 0, 3, 0, 4]);
    }

    #[test]
    fn blank_means_all_black() {
        let mut fb = Framebuffer {
            width: 2,
            height: 1,
            pixels: vec![0, 0, 0, 255, 0, 0, 0, 0],
        };
        assert!(fb.is_blank(), "the unused byte does not count");
        fb.pixels[5] = 1;
        assert!(!fb.is_blank());
    }

    // ---- the streaming client, against a scripted server on loopback ----

    use flate2::{Compress, Compression, FlushCompress};
    use std::net::TcpListener;

    /// Runs `script` as an RFB 3.8 server with no security and a `w` x `h` screen, after it has read the client's
    /// SetPixelFormat and SetEncodings. Returns the port.
    fn serve(w: u16, h: u16, script: impl FnOnce(TcpStream) + Send + 'static) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"RFB 003.008\n").unwrap();
            let mut buf = [0u8; 12];
            s.read_exact(&mut buf).unwrap();
            s.write_all(&[1, SEC_NONE]).unwrap();
            let mut sel = [0u8; 1];
            s.read_exact(&mut sel).unwrap();
            s.write_all(&0u32.to_be_bytes()).unwrap();
            s.read_exact(&mut sel).unwrap(); // ClientInit
            let mut init = Vec::new();
            init.extend_from_slice(&w.to_be_bytes());
            init.extend_from_slice(&h.to_be_bytes());
            init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
            init.extend_from_slice(&4u32.to_be_bytes());
            init.extend_from_slice(b"mock");
            s.write_all(&init).unwrap();
            let mut fmt = [0u8; 20 + 8];
            s.read_exact(&mut fmt).unwrap();
            script(s);
        });
        port
    }

    fn connect(port: u16) -> RfbClient {
        RfbClient::connect("127.0.0.1", port, None, Duration::from_secs(5)).unwrap()
    }

    fn rect_header(x: u16, y: u16, w: u16, h: u16, enc: i32) -> Vec<u8> {
        let mut v = Vec::new();
        for n in [x, y, w, h] {
            v.extend_from_slice(&n.to_be_bytes());
        }
        v.extend_from_slice(&enc.to_be_bytes());
        v
    }

    fn update_msg(rects: &[Vec<u8>]) -> Vec<u8> {
        let mut v = vec![0, 0];
        v.extend_from_slice(&(rects.len() as u16).to_be_bytes());
        for r in rects {
            v.extend_from_slice(r);
        }
        v
    }

    fn px(fb: &Framebuffer, x: usize, y: usize) -> [u8; 3] {
        let i = (y * usize::from(fb.width) + x) * 4;
        [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
    }

    #[test]
    fn input_messages_have_the_wire_layout() {
        assert_eq!(
            key_event_bytes(0xffeb, true),
            [4, 1, 0, 0, 0, 0, 0xff, 0xeb]
        );
        assert_eq!(key_event_bytes(0x61, false), [4, 0, 0, 0, 0, 0, 0, 0x61]);
        assert_eq!(pointer_event_bytes(0x0102, 0x0304, 5), [5, 5, 1, 2, 3, 4]);
        assert_eq!(
            cut_text_bytes("a\u{e9}\u{20ac}"),
            [6, 0, 0, 0, 0, 0, 0, 3, b'a', 0xe9, b'?']
        );
        assert_eq!(
            set_encodings_bytes(&[ENCODING_ZRLE, ENCODING_DESKTOP_SIZE]),
            [2, 0, 0, 2, 0, 0, 0, 16, 0xff, 0xff, 0xff, 0x21]
        );
        assert_eq!(
            update_request_bytes(
                true,
                Rect {
                    x: 1,
                    y: 2,
                    w: 3,
                    h: 4
                }
            ),
            [3, 1, 0, 1, 0, 2, 0, 3, 0, 4]
        );
    }

    #[test]
    fn rects_clip_union_and_convert_to_rgba() {
        let r = Rect {
            x: 6,
            y: 6,
            w: 10,
            h: 10,
        };
        assert_eq!(
            r.clip(8, 8),
            Rect {
                x: 6,
                y: 6,
                w: 2,
                h: 2
            }
        );
        assert!(Rect {
            x: 9,
            y: 0,
            w: 4,
            h: 4
        }
        .clip(8, 8)
        .is_empty());
        let u = Rect {
            x: 1,
            y: 1,
            w: 2,
            h: 2,
        }
        .union(Rect {
            x: 5,
            y: 0,
            w: 1,
            h: 1,
        });
        assert_eq!(
            u,
            Rect {
                x: 1,
                y: 0,
                w: 5,
                h: 3
            }
        );
        let fb = Framebuffer {
            width: 2,
            height: 1,
            pixels: vec![1, 2, 3, 0, 4, 5, 6, 0],
        };
        // Blue, green, red in the framebuffer; red, green, blue and opaque out.
        assert_eq!(fb.rgba_all(), vec![3, 2, 1, 255, 6, 5, 4, 255]);
        assert_eq!(
            fb.rgba(Rect {
                x: 1,
                y: 0,
                w: 9,
                h: 9
            }),
            vec![6, 5, 4, 255]
        );
    }

    #[test]
    fn streams_raw_copyrect_resize_and_cut_text_both_ways() {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let port = serve(4, 2, move |mut s| {
            // Raw 2x1 at (0,0), then CopyRect (0,0)-(2,1) to (2,1).
            let mut raw = rect_header(0, 0, 2, 1, ENCODING_RAW);
            raw.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);
            let mut copy = rect_header(2, 1, 2, 1, ENCODING_COPY_RECT);
            copy.extend_from_slice(&[0, 0, 0, 0]);
            s.write_all(&[2]).unwrap(); // a bell
            s.write_all(&update_msg(&[raw, copy])).unwrap();
            // The guest copies text.
            let mut cut = vec![3, 0, 0, 0];
            cut.extend_from_slice(&3u32.to_be_bytes());
            cut.extend_from_slice(b"hi\xe9");
            s.write_all(&cut).unwrap();
            // The screen grows.
            s.write_all(&update_msg(&[rect_header(
                0,
                0,
                6,
                3,
                ENCODING_DESKTOP_SIZE,
            )]))
            .unwrap();
            // What the client sends back: a key, a pointer move and cut text.
            let mut got = vec![0u8; 8 + 6 + 4 + 4 + 2];
            s.read_exact(&mut got).unwrap();
            tx.send(got).unwrap();
        });
        let mut c = connect(port);
        assert_eq!(c.name, "mock");
        assert_eq!(c.next_event().unwrap(), ServerEvent::Bell);
        match c.next_event().unwrap() {
            ServerEvent::Update { dirty, resized, .. } => {
                assert!(!resized);
                assert_eq!(dirty.len(), 2);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(px(&c.framebuffer, 1, 0), [40, 50, 60]);
        assert_eq!(px(&c.framebuffer, 2, 1), [10, 20, 30]);
        assert_eq!(px(&c.framebuffer, 3, 1), [40, 50, 60]);
        assert_eq!(
            c.next_event().unwrap(),
            ServerEvent::CutText("hi\u{e9}".into())
        );
        match c.next_event().unwrap() {
            ServerEvent::Update { dirty, resized, .. } => {
                assert!(resized);
                assert_eq!(
                    dirty,
                    vec![Rect {
                        x: 0,
                        y: 0,
                        w: 6,
                        h: 3
                    }]
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!((c.framebuffer.width, c.framebuffer.height), (6, 3));
        assert_eq!(c.framebuffer.pixels.len(), 6 * 3 * 4);

        let mut w = c.writer().unwrap();
        w.key(0xff0d, true).unwrap();
        w.pointer(300, 200, 1).unwrap();
        w.cut_text("ok").unwrap();
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(&got[..8], &key_event_bytes(0xff0d, true));
        assert_eq!(&got[8..14], &pointer_event_bytes(300, 200, 1));
        assert_eq!(&got[14..], &cut_text_bytes("ok")[..]);
    }

    /// A ZRLE encoder for the tests: every tile kind, on one zlib stream that lives across rectangles.
    struct ZrleEncoder(Compress);

    impl ZrleEncoder {
        fn new() -> Self {
            ZrleEncoder(Compress::new(Compression::default(), true))
        }

        fn rect(&mut self, x: u16, y: u16, w: u16, h: u16, tiles: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(tiles.len() + 1024);
            let before = self.0.total_in();
            self.0
                .compress_vec(tiles, &mut out, FlushCompress::Sync)
                .unwrap();
            assert_eq!((self.0.total_in() - before) as usize, tiles.len());
            let mut v = rect_header(x, y, w, h, ENCODING_ZRLE);
            v.extend_from_slice(&(out.len() as u32).to_be_bytes());
            v.extend_from_slice(&out);
            v
        }
    }

    #[test]
    fn zrle_decodes_every_tile_kind_across_rects_on_one_stream() {
        // A 70x66 screen is four tiles: 64x64, 6x64, 64x2 and 6x2.
        let mut tiles = Vec::new();
        tiles.extend_from_slice(&[1, 9, 8, 7]); // solid: b=9 g=8 r=7
                                                // Packed palette of two colours over 6x64: one byte per row, bits MSB first.
        tiles.extend_from_slice(&[2, 1, 1, 1, 2, 2, 2]);
        tiles.extend([0b1010_0000; 64]);
        // Plain RLE over 64x2 = 128 pixels: 100 of one colour, then 28 of another (run 28 = 27 + 1).
        tiles.extend_from_slice(&[128, 5, 5, 5, 99, 6, 6, 6, 27]);
        // Palette RLE over 6x2 = 12 pixels: index 0 once, index 1 for a run of 11 (bit 7 set, run 10 + 1).
        tiles.extend_from_slice(&[130, 1, 2, 3, 4, 5, 6, 0x00, 0x81, 10]);
        let mut enc = ZrleEncoder::new();
        let first = enc.rect(0, 0, 70, 66, &tiles);
        // A second rectangle, raw tiles, must decode on the same inflater.
        let mut raw = vec![0u8];
        raw.extend_from_slice(&[11, 12, 13, 21, 22, 23]);
        let second = enc.rect(0, 0, 2, 1, &raw);
        let port = serve(70, 66, move |mut s| {
            s.write_all(&update_msg(&[first])).unwrap();
            s.write_all(&update_msg(&[second])).unwrap();
            let mut hold = [0u8; 1];
            let _ = s.read(&mut hold);
        });
        let mut c = connect(port);
        assert!(matches!(
            c.next_event().unwrap(),
            ServerEvent::Update { .. }
        ));
        let fb = c.framebuffer.clone();
        assert_eq!(px(&fb, 0, 0), [9, 8, 7]);
        assert_eq!(px(&fb, 63, 63), [9, 8, 7]);
        // Second tile: columns alternate palette[1], palette[0], palette[1]... starting with bit 1.
        assert_eq!(px(&fb, 64, 0), [2, 2, 2]);
        assert_eq!(px(&fb, 65, 0), [1, 1, 1]);
        assert_eq!(px(&fb, 66, 40), [2, 2, 2]);
        // Third tile (rows 64-65, columns 0-63): 100 pixels of 5s, then 6s.
        assert_eq!(px(&fb, 0, 64), [5, 5, 5]);
        assert_eq!(px(&fb, 36, 64), [5, 5, 5]); // pixel 36
        assert_eq!(px(&fb, 63, 64), [5, 5, 5]);
        assert_eq!(px(&fb, 35, 65), [5, 5, 5]); // pixel 64 + 35 = 99
        assert_eq!(px(&fb, 36, 65), [6, 6, 6]); // pixel 100
                                                // Fourth tile: one pixel of palette[0], then eleven of palette[1].
        assert_eq!(px(&fb, 64, 64), [1, 2, 3]);
        assert_eq!(px(&fb, 65, 64), [4, 5, 6]);
        assert_eq!(px(&fb, 69, 65), [4, 5, 6]);
        assert!(matches!(
            c.next_event().unwrap(),
            ServerEvent::Update { .. }
        ));
        assert_eq!(px(&c.framebuffer, 0, 0), [11, 12, 13]);
        assert_eq!(px(&c.framebuffer, 1, 0), [21, 22, 23]);
        assert_eq!(px(&c.framebuffer, 2, 0), [9, 8, 7], "the rest is untouched");
    }

    #[test]
    fn broken_zrle_and_out_of_range_rects_are_errors_not_panics() {
        let mut enc = ZrleEncoder::new();
        let bad_tile = enc.rect(0, 0, 2, 2, &[77]); // subencoding 77 is not valid
        let short = enc.rect(0, 0, 2, 2, &[0, 1, 2, 3]); // raw tile missing most of its pixels
        let mut copy = rect_header(0, 0, 4, 4, ENCODING_COPY_RECT);
        copy.extend_from_slice(&[0, 3, 0, 3]); // source runs off the 4x4 screen
        let port = serve(4, 4, move |mut s| {
            s.write_all(&update_msg(&[bad_tile])).unwrap();
            let mut hold = [0u8; 1];
            let _ = s.read(&mut hold);
        });
        assert!(connect(port).next_event().is_err());
        let port = serve(4, 4, move |mut s| {
            s.write_all(&update_msg(&[short])).unwrap();
            let mut hold = [0u8; 1];
            let _ = s.read(&mut hold);
        });
        assert!(connect(port).next_event().is_err());
        let port = serve(4, 4, move |mut s| {
            s.write_all(&update_msg(&[copy])).unwrap();
            let mut hold = [0u8; 1];
            let _ = s.read(&mut hold);
        });
        assert!(connect(port).next_event().is_err());
    }

    /// Compresses `plain` on a running zlib stream and ends it on a sync flush, as Tight and ZRLE servers do.
    fn deflate(z: &mut Compress, plain: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(plain.len() + 64);
        z.compress_vec(plain, &mut out, FlushCompress::Sync)
            .unwrap();
        out
    }

    /// A Tight rectangle: control byte, optional filter and palette, then the pixel data (compressed with the
    /// compact length when it is 12 bytes or more).
    fn tight_rect(
        r: (u16, u16, u16, u16),
        control: u8,
        head: &[u8],
        data: &[u8],
        z: Option<&mut Compress>,
    ) -> Vec<u8> {
        let mut v = rect_header(r.0, r.1, r.2, r.3, ENCODING_TIGHT);
        v.push(control);
        v.extend_from_slice(head);
        match z {
            Some(z) if data.len() >= 12 => {
                let c = deflate(z, data);
                let n = c.len();
                assert!(n < 1 << 14);
                if n < 0x80 {
                    v.push(n as u8);
                } else {
                    v.extend_from_slice(&[(n & 0x7f) as u8 | 0x80, (n >> 7) as u8]);
                }
                v.extend_from_slice(&c);
            }
            _ => v.extend_from_slice(data),
        }
        v
    }

    #[test]
    fn tight_decodes_fill_copy_palette_and_gradient_on_shared_streams() {
        let mut z0 = Compress::new(Compression::default(), true);
        let mut z1 = Compress::new(Compression::default(), true);
        // Fill the 8x4 screen with RGB (1, 2, 3).
        let fill = tight_rect((0, 0, 8, 4), 0x80, &[1, 2, 3], &[], None);
        // Copy filter (explicit, filter 0) on stream 0, 2x2 = 12 bytes, compressed.
        let copy_data = [10, 11, 12, 20, 21, 22, 30, 31, 32, 40, 41, 42];
        let copy = tight_rect((0, 0, 2, 2), 0x40, &[0], &copy_data, Some(&mut z0));
        // Implicit copy, 1x1 = 3 bytes, sent as is.
        let tiny = tight_rect((7, 3, 1, 1), 0x00, &[], &[7, 8, 9], None);
        // Two-colour palette over 8x1, one bit per pixel, stream 1: bits 10100000.
        let mut pal2 = rect_header(0, 3, 8, 1, ENCODING_TIGHT);
        pal2.extend_from_slice(&[0x50, 1, 1, 100, 101, 102, 200, 201, 202, 0b1010_0000]);
        // 256-colour style palette (3 entries): 4x3 indices, stream 1, compressed (12 bytes).
        let idx = [0u8, 1, 2, 0, 1, 2, 0, 1, 2, 2, 1, 0];
        let pal3 = tight_rect(
            (2, 0, 4, 3),
            0x50,
            &[1, 2, 50, 51, 52, 60, 61, 62, 70, 71, 72],
            &idx,
            Some(&mut z1),
        );
        // Gradient 3x2 on stream 0: first pixel absolute, the rest relative to the prediction.
        let grad_data = [
            10, 20, 30, 1, 1, 1, 1, 1, 1, // row 0
            2, 2, 2, 0, 0, 0, 0, 0, 0, // row 1
        ];
        let mut grad = rect_header(5, 0, 3, 2, ENCODING_TIGHT);
        grad.extend_from_slice(&[0x40, 2]);
        let c = deflate(&mut z0, &grad_data);
        grad.push(c.len() as u8);
        grad.extend_from_slice(&c);
        // The server resets nothing here; a final rectangle resets stream 0 and starts a new one.
        let mut z0b = Compress::new(Compression::default(), true);
        let reset = tight_rect((0, 2, 2, 2), 0x01 | 0x40, &[0], &copy_data, Some(&mut z0b));
        let port = serve(8, 4, move |mut s| {
            for r in [fill, copy, tiny, pal2, pal3, grad, reset] {
                s.write_all(&update_msg(&[r])).unwrap();
            }
            let mut hold = [0u8; 1];
            let _ = s.read(&mut hold);
        });
        let mut c = connect(port);
        // Tight pixels are RGB on the wire; the framebuffer holds blue, green, red.
        c.next_event().unwrap();
        assert_eq!(px(&c.framebuffer, 6, 3), [3, 2, 1]);
        c.next_event().unwrap();
        assert_eq!(px(&c.framebuffer, 0, 0), [12, 11, 10]);
        assert_eq!(px(&c.framebuffer, 1, 1), [42, 41, 40]);
        c.next_event().unwrap();
        assert_eq!(px(&c.framebuffer, 7, 3), [9, 8, 7]);
        c.next_event().unwrap();
        assert_eq!(px(&c.framebuffer, 0, 3), [202, 201, 200]);
        assert_eq!(px(&c.framebuffer, 1, 3), [102, 101, 100]);
        assert_eq!(px(&c.framebuffer, 2, 3), [202, 201, 200]);
        c.next_event().unwrap();
        assert_eq!(px(&c.framebuffer, 2, 0), [52, 51, 50]);
        assert_eq!(px(&c.framebuffer, 3, 0), [62, 61, 60]);
        assert_eq!(px(&c.framebuffer, 2, 2), [72, 71, 70]);
        c.next_event().unwrap();
        // (5,0) is absolute; (6,0) = left + 1; (5,1) = up + 2; (6,1) = left + up - upleft + 0.
        assert_eq!(px(&c.framebuffer, 5, 0), [30, 20, 10]);
        assert_eq!(px(&c.framebuffer, 6, 0), [31, 21, 11]);
        assert_eq!(px(&c.framebuffer, 7, 0), [32, 22, 12]);
        assert_eq!(px(&c.framebuffer, 5, 1), [32, 22, 12]);
        assert_eq!(px(&c.framebuffer, 6, 1), [33, 23, 13]);
        c.next_event().unwrap();
        assert_eq!(px(&c.framebuffer, 1, 3), [42, 41, 40]);
    }

    #[test]
    fn tight_jpeg_and_bad_palette_indices_are_errors_not_panics() {
        let mut jpeg = rect_header(0, 0, 1, 1, ENCODING_TIGHT);
        jpeg.push(0x90);
        let mut bad = rect_header(0, 0, 4, 1, ENCODING_TIGHT);
        bad.extend_from_slice(&[0x40, 1, 2, 0, 0, 0, 1, 1, 1, 2, 2, 2]);
        bad.extend_from_slice(&[0, 1, 9, 0]); // index 9 of 3
        for rect in [jpeg, bad] {
            let port = serve(4, 4, move |mut s| {
                s.write_all(&update_msg(&[rect])).unwrap();
                let mut hold = [0u8; 1];
                let _ = s.read(&mut hold);
            });
            assert!(connect(port).next_event().is_err());
        }
    }

    #[test]
    fn the_cursor_pseudo_encoding_gives_the_pointer_shape() {
        // A 3x2 cursor with hot spot (1, 0): pixels `[blue, green, red, unused]`, then a 1-byte-per-row mask.
        let mut cur = rect_header(1, 0, 3, 2, ENCODING_CURSOR);
        for i in 0..6u8 {
            cur.extend_from_slice(&[i, i + 10, i + 20, 0]);
        }
        cur.extend_from_slice(&[0b1010_0000, 0b0100_0000]);
        let hide = rect_header(0, 0, 0, 0, ENCODING_CURSOR);
        let mut raw = rect_header(0, 0, 1, 1, ENCODING_RAW);
        raw.extend_from_slice(&[1, 2, 3, 0]);
        let port = serve(4, 2, move |mut s| {
            s.write_all(&update_msg(&[raw, cur])).unwrap();
            s.write_all(&update_msg(&[hide])).unwrap();
            let mut hold = [0u8; 1];
            let _ = s.read(&mut hold);
        });
        let mut c = connect(port);
        match c.next_event().unwrap() {
            ServerEvent::Update { dirty, cursor, .. } => {
                assert_eq!(dirty.len(), 1, "the cursor is not a changed region");
                let cursor = cursor.unwrap();
                assert_eq!(
                    (cursor.hot_x, cursor.hot_y, cursor.w, cursor.h),
                    (1, 0, 3, 2)
                );
                assert_eq!(&cursor.rgba[..4], &[20, 10, 0, 255]);
                assert_eq!(cursor.rgba[7], 0, "a clear mask bit is transparent");
                assert_eq!(&cursor.rgba[8..12], &[22, 12, 2, 255]);
                assert_eq!(&cursor.rgba[12..16], &[23, 13, 3, 0]);
                assert_eq!(cursor.rgba[19], 255);
                assert_eq!(cursor.rgba[23], 0);
            }
            other => panic!("{other:?}"),
        }
        match c.next_event().unwrap() {
            ServerEvent::Update { cursor, dirty, .. } => {
                assert!(dirty.is_empty());
                assert_eq!(cursor.unwrap().w, 0);
            }
            other => panic!("{other:?}"),
        }
        // A cursor over the size limit is refused, not allocated.
        let huge = rect_header(0, 0, 600, 600, ENCODING_CURSOR);
        let port = serve(4, 2, move |mut s| {
            s.write_all(&update_msg(&[huge])).unwrap();
            let mut hold = [0u8; 1];
            let _ = s.read(&mut hold);
        });
        assert!(connect(port).next_event().is_err());
    }

    fn ext_server_message(flags: u32, payload: &[u8]) -> Vec<u8> {
        let mut body = flags.to_be_bytes().to_vec();
        body.extend_from_slice(payload);
        let mut v = vec![3, 0, 0, 0];
        v.extend_from_slice(&(-(body.len() as i32)).to_be_bytes());
        v.extend_from_slice(&body);
        v
    }

    fn zlib(plain: &[u8]) -> Vec<u8> {
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(plain).unwrap();
        z.finish().unwrap()
    }

    /// Reads one client cut-text message, returning its (signed) length and body.
    fn read_cut_text(s: &mut TcpStream) -> (i32, Vec<u8>) {
        let mut head = [0u8; 8];
        s.read_exact(&mut head).unwrap();
        assert_eq!(head[0], 6);
        let n = i32::from_be_bytes(head[4..].try_into().unwrap());
        let mut body = vec![0u8; n.unsigned_abs() as usize];
        s.read_exact(&mut body).unwrap();
        (n, body)
    }

    #[test]
    fn the_extended_clipboard_carries_utf8_both_ways() {
        let (tx, rx) = std::sync::mpsc::channel::<(i32, Vec<u8>)>();
        let port = serve(2, 2, move |mut s| {
            // The server's capabilities: text, all actions but peek, 1 MiB.
            let caps = CLIP_CAPS | CLIP_TEXT | CLIP_REQUEST | CLIP_NOTIFY | CLIP_PROVIDE;
            s.write_all(&ext_server_message(caps, &(1u32 << 20).to_be_bytes()))
                .unwrap();
            // The client answers with its own capabilities.
            tx.send(read_cut_text(&mut s)).unwrap();
            // The guest announces text; the client requests it; the server provides it (CRLF, NUL).
            s.write_all(&ext_server_message(CLIP_NOTIFY | CLIP_TEXT, &[]))
                .unwrap();
            tx.send(read_cut_text(&mut s)).unwrap();
            let text = "caf\u{e9} \u{1f600}\r\nline 2\0".as_bytes();
            let mut plain = (text.len() as u32).to_be_bytes().to_vec();
            plain.extend_from_slice(text);
            s.write_all(&ext_server_message(CLIP_PROVIDE | CLIP_TEXT, &zlib(&plain)))
                .unwrap();
            // The client provides text of its own.
            tx.send(read_cut_text(&mut s)).unwrap();
            let mut hold = [0u8; 1];
            let _ = s.read(&mut hold);
        });
        let mut c = connect(port);
        let mut w = c.writer().unwrap();
        assert!(!c.utf8_clipboard() && !w.utf8_clipboard());
        assert_eq!(
            c.next_event().unwrap(),
            ServerEvent::CutText("caf\u{e9} \u{1f600}\nline 2".into())
        );
        assert!(c.utf8_clipboard() && w.utf8_clipboard());
        let (n, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            &ext_clipboard_caps_bytes()[4..],
            &[&n.to_be_bytes()[..], &body].concat()[..]
        );
        let (_, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(body, (CLIP_REQUEST | CLIP_TEXT).to_be_bytes());

        w.cut_text("na\u{ef}ve \u{20ac}\nz").unwrap();
        let (n, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(n < 0);
        assert_eq!(&body[..4], (CLIP_PROVIDE | CLIP_TEXT).to_be_bytes());
        let mut plain = Vec::new();
        flate2::read::ZlibDecoder::new(&body[4..])
            .read_to_end(&mut plain)
            .unwrap();
        let len = u32::from_be_bytes(plain[..4].try_into().unwrap()) as usize;
        assert_eq!(&plain[4..4 + len], "na\u{ef}ve \u{20ac}\r\nz\0".as_bytes());
    }

    #[test]
    fn without_the_extended_clipboard_text_stays_latin1() {
        let (tx, rx) = std::sync::mpsc::channel::<(i32, Vec<u8>)>();
        let port = serve(2, 2, move |mut s| {
            tx.send(read_cut_text(&mut s)).unwrap();
        });
        let c = connect(port);
        let mut w = c.writer().unwrap();
        assert!(!w.utf8_clipboard());
        w.cut_text("a\u{e9}\u{20ac}").unwrap();
        let (n, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((n, body), (3, vec![b'a', 0xe9, b'?']));
    }

    #[test]
    fn the_window_asks_for_the_new_encodings() {
        let bytes = set_encodings_bytes(&WINDOW_ENCODINGS);
        let has = |e: i32| bytes.windows(4).any(|w| w == e.to_be_bytes());
        assert!(has(ENCODING_CURSOR) && has(ENCODING_TIGHT));
        assert!(bytes.windows(4).any(|w| w == [0xc0, 0xa1, 0xe5, 0xce]));
    }

    #[test]
    fn shutting_the_writer_wakes_a_blocked_reader() {
        let port = serve(2, 2, |mut s| {
            let mut hold = [0u8; 1];
            let _ = s.read(&mut hold);
        });
        let mut c = connect(port);
        c.set_read_timeout(None).unwrap();
        let w = c.writer().unwrap();
        let t = std::thread::spawn(move || c.next_event());
        std::thread::sleep(Duration::from_millis(100));
        w.shutdown();
        assert!(t.join().unwrap().is_err());
    }
}
