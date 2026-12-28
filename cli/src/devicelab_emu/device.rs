//! A device as the protocol sees it: the protocol's states, what the emulator remembers beside the core's record
//! (`emu.json`, the guest token), and the device record that `create` and `list` send.

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Condvar, Mutex, MutexGuard};

use macos_emulator_core::rfb::RfbClient;
use macos_emulator_core::RuntimeInfo;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::guest::{Bridge, Channel};
use super::setup::Setup;

/// The file in a device's directory with what only the protocol layer knows.
pub const SIDECAR: &str = "emu.json";
/// The device's guest token, readable only by the user. Never sent anywhere by the protocol.
pub const TOKEN_FILE: &str = "guest-token";

/// The states `devicelab-emu/1` has. The core's FSM also has `quarantined` and `deleting`; the protocol never
/// reports them (`quarantined` is DeviceLab's own verdict, `delete` answers when it is done).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PState {
    Creating,
    Stopped,
    Starting,
    Running,
    Stopping,
    Resetting,
    Error,
}

impl PState {
    pub fn as_str(self) -> &'static str {
        match self {
            PState::Creating => "creating",
            PState::Stopped => "stopped",
            PState::Starting => "starting",
            PState::Running => "running",
            PState::Stopping => "stopping",
            PState::Resetting => "resetting",
            PState::Error => "error",
        }
    }
}

/// A screen size: width, height, scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Display {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
}

impl Display {
    pub fn json(self, rotation: bool) -> Value {
        let mut v = json!({"width": self.width, "height": self.height, "scale": self.scale});
        if rotation {
            v["rotation"] = json!(0);
        }
        v
    }
}

/// What `create` asked for, as the emulator understood it, plus what the protocol layer keeps beside the core's
/// record. Written to `emu.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Meta {
    pub name: Option<String>,
    pub image: String,
    pub model: String,
    pub cpus: u64,
    pub memory_mb: u64,
    pub disk_gb: u64,
    /// The display at `create`.
    pub display: Display,
    pub setup: Setup,
}

/// What the device has now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Applied {
    pub cpus: u64,
    pub memory_mb: u64,
    pub disk_gb: u64,
    pub display: Display,
}

impl Applied {
    /// What a device gets before it has run: never more than asked, memory rounded down to a multiple of 2 MiB,
    /// CPUs at most the host's.
    pub fn from_spec(meta: &Meta, display: Display, host_cpus: u32) -> Self {
        Applied {
            cpus: meta.cpus.min(u64::from(host_cpus)),
            memory_mb: meta.memory_mb & !1,
            disk_gb: meta.disk_gb,
            display,
        }
    }

    /// What the VM reports it got, capped at what was asked.
    pub fn from_runtime(&self, rt: &RuntimeInfo, meta: &Meta) -> Self {
        Applied {
            cpus: u64::from(rt.applied.cpus).clamp(1, meta.cpus),
            memory_mb: rt.applied.memory_mib.clamp(1, meta.memory_mb),
            disk_gb: rt.applied.disk_gib.clamp(1, meta.disk_gb),
            display: self.display,
        }
    }

    pub fn json(&self) -> Value {
        json!({
            "cpus": self.cpus,
            "memory_mb": self.memory_mb,
            "disk_gb": self.disk_gb,
            "display": self.display.json(true),
        })
    }
}

/// A stop somebody asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopAsk {
    pub force: bool,
    pub timeout_s: u64,
}

/// Everything about one device that changes.
pub struct DevState {
    pub state: PState,
    pub error: Option<(String, String)>,
    pub meta: Meta,
    /// The display the next start uses (`spec`'s at `create`, or what `set_display` last set).
    pub display: Display,
    pub applied: Applied,
    /// A method that answers when it is done is running on this device (delete, snapshots, `set_display`).
    pub busy: bool,
    /// A stop that came while the device was `starting`: the start job ends it.
    pub abort: Option<StopAsk>,
    /// Whether the core has a record and disks for the device (false after a `create` that failed).
    pub made: bool,
    pub created: u64,
    pub rt: Option<RuntimeInfo>,
    pub bridge: Option<Bridge>,
    pub input: Option<RfbClient>,
    pub buttons: u8,
    pub guest_token: String,
}

impl DevState {
    /// The server and setup probes share the bridge for this run, even
    /// before the first guest_connect opens its listener.
    pub(super) fn guest_bridge(&mut self) -> Option<&mut Bridge> {
        let port = self.rt.as_ref()?.guest_channel?;
        Some(self.bridge.get_or_insert_with(|| Bridge::new(port)))
    }

    pub(super) fn guest_channel(&mut self) -> Option<Channel> {
        self.guest_bridge().map(|b| b.channel.clone())
    }

    /// The device record `create` and `list` send.
    pub fn record(&self, id: &str) -> Value {
        let m = &self.meta;
        let mut v = json!({
            "id": id,
            "state": self.state.as_str(),
            "image": m.image,
            "model": m.model,
            "setup": m.setup.as_str(),
            "spec": {
                "image": m.image,
                "model": m.model,
                "cpus": m.cpus,
                "memory_mb": m.memory_mb,
                "disk_gb": m.disk_gb,
                "display": m.display.json(false),
            },
            "applied": self.applied.json(),
        });
        if let Some(name) = &m.name {
            v["name"] = json!(name);
        }
        if let (PState::Error, Some((code, message))) = (self.state, &self.error) {
            v["error"] = json!({"code": code, "message": message});
        }
        v
    }

    /// Drops what only exists while the VM runs.
    pub fn teardown(&mut self) {
        self.rt = None;
        self.bridge = None;
        self.input = None;
        self.buttons = 0;
    }
}

/// One device: its state under a lock, and the condition that says a blocking method finished.
pub struct Dev {
    pub id: String,
    pub st: Mutex<DevState>,
    pub cv: Condvar,
    /// A check of whether the person has finished the device's setup is running or cooling down.
    pub probing: AtomicBool,
}

impl Dev {
    pub fn lock(&self) -> MutexGuard<'_, DevState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits until no blocking method runs on the device.
    pub fn wait_idle<'a>(&'a self, mut g: MutexGuard<'a, DevState>) -> MutexGuard<'a, DevState> {
        while g.busy {
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        g
    }
}

pub fn read_meta(dir: &Path) -> Option<Meta> {
    serde_json::from_slice(&fs::read(dir.join(SIDECAR)).ok()?).ok()
}

pub fn write_meta(dir: &Path, meta: &Meta) -> std::io::Result<()> {
    let tmp = dir.join(format!("{SIDECAR}.tmp"));
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(meta).expect("meta serializes"),
    )?;
    fs::rename(&tmp, dir.join(SIDECAR))
}

/// Writes the guest token where only this user can read it.
pub fn write_token(dir: &Path, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    let path = dir.join(TOKEN_FILE);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&path)?;
    f.write_all(token.as_bytes())
}

pub fn read_token(dir: &Path) -> Option<String> {
    fs::read_to_string(dir.join(TOKEN_FILE))
        .ok()
        .map(|t| t.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> Meta {
        Meta {
            name: Some("Work".into()),
            image: "macos-15".into(),
            model: "mac-q35".into(),
            cpus: 4,
            memory_mb: 8193,
            disk_gb: 80,
            display: Display {
                width: 1920,
                height: 1080,
                scale: 1,
            },
            setup: Setup::Required,
        }
    }

    #[test]
    fn applied_is_never_more_than_asked() {
        let m = meta();
        let a = Applied::from_spec(&m, m.display, 2);
        assert_eq!((a.cpus, a.memory_mb, a.disk_gb), (2, 8192, 80));
    }

    #[test]
    fn the_record_never_carries_a_secret_and_the_sidecar_round_trips() {
        let m = meta();
        let st = DevState {
            state: PState::Error,
            error: Some(("failed".into(), "QEMU exited".into())),
            display: m.display,
            applied: Applied::from_spec(&m, m.display, 8),
            meta: m,
            busy: false,
            abort: None,
            made: true,
            created: 0,
            rt: None,
            bridge: None,
            input: None,
            buttons: 0,
            guest_token: "secret-guest-token-0123456789".into(),
        };
        let rec = st.record("dl-1");
        assert_eq!(rec["error"]["code"], "failed");
        assert_eq!(rec["applied"]["display"]["rotation"], 0);
        assert!(rec["spec"]["display"].get("rotation").is_none());
        assert!(!rec.to_string().contains("secret-guest-token"));

        let tmp = tempfile::tempdir().unwrap();
        write_meta(tmp.path(), &st.meta).unwrap();
        assert_eq!(read_meta(tmp.path()).unwrap().image, "macos-15");
        write_token(tmp.path(), "tok").unwrap();
        assert_eq!(read_token(tmp.path()).as_deref(), Some("tok"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(tmp.path().join(TOKEN_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
