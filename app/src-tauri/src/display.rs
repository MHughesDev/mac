//! Each window receives binary messages from either an RFB session or a native frame subscription.
//!
//! Message layout, all integers big-endian, the first byte the kind:
//!
//! - `1` size: `width u16, height u16`
//! - `2` frame: `x u16, y u16, w u16, h u16`, then `w * h * 4` bytes of RGBA
//! - `3` clipboard: the guest's text, UTF-8
//! - `4` closed: the reason, UTF-8
//! - `5` cursor: `hot_x u16, hot_y u16, w u16, h u16`, then `w * h * 4` bytes of RGBA (0x0: hide the pointer)
//! - `6` complete JPEG picture from the Apple virtualization backend
//!
//! `app/src/display/protocol.ts` decodes the same layout.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use macos_emulator_core::backend::{InputEvent, KeyPress, PointerAction, PointerButton};
use macos_emulator_core::frames::Subscription;
use macos_emulator_core::{DeviceId, DisplayEvent, DisplaySession, Emulator};

pub const KIND_SIZE: u8 = 1;
pub const KIND_FRAME: u8 = 2;
pub const KIND_CLIPBOARD: u8 = 3;
pub const KIND_CLOSED: u8 = 4;
pub const KIND_CURSOR: u8 = 5;
const KIND_JPEG: u8 = 6;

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

/// A native display has no RFB clipboard or socket. Keep its subscription inside
/// this process so neither an endpoint nor a bearer token reaches the webview.
pub enum Screen {
    Rfb(Box<DisplaySession>),
    Native {
        emulator: Arc<Emulator>,
        device: DeviceId,
        buttons: Mutex<u8>,
        stopped: Arc<AtomicBool>,
    },
}

impl Screen {
    pub fn native(
        emulator: Arc<Emulator>,
        device: DeviceId,
        subscription: Subscription,
        send: impl Fn(Vec<u8>) -> bool + Send + 'static,
    ) -> Result<Self, String> {
        let stopped = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&stopped);
        std::thread::Builder::new()
            .name("desktop-frames".into())
            .spawn(move || {
                let mut last = Instant::now();
                while !cancel.load(Ordering::Acquire) {
                    match subscription.frames.recv_timeout(Duration::from_millis(100)) {
                        Ok(frame) => {
                            if cancel.load(Ordering::Acquire) {
                                break;
                            }
                            let mut bytes = Vec::with_capacity(frame.jpeg.len() + 1);
                            bytes.push(KIND_JPEG);
                            bytes.extend_from_slice(&frame.jpeg);
                            if !send(bytes) {
                                break;
                            }
                            last = Instant::now();
                        }
                        Err(RecvTimeoutError::Timeout) if last.elapsed() < Duration::from_secs(15) => {}
                        Err(reason) => {
                            let message = match reason {
                                RecvTimeoutError::Timeout => "No display frames received. Check Screen Recording access for vz-helper and reconnect.",
                                RecvTimeoutError::Disconnected => "The virtual machine display stopped.",
                            };
                            send(text_message(KIND_CLOSED, message));
                            break;
                        }
                    }
                }
                cancel.store(true, Ordering::Release);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self::Native {
            emulator,
            device,
            buttons: Mutex::new(0),
            stopped,
        })
    }

    fn close(&self) {
        match self {
            Self::Rfb(s) => s.close(),
            Self::Native { stopped, .. } => stopped.store(true, Ordering::Release),
        }
    }

    pub fn key(&self, keysym: u32, down: bool) -> Result<(), String> {
        match self {
            Self::Rfb(s) => s.key(keysym, down),
            Self::Native {
                emulator,
                device,
                stopped,
                ..
            } => {
                if stopped.load(Ordering::Acquire) {
                    return Err("The display is disconnected.".into());
                }
                emulator.send_input(
                    device,
                    &InputEvent::Key {
                        keysym,
                        press: if down { KeyPress::Down } else { KeyPress::Up },
                        modifiers: vec![],
                    },
                )
            }
        }
        .map_err(|e| e.to_string())
    }

    pub fn pointer(&self, x: u16, y: u16, mask: u8) -> Result<(), String> {
        match self {
            Self::Rfb(s) => s.pointer(x, y, mask).map_err(|e| e.to_string()),
            Self::Native {
                emulator,
                device,
                buttons,
                stopped,
            } => {
                let mut held = buttons.lock().unwrap_or_else(|e| e.into_inner());
                pointer_events(&mut held, x, y, mask, |event| {
                    if stopped.load(Ordering::Acquire) {
                        return Err("The display is disconnected.".into());
                    }
                    emulator
                        .send_input(device, &event)
                        .map_err(|e| e.to_string())
                })
            }
        }
    }

    pub fn cut_text(&self, text: &str) -> Result<(), String> {
        match self {
            Self::Rfb(s) => s.cut_text(text).map_err(|e| e.to_string()),
            Self::Native { .. } => Err("Clipboard sharing is unavailable on this display.".into()),
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if let Self::Native { stopped, .. } = self {
            stopped.store(true, Ordering::Release);
        }
    }
}

// The webview sends a complete RFB button mask, but native input takes transitions.
// Advance the stored state only after the helper accepts each change.
fn pointer_events(
    held: &mut u8,
    x: u16,
    y: u16,
    mask: u8,
    mut send: impl FnMut(InputEvent) -> Result<(), String>,
) -> Result<(), String> {
    let pointer = |action, button, dy| InputEvent::Pointer {
        action,
        button,
        x: x.into(),
        y: y.into(),
        dx: 0,
        dy,
        modifiers: vec![],
    };
    let changed = *held ^ mask;
    // The native helper treats every non-right button as left. Never turn a middle click into a left click.
    for (bit, button) in [(1, PointerButton::Left), (4, PointerButton::Right)] {
        if changed & bit != 0 {
            let action = if mask & bit == 0 {
                PointerAction::Up
            } else {
                PointerAction::Down
            };
            send(pointer(action, button, 0))?;
            *held ^= bit;
        }
    }
    if mask & 24 != 0 {
        send(pointer(
            PointerAction::Scroll,
            PointerButton::Left,
            if mask & 8 != 0 { -1 } else { 1 },
        ))?;
    } else if changed & 5 == 0 {
        send(pointer(PointerAction::Move, PointerButton::Left, 0))?;
    }
    Ok(())
}

/// The open screens, by device id.
#[derive(Default)]
pub struct Displays {
    sessions: Mutex<HashMap<String, Arc<Screen>>>,
}

impl Displays {
    /// Keeps `session` for `id`, closing the one it replaces.
    pub fn insert(&self, id: &str, session: Screen) {
        let old = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), Arc::new(session));
        if let Some(old) = old {
            old.close();
        }
    }

    pub fn get(&self, id: &str) -> Result<Arc<Screen>, String> {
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
    fn native_drag_scroll_release_and_failed_transitions() {
        use PointerAction::{Down, Move, Scroll, Up};
        use PointerButton::{Left, Right};
        let mut held = 0;
        let mut events = vec![];
        for mask in [1, 1, 17, 0, 4, 0, 8] {
            pointer_events(&mut held, 100, 50, mask, |event| {
                let InputEvent::Pointer {
                    action,
                    button,
                    x: 100,
                    y: 50,
                    dy,
                    ..
                } = event
                else {
                    panic!("unexpected pointer event")
                };
                events.push((action, button, dy));
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(
            events,
            [
                (Down, Left, 0),
                (Move, Left, 0),
                (Scroll, Left, 1),
                (Up, Left, 0),
                (Down, Right, 0),
                (Up, Right, 0),
                (Scroll, Left, -1)
            ]
        );
        assert!(pointer_events(&mut held, 0, 0, 1, |_| Err("gone".into())).is_err());
        assert_eq!(held, 0);
    }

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
