//! `create`, `start`, `stop`, `reset` and `delete`, the jobs behind them, and the devices at launch and shutdown.
//!
//! The core's [`Emulator`](macos_emulator_core::Emulator) runs each operation to its end and records the core's own
//! states (which include `quarantined` and `deleting`); this module maps them onto the protocol's: a failed reset
//! (core `quarantined`) is protocol `error`, and `delete` never shows `deleting`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use macos_emulator_core::backend::{StopOptions, VmExit};
use macos_emulator_core::{DeviceSpec, DeviceState, DisplaySpec};
use serde_json::{json, Value};

use super::{str_param, Inner, Req};
use crate::devicelab_emu::catalog;
use crate::devicelab_emu::device::{self, Applied, Dev, DevState, Display, Meta, PState, StopAsk};
use crate::devicelab_emu::setup::Setup;
use crate::devicelab_emu::wire::{as_int, PResult, ProtoError};

const GUEST_TOKEN_MIN: usize = 22;
const GUEST_TOKEN_MAX: usize = 256;

fn valid_guest_token(t: &str) -> bool {
    (GUEST_TOKEN_MIN..=GUEST_TOKEN_MAX).contains(&t.len())
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(super) fn display_spec(d: Display) -> DisplaySpec {
    DisplaySpec {
        width: d.width,
        height: d.height,
        hidpi: d.scale >= 2,
    }
}

fn from_display_spec(d: DisplaySpec) -> Display {
    Display {
        width: d.width,
        height: d.height,
        scale: if d.hidpi { 2 } else { 1 },
    }
}

impl Inner {
    // ----- launch ---------------------------------------------------------------------------------------------

    /// Adopts the devices in the data directory. Every one starts `stopped` (a VM left by an earlier run of the
    /// emulator is powered off first), or `error` when its files are damaged or it was left half made.
    pub(super) fn load_devices(&self) -> Result<(), String> {
        let (found, damaged) = self
            .emu
            .store()
            .scan()
            .map_err(|e| format!("the data directory cannot be read: {e}"))?;
        let mut map: BTreeMap<String, Arc<Dev>> = BTreeMap::new();
        for d in found {
            let id = d.id.0.clone();
            let Ok(dir) = self.dir(&id) else { continue };
            // A device the person made in the emulator's window has no sidecar: it is not DeviceLab's.
            let Some(mut meta) = device::read_meta(&dir) else {
                continue;
            };
            let leftover = self.emu.runtime(&d.id).ok().flatten().is_some();
            if leftover {
                let _ = self.emu.power_off(&d.id);
                self.log(
                    Some(&id),
                    "warning",
                    "Powered off a VM left by an earlier run.",
                );
            }
            let (state, error, core) = match d.state {
                DeviceState::Stopped | DeviceState::Running | DeviceState::Starting | DeviceState::Stopping => {
                    (PState::Stopped, None, DeviceState::Stopped)
                }
                DeviceState::Creating => (
                    PState::Error,
                    Some("Creating the device was interrupted. Reset it to make it again, or delete it."),
                    DeviceState::Error,
                ),
                DeviceState::Resetting => (
                    PState::Error,
                    Some("Resetting the device was interrupted. Reset it again."),
                    DeviceState::Error,
                ),
                DeviceState::Quarantined | DeviceState::Error => (
                    PState::Error,
                    Some("The device was left in an error."),
                    DeviceState::Error,
                ),
                DeviceState::Deleting => (
                    PState::Error,
                    Some("Deleting the device was interrupted. Delete it again."),
                    DeviceState::Error,
                ),
            };
            if core != d.state {
                let mut fixed = d.clone();
                fixed.state = core;
                let _ = self.emu.store().save(&fixed);
            }
            if meta.setup == Setup::InProgress {
                meta.setup = Setup::Required; // it stopped before the flow finished
                let _ = device::write_meta(&dir, &meta);
            }
            let display = from_display_spec(d.spec.display);
            let st = DevState {
                state,
                error: error.map(|m| ("failed".to_string(), m.to_string())),
                applied: Applied::from_spec(&meta, display, self.host_cpus),
                display,
                meta,
                busy: false,
                abort: None,
                made: true,
                created: d.created_at,
                rt: None,
                bridge: None,
                input: None,
                buttons: 0,
                guest_token: device::read_token(&dir).unwrap_or_default(),
            };
            self.logs.add_secret(&st.guest_token);
            map.insert(
                id.clone(),
                Arc::new(Dev {
                    id,
                    st: Mutex::new(st),
                    cv: Condvar::new(),
                    probing: AtomicBool::new(false),
                }),
            );
        }
        for (dir_name, why) in damaged {
            self.log(
                None,
                "error",
                &format!("Device {dir_name} is damaged: {why}"),
            );
        }
        *self.devices.lock().unwrap_or_else(|e| e.into_inner()) = map;
        Ok(())
    }

    // ----- create ---------------------------------------------------------------------------------------------

    pub(super) fn m_create(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let p = rq.p;
        // Check 6: everything that needs no device.
        let id = Self::device_param(p)?;
        let spec = p
            .get("spec")
            .and_then(Value::as_object)
            .ok_or_else(|| ProtoError::bad_params("spec must be an object"))?;
        let image_id = str_param(spec, "image")?;
        let model_id = str_param(spec, "model")?;
        let image = self
            .catalog
            .image(image_id)
            .ok_or_else(|| ProtoError::bad_params(format!("there is no image {image_id}")))?;
        let model = self
            .catalog
            .model(model_id)
            .ok_or_else(|| ProtoError::bad_params(format!("there is no model {model_id}")))?;
        let cpus = catalog::resource(spec.get("cpus"), "cpus", &self.limits.cpus)?;
        let memory_mb =
            catalog::resource(spec.get("memory_mb"), "memory_mb", &self.limits.memory_mb)?;
        let disk_gb = catalog::resource(spec.get("disk_gb"), "disk_gb", &self.limits.disk_gb)?;
        let (w, h, scale) = match spec.get("display") {
            None | Some(Value::Null) => model.display,
            Some(d) => catalog::display(d, &self.limits, model.display.2)?,
        };
        let token = p
            .get("guest_token")
            .and_then(Value::as_str)
            .filter(|t| valid_guest_token(t))
            .ok_or_else(|| {
                ProtoError::bad_params(format!(
                    "guest_token must be {GUEST_TOKEN_MIN} to {GUEST_TOKEN_MAX} URL-safe characters"
                ))
            })?;
        let name = match p.get("name") {
            None | Some(Value::Null) => None,
            Some(Value::String(n)) => Some(n.clone()),
            Some(_) => return Err(ProtoError::bad_params("name must be a string")),
        };

        let automatic = self.setup_flow.automatic(&image.id);
        let display = Display {
            width: w,
            height: h,
            scale,
        };
        let meta = Meta {
            name,
            image: image.id.clone(),
            model: model.id.clone(),
            cpus,
            memory_mb,
            disk_gb,
            display,
            setup: if automatic {
                Setup::Done
            } else {
                Setup::Required
            },
        };
        let applied = Applied::from_spec(&meta, display, self.host_cpus);
        let dev = Arc::new(Dev {
            id: id.clone(),
            st: Mutex::new(DevState {
                state: PState::Creating,
                error: None,
                meta,
                display,
                applied,
                busy: false,
                abort: None,
                made: false,
                created: now_secs(),
                rt: None,
                bridge: None,
                input: None,
                buttons: 0,
                guest_token: token.to_string(),
            }),
            cv: Condvar::new(),
            probing: AtomicBool::new(false),
        });
        // The device is locked from before it is visible until the response and the first event are out.
        let g = dev.lock();
        {
            // Check 7: the id is free.
            let mut map = self.devices.lock().unwrap_or_else(|e| e.into_inner());
            if map.contains_key(&id) {
                return Err(ProtoError::bad_params(format!("a device {id} exists")));
            }
            map.insert(id.clone(), dev.clone());
        }
        self.logs.add_secret(token);
        self.log(
            Some(&id),
            "info",
            &format!("Creating from {} on {}.", g.meta.image, g.meta.model),
        );
        let record = g.record(&id);
        self.reply(rq, Ok(json!({ "device": record })));
        self.emit_state(&id, None, &g, None);
        drop(g);
        let inner = self.clone();
        rq.defer(Box::new(move || inner.run_create(dev)));
        Ok(Value::Null)
    }

    /// The core's spec for a device.
    fn core_spec(&self, id: &str, g: &DevState) -> DeviceSpec {
        let m = &g.meta;
        let label = m
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(id);
        let mut spec = DeviceSpec::new(
            label.chars().take(64).collect::<String>(),
            self.emu.backend_kind(),
        );
        if let Some(model) = self.catalog.model(&m.model) {
            spec.model = model.identifier.clone();
        }
        if let Some(image) = self.catalog.image(&m.image) {
            spec.image = image.source.clone();
        }
        spec.cpus = m.cpus as u32;
        spec.memory_mib = m.memory_mb;
        spec.disk_gib = m.disk_gb;
        spec.display = display_spec(g.display);
        spec
    }

    pub(super) fn progress(&self, id: &str, stage: &str, fraction: Option<f64>) {
        self.emit(
            "progress",
            json!({"device": id, "stage": stage, "fraction": fraction}),
        );
    }

    /// Makes the device's files, then the install when the image installs itself.
    fn run_create(self: Arc<Self>, dev: Arc<Dev>) {
        let id = dev.id.clone();
        let (spec, image, token) = {
            let g = dev.lock();
            (
                self.core_spec(&id, &g),
                g.meta.image.clone(),
                g.guest_token.clone(),
            )
        };
        self.progress(&id, "disks", Some(0.0));
        let made = self.emu.create_for_lab(Self::core_id(&id), spec, &token);
        let outcome: Result<(), String> = match made {
            Ok(_) => {
                let mut res = Ok(());
                if let Ok(dir) = self.dir(&id) {
                    if let Err(e) = device::write_token(&dir, &token) {
                        res = Err(format!("the guest token could not be stored: {e}"));
                    }
                    let meta = dev.lock().meta.clone();
                    if res.is_ok() {
                        if let Err(e) = device::write_meta(&dir, &meta) {
                            res = Err(format!("the device record could not be written: {e}"));
                        }
                    }
                }
                self.progress(&id, "disks", Some(1.0));
                if res.is_ok() && self.setup_flow.installs(&image) {
                    let progress = |stage: &str, f: Option<f64>| self.progress(&id, stage, f);
                    if let Err(e) =
                        self.setup_flow
                            .install(&self.emu, &Self::core_id(&id), &progress)
                    {
                        res = Err(format!("installing macOS failed: {e}"));
                    }
                }
                res
            }
            Err(e) => Err(e.to_string()),
        };
        let mut g = dev.lock();
        match outcome {
            Ok(()) => {
                g.made = true;
                self.set_state(&id, &mut g, PState::Stopped, None);
            }
            Err(msg) => {
                g.made = self.emu.get(&Self::core_id(&id)).is_ok();
                self.fail(&id, &mut g, &msg, None);
            }
        }
    }

    // ----- start ----------------------------------------------------------------------------------------------

    pub(super) fn m_start(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let mut g = self.lock_idle(&dev, rq);
        if !matches!(g.state, PState::Stopped | PState::Error) {
            return Err(Self::state_error(&g, "start"));
        }
        if !g.made {
            return Err(ProtoError::failed(
                "the device was never made: reset it to make it again, or delete it",
            ));
        }
        g.abort = None;
        let previous = g.state;
        g.state = PState::Starting;
        g.error = None;
        let applied = g.applied.json();
        let boot_into_installer = g.meta.setup == Setup::Required;
        self.reply(rq, Ok(json!({"state": "starting", "applied": applied})));
        self.emit_state(&id, Some(previous), &g, None);
        if boot_into_installer {
            self.set_setup(
                &dev.id,
                &mut g,
                Setup::InProgress,
                Some("Booting into the installer."),
            );
        }
        drop(g);
        let inner = self.clone();
        rq.defer(Box::new(move || inner.run_start(dev)));
        Ok(Value::Null)
    }

    fn run_start(self: Arc<Self>, dev: Arc<Dev>) {
        let id = dev.id.clone();
        let cid = Self::core_id(&id);
        let skip = dev.lock().abort.is_some();
        let started = if skip {
            None
        } else {
            Some(self.emu.start(&cid))
        };
        let mut g = dev.lock();
        if let Some(ask) = g.abort.take() {
            // A stop came while the device was starting: end what the start made.
            drop(g);
            if started.is_some() {
                let opts = StopOptions {
                    force: ask.force,
                    timeout: Some(Duration::from_secs(ask.timeout_s)),
                };
                if let Err(e) = self.emu.stop_with(&cid, opts) {
                    self.log(
                        Some(&id),
                        "warning",
                        &format!("Stopping the half-started device: {e}"),
                    );
                }
            }
            self.finish_stop(&dev, None);
            return;
        }
        match started {
            Some(Ok(_)) => {
                let rt = self.emu.runtime(&cid).ok().flatten();
                if let Some(rt) = &rt {
                    self.logs
                        .add_secret(rt.vnc.as_ref().map_or("", |v| v.password.as_str()));
                    if let Ok(Some(frames)) = self.emu.frames(&cid) {
                        self.logs.add_secret(&frames.token);
                    }
                    for note in &rt.notes {
                        self.log(Some(&id), "info", note);
                    }
                    self.log(
                        Some(&id),
                        "info",
                        &format!(
                            "The VM started ({} backend, pid {}, accelerator {}).",
                            self.emu.backend_kind(),
                            rt.pid.unwrap_or(0),
                            rt.accelerator
                        ),
                    );
                    g.applied = g.applied.from_runtime(rt, &g.meta);
                }
                g.rt = rt;
                self.set_state(&id, &mut g, PState::Running, None);
            }
            Some(Err(e)) => {
                let msg = e.to_string();
                self.fail(&id, &mut g, &msg, None);
                self.set_setup_back(&dev.id, &mut g);
            }
            None => {}
        }
    }

    // ----- stop -----------------------------------------------------------------------------------------------

    pub(super) fn m_stop(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let force = Self::opt_bool(rq.p, "force", false)?;
        let timeout_s = match rq.p.get("timeout_s") {
            None => 60,
            Some(v) => as_int(v)
                .filter(|n| (1..=600).contains(n))
                .ok_or_else(|| ProtoError::bad_params("timeout_s must be 1 to 600"))?
                as u64,
        };
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let mut g = self.lock_idle(&dev, rq);
        let ask = StopAsk { force, timeout_s };
        match (g.state, force) {
            (PState::Stopping, true) => {
                // Cut a slow shutdown short.
                self.reply(rq, Ok(json!({"state": "stopping"})));
                let inner = self.clone();
                let cid = Self::core_id(&id);
                rq.defer(Box::new(move || {
                    let _ = inner.emu.power_off(&cid);
                }));
            }
            (PState::Starting, _) => {
                let previous = g.state;
                g.state = PState::Stopping;
                g.abort = Some(ask);
                self.reply(rq, Ok(json!({"state": "stopping"})));
                self.emit_state(&id, Some(previous), &g, None);
                if force {
                    let inner = self.clone();
                    let cid = Self::core_id(&id);
                    rq.defer(Box::new(move || {
                        let _ = inner.emu.power_off(&cid);
                    }));
                }
            }
            (PState::Running, _) => {
                let previous = g.state;
                g.state = PState::Stopping;
                self.reply(rq, Ok(json!({"state": "stopping"})));
                self.emit_state(&id, Some(previous), &g, None);
                let inner = self.clone();
                let d = dev.clone();
                rq.defer(Box::new(move || inner.run_stop(d, ask)));
            }
            _ => return Err(Self::state_error(&g, "stop")),
        }
        Ok(Value::Null)
    }

    fn run_stop(self: Arc<Self>, dev: Arc<Dev>, ask: StopAsk) {
        let cid = Self::core_id(&dev.id);
        let opts = StopOptions {
            force: ask.force,
            timeout: Some(Duration::from_secs(ask.timeout_s)),
        };
        // The bridge and the input session go first: the guest is about to go away.
        {
            let mut g = dev.lock();
            g.bridge = None;
            g.input = None;
        }
        match self.emu.stop_with(&cid, opts) {
            Ok(_) => self.finish_stop(&dev, None),
            Err(e) => {
                let mut g = dev.lock();
                let msg = e.to_string();
                self.fail(&dev.id, &mut g, &msg, None);
                self.set_setup_back(&dev.id, &mut g);
            }
        }
    }

    /// The device is down: `stopped`, and a setup that was running goes back to `required`.
    fn finish_stop(&self, dev: &Dev, reason: Option<&str>) {
        let mut g = dev.lock();
        g.teardown();
        self.set_state(&dev.id, &mut g, PState::Stopped, reason);
        self.set_setup_back(&dev.id, &mut g);
    }

    /// A device that stops (or fails) while its setup is `in_progress` goes back to `required`.
    fn set_setup_back(&self, id: &str, g: &mut DevState) {
        if g.meta.setup == Setup::InProgress {
            self.set_setup(
                id,
                g,
                Setup::Required,
                Some("The device stopped before setup finished."),
            );
        }
    }

    // ----- setup ----------------------------------------------------------------------------------------------

    /// Changes `setup`, remembers it and sends the event.
    pub(super) fn set_setup(&self, id: &str, g: &mut DevState, new: Setup, reason: Option<&str>) {
        let previous = g.meta.setup;
        if previous == new {
            return;
        }
        g.meta.setup = new;
        if let Ok(dir) = self.dir(id) {
            if let Err(e) = device::write_meta(&dir, &g.meta) {
                self.log(
                    Some(id),
                    "warning",
                    &format!("The setup state could not be saved: {e}"),
                );
            }
        }
        let mut data = json!({"device": id, "setup": new.as_str(), "previous": previous.as_str()});
        if let Some(r) = reason {
            data["reason"] = json!(r);
        }
        self.log(Some(id), "info", &format!("Setup is {}.", new.as_str()));
        self.emit("setup", data);
    }

    pub(super) fn finish_setup(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let dev = self.find(id).map_err(|e| e.message)?;
        let (token, ready) = {
            let g = dev.lock();
            (
                g.guest_token.clone(),
                g.meta.setup == Setup::InProgress && g.state == PState::Running,
            )
        };
        if !ready {
            return Err("the device is not running its setup".into());
        }
        self.setup_flow
            .take_baseline(&self.emu, &Self::core_id(id), &token)
            .map_err(|e| format!("taking the baseline failed: {e}"))?;
        let mut g = dev.lock();
        self.set_setup(id, &mut g, Setup::Done, Some("The installer finished."));
        Ok(())
    }

    // ----- reset ----------------------------------------------------------------------------------------------

    pub(super) fn m_reset(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let mut g = self.lock_idle(&dev, rq);
        if !matches!(g.state, PState::Stopped | PState::Error) {
            return Err(Self::state_error(&g, "reset"));
        }
        let previous = g.state;
        g.state = PState::Resetting;
        g.error = None;
        self.reply(rq, Ok(json!({"state": "resetting"})));
        self.emit_state(&id, Some(previous), &g, None);
        drop(g);
        let inner = self.clone();
        rq.defer(Box::new(move || inner.run_reset(dev)));
        Ok(Value::Null)
    }

    fn run_reset(self: Arc<Self>, dev: Arc<Dev>) {
        let id = dev.id.clone();
        let cid = Self::core_id(&id);
        self.progress(&id, "restore", None);
        let made = dev.lock().made;
        let result: Result<(), String> = if made {
            self.emu.reset(&cid).map(|_| ()).map_err(|e| e.to_string())
        } else {
            // The device was never made: resetting it makes it.
            let (spec, token) = {
                let g = dev.lock();
                (self.core_spec(&id, &g), g.guest_token.clone())
            };
            self.emu
                .create_for_lab(cid.clone(), spec, &token)
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        let mut g = dev.lock();
        match result {
            Ok(()) => {
                g.made = true;
                if let Ok(dir) = self.dir(&id) {
                    let _ = device::write_token(&dir, &g.guest_token);
                    let _ = device::write_meta(&dir, &g.meta);
                }
                // The screen is the one the device was made with, or last set for.
                g.applied.display = g.display;
                g.teardown();
                self.set_state(&id, &mut g, PState::Stopped, None);
            }
            Err(msg) => {
                g.made = self.emu.get(&cid).is_ok();
                self.fail(&id, &mut g, &msg, None);
            }
        }
    }

    // ----- delete ---------------------------------------------------------------------------------------------

    pub(super) fn m_delete(self: &Arc<Self>, rq: &mut Req) -> PResult<Value> {
        let id = Self::device_param(rq.p)?;
        let dev = self.find(&id)?;
        let g = self.lock_idle(&dev, rq);
        if !matches!(g.state, PState::Stopped | PState::Error) {
            return Err(Self::state_error(&g, "be deleted"));
        }
        let (secret, made) = (g.guest_token.clone(), g.made);
        self.run_blocking(&dev, g, rq, move |inner, _| {
            let cid = Self::core_id(&id);
            let removed = if made {
                inner.emu.delete(&cid)
            } else {
                inner.emu.store().remove(&cid)
            };
            match removed {
                Ok(()) | Err(macos_emulator_core::Error::NotFound(_)) => {
                    inner
                        .devices
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    inner.logs.drop_device(&id);
                    inner.logs.remove_secret(&secret);
                    (Ok(json!({})), vec![])
                }
                Err(e) => (Err(ProtoError::failed(e.to_string())), vec![]),
            }
        })
    }

    // ----- a VM that ended on its own, and the end of the process ------------------------------------------------

    /// Polls the running devices: a VM that is gone without anyone asking is `stopped` (the guest shut itself down)
    /// or `error` (QEMU died).
    pub(super) fn monitor(self: Arc<Self>) {
        while !self.closing() {
            std::thread::sleep(Duration::from_millis(500));
            for dev in self.all_devices() {
                {
                    let g = dev.lock();
                    if g.state != PState::Running || g.busy {
                        continue;
                    }
                    if g.meta.setup == Setup::InProgress {
                        self.probe_setup(
                            &dev,
                            g.guest_token.clone(),
                            g.rt.as_ref().and_then(|r| r.guest_channel),
                        );
                    }
                }
                let Ok(Some(exit)) = self.emu.reconcile(&Self::core_id(&dev.id)) else {
                    continue;
                };
                let mut g = dev.lock();
                if g.state != PState::Running {
                    continue;
                }
                g.teardown();
                match exit {
                    VmExit::Crashed(why) => {
                        self.fail(&dev.id, &mut g, &why, Some("The VM exited."))
                    }
                    VmExit::Clean => self.set_state(
                        &dev.id,
                        &mut g,
                        PState::Stopped,
                        Some("The operating system shut down."),
                    ),
                    VmExit::Unknown => self.set_state(
                        &dev.id,
                        &mut g,
                        PState::Stopped,
                        Some("The VM is no longer running."),
                    ),
                }
                self.set_setup_back(&dev.id, &mut g);
            }
        }
    }

    /// Asks the setup flow, off the monitor's thread, whether the person has finished a device's setup; when so, takes
    /// the baseline and marks it `done`. At most one probe per device runs at a time, a few seconds apart.
    fn probe_setup(self: &Arc<Self>, dev: &Arc<Dev>, token: String, channel: Option<u16>) {
        if channel.is_none() || dev.probing.swap(true, Ordering::AcqRel) {
            return;
        }
        let (inner, dev) = (self.clone(), dev.clone());
        std::thread::spawn(move || {
            let cid = Self::core_id(&dev.id);
            let mut pause = Duration::from_secs(3);
            if inner.setup_flow.finished(&inner.emu, &cid, &token, channel) {
                if let Err(e) = inner.finish_setup(&dev.id) {
                    inner.log(
                        Some(&dev.id),
                        "warning",
                        &format!("Setup finished, but: {e}"),
                    );
                    pause = Duration::from_secs(15);
                }
            }
            std::thread::sleep(pause);
            dev.probing.store(false, Ordering::Release);
        });
    }

    /// What the end of the process does: stop the devices that run.
    pub(super) fn shut_down_all(self: &Arc<Self>) {
        self.closing.store(true, Ordering::Relaxed);
        let mut workers = Vec::new();
        for dev in self.all_devices() {
            let state = dev.lock().state;
            let inner = self.clone();
            let cid = Self::core_id(&dev.id);
            match state {
                PState::Running => workers.push(std::thread::spawn(move || {
                    let opts = StopOptions {
                        force: false,
                        timeout: Some(Duration::from_secs(30)),
                    };
                    if let Err(e) = inner.emu.stop_with(&cid, opts) {
                        inner.log(Some(&cid.0), "warning", &format!("Stopping at exit: {e}"));
                    }
                })),
                PState::Starting | PState::Stopping | PState::Resetting => {
                    workers.push(std::thread::spawn(move || {
                        let _ = inner.emu.power_off(&cid);
                    }));
                }
                _ => {}
            }
        }
        for w in workers {
            let _ = w.join();
        }
        for c in self
            .conns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            c.dead.store(true, Ordering::Relaxed);
            let _ = c.writer().shutdown(std::net::Shutdown::Both);
        }
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
