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

use macos_emulator_core::backend::{DesktopDisplay, DisplayInput};
use macos_emulator_core::backend::{InputEvent, KeyPress, PointerAction, PointerButton};
use macos_emulator_core::{DisplayEvent, DisplaySession};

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

#[derive(Default)]
struct HeldInput {
    keys: Vec<u32>,
    buttons: u8,
    point: (u16, u16),
}

/// Input and teardown share one lock so a pending down cannot land after the final up.
pub struct NativeInput {
    send: DisplayInput,
    held: Mutex<HeldInput>,
    stopped: AtomicBool,
}

fn key_event(keysym: u32, press: KeyPress) -> InputEvent {
    InputEvent::Key {
        keysym,
        press,
        modifiers: vec![],
    }
}

impl NativeInput {
    fn new(send: DisplayInput) -> Self {
        Self {
            send,
            held: Mutex::new(HeldInput::default()),
            stopped: AtomicBool::new(false),
        }
    }

    fn key(&self, keysym: u32, down: bool) -> Result<(), String> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopped.load(Ordering::Acquire) {
            return Err("The display is disconnected.".into());
        }
        let pressed = held.keys.contains(&keysym);
        if !down && !pressed {
            return Ok(());
        }
        let press = if down { KeyPress::Down } else { KeyPress::Up };
        (self.send)(&key_event(keysym, press)).map_err(|e| e.to_string())?;
        if !down {
            held.keys.retain(|k| *k != keysym);
        } else if !pressed {
            held.keys.push(keysym);
        }
        Ok(())
    }

    fn pointer(&self, x: u16, y: u16, mask: u8) -> Result<(), String> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopped.load(Ordering::Acquire) {
            return Err("The display is disconnected.".into());
        }
        let HeldInput { buttons, point, .. } = &mut *held;
        pointer_events(buttons, x, y, mask, |event| {
            (self.send)(&event).map_err(|e| e.to_string())?;
            *point = (x, y);
            Ok(())
        })
    }

    fn close(&self) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        // The guest may already be gone. A failed release should not skip other inputs.
        if held.buttons != 0 {
            let (x, y) = held.point;
            let _ = pointer_events(&mut held.buttons, x, y, 0, |event| {
                let _ = (self.send)(&event);
                Ok(())
            });
        }
        for key in held.keys.drain(..).rev() {
            let _ = (self.send)(&key_event(key, KeyPress::Up));
        }
    }
}

/// A native display has no RFB clipboard or socket. Keep its subscription inside
/// this process so neither an endpoint nor a bearer token reaches the webview.
pub enum Screen {
    Rfb(Box<DisplaySession>),
    Native(Arc<NativeInput>),
}

impl Screen {
    pub fn native(
        desktop: DesktopDisplay,
        send: impl Fn(Vec<u8>) -> bool + Send + 'static,
    ) -> Result<Self, String> {
        let subscription = desktop.subscription;
        let input = Arc::new(NativeInput::new(desktop.input));
        let worker = Arc::clone(&input);
        std::thread::Builder::new()
            .name("desktop-frames".into())
            .spawn(move || {
                let mut last = Instant::now();
                while !worker.stopped.load(Ordering::Acquire) {
                    match subscription.frames.recv_timeout(Duration::from_millis(100)) {
                        Ok(frame) => {
                            if worker.stopped.load(Ordering::Acquire) {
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
                            worker.close();
                            send(text_message(KIND_CLOSED, message));
                            break;
                        }
                    }
                }
                worker.close();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self::Native(input))
    }

    fn close(&self) {
        match self {
            Self::Rfb(s) => s.close(),
            Self::Native(input) => input.close(),
        }
    }

    pub fn key(&self, keysym: u32, down: bool) -> Result<(), String> {
        match self {
            Self::Rfb(s) => s.key(keysym, down).map_err(|e| e.to_string()),
            Self::Native(input) => input.key(keysym, down),
        }
    }

    pub fn pointer(&self, x: u16, y: u16, mask: u8) -> Result<(), String> {
        match self {
            Self::Rfb(s) => s.pointer(x, y, mask).map_err(|e| e.to_string()),
            Self::Native(input) => input.pointer(x, y, mask),
        }
    }

    pub fn cut_text(&self, text: &str) -> Result<(), String> {
        match self {
            Self::Rfb(s) => s.cut_text(text).map_err(|e| e.to_string()),
            Self::Native(_) => Err("Clipboard sharing is unavailable on this display.".into()),
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if let Self::Native(input) = self {
            input.close();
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
        // Do not expose the replacement until the previous session has finished
        // lifting its keys. A slow guest must not block other devices' input.
        let new = Arc::new(session);
        loop {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old) = sessions.get(id).cloned() {
                drop(sessions);
                self.retire(id, old);
            } else {
                sessions.insert(id.to_string(), new);
                return;
            }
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
        if let Ok(old) = self.get(id) {
            self.retire(id, old);
        }
    }

    fn retire(&self, id: &str, old: Arc<Screen>) {
        old.close();
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if sessions.get(id).is_some_and(|s| Arc::ptr_eq(s, &old)) {
            sessions.remove(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use macos_emulator_core::rfb::Rect;

    use super::*;

    #[test]
    fn replacing_a_native_display_releases_only_its_held_inputs() {
        let (tx, rx) = std::sync::mpsc::channel();
        let old = NativeInput::new(Box::new(move |event| {
            tx.send(event.clone()).unwrap();
            Ok(())
        }));
        let displays = Displays::default();
        displays.insert("mac", Screen::Native(Arc::new(old)));
        let screen = displays.get("mac").unwrap();
        screen.key(0xffeb, true).unwrap();
        screen.key(0x63, true).unwrap();
        screen.key(0x63, true).unwrap(); // auto-repeat, still only one key to lift
        screen.key(0x64, true).unwrap();
        screen.key(0x64, false).unwrap();
        screen.pointer(8, 9, 5).unwrap();
        screen.pointer(20, 40, 5).unwrap();
        assert_eq!(rx.try_iter().count(), 8);

        let next = NativeInput::new(Box::new(|_| panic!("input went to the new session")));
        displays.insert("mac", Screen::Native(Arc::new(next)));
        assert!(screen.key(0x63, true).is_err());
        assert!(screen.pointer(4, 5, 1).is_err());
        screen.close();
        drop(screen);

        for expected in [PointerButton::Left, PointerButton::Right] {
            let InputEvent::Pointer {
                action: PointerAction::Up,
                button,
                x: 20,
                y: 40,
                ..
            } = rx.try_recv().unwrap()
            else {
                panic!("missing mouse release at the last drag location")
            };
            assert_eq!(button, expected);
        }
        assert_eq!(rx.try_recv().unwrap(), key_event(0x63, KeyPress::Up));
        assert_eq!(rx.try_recv().unwrap(), key_event(0xffeb, KeyPress::Up));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn native_close_retries_failed_key_up_but_never_lifts_a_rejected_down() {
        let (tx, rx) = std::sync::mpsc::channel();
        let input = NativeInput::new(Box::new(move |event| {
            tx.send(event.clone()).unwrap();
            if *event == key_event(2, KeyPress::Down) || *event == key_event(1, KeyPress::Up) {
                return Err(macos_emulator_core::Error::InvalidSpec("rejected".into()));
            }
            Ok(())
        }));
        input.key(3, true).unwrap();
        input.key(1, true).unwrap();
        assert!(input.key(2, true).is_err());
        assert!(input.key(1, false).is_err());
        input.key(2, false).unwrap();
        assert_eq!(rx.try_iter().count(), 4);
        input.close();
        input.close();
        assert_eq!(rx.try_recv().unwrap(), key_event(1, KeyPress::Up));
        assert_eq!(rx.try_recv().unwrap(), key_event(3, KeyPress::Up));
        assert!(rx.try_recv().is_err());
    }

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
