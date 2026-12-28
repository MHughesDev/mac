//! The methods that act on one device and answer when done or at once: `health`, `logs`, `screen`,
//! `guest_connect`, the snapshots, `set_display` and the input methods.

use std::sync::{Arc, MutexGuard};
use std::time::Duration;

use macos_emulator_core::backend as core;
use macos_emulator_core::backend::StopOptions;
use macos_emulator_core::rfb::RfbClient;
use serde_json::{json, Map, Value};

use super::{Inner, Req};
use crate::devicelab_emu::catalog;
use crate::devicelab_emu::device::{Dev, DevState, Display, PState};
use crate::devicelab_emu::input::{self, PointerAction, Press};
use crate::devicelab_emu::time;
use crate::devicelab_emu::wire::{as_int, PResult, ProtoError};

/// What a blocking method produces: its result, and the events that follow it.
pub(crate) type Outcome = (PResult<Value>, Vec<(&'static str, Value)>);

/// How long one call to the guest agent may take.
const GUEST_CALL: Duration = Duration::from_secs(15);

/// The prefix of a protocol snapshot's name in the core, which keeps the core's own `clean` baseline out of reach.
const SNAP: &str = "dl.";

fn valid_snapshot_name(n: &str) -> bool {
    let b = n.as_bytes();
    (1..=64).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

impl Inner {
    /// Runs `f` on its own thread with the device marked busy, and answers with its result when done: the response
    /// first, then the events, all under the device's lock so nothing else about the device comes between.
    pub(super) fn run_blocking<F>(
        self: &Arc<Self>,
        dev: &Arc<Dev>,
        mut g: MutexGuard<'_, DevState>,
        rq: &mut Req,
        f: F,
    ) -> PResult<Value>
    where
        F: FnOnce(&Arc<Inner>, &Arc<Dev>) -> Outcome + Send + 'static,
    {
        g.busy = true;
        drop(g);
        rq.replied = true;
        // What this connection started earlier runs now: the answer to this request may be waited for.
        rq.flush();
        let (inner, dev, conn, id) = (self.clone(), dev.clone(), rq.conn.clone(), rq.id);
        std::thread::spawn(move || {
            let (result, events) = f(&inner, &dev);
            let mut g = dev.lock();
            inner.respond(&conn, Some(id), result);
            for (event, data) in events {
                inner.emit(event, data);
            }
            g.busy = false;
            drop(g);
            dev.cv.notify_all();
        });
        Ok(Value::Null)
    }

    // ----- health and logs ------------------------------------------------------------------------------------

    pub(super) fn m_health(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        if rq.p.get("device").is_none() {
            let h = self.host();
            return Ok(match &h.problem {
                None => json!({"ok": true}),
                Some(m) => json!({"ok": false, "message": m}),
            });
        }
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let g = self.lock_idle(&dev, rq);
        if g.state != PState::Running {
            return Err(Self::state_error(&g, "be health-checked"));
        }
        drop(g);
        Ok(match self.emu.device_health(&Self::core_id(&id)) {
            Ok(None) => json!({"ok": true}),
            Ok(Some(m)) => json!({"ok": false, "message": self.logs.redact(&m)}),
            Err(e) => json!({"ok": false, "message": self.logs.redact(&e.to_string())}),
        })
    }

    pub(super) fn m_logs(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let p = rq.p;
        let since =
            match p.get("since") {
                None => None,
                Some(v) => Some(v.as_str().and_then(time::parse_rfc3339).ok_or_else(|| {
                    ProtoError::bad_params("since must be an RFC 3339 timestamp")
                })?),
            };
        let limit = match p.get("limit") {
            None => 200,
            Some(v) => as_int(v)
                .filter(|n| (1..=1000).contains(n))
                .ok_or_else(|| ProtoError::bad_params("limit must be 1 to 1000"))?
                as usize,
        };
        let device = if p.get("device").is_some() {
            let id = Self::device_param(p)?;
            self.find(&id)?;
            Some(id)
        } else {
            None
        };
        let (entries, more) = self.logs.query(device.as_deref(), since, limit);
        Ok(json!({"entries": entries, "more": more}))
    }

    // ----- screen and guest bridge ----------------------------------------------------------------------------

    pub(super) fn m_screen(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let served = if self.frames_screen() {
            "frames"
        } else {
            "rfb"
        };
        match rq.p.get("kind") {
            None => {}
            Some(Value::String(k)) if k == served => {}
            Some(Value::String(k)) if k == "rfb" || k == "frames" => {
                return Err(ProtoError::unsupported(format!(
                    "this emulator serves its screen as {served}"
                )))
            }
            Some(_) => return Err(ProtoError::bad_params("kind must be rfb or frames")),
        }
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let g = self.lock_idle(&dev, rq);
        if g.state != PState::Running {
            return Err(Self::state_error(&g, "show its screen"));
        }
        if self.frames_screen() {
            let fallback = g.applied.display;
            drop(g);
            let cid = Self::core_id(&id);
            let ep = self
                .emu
                .frames(&cid)
                .map_err(|e| ProtoError::failed(e.to_string()))?
                .ok_or_else(|| ProtoError::failed("the device has no screen"))?;
            let (width, height) = self
                .emu
                .screen_size(&cid)
                .ok()
                .flatten()
                .unwrap_or((fallback.width, fallback.height));
            return Ok(json!({
                "kind": "frames",
                "url": ep.url(&id),
                "token": ep.token,
                "encodings": ep.encodings,
                "width": width,
                "height": height,
            }));
        }
        let vnc =
            g.rt.as_ref()
                .and_then(|r| r.vnc.clone())
                .ok_or_else(|| ProtoError::failed("the device has no screen"))?;
        let fallback = g.applied.display;
        drop(g);
        // The size in the descriptor is the framebuffer's, as the server says it.
        let (width, height) = RfbClient::connect(
            &vnc.host,
            vnc.port,
            Some(&vnc.password),
            Duration::from_secs(5),
        )
        .map(|c| {
            let (w, h) = c.size();
            (u32::from(w), u32::from(h))
        })
        .unwrap_or((fallback.width, fallback.height));
        Ok(json!({
            "kind": "rfb",
            "host": "127.0.0.1",
            "port": vnc.port,
            "password": vnc.password,
            "width": width,
            "height": height,
        }))
    }

    pub(super) fn m_guest_connect(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let mut g = self.lock_idle(&dev, rq);
        if g.state != PState::Running {
            return Err(Self::state_error(&g, "open the guest bridge"));
        }
        let port = g
            .guest_bridge()
            .ok_or_else(|| ProtoError::failed("the device has no guest channel"))?
            .listen()
            .map_err(|e| ProtoError::failed(format!("the guest bridge could not listen: {e}")))?;
        Ok(json!({"transport": "vsock-lines", "host": "127.0.0.1", "port": port}))
    }

    // ----- snapshots --------------------------------------------------------------------------------------------

    fn snapshot_name(p: &Map<String, Value>) -> PResult<String> {
        p.get("name")
            .and_then(Value::as_str)
            .filter(|n| valid_snapshot_name(n))
            .map(String::from)
            .ok_or_else(|| {
                ProtoError::bad_params("name must be 1 to 64 characters from A-Z a-z 0-9 . _ -, starting with a letter or digit")
            })
    }

    fn snapshot_created(secs: u64) -> String {
        time::rfc3339(secs as i64 * 1_000_000)
    }

    pub(super) fn m_snapshot_save(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let name = Self::snapshot_name(rq.p)?;
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let g = self.lock_idle(&dev, rq);
        match g.state {
            PState::Stopped => {}
            PState::Running if self.snapshot_live() => {}
            _ => return Err(Self::state_error(&g, "be snapshotted")),
        }
        self.run_blocking(&dev, g, rq, move |inner, _| {
            let cid = Self::core_id(&id);
            let core = format!("{SNAP}{name}");
            inner.log(Some(&id), "info", &format!("Saving snapshot {name}."));
            let result = inner
                .emu
                .snapshot(&cid, &core)
                .and_then(|()| inner.emu.snapshots(&cid));
            match result {
                Ok(list) => {
                    let created = list.iter().find(|s| s.name == core).map_or_else(
                        || time::rfc3339(time::now_micros()),
                        |s| Self::snapshot_created(s.created_at),
                    );
                    (Ok(json!({"name": name, "created": created})), vec![])
                }
                Err(e) => (Err(ProtoError::failed(e.to_string())), vec![]),
            }
        })
    }

    pub(super) fn m_snapshot_restore(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let name = Self::snapshot_name(rq.p)?;
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let g = self.lock_idle(&dev, rq);
        match g.state {
            PState::Stopped => {}
            PState::Running if self.snapshot_live() => {}
            _ => return Err(Self::state_error(&g, "be restored")),
        }
        let cid = Self::core_id(&id);
        let core = format!("{SNAP}{name}");
        let found = self
            .emu
            .snapshots(&cid)
            .map_err(|e| ProtoError::failed(e.to_string()))?
            .into_iter()
            .find(|s| s.name == core)
            .ok_or_else(|| ProtoError::not_found(format!("there is no snapshot {name}")))?;
        let running = g.state == PState::Running;
        self.run_blocking(&dev, g, rq, move |inner, dev| {
            inner.log(Some(&id), "info", &format!("Restoring snapshot {name}."));
            let result;
            if running {
                // The VM's memory comes back with a live snapshot; one taken while stopped holds only the disk, so
                // the VM is booted afresh from it.
                {
                    let mut g = dev.lock();
                    g.input = None;
                }
                if found.includes_memory {
                    result = inner.emu.restore_snapshot(&cid, &core);
                    if result.is_ok() && inner.frames_screen() {
                        // The saved state came back in place, but the screen and the guest bridge belong to the
                        // run it replaced: they are made again.
                        let rt = inner.emu.runtime(&cid).ok().flatten();
                        let mut g = dev.lock();
                        g.teardown();
                        g.rt = rt;
                    }
                } else {
                    result = inner
                        .emu
                        .stop_with(&cid, StopOptions::FORCE)
                        .and_then(|_| inner.emu.restore_snapshot(&cid, &core))
                        .and_then(|()| inner.emu.start(&cid).map(|_| ()));
                    if result.is_ok() {
                        let rt = inner.emu.runtime(&cid).ok().flatten();
                        let mut g = dev.lock();
                        g.teardown();
                        if let Some(rt) = &rt {
                            inner
                                .logs
                                .add_secret(rt.vnc.as_ref().map_or("", |v| v.password.as_str()));
                        }
                        g.rt = rt;
                    }
                }
            } else {
                result = inner.emu.restore_snapshot(&cid, &core);
            }
            match result {
                Ok(()) => (Ok(json!({})), vec![]),
                Err(e) => (Err(ProtoError::failed(e.to_string())), vec![]),
            }
        })
    }

    pub(super) fn m_snapshot_list(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let g = self.lock_idle(&dev, rq);
        if g.state != PState::Stopped {
            return Err(Self::state_error(&g, "list its snapshots"));
        }
        drop(g);
        let mut list = self
            .emu
            .snapshots(&Self::core_id(&id))
            .map_err(|e| ProtoError::failed(e.to_string()))?;
        list.sort_by_key(|s| s.created_at);
        let snapshots: Vec<Value> = list
            .iter()
            .filter_map(|s| {
                let name = s.name.strip_prefix(SNAP)?;
                Some(json!({"name": name, "created": Self::snapshot_created(s.created_at)}))
            })
            .collect();
        Ok(json!({"snapshots": snapshots}))
    }

    pub(super) fn m_snapshot_delete(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let name = Self::snapshot_name(rq.p)?;
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let g = self.lock_idle(&dev, rq);
        if g.state != PState::Stopped {
            return Err(Self::state_error(&g, "have a snapshot deleted"));
        }
        let cid = Self::core_id(&id);
        let core = format!("{SNAP}{name}");
        let exists = self
            .emu
            .snapshots(&cid)
            .map_err(|e| ProtoError::failed(e.to_string()))?
            .iter()
            .any(|s| s.name == core);
        if !exists {
            return Err(ProtoError::not_found(format!(
                "there is no snapshot {name}"
            )));
        }
        self.run_blocking(&dev, g, rq, move |inner, _| {
            match inner.emu.delete_snapshot(&cid, &core) {
                Ok(()) => (Ok(json!({})), vec![]),
                Err(e) => (Err(ProtoError::failed(e.to_string())), vec![]),
            }
        })
    }

    // ----- set_display ------------------------------------------------------------------------------------------

    pub(super) fn m_set_display(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let p = rq.p;
        let int = |key: &str| {
            p.get(key)
                .and_then(as_int)
                .ok_or_else(|| ProtoError::bad_params(format!("{key} must be a whole number")))
        };
        let (w, h) = (int("width")?, int("height")?);
        let scale = match p.get("scale") {
            None => None,
            Some(v) => Some(
                as_int(v)
                    .filter(|s| (1..=3).contains(s))
                    .ok_or_else(|| ProtoError::bad_params("scale must be 1, 2 or 3"))?,
            ),
        };
        let id = Self::device_param(p)?;
        let dev = self.find(&id)?;
        let mut g = self.lock_idle(&dev, rq);
        let scale = scale.unwrap_or(i64::from(g.display.scale));
        let (w, h, scale) = catalog::check_display(w, h, scale, &self.limits)?;
        let asked = Display {
            width: w,
            height: h,
            scale,
        };
        match g.state {
            PState::Stopped => {
                self.emu
                    .set_display(&Self::core_id(&id), super::lifecycle::display_spec(asked))
                    .map_err(|e| ProtoError::failed(e.to_string()))?;
                g.display = asked;
                g.applied.display = asked;
                let shown = asked.json(true);
                return Ok(json!({"display": shown}));
            }
            PState::Running => {}
            _ => return Err(Self::state_error(&g, "change its display")),
        }
        let channel = g.guest_channel();
        let token = g.guest_token.clone();
        let live = self.frames_screen();
        self.run_blocking(&dev, g, rq, move |inner, dev| {
            let called = if live {
                // The Virtualization framework resizes its display itself: no agent is needed.
                inner
                    .emu
                    .set_display_live(&Self::core_id(&id), w, h)
                    .map(|(width, height)| json!({"width": width, "height": height}))
                    .map_err(|e| e.to_string())
            } else {
                let Some(channel) = channel else {
                    return (
                        Err(ProtoError::failed("the device has no guest channel")),
                        vec![],
                    );
                };
                channel.call(
                    &token,
                    "set_display_size",
                    json!({"width": w, "height": h}),
                    GUEST_CALL,
                )
            };
            match called {
                Err(why) => {
                    let why = inner.logs.redact(&why);
                    inner.log(Some(&id), "warning", &format!("set_display: {why}"));
                    (
                        Err(ProtoError::failed(format!(
                            "the guest did not change its display: {why}"
                        ))),
                        vec![],
                    )
                }
                Ok(v) => {
                    let Some(now) = applied_display(&v, asked) else {
                        // The guest may already have changed modes. Drop the old input mapping.
                        dev.lock().input = None;
                        return (
                            Err(ProtoError::failed(
                                "the guest did not confirm a display within the requested size",
                            )),
                            vec![],
                        );
                    };
                    let _ = inner
                        .emu
                        .set_display(&Self::core_id(&id), super::lifecycle::display_spec(asked));
                    let mut g = dev.lock();
                    g.display = asked;
                    g.applied.display = now;
                    g.input = None;
                    let shown = now.json(true);
                    (
                        Ok(json!({"display": shown})),
                        vec![("display", json!({"device": id, "display": shown}))],
                    )
                }
            }
        })
    }

    /// Clipboard traffic belongs to the signed-in guest session on this device.
    /// Never use the host clipboard or reflect guest diagnostics (they may echo text).
    pub(super) fn m_clipboard(
        self: &Arc<Self>,
        rq: &mut Req,
        text: Option<String>,
    ) -> PResult<Value> {
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let mut g = self.lock_idle(&dev, rq);
        if g.state != PState::Running {
            return Err(Self::state_error(&g, "use the clipboard"));
        }
        let channel = g
            .guest_channel()
            .ok_or_else(|| ProtoError::failed("the device has no guest channel"))?;
        let token = g.guest_token.clone();
        self.run_blocking(&dev, g, rq, move |_, _| {
            let (method, params) = match text {
                Some(text) => ("clipboard_set", json!({"text": text})),
                None => ("clipboard_get", json!({})),
            };
            let reply = channel.call(&token, method, params, GUEST_CALL);
            (clipboard_result(method, reply), vec![])
        })
    }

    // ----- open_url ---------------------------------------------------------------------------------------------

    /// Revision 1.1's `open_url`: the guest agent opens the URL with its default handler (`devicelab-guest/1`'s
    /// `open_url`), on either backend, over the same guest channel `set_display` uses.
    pub(super) fn m_open_url(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let url = valid_url(rq.p.get("url"))?;
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let mut g = self.lock_idle(&dev, rq);
        if g.state != PState::Running {
            return Err(Self::state_error(&g, "open a URL"));
        }
        let channel = g.guest_channel();
        let token = g.guest_token.clone();
        self.run_blocking(&dev, g, rq, move |inner, _| {
            let Some(channel) = channel else {
                return (
                    Err(ProtoError::failed("the device has no guest channel")),
                    vec![],
                );
            };
            match channel.call(&token, "open_url", json!({"url": url}), GUEST_CALL) {
                Ok(_) => (Ok(json!({})), vec![]),
                Err(why) => {
                    let why = inner.logs.redact(&why);
                    inner.log(Some(&id), "warning", &format!("open_url: {why}"));
                    (
                        Err(ProtoError::failed(format!(
                            "the guest agent did not open the URL: {why}"
                        ))),
                        vec![],
                    )
                }
            }
        })
    }

    // ----- input ------------------------------------------------------------------------------------------------

    pub(super) fn m_input(self: &Arc<Self>, method: &str, rq: &mut Req) -> PResult<Value> {
        enum Op {
            Pointer(input::Pointer),
            Key(input::Key),
            Text(String),
        }
        let op = match method {
            "input_pointer" => Op::Pointer(input::parse_pointer(rq.p)?),
            "input_key" => Op::Key(input::parse_key(rq.p)?),
            _ => Op::Text(input::parse_text(rq.p)?),
        };
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let mut g = self.lock_idle(&dev, rq);
        if let Op::Pointer(pt) = &op {
            let d = g.applied.display;
            if pt.x >= d.width || pt.y >= d.height {
                return Err(ProtoError::bad_params(format!(
                    "the point ({}, {}) is outside the {}x{} screen",
                    pt.x, pt.y, d.width, d.height
                )));
            }
        }
        if g.state != PState::Running {
            return Err(Self::state_error(&g, "take input"));
        }
        if self.frames_screen() {
            // No RFB screen: the backend delivers the event (the Virtualization framework's USB devices).
            drop(g);
            let event = match &op {
                Op::Pointer(pt) => core::InputEvent::Pointer {
                    action: match pt.action {
                        PointerAction::Move => core::PointerAction::Move,
                        PointerAction::Down => core::PointerAction::Down,
                        PointerAction::Up => core::PointerAction::Up,
                        PointerAction::Click => core::PointerAction::Click,
                        PointerAction::DoubleClick => core::PointerAction::DoubleClick,
                        PointerAction::Scroll => core::PointerAction::Scroll,
                    },
                    x: pt.x,
                    y: pt.y,
                    button: match pt.button {
                        input::BUTTON_RIGHT => core::PointerButton::Right,
                        input::BUTTON_MIDDLE => core::PointerButton::Middle,
                        _ => core::PointerButton::Left,
                    },
                    dx: pt.dx,
                    dy: pt.dy,
                    modifiers: pt.modifiers.clone(),
                },
                Op::Key(k) => core::InputEvent::Key {
                    keysym: k.keysym,
                    press: match k.press {
                        Press::Press => core::KeyPress::Press,
                        Press::Down => core::KeyPress::Down,
                        Press::Up => core::KeyPress::Up,
                    },
                    modifiers: k.modifiers.clone(),
                },
                Op::Text(t) => core::InputEvent::Text(t.clone()),
            };
            return self
                .emu
                .send_input(&Self::core_id(&id), &event)
                .map(|()| json!({}))
                .map_err(|e| ProtoError::failed(format!("the input was not delivered: {e}")));
        }
        // One session per device, made when first used and again after a failure.
        for attempt in 0..2 {
            if g.input.is_none() {
                let vnc =
                    g.rt.as_ref()
                        .and_then(|r| r.vnc.clone())
                        .ok_or_else(|| ProtoError::failed("the device has no screen"))?;
                let client = RfbClient::connect(
                    &vnc.host,
                    vnc.port,
                    Some(&vnc.password),
                    Duration::from_secs(5),
                )
                .map_err(|e| {
                    ProtoError::failed(format!("the input session could not open: {e}"))
                })?;
                g.input = Some(client);
                g.buttons = 0;
            }
            let st: &mut DevState = &mut g;
            let client = st.input.as_mut().expect("just made");
            let sent = match &op {
                Op::Pointer(pt) => send_pointer(client, &mut st.buttons, pt),
                Op::Key(k) => send_key(client, k),
                Op::Text(t) => send_text(client, t),
            };
            match sent {
                Ok(()) => return Ok(json!({})),
                Err(e) if attempt == 1 => {
                    return Err(ProtoError::failed(format!(
                        "the input was not delivered: {e}"
                    )))
                }
                Err(_) => g.input = None,
            }
        }
        Ok(json!({}))
    }
}

type Sent = macos_emulator_core::Result<()>;

fn pause() {
    std::thread::sleep(Duration::from_millis(15));
}

fn send_pointer(c: &mut RfbClient, buttons: &mut u8, p: &input::Pointer) -> Sent {
    for m in &p.modifiers {
        c.key_event(*m, true)?;
    }
    let (x, y) = (p.x as u16, p.y as u16);
    let result = (|| -> Sent {
        match p.action {
            PointerAction::Move => c.pointer_event(*buttons, x, y)?,
            PointerAction::Down => {
                *buttons |= p.button;
                c.pointer_event(*buttons, x, y)?;
            }
            PointerAction::Up => {
                *buttons &= !p.button;
                c.pointer_event(*buttons, x, y)?;
            }
            PointerAction::Click | PointerAction::DoubleClick => {
                let times = if p.action == PointerAction::Click {
                    1
                } else {
                    2
                };
                c.pointer_event(*buttons, x, y)?;
                for _ in 0..times {
                    c.pointer_event(*buttons | p.button, x, y)?;
                    pause();
                    c.pointer_event(*buttons, x, y)?;
                    pause();
                }
            }
            PointerAction::Scroll => {
                c.pointer_event(*buttons, x, y)?;
                // The wheel is buttons 4 (up) and 5 (down) in RFB; the scroll's `dy` is positive downwards.
                for (n, up, down) in [
                    (p.dy, input::WHEEL_UP, input::WHEEL_DOWN),
                    (p.dx, input::WHEEL_LEFT, input::WHEEL_RIGHT),
                ] {
                    let bit = if n < 0 { up } else { down };
                    for _ in 0..n.unsigned_abs() {
                        c.pointer_event(*buttons | bit, x, y)?;
                        c.pointer_event(*buttons, x, y)?;
                    }
                }
            }
        }
        Ok(())
    })();
    for m in p.modifiers.iter().rev() {
        let _ = c.key_event(*m, false);
    }
    result
}

fn send_key(c: &mut RfbClient, k: &input::Key) -> Sent {
    match k.press {
        Press::Down => c.key_event(k.keysym, true),
        Press::Up => c.key_event(k.keysym, false),
        Press::Press => {
            for m in &k.modifiers {
                c.key_event(*m, true)?;
            }
            let result = c.key_event(k.keysym, true).and_then(|()| {
                pause();
                c.key_event(k.keysym, false)
            });
            for m in k.modifiers.iter().rev() {
                let _ = c.key_event(*m, false);
            }
            result
        }
    }
}

fn send_text(c: &mut RfbClient, text: &str) -> Sent {
    for ch in text.chars() {
        let sym = if ch == '\n' {
            0xff0d
        } else {
            input::char_keysym(ch)
        };
        let shift = input::needs_shift(ch);
        if shift {
            c.key_event(input::shift_sym(), true)?;
        }
        c.key_event(sym, true)?;
        c.key_event(sym, false)?;
        if shift {
            c.key_event(input::shift_sym(), false)?;
        }
    }
    Ok(())
}

const CLIPBOARD_LIMIT: usize = 1024 * 1024;

pub(super) fn clipboard_text(value: Option<&Value>) -> PResult<String> {
    let text = value
        .and_then(Value::as_str)
        .ok_or_else(|| ProtoError::bad_params("text must be a string"))?;
    if text.len() > CLIPBOARD_LIMIT {
        return Err(ProtoError::bad_params("clipboard text exceeds 1 MiB"));
    }
    Ok(text.to_owned())
}

fn clipboard_result(method: &str, reply: Result<Value, String>) -> PResult<Value> {
    let mut result = reply.map_err(|_| {
        ProtoError::failed(
            "the guest clipboard is unavailable; check the guest agent and signed-in session",
        )
    })?;
    if method == "clipboard_set" && result.is_object() {
        return Ok(json!({}));
    }
    if method == "clipboard_get" {
        match result.get_mut("text") {
            Some(Value::Null) => return Ok(json!({"text": null})),
            Some(Value::String(s)) if s.len() <= CLIPBOARD_LIMIT => {
                return Ok(json!({"text": std::mem::take(s)}));
            }
            _ => {}
        }
    }
    Err(ProtoError::failed(
        "invalid or oversized guest clipboard response",
    ))
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    #[test]
    fn validates_utf8_bytes_in_both_directions() {
        let limit = "é".repeat(CLIPBOARD_LIMIT / 2);
        for text in ["", "one\ntwo", &limit] {
            assert_eq!(clipboard_text(Some(&json!(text))).unwrap(), text);
            let reply = json!({"text":text});
            assert_eq!(
                clipboard_result("clipboard_get", Ok(reply.clone())).unwrap(),
                reply
            );
        }
        let over = json!(format!("{limit}x"));
        for bad in [None, Some(&Value::Null), Some(&json!(42)), Some(&over)] {
            assert_eq!(clipboard_text(bad).unwrap_err().code, "bad_params");
        }
        for bad in [json!({}), json!({"text": false}), json!({"text": over})] {
            assert_eq!(
                clipboard_result("clipboard_get", Ok(bad)).unwrap_err().code,
                "failed"
            );
        }
    }

    #[test]
    fn only_the_requested_text_can_leave_the_guest() {
        let extra = json!({"text":null, "diagnostic":"private"});
        assert_eq!(
            clipboard_result("clipboard_get", Ok(extra.clone())).unwrap(),
            json!({"text":null})
        );
        assert_eq!(
            clipboard_result("clipboard_set", Ok(extra)).unwrap(),
            json!({})
        );
        for method in ["clipboard_set", "clipboard_get"] {
            let error = clipboard_result(method, Err("private".into())).unwrap_err();
            assert!(!error.message.contains("private"));
            assert_eq!(error.code, "failed");
        }
    }
}

/// The longest `url` `open_url` takes.
const MAX_URL: usize = 8192;

/// `open_url`'s `url`: an absolute URL (a scheme, `:`, then the rest; at most 8192 characters) with no whitespace or
/// control characters, the same rule the guest agent applies.
fn valid_url(v: Option<&Value>) -> PResult<String> {
    let bad = |m: &str| ProtoError::bad_params(m.to_string());
    let text = v
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| bad("url must be a non-empty string"))?;
    if text.chars().count() > MAX_URL {
        return Err(bad("url is at most 8192 characters"));
    }
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad("url must not contain spaces or control characters"));
    }
    let scheme_ok = text.split_once(':').is_some_and(|(s, _)| {
        s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    if !scheme_ok {
        return Err(bad(
            "url must be an absolute URL with a scheme, such as https://example.com",
        ));
    }
    Ok(text.to_string())
}

#[cfg(test)]
mod url_tests {
    use super::valid_url;
    use serde_json::json;

    #[test]
    fn accepts_absolute_urls() {
        for u in ["https://example.com/a?b=c", "mailto:a@b.c", "x-app+v1.2:/p"] {
            assert_eq!(valid_url(Some(&json!(u))).unwrap(), u);
        }
    }

    #[test]
    fn refuses_the_rest() {
        let long = format!("https://e.com/{}", "a".repeat(8192));
        for v in [
            json!(""),
            json!("/just/a/path"),
            json!("example.com"),
            json!("1http://x"),
            json!("ht tp://x"),
            json!("https://x\ny"),
            json!(5),
            json!(long),
        ] {
            assert_eq!(valid_url(Some(&v)).unwrap_err().code, "bad_params", "{v}");
        }
        assert!(valid_url(None).is_err());
    }
}

/// The guest can select a smaller native mode. Never fabricate a size by
/// clamping one axis or filling in a missing value from the request.
fn applied_display(result: &Value, asked: Display) -> Option<Display> {
    let dimension = |key: &str, max: u32| {
        let value = u32::try_from(as_int(result.get(key)?)?).ok()?;
        (1..=max).contains(&value).then_some(value)
    };
    Some(Display {
        width: dimension("width", asked.width)?,
        height: dimension("height", asked.height)?,
        scale: asked.scale,
    })
}

#[cfg(test)]
mod display_reply_tests {
    use super::*;

    #[test]
    fn preserves_the_confirmed_mode_and_rejects_invalid_dimensions() {
        let asked = Display {
            width: 1600,
            height: 1000,
            scale: 2,
        };
        let actual = applied_display(&json!({"width":1440,"height":900}), asked).unwrap();
        assert_eq!((actual.width, actual.height, actual.scale), (1440, 900, 2));
        for reply in [
            json!({}),
            json!({"width":1600}),
            json!({"width":false,"height":900}),
            json!({"width":-1,"height":900}),
            json!({"width":1600,"height":0}),
            json!({"width":1601,"height":900}),
            json!({"width":1440,"height":1001}),
            json!({"width":4294967300_u64,"height":900}),
        ] {
            assert!(applied_display(&reply, asked).is_none());
        }
    }
}
