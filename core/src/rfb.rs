//! A small RFB (VNC) client: enough to log in to a device's screen with its VNC password and read the
//! framebuffer. QEMU's VNC server is the device's screen; headless mode hands the same endpoint to DeviceLab
//! (MAC-E4), and the window (MAC-E5) builds on this client.
//!
//! Supported: protocol 3.7 and 3.8, security types None and VNC Authentication, 32-bit true-colour pixels, Raw
//! encoding.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use des::cipher::generic_array::GenericArray;
use des::cipher::{BlockEncrypt, KeyInit};

use crate::error::{Error, Result};

const SEC_NONE: u8 = 1;
const SEC_VNC_AUTH: u8 = 2;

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
        let mut req = vec![3u8, u8::from(incremental), 0, 0, 0, 0];
        req.extend_from_slice(&w.to_be_bytes());
        req.extend_from_slice(&h.to_be_bytes());
        self.write(&req)?;
        loop {
            let [kind] = self.read_exact::<1>()?;
            match kind {
                0 => {
                    let _pad: [u8; 1] = self.read_exact()?;
                    let rects = self.u16()?;
                    for _ in 0..rects {
                        self.read_rect()?;
                    }
                    return Ok(&self.framebuffer);
                }
                1 => {
                    let _pad: [u8; 1] = self.read_exact()?;
                    let _first = self.u16()?;
                    let n = self.u16()?;
                    self.read_vec(usize::from(n) * 6)?;
                }
                2 => {}
                3 => {
                    let _pad: [u8; 3] = self.read_exact()?;
                    let n = self.u32()? as usize;
                    self.read_vec(n)?;
                }
                other => return Err(rfb_err(format!("unknown server message {other}"))),
            }
        }
    }

    fn read_rect(&mut self) -> Result<()> {
        let x = usize::from(self.u16()?);
        let y = usize::from(self.u16()?);
        let w = usize::from(self.u16()?);
        let h = usize::from(self.u16()?);
        let encoding = i32::from_be_bytes(self.read_exact()?);
        if encoding != 0 {
            return Err(rfb_err(format!("unexpected encoding {encoding}")));
        }
        let data = self.read_vec(w * h * 4)?;
        let fb_w = usize::from(self.framebuffer.width);
        let fb_h = usize::from(self.framebuffer.height);
        for row in 0..h {
            if y + row >= fb_h || x >= fb_w {
                continue;
            }
            let n = w.min(fb_w - x) * 4;
            let dst = ((y + row) * fb_w + x) * 4;
            self.framebuffer.pixels[dst..dst + n]
                .copy_from_slice(&data[row * w * 4..row * w * 4 + n]);
        }
        Ok(())
    }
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
}
