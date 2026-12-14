//! The `vz-helper run` process as the core sees it: JSON lines on its standard input and output.
//!
//! The wire format is in `vz-helper/README.md`. In short, each request is one line `{"id": N, "cmd": "...", ...}`
//! and each reply one line `{"id": N, "ok": true, ...}` or `{"id": N, "ok": false, "error": "...", "code": "..."}`;
//! a reply with `"bytes": K` is followed by K raw bytes (a captured picture). The helper also sends events, lines
//! with `"event"` and no `id`: `ready` once its VM object exists (before the guest boots) and `state` when the guest
//! stops by itself. Closing the helper's standard input ends it (and powers its VM off), so a helper never outlives
//! the emulator that started it.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::error::{Error, Result};

const BACKEND: &str = "vz";

/// One reply.
#[derive(Debug)]
pub struct Reply {
    pub fields: Map<String, Value>,
    pub payload: Vec<u8>,
}

impl Reply {
    pub fn u64(&self, key: &str) -> Option<u64> {
        self.fields.get(key).and_then(Value::as_u64)
    }
    pub fn str(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(Value::as_str)
    }
    pub fn bool(&self, key: &str) -> Option<bool> {
        self.fields.get(key).and_then(Value::as_bool)
    }
}

/// What the helper said without being asked.
#[derive(Default)]
struct Events {
    ready: Option<Value>,
    /// The latest `state` event.
    state: Option<Value>,
    exited: bool,
}

type Pending = Arc<Mutex<HashMap<u64, Sender<Result<Reply>>>>>;

/// A running `vz-helper run`.
pub struct HelperProcess {
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Pending,
    next: AtomicU64,
    events: Arc<(Mutex<Events>, Condvar)>,
    gone: Arc<AtomicBool>,
    pub pid: u32,
}

impl HelperProcess {
    /// Starts the helper with `args`, its standard error appended to `log`.
    pub fn spawn(
        program: &std::path::Path,
        args: &[String],
        dir: &std::path::Path,
        log: std::fs::File,
    ) -> Result<HelperProcess> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::backend(BACKEND, format!("starting {}: {e}", program.display())))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped");
        let pid = child.id();
        let pending: Pending = Arc::default();
        let events: Arc<(Mutex<Events>, Condvar)> = Arc::default();
        let gone = Arc::new(AtomicBool::new(false));
        {
            let (pending, events, gone) = (pending.clone(), events.clone(), gone.clone());
            std::thread::spawn(move || read_loop(stdout, &pending, &events, &gone));
        }
        Ok(HelperProcess {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            pending,
            next: AtomicU64::new(1),
            events,
            gone,
            pid,
        })
    }

    /// Whether the process is still running.
    pub fn alive(&self) -> bool {
        matches!(
            self.child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_wait(),
            Ok(None)
        )
    }

    /// How the process ended, once it has: `Some(success)`.
    pub fn exit_success(&self) -> Option<bool> {
        match self
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
        {
            Ok(Some(status)) => Some(status.success()),
            _ => None,
        }
    }

    pub fn exit_text(&self) -> String {
        match self
            .child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
        {
            Ok(Some(status)) => format!("it exited ({status})"),
            Ok(None) => "it is still running".into(),
            Err(e) => format!("its status is unknown ({e})"),
        }
    }

    /// Waits for the `ready` event; its fields. Fails when the helper exits first or `timeout` passes.
    pub fn wait_ready(&self, timeout: Duration) -> Result<Value> {
        let (lock, cv) = &*self.events;
        let deadline = Instant::now() + timeout;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(r) = &g.ready {
                return Ok(r.clone());
            }
            if g.exited {
                return Err(Error::backend(
                    BACKEND,
                    format!("vz-helper ended before it was ready ({})", self.exit_text()),
                ));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::backend(
                    BACKEND,
                    format!("vz-helper was not ready within {} s", timeout.as_secs()),
                ));
            }
            g = cv
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// The latest `state` event, if the helper sent one.
    pub fn last_state(&self) -> Option<Value> {
        self.events
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .clone()
    }

    /// Sends a request and waits for its reply. A reply with `ok` false is an error carrying the helper's message.
    pub fn call(&self, cmd: &str, args: Value, timeout: Duration) -> Result<Reply> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut req = match args {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        req.insert("id".into(), json!(id));
        req.insert("cmd".into(), json!(cmd));
        let (tx, rx) = channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, tx);
        let mut line = serde_json::to_vec(&Value::Object(req)).expect("a request serializes");
        line.push(b'\n');
        let sent = {
            let mut stdin = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
            match stdin.as_mut() {
                Some(w) => w.write_all(&line).and_then(|()| w.flush()),
                None => Err(std::io::ErrorKind::BrokenPipe.into()),
            }
        };
        if let Err(e) = sent {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(Error::backend(
                BACKEND,
                format!("vz-helper does not take {cmd}: {e}"),
            ));
        }
        match rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                Err(Error::backend(
                    BACKEND,
                    if self.gone.load(Ordering::Relaxed) {
                        format!("vz-helper ended while {cmd} was pending")
                    } else {
                        format!(
                            "vz-helper did not answer {cmd} within {} s",
                            timeout.as_secs()
                        )
                    },
                ))
            }
        }
    }

    /// Closes the helper's standard input (it powers the VM off and exits).
    pub fn close_stdin(&self) {
        self.stdin.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    /// Waits up to `timeout` for the process to exit.
    pub fn wait_exit(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if !self.alive() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Kills the process and reaps it.
    pub fn kill(&self) {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        self.close_stdin();
        // A helper that does not leave on its own is killed: it must not outlive the emulator.
        if !self.wait_exit(Duration::from_secs(2)) {
            self.kill();
        } else {
            let _ = self.child.lock().unwrap_or_else(|e| e.into_inner()).wait();
        }
    }
}

fn read_loop(
    stdout: impl Read,
    pending: &Pending,
    events: &Arc<(Mutex<Events>, Condvar)>,
    gone: &AtomicBool,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Ok(Value::Object(mut fields)) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if let Some(name) = fields.get("event").and_then(Value::as_str) {
            let (lock, cv) = &**events;
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            match name {
                "ready" => g.ready = Some(Value::Object(fields.clone())),
                "state" => g.state = Some(Value::Object(fields.clone())),
                _ => {}
            }
            cv.notify_all();
            continue;
        }
        let Some(id) = fields.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let mut payload = Vec::new();
        if let Some(n) = fields.get("bytes").and_then(Value::as_u64) {
            payload.resize(n as usize, 0);
            if reader.read_exact(&mut payload).is_err() {
                break;
            }
        }
        let ok = fields
            .remove("ok")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        fields.remove("id");
        let result = if ok {
            Ok(Reply { fields, payload })
        } else {
            let msg = fields
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("it failed")
                .to_string();
            Err(Error::backend(BACKEND, msg))
        };
        if let Some(tx) = pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id)
        {
            let _ = tx.send(result);
        }
    }
    gone.store(true, Ordering::Relaxed);
    pending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    let (lock, cv) = &**events;
    lock.lock().unwrap_or_else(|e| e.into_inner()).exited = true;
    cv.notify_all();
}

/// Runs a one-shot helper command (`probe`, `latest-ipsw`) and returns the last JSON object it printed. `on_line`
/// sees every line (progress). Fails with the helper's own `error` text when it printed one.
pub fn run_oneshot(
    program: &std::path::Path,
    args: &[String],
    timeout: Option<Duration>,
    mut on_line: impl FnMut(&Map<String, Value>),
) -> Result<Map<String, Value>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::backend(BACKEND, format!("starting {}: {e}", program.display())))?;
    let stdout = child.stdout.take().expect("piped");
    let (tx, rx) = channel::<Map<String, Value>>();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(line.trim()) {
                if tx.send(m).is_err() {
                    break;
                }
            }
        }
    });
    let deadline = timeout.map(|t| Instant::now() + t);
    let mut last = Map::new();
    let mut error: Option<String> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(m) => {
                if let Some(e) = m.get("error").and_then(Value::as_str) {
                    error = Some(e.to_string());
                }
                on_line(&m);
                for (k, v) in &m {
                    last.insert(k.clone(), v.clone());
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::backend(
                        BACKEND,
                        format!(
                            "{} did not finish in time",
                            args.first().map_or("vz-helper", |s| s.as_str())
                        ),
                    ));
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = reader.join();
    let status = child
        .wait()
        .map_err(|e| Error::backend(BACKEND, e.to_string()))?;
    if let Some(e) = error {
        return Err(Error::backend(BACKEND, e));
    }
    if !status.success() {
        return Err(Error::backend(
            BACKEND,
            format!(
                "{} failed ({status})",
                args.first().map_or("vz-helper", |s| s.as_str())
            ),
        ));
    }
    Ok(last)
}
