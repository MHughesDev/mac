//! A live view of a device's screen: the VNC session the window shows.
//!
//! [`DisplaySession`] connects to a running device's [`VncEndpoint`](crate::VncEndpoint), asks for the encodings
//! in [`WINDOW_ENCODINGS`], and runs a reader thread that applies the server's updates and reports each one as a
//! [`DisplayEvent`] (the changed rectangle as RGBA, ready for a canvas). Input goes the other way through
//! [`DisplaySession::key`], [`pointer`](DisplaySession::pointer) and [`cut_text`](DisplaySession::cut_text).
//! Nothing here knows about Tauri; the window forwards the events (MAC-E5).

use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::backend::VncEndpoint;
use crate::error::{Error, Result};
use crate::rfb::{Rect, RfbClient, RfbWriter, ServerEvent, WINDOW_ENCODINGS};

/// What the reader thread reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayEvent {
    /// The screen is this big (sent first, and again whenever the guest changes its resolution).
    Size { width: u16, height: u16 },
    /// A part of the screen changed: `rgba` holds `rect.w * rect.h` opaque pixels.
    Frame { rect: Rect, rgba: Vec<u8> },
    /// The guest copied this text.
    CutText(String),
    /// The guest's pointer changed shape: draw `rgba` (`width * height` pixels, straight alpha) with its
    /// `(hot_x, hot_y)` pixel on the pointer. A 0x0 image hides the pointer.
    Cursor {
        hot_x: u16,
        hot_y: u16,
        width: u16,
        height: u16,
        rgba: Vec<u8>,
    },
    /// The session ended (the VM stopped, or the session was closed). The last event.
    Closed(String),
}

/// A connected screen with its reader thread.
pub struct DisplaySession {
    writer: Mutex<RfbWriter>,
    reader: Mutex<Option<JoinHandle<()>>>,
    width: u16,
    height: u16,
    name: String,
}

impl DisplaySession {
    /// Logs in to `endpoint` (waiting at most `timeout`) and starts streaming to `on_event`, which runs on the
    /// reader thread. The first event is [`DisplayEvent::Size`].
    pub fn start<F>(endpoint: &VncEndpoint, timeout: Duration, on_event: F) -> Result<Self>
    where
        F: FnMut(DisplayEvent) + Send + 'static,
    {
        let mut client = RfbClient::connect(
            &endpoint.host,
            endpoint.port,
            Some(&endpoint.password),
            timeout,
        )?;
        client.set_encodings(&WINDOW_ENCODINGS)?;
        // The screen can be quiet for a long time: no read timeout while streaming.
        client.set_read_timeout(None)?;
        let mut writer = client.writer()?;
        let (width, height) = (client.framebuffer.width, client.framebuffer.height);
        let name = client.name.clone();
        let full = Rect {
            x: 0,
            y: 0,
            w: width,
            h: height,
        };
        writer.request_update(false, full)?;
        let reader = std::thread::Builder::new()
            .name("rfb-display".into())
            .spawn({
                let mut writer = client.writer()?;
                move || stream(client, &mut writer, on_event)
            })
            .map_err(|e| Error::backend("rfb", e.to_string()))?;
        Ok(DisplaySession {
            writer: Mutex::new(writer),
            reader: Mutex::new(Some(reader)),
            width,
            height,
            name,
        })
    }

    /// The screen's size when the session started.
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// The desktop name the server announced.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn with_writer(&self, f: impl FnOnce(&mut RfbWriter) -> Result<()>) -> Result<()> {
        f(&mut self.writer.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Presses or releases a key (an X11 keysym).
    pub fn key(&self, keysym: u32, down: bool) -> Result<()> {
        self.with_writer(|w| w.key(keysym, down))
    }

    /// Moves the pointer (screen pixels) with these buttons held (bit 0 left, 1 middle, 2 right, 3 wheel up,
    /// 4 wheel down).
    pub fn pointer(&self, x: u16, y: u16, buttons: u8) -> Result<()> {
        self.with_writer(|w| w.pointer(x, y, buttons))
    }

    /// Whether clipboard text goes to the guest as UTF-8 (the server speaks the Extended Clipboard). Until it
    /// answers, and when it never does, text is Latin-1 and other characters become `?`.
    pub fn utf8_clipboard(&self) -> bool {
        self.with_writer_ref(|w| w.utf8_clipboard())
    }

    fn with_writer_ref<T>(&self, f: impl FnOnce(&RfbWriter) -> T) -> T {
        f(&self.writer.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Puts text on the guest's clipboard.
    pub fn cut_text(&self, text: &str) -> Result<()> {
        self.with_writer(|w| w.cut_text(text))
    }

    /// Ends the session and waits for the reader thread. The reader's last event is [`DisplayEvent::Closed`].
    pub fn close(&self) {
        self.with_writer(|w| {
            w.shutdown();
            Ok(())
        })
        .ok();
        if let Some(t) = self.reader.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = t.join();
        }
    }
}

impl Drop for DisplaySession {
    fn drop(&mut self) {
        self.close();
    }
}

fn stream<F: FnMut(DisplayEvent)>(mut client: RfbClient, writer: &mut RfbWriter, mut on_event: F) {
    on_event(DisplayEvent::Size {
        width: client.framebuffer.width,
        height: client.framebuffer.height,
    });
    let reason = loop {
        match client.next_event() {
            Ok(ServerEvent::Update {
                dirty,
                resized,
                cursor,
            }) => {
                let fb = &client.framebuffer;
                if resized {
                    on_event(DisplayEvent::Size {
                        width: fb.width,
                        height: fb.height,
                    });
                }
                if let Some(c) = cursor {
                    on_event(DisplayEvent::Cursor {
                        hot_x: c.hot_x,
                        hot_y: c.hot_y,
                        width: c.w,
                        height: c.h,
                        rgba: c.rgba,
                    });
                }
                let bounds = dirty.iter().fold(
                    Rect {
                        x: 0,
                        y: 0,
                        w: 0,
                        h: 0,
                    },
                    |a, r| a.union(r.clip(fb.width, fb.height)),
                );
                if !bounds.is_empty() {
                    on_event(DisplayEvent::Frame {
                        rect: bounds,
                        rgba: fb.rgba(bounds),
                    });
                }
                let all = Rect {
                    x: 0,
                    y: 0,
                    w: fb.width,
                    h: fb.height,
                };
                if let Err(e) = writer.request_update(true, all) {
                    break e.to_string();
                }
            }
            Ok(ServerEvent::CutText(text)) => on_event(DisplayEvent::CutText(text)),
            Ok(ServerEvent::Bell | ServerEvent::ColorMap) => {}
            Err(e) => break e.to_string(),
        }
    };
    on_event(DisplayEvent::Closed(reason));
}
