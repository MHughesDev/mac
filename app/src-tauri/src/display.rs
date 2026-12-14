//! The screen's path to the webview: one [`DisplaySession`] per open device, whose events become small binary
//! messages on a Tauri channel (no JSON, no base64: a frame is a header and RGBA bytes).
//!
//! Message layout, all integers big-endian, the first byte the kind:
//!
//! - `1` size: `width u16, height u16`
//! - `2` frame: `x u16, y u16, w u16, h u16`, then `w * h * 4` bytes of RGBA
//! - `3` clipboard: the guest's text, UTF-8
//! - `4` closed: the reason, UTF-8
//! - `5` cursor: `hot_x u16, hot_y u16, w u16, h u16`, then `w * h * 4` bytes of RGBA (0x0: hide the pointer)
//!
//! `app/src/display/protocol.ts` decodes the same layout.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use macos_emulator_core::{DisplayEvent, DisplaySession};

pub const KIND_SIZE: u8 = 1;
pub const KIND_FRAME: u8 = 2;
pub const KIND_CLIPBOARD: u8 = 3;
pub const KIND_CLOSED: u8 = 4;
pub const KIND_CURSOR: u8 = 5;

/// Encodes one event as a channel message.
pub fn encode(event: &DisplayEvent) -> Vec<u8> {
    match event {
        DisplayEvent::Size { width, height } => {
            let mut v = vec![KIND_SIZE];
            v.extend_from_slice(&width.to_be_bytes());
            v.extend_from_slice(&height.to_be_bytes());
            v
        }
        DisplayEvent::Frame { rect, rgba } => {
            let mut v = Vec::with_capacity(9 + rgba.len());
            v.push(KIND_FRAME);
            for n in [rect.x, rect.y, rect.w, rect.h] {
                v.extend_from_slice(&n.to_be_bytes());
            }
            v.extend_from_slice(rgba);
            v
        }
        DisplayEvent::Cursor {
            hot_x,
            hot_y,
            width,
            height,
            rgba,
        } => {
            let mut v = Vec::with_capacity(9 + rgba.len());
            v.push(KIND_CURSOR);
            for n in [hot_x, hot_y, width, height] {
                v.extend_from_slice(&n.to_be_bytes());
            }
            v.extend_from_slice(rgba);
            v
        }
        DisplayEvent::CutText(text) => text_message(KIND_CLIPBOARD, text),
        DisplayEvent::Closed(reason) => text_message(KIND_CLOSED, reason),
    }
}

fn text_message(kind: u8, text: &str) -> Vec<u8> {
    let mut v = vec![kind];
    v.extend_from_slice(text.as_bytes());
    v
}

/// The open screens, by device id.
#[derive(Default)]
pub struct Displays {
    sessions: Mutex<HashMap<String, Arc<DisplaySession>>>,
}

impl Displays {
    /// Keeps `session` for `id`, closing the one it replaces.
    pub fn insert(&self, id: &str, session: DisplaySession) {
        let old = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), Arc::new(session));
        if let Some(old) = old {
            old.close();
        }
    }

    pub fn get(&self, id: &str) -> Result<Arc<DisplaySession>, String> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| "the screen is not open".to_string())
    }

    /// Closes and forgets the screen of `id`, if open.
    pub fn close(&self, id: &str) {
        let old = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        if let Some(old) = old {
            old.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use macos_emulator_core::rfb::Rect;

    use super::*;

    #[test]
    fn messages_have_the_layout_the_frontend_decodes() {
        assert_eq!(
            encode(&DisplayEvent::Size {
                width: 0x0102,
                height: 0x0304
            }),
            [1, 1, 2, 3, 4]
        );
        let frame = encode(&DisplayEvent::Frame {
            rect: Rect {
                x: 1,
                y: 2,
                w: 1,
                h: 2,
            },
            rgba: vec![9; 8],
        });
        assert_eq!(&frame[..9], [2, 0, 1, 0, 2, 0, 1, 0, 2]);
        assert_eq!(&frame[9..], [9; 8]);
        assert_eq!(encode(&DisplayEvent::CutText("é".into())), [3, 0xc3, 0xa9]);
        assert_eq!(encode(&DisplayEvent::Closed("bye".into())), b"\x04bye");
        assert_eq!(
            encode(&DisplayEvent::Cursor {
                hot_x: 1,
                hot_y: 2,
                width: 1,
                height: 1,
                rgba: vec![9, 8, 7, 255],
            }),
            [5, 0, 1, 0, 2, 0, 1, 0, 1, 9, 8, 7, 255]
        );
    }

    #[test]
    fn an_unopened_screen_is_an_error() {
        assert!(Displays::default().get("nope").is_err());
        Displays::default().close("nope");
    }
}
