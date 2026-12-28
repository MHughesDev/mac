//! The `devicelab-emu/1` server: connections, authentication, the request envelope, dispatch and the devices it
//! serves. One [`Server`] serves every device of the emulator process over any number of control connections.
//!
//! How it keeps the spec's promises:
//!
//! - **Check order.** Each method checks in the spec's order (envelope, auth, method name, parameters, device,
//!   parameters against the device, state), so the first problem found is the one answered.
//! - **Response before events.** A method that changes a device's state holds the device's lock while it changes the
//!   state, answers, and sends the event: no other thread's event for that device can come between, and the
//!   response always precedes the event it caused.
//! - **Same-device order.** A connection is read one request at a time, so a `stop` right after a `start` sees
//!   `starting`. The work a long method starts (booting QEMU) runs on its own thread, but only once the connection
//!   has no further complete request waiting, so a pipelined `stop` is checked before the job can finish the start.
//! - **Blocking methods** (delete, snapshots, a live `set_display`) answer when done, from their own thread, with
//!   the device marked busy so a later method on that device waits for them.
//! - **Events** go to every connection that said `hello`, registered under the same lock that writes the `hello`
//!   result, so a connection sees what happens after its result and nothing before it.

mod lifecycle;
mod ops;

use std::collections::BTreeMap;
use std::io::{BufReader, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use macos_emulator_core::backend::HostCheck;
use macos_emulator_core::{BackendKind, DeviceId, Emulator};
use serde_json::{json, Map, Value};

use super::catalog::{Catalog, Limits};
use super::device::{Dev, DevState, PState};
use super::logs::Logs;
use super::setup::{QemuSetup, SetupFlow, VzSetup};
use super::wire::{self, Envelope, Line, PResult, ProtoError};
use super::PROTOCOL;

/// The methods `/1` defines that are served whether or not `hello` lists them.
pub(crate) const ALWAYS: &[&str] = &[
    "hello",
    "health",
    "logs",
    "list",
    "shutdown",
    "create",
    "start",
    "stop",
    "reset",
    "delete",
    "screen",
    "guest_connect",
];

/// Every method `/1` defines. A name outside this list is `unknown_method`; one in it that the emulator does not list
/// is `unsupported`.
pub(crate) const DEFINED: &[&str] = &[
    "hello",
    "health",
    "logs",
    "list",
    "shutdown",
    "create",
    "start",
    "stop",
    "reset",
    "delete",
    "screen",
    "guest_connect",
    "snapshot_save",
    "snapshot_restore",
    "snapshot_list",
    "snapshot_delete",
    "set_display",
    "set_rotation",
    "set_location",
    "set_network",
    "set_appearance",
    "set_battery",
    "push_notification",
    "set_permission",
    "set_status_bar",
    "biometric",
    "clipboard_get",
    "clipboard_set",
    "input_pointer",
    "input_touch",
    "input_key",
    "input_text",
    "input_button",
    // Revision 1.1's additions. `open_url` is served (through the guest agent); `set_location_route` and
    // `set_orientation` are defined by the protocol but do not apply to a Mac, so they answer `unsupported`.
    "open_url",
    "set_location_route",
    "set_orientation",
];

/// What brings the process to an end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// DeviceLab sent `shutdown`.
    Shutdown,
    /// Standard input reached end of file: DeviceLab went away.
    StdinClosed,
    /// SIGTERM, or CTRL_BREAK on Windows.
    Signal,
}

/// A piece of work a method starts, run on its own thread.
type Job = Box<dyn FnOnce() + Send>;

/// What a server is made of.
pub struct ServerConfig {
    /// The control token every `hello` must carry.
    pub token: String,
    pub emulator: Emulator,
    pub catalog: Catalog,
    pub setup: Arc<dyn SetupFlow>,
    /// The emulator's release number (`hello`'s `emulator.version`).
    pub version: String,
    pub host_cpus: u32,
}

impl ServerConfig {
    /// The defaults of the real emulator on `emulator`: the macOS catalog and the setup flow of its backend.
    pub fn new(token: String, emulator: Emulator) -> Self {
        let kind = emulator.backend_kind();
        let catalog = Catalog::for_backend(kind, emulator.store().root());
        let setup: Arc<dyn SetupFlow> = match kind {
            BackendKind::Qemu => Arc::new(QemuSetup),
            BackendKind::Vz => Arc::new(VzSetup),
        };
        ServerConfig {
            token,
            emulator,
            catalog,
            setup,
            version: macos_emulator_core::VERSION.to_string(),
            host_cpus: std::thread::available_parallelism().map_or(1, |n| n.get() as u32),
        }
    }
}

/// One control connection.
pub(crate) struct Conn {
    writer: Mutex<TcpStream>,
    authed: AtomicBool,
    dead: AtomicBool,
    close_after: AtomicBool,
}

impl Conn {
    fn new(stream: &TcpStream) -> std::io::Result<Arc<Conn>> {
        let writer = stream.try_clone()?;
        // A client that stops reading must not stall the device threads that write events to it.
        writer.set_write_timeout(Some(Duration::from_secs(10)))?;
        Ok(Arc::new(Conn {
            writer: Mutex::new(writer),
            authed: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            close_after: AtomicBool::new(false),
        }))
    }

    fn writer(&self) -> MutexGuard<'_, TcpStream> {
        self.writer.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Writes one line; false once the connection is gone.
    fn send(&self, bytes: &[u8]) -> bool {
        if self.dead.load(Ordering::Relaxed) {
            return false;
        }
        let mut w = self.writer();
        let ok = w.write_all(bytes).and_then(|()| w.flush()).is_ok();
        if !ok {
            self.dead.store(true, Ordering::Relaxed);
            let _ = w.shutdown(Shutdown::Both);
        }
        ok
    }

    fn authed(&self) -> bool {
        self.authed.load(Ordering::Relaxed)
    }
}

/// The request being handled.
pub(crate) struct Req<'a> {
    conn: &'a Arc<Conn>,
    id: i64,
    p: &'a Map<String, Value>,
    deferred: &'a mut Vec<Job>,
    replied: bool,
}

impl Req<'_> {
    fn defer(&mut self, job: Job) {
        self.deferred.push(job);
    }

    /// Starts the deferred jobs now (before this thread waits on something they may be needed for).
    fn flush(&mut self) {
        for job in self.deferred.drain(..) {
            std::thread::spawn(job);
        }
    }
}

pub(crate) struct Inner {
    token: String,
    pub(crate) emu: Emulator,
    catalog: Catalog,
    limits: Limits,
    setup_flow: Arc<dyn SetupFlow>,
    version: String,
    host_cpus: u32,
    pub(crate) logs: Logs,
    devices: Mutex<BTreeMap<String, Arc<Dev>>>,
    /// The connections that said `hello`: the recipients of events.
    conns: Mutex<Vec<Arc<Conn>>>,
    host: OnceLock<HostCheck>,
    closing: AtomicBool,
    cause: Mutex<Option<Sender<Cause>>>,
}

/// A running emulator server. Cloning shares it.
#[derive(Clone)]
pub struct Server {
    inner: Arc<Inner>,
}

/// Constant-time equality of two tokens.
fn tokens_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

impl Server {
    /// Opens the devices in the emulator's store (each starts `stopped`, or `error` when its files are damaged).
    pub fn new(cfg: ServerConfig) -> Result<Server, String> {
        let limits = Limits::for_backend(cfg.emulator.backend_kind(), cfg.host_cpus);
        let inner = Arc::new(Inner {
            token: cfg.token,
            emu: cfg.emulator,
            catalog: cfg.catalog,
            limits,
            setup_flow: cfg.setup,
            version: cfg.version,
            host_cpus: cfg.host_cpus,
            logs: Logs::new(),
            devices: Mutex::new(BTreeMap::new()),
            conns: Mutex::new(Vec::new()),
            host: OnceLock::new(),
            closing: AtomicBool::new(false),
            cause: Mutex::new(None),
        });
        inner.logs.add_secret(&inner.token);
        inner.logs.log(
            None,
            "info",
            "emulator",
            &format!(
                "macos-emulator {} ({}) starting",
                inner.version,
                inner.emu.backend_kind()
            ),
        );
        inner.load_devices()?;
        Ok(Server { inner })
    }

    /// The backend's check: why it cannot run devices, if it cannot.
    pub fn backend_problem(&self) -> Option<String> {
        self.inner.host().problem.clone()
    }

    /// Where the process hears that it is to end (`shutdown`).
    pub fn on_end(&self, tx: Sender<Cause>) {
        *self.inner.cause.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    }

    /// Serves one control connection on its own thread.
    pub fn serve_connection(&self, stream: TcpStream) {
        let inner = self.inner.clone();
        std::thread::spawn(move || inner.connection(stream));
    }

    /// Starts the thread that notices a VM that ended on its own.
    pub fn start_monitor(&self) {
        let inner = self.inner.clone();
        std::thread::spawn(move || inner.monitor());
    }

    /// The hook that marks a device's setup `done`: the installer or first-boot flow has finished (MAC-E3's detector
    /// calls it). Takes the device's baseline, then sets `setup` and sends the `setup` event.
    pub fn finish_setup(&self, device: &str) -> Result<(), String> {
        self.inner.finish_setup(device)
    }

    /// Stops what DeviceLab started and ends every control connection: what the end of the process does. Each
    /// running device is asked to shut down (forced after 30 s); the ones still starting, stopping or resetting are
    /// powered off.
    pub fn shut_down(&self) {
        self.inner.shut_down_all();
    }
}

impl Inner {
    fn host(&self) -> &HostCheck {
        self.host.get_or_init(|| self.emu.check())
    }

    fn closing(&self) -> bool {
        self.closing.load(Ordering::Relaxed)
    }

    /// The methods this emulator lists in `hello`.
    fn capabilities(&self) -> Vec<&'static str> {
        let mut caps = vec![
            "snapshot_save",
            "snapshot_restore",
            "snapshot_list",
            "snapshot_delete",
        ];
        if self.snapshot_live() {
            caps.push("snapshot_live");
        }
        caps.extend(["set_display", "input_pointer", "input_key", "input_text"]);
        // Revision 1.1: `open_url`, through the guest agent's `open_url`. Not listed, because they do not apply to a
        // Mac: `set_location_route`, `set_orientation`, `shake` (no model lists it among its `buttons`) and the
        // `increased_contrast` flag (the guest protocol has no op for it).
        caps.extend(["open_url", "clipboard_get", "clipboard_set"]);
        caps
    }

    /// Whether snapshots of a running device work: QEMU's live `savevm`, which WHPX cannot do; the Virtualization
    /// framework's saved machine state, which the helper reports (macOS 14 and later).
    fn snapshot_live(&self) -> bool {
        let host = self.host();
        host.live_snapshots
            .unwrap_or_else(|| host.accelerator.as_deref() != Some("whpx"))
    }

    /// Whether the screen is served as `frames` (and input goes through the backend) instead of RFB.
    pub(crate) fn frames_screen(&self) -> bool {
        self.emu.backend_kind() == BackendKind::Vz
    }

    pub(crate) fn log(&self, device: Option<&str>, level: &'static str, msg: &str) {
        let source = if device.is_some() && level != "info" {
            self.emu.backend_kind().as_str()
        } else {
            "emulator"
        };
        self.logs.log(device, level, source, msg);
    }

    // ----- events ---------------------------------------------------------------------------------------------

    /// Sends an event to every connection that said `hello`.
    pub(crate) fn emit(&self, event: &str, data: Value) {
        let line = wire::event_line(event, &data);
        let conns: Vec<Arc<Conn>> = self.conns.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut gone = false;
        for c in &conns {
            gone |= !c.send(&line);
        }
        if gone {
            self.conns
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|c| !c.dead.load(Ordering::Relaxed));
        }
    }

    // ----- connections ----------------------------------------------------------------------------------------

    fn connection(self: Arc<Self>, stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let Ok(conn) = Conn::new(&stream) else { return };
        let Ok(read_half) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::with_capacity(64 * 1024, read_half);
        let mut deferred: Vec<Job> = Vec::new();
        loop {
            // Work a request started waits until no further complete request is buffered (see the module docs).
            if !reader.buffer().contains(&b'\n') {
                for job in deferred.drain(..) {
                    std::thread::spawn(job);
                }
            }
            if conn.dead.load(Ordering::Relaxed) || self.closing() {
                break;
            }
            let line = match wire::read_line(&mut reader) {
                Ok(Line::Text(l)) => l,
                Ok(Line::TooLong) => {
                    self.log(
                        None,
                        "warning",
                        "A message over 4 MiB: closing the connection.",
                    );
                    break;
                }
                Ok(Line::Eof) | Err(_) => break,
            };
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            match wire::parse_request(&line) {
                Envelope::Bad(id, e) => self.respond(&conn, id, Err(e)),
                Envelope::Ok(req) => {
                    let mut rq = Req {
                        conn: &conn,
                        id: req.id,
                        p: &req.params,
                        deferred: &mut deferred,
                        replied: false,
                    };
                    let result = self.dispatch(&req.method, &mut rq);
                    if !rq.replied {
                        let id = rq.id;
                        self.respond(&conn, Some(id), result);
                    }
                }
            }
            if conn.close_after.load(Ordering::Relaxed) {
                break;
            }
        }
        conn.dead.store(true, Ordering::Relaxed);
        let _ = conn.writer().shutdown(Shutdown::Both);
        self.conns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|c| !Arc::ptr_eq(c, &conn));
        for job in deferred.drain(..) {
            std::thread::spawn(job);
        }
    }

    /// Sends a response, with the error's message cleared of secrets.
    pub(crate) fn respond(&self, conn: &Conn, id: Option<i64>, result: PResult<Value>) {
        let result = result.map_err(|mut e| {
            e.message = self.logs.redact(&e.message);
            e
        });
        conn.send(&wire::response_line(id, &result));
    }

    /// Answers `rq` now (a method that must answer before it sends an event, or hands its answer to a thread).
    pub(crate) fn reply(&self, rq: &mut Req, result: PResult<Value>) {
        rq.replied = true;
        self.respond(rq.conn, Some(rq.id), result);
    }

    fn dispatch(self: &Arc<Self>, method: &str, rq: &mut Req) -> PResult<Value> {
        if method == "hello" {
            return self.m_hello(rq);
        }
        if !rq.conn.authed() {
            return Err(ProtoError::unauthorized(
                "say hello with the control token first",
            ));
        }
        if !DEFINED.contains(&method) {
            return Err(ProtoError::unknown_method(format!(
                "there is no method {method}"
            )));
        }
        if !ALWAYS.contains(&method) && !self.capabilities().contains(&method) {
            return Err(ProtoError::unsupported(format!(
                "this emulator does not serve {method}"
            )));
        }
        match method {
            "health" => self.m_health(rq),
            "logs" => self.m_logs(rq),
            "list" => self.m_list(),
            "shutdown" => self.m_shutdown(rq),
            "create" => self.m_create(rq),
            "start" => self.m_start(rq),
            "stop" => self.m_stop(rq),
            "reset" => self.m_reset(rq),
            "delete" => self.m_delete(rq),
            "screen" => self.m_screen(rq),
            "guest_connect" => self.m_guest_connect(rq),
            "snapshot_save" => self.m_snapshot_save(rq),
            "snapshot_restore" => self.m_snapshot_restore(rq),
            "snapshot_list" => self.m_snapshot_list(rq),
            "snapshot_delete" => self.m_snapshot_delete(rq),
            "set_display" => self.m_set_display(rq),
            "open_url" => self.m_open_url(rq),
            "clipboard_get" => self.m_clipboard(rq, None),
            "clipboard_set" => self.m_clipboard(rq, Some(ops::clipboard_text(rq.p.get("text"))?)),
            "input_pointer" | "input_key" | "input_text" => self.m_input(method, rq),
            other => Err(ProtoError::unsupported(format!(
                "this emulator does not serve {other}"
            ))),
        }
    }

    // ----- hello and the emulator-wide methods ------------------------------------------------------------------

    fn m_hello(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let conn = rq.conn;
        if conn.authed() {
            return Err(ProtoError::bad_params("this connection already said hello"));
        }
        let token_ok =
            rq.p.get("token")
                .and_then(Value::as_str)
                .is_some_and(|t| tokens_equal(t, &self.token));
        if !token_ok {
            conn.close_after.store(true, Ordering::Relaxed);
            return Err(ProtoError::unauthorized("missing or wrong token"));
        }
        if rq.p.get("protocol").and_then(Value::as_str) != Some(PROTOCOL) {
            return Err(ProtoError::unsupported(format!(
                "this emulator speaks {PROTOCOL}"
            )));
        }
        let result = self.hello_result();
        // Register for events under the lock that writes the result: events come after it, never before.
        let mut conns = self.conns.lock().unwrap_or_else(|e| e.into_inner());
        let mut w = conn.writer();
        let line = wire::response_line(Some(rq.id), &Ok(result));
        let ok = w.write_all(&line).and_then(|()| w.flush()).is_ok();
        rq.replied = true;
        if ok {
            conn.authed.store(true, Ordering::Relaxed);
            conns.push(conn.clone());
        } else {
            conn.dead.store(true, Ordering::Relaxed);
        }
        Ok(Value::Null)
    }

    fn hello_result(&self) -> Value {
        let host = self.host();
        let all_images = self.catalog.all_images();
        let images: Vec<Value> = all_images
            .iter()
            .map(|i| {
                json!({
                    "id": i.id,
                    "os": {"family": "macos", "name": i.name, "version": i.version},
                    "arch": self.catalog.arch,
                    "ready": self.catalog.is_ready(i),
                    "setup": if self.setup_flow.automatic(&i.id) { "automatic" } else { "interactive" },
                })
            })
            .collect();
        let image_ids: Vec<&str> = all_images.iter().map(|i| i.id.as_str()).collect();
        let models: Vec<Value> = self
            .catalog
            .models
            .iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "name": m.name,
                    "kind": "desktop",
                    "images": image_ids,
                    "display": {"width": m.display.0, "height": m.display.1, "scale": m.display.2},
                    "fixed_display": false,
                    "buttons": [],
                })
            })
            .collect();
        json!({
            "protocol": PROTOCOL,
            "emulator": {
                "name": "macos-emulator",
                "version": self.version,
                "backend": self.emu.backend_kind().as_str(),
            },
            "host": {
                "os": host_os(),
                "arch": std::env::consts::ARCH,
                "accelerator": host.accelerator,
            },
            "capabilities": self.capabilities(),
            "screens": [if self.frames_screen() { "frames" } else { "rfb" }],
            "images": images,
            "models": models,
            "limits": self.limits.to_json(),
        })
    }

    fn m_list(&self) -> PResult<Value> {
        let mut records: Vec<(u64, String, Value)> = self
            .all_devices()
            .iter()
            .map(|d| {
                let g = d.lock();
                (g.created, d.id.clone(), g.record(&d.id))
            })
            .collect();
        records.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        Ok(json!({"devices": records.into_iter().map(|r| r.2).collect::<Vec<_>>()}))
    }

    fn m_shutdown(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        self.reply(rq, Ok(json!({})));
        self.closing.store(true, Ordering::Relaxed);
        if let Some(tx) = self
            .cause
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(Cause::Shutdown);
        }
        Ok(Value::Null)
    }

    // ----- helpers shared by the device methods ----------------------------------------------------------------

    pub(crate) fn all_devices(&self) -> Vec<Arc<Dev>> {
        self.devices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// `device` as a well-formed id (check 6).
    pub(crate) fn device_param(p: &Map<String, Value>) -> PResult<String> {
        match p.get("device").and_then(Value::as_str) {
            Some(d) if DeviceId(d.to_string()).is_well_formed() => Ok(d.to_string()),
            _ => Err(ProtoError::bad_params("device must be a device id")),
        }
    }

    /// The device with that id (check 7).
    pub(crate) fn find(&self, id: &str) -> PResult<Arc<Dev>> {
        self.devices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| ProtoError::not_found(format!("there is no device {id}")))
    }

    /// Locks the device once no blocking method runs on it, starting the work this connection deferred first (it
    /// may be what the waiting is for).
    pub(crate) fn lock_idle<'a>(&self, dev: &'a Dev, rq: &mut Req) -> MutexGuard<'a, DevState> {
        let g = dev.lock();
        if g.busy {
            rq.flush();
        }
        dev.wait_idle(g)
    }

    pub(crate) fn core_id(id: &str) -> DeviceId {
        DeviceId(id.to_string())
    }

    pub(crate) fn dir(&self, id: &str) -> Result<std::path::PathBuf, macos_emulator_core::Error> {
        self.emu.store().device_dir(&Self::core_id(id))
    }

    /// An optional boolean parameter.
    pub(crate) fn opt_bool(p: &Map<String, Value>, key: &str, default: bool) -> PResult<bool> {
        match p.get(key) {
            None => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(ProtoError::bad_params(format!("{key} must be a boolean"))),
        }
    }

    pub(crate) fn state_error(g: &DevState, what: &str) -> ProtoError {
        ProtoError::invalid_state(
            g.state.as_str(),
            format!("the device is {}; it cannot {what} now", g.state.as_str()),
        )
    }

    /// The `state` event for a change from `previous`.
    pub(crate) fn emit_state(
        &self,
        id: &str,
        previous: Option<PState>,
        g: &DevState,
        reason: Option<&str>,
    ) {
        let mut data = json!({
            "device": id,
            "state": g.state.as_str(),
            "previous": previous.map(PState::as_str),
        });
        if let Some(r) = reason {
            data["reason"] = json!(self.logs.redact(r));
        }
        if let (PState::Error, Some((code, message))) = (g.state, &g.error) {
            data["error"] = json!({"code": code, "message": self.logs.redact(message)});
        }
        let level = if g.state == PState::Error {
            "error"
        } else {
            "info"
        };
        self.log(
            Some(id),
            level,
            &format!("The device is {}.", g.state.as_str()),
        );
        self.emit("state", data);
    }

    /// Moves a device to `new` and sends the event.
    pub(crate) fn set_state(&self, id: &str, g: &mut DevState, new: PState, reason: Option<&str>) {
        let previous = g.state;
        g.state = new;
        if new != PState::Error {
            g.error = None;
        }
        self.emit_state(id, Some(previous), g, reason);
    }

    /// Moves a device to `error`.
    pub(crate) fn fail(&self, id: &str, g: &mut DevState, message: &str, reason: Option<&str>) {
        g.teardown();
        g.error = Some(("failed".into(), self.logs.redact(message)));
        self.set_state(id, g, PState::Error, reason);
    }
}

fn host_os() -> &'static str {
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        _ => "linux",
    }
}

/// A string parameter, or `bad_params`.
pub(crate) fn str_param<'a>(p: &'a Map<String, Value>, key: &str) -> PResult<&'a str> {
    p.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ProtoError::bad_params(format!("{key} must be a string")))
}
