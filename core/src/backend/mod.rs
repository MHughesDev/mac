//! Backends: what actually runs a device's VM.
//!
//! Two (ADR-0030):
//!
//! - [`qemu`]: x86_64 macOS under QEMU, on Windows (WHPX), Linux (KVM) and Intel Macs (HVF), falling back to TCG.
//!   Built in MAC-E2; OpenCore and getting macOS are MAC-E3.
//! - [`vz`]: ARM macOS on Apple's Virtualization framework, on Apple-silicon Macs, through the `vz-helper` Swift
//!   process (a port of DeviceLab's parked `apple_vz` helper). MAC-E7.
//!
//! The screen differs: QEMU serves RFB ([`RuntimeInfo::vnc`]); the Virtualization framework has none, so its screen is
//! a stream of pictures ([`Backend::frames`]) and its input goes through [`Backend::send_input`].

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::device::Device;
use crate::error::Result;
pub use crate::frames::{Frame, FramesEndpoint, Subscription};
use crate::macos::osk::OskStore;
use crate::macos::setup::SetupSignals;

pub mod qemu;
pub mod vz;

/// How a backend reports the progress of a long step (installing macOS): `(stage, fraction)`, the fraction `None`
/// when unknown.
pub type Progress<'a> = &'a dyn Fn(&str, Option<f64>);

/// What a pointer does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAction {
    Move,
    Down,
    Up,
    Click,
    DoubleClick,
    Scroll,
}

/// A pointer button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// How a key is pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyPress {
    /// Down then up.
    Press,
    Down,
    Up,
}

/// One input event for a backend that has no remote-framebuffer connection of its own ([`Backend::send_input`]).
/// Points are pixels of the device's screen, origin top left. Keys are X11 keysyms (what the RFB path uses too:
/// a character's code for Latin-1, `0xff..` for the named keys), modifiers likewise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Pointer {
        action: PointerAction,
        x: u32,
        y: u32,
        button: PointerButton,
        /// Wheel notches (`Scroll` only); positive is down and right.
        dx: i64,
        dy: i64,
        modifiers: Vec<u32>,
    },
    Key {
        keysym: u32,
        press: KeyPress,
        modifiers: Vec<u32>,
    },
    Text(String),
}

/// Delivers input only to the run that supplied the desktop pictures.
pub type DisplayInput = Box<dyn Fn(&InputEvent) -> Result<()> + Send + Sync>;

/// The window's pictures and controls, bound together when opening a display.
pub struct DesktopDisplay {
    pub subscription: Subscription,
    pub input: DisplayInput,
}

/// What a running device actually got, as the backend reports it (ADR-0030: DeviceLab decides the resources, the
/// emulator applies them and reports what it got).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    pub cpus: u32,
    pub memory_mib: u64,
    pub disk_gib: u64,
}

/// The device's screen as a VNC (RFB) server: always on loopback, always with a password.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VncEndpoint {
    pub host: String,
    pub port: u16,
    /// The VNC password for this run (a fresh random one each start). A secret: never log it.
    pub password: String,
}

/// What a running device is running with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeInfo {
    /// The accelerator in use: `kvm`, `whpx`, `hvf` or `tcg` on QEMU.
    pub accelerator: String,
    /// True when the device runs without hardware acceleration (QEMU's TCG): it works, but very slowly.
    pub slow: bool,
    /// Why this accelerator was chosen, in a sentence a person can read.
    pub accelerator_reason: String,
    /// The resources the VM actually got.
    pub applied: Applied,
    /// The screen.
    pub vnc: Option<VncEndpoint>,
    /// The loopback TCP port of the guest channel (QEMU relays the guest agent's outbound connection to
    /// `10.0.2.100:7070` here; see `qemu::machine::GUEST_FWD_ADDR`), when the device has one.
    #[serde(default)]
    pub guest_channel: Option<u16>,
    /// The VM's process id, when there is one.
    pub pid: Option<u32>,
    /// Anything the person should know about this run: values that were clamped, host settings the guest needs.
    pub notes: Vec<String>,
    /// Seconds since the Unix epoch.
    pub started_at: u64,
}

/// One saved snapshot of a device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotInfo {
    pub name: String,
    /// Seconds since the Unix epoch.
    pub created_at: u64,
    /// Whether it holds the running VM's memory (taken while running) or only the disks (taken while stopped).
    pub includes_memory: bool,
}

/// How to stop a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopOptions {
    /// Power off at once instead of asking the guest to shut down.
    pub force: bool,
    /// With `force` false: how long the guest has to shut down before the backend powers it off anyway
    /// (`None`: the backend's own default).
    pub timeout: Option<std::time::Duration>,
}

impl StopOptions {
    /// Ask the guest to shut down, waiting the backend's default time.
    pub const GRACEFUL: StopOptions = StopOptions {
        force: false,
        timeout: None,
    };
    /// Power off at once.
    pub const FORCE: StopOptions = StopOptions {
        force: true,
        timeout: None,
    };
}

/// Whether the backend can run devices on this host, and with what.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostCheck {
    /// The accelerator the backend will use (`kvm`, `whpx`, `hvf`, `tcg`), when it is known.
    pub accelerator: Option<String>,
    /// Why the backend cannot run devices (QEMU or the firmware is missing), or `None` when it can.
    pub problem: Option<String>,
    /// Whether a running device can be snapshotted and restored with its memory, when the backend knows. `None`:
    /// the caller applies its own rule (QEMU's: not under WHPX).
    pub live_snapshots: Option<bool>,
}

/// How a VM's process ended when nobody asked it to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VmExit {
    /// The guest shut itself down (the process exited with status 0).
    Clean,
    /// The process died; the text says how (an exit status, a signal).
    Crashed(String),
    /// The VM is gone and the backend does not know how it ended (it belonged to an earlier run).
    Unknown,
}

/// A macOS release the install flow can offer.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MacosRelease {
    /// The major version, as the spec's recovery image names it (`"15"`).
    pub version: String,
    /// The release's name (`"Sequoia"`).
    pub name: String,
}

/// A Mac model a device can present to the guest.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MacModel {
    /// The model identifier (`"iMacPro1,1"`).
    pub id: String,
    /// What the person sees.
    pub name: String,
}

/// Every macOS release the product knows, newest first (major version, name).
const MACOS_RELEASES: [(u32, &str); 5] = [
    (26, "Tahoe"),
    (15, "Sequoia"),
    (14, "Sonoma"),
    (13, "Ventura"),
    (12, "Monterey"),
];

/// Which backend a device runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Qemu,
    Vz,
}

impl BackendKind {
    /// The backend this host uses: `vz` on Apple-silicon Macs, `qemu` everywhere else.
    pub fn for_host() -> Self {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            BackendKind::Vz
        } else {
            BackendKind::Qemu
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BackendKind::Qemu => "qemu",
            BackendKind::Vz => "vz",
        }
    }

    /// The newest macOS major version the backend can run, if it has a ceiling: macOS 26 is the last release for
    /// Intel, so x86_64 guests under QEMU stop there.
    pub fn max_macos_major(self) -> Option<u32> {
        match self {
            BackendKind::Qemu => Some(26),
            BackendKind::Vz => None,
        }
    }

    /// The macOS releases this backend can install, newest first. QEMU stops at the Intel ceiling
    /// ([`max_macos_major`](Self::max_macos_major)); the Virtualization framework runs every release listed.
    pub fn macos_versions(self) -> Vec<MacosRelease> {
        let max = self.max_macos_major();
        MACOS_RELEASES
            .iter()
            .filter(|(major, _)| max.is_none_or(|m| *major <= m))
            .map(|(major, name)| MacosRelease {
                version: major.to_string(),
                name: (*name).to_string(),
            })
            .collect()
    }

    /// The Mac models a device on this backend can present, the default first. A backend with one model has
    /// nothing to choose.
    pub fn models(self) -> Vec<MacModel> {
        let list: &[(&str, &str)] = match self {
            BackendKind::Qemu => &[
                ("MacPro7,1", "Mac Pro (2019)"),
                ("iMacPro1,1", "iMac Pro (2017), up to macOS 15"),
                ("iMac20,1", "iMac 27-inch (2020)"),
                ("MacBookPro16,1", "MacBook Pro 16-inch (2019)"),
            ],
            BackendKind::Vz => &[("VirtualMac2,1", "Virtual Mac")],
        };
        list.iter()
            .map(|(id, name)| MacModel {
                id: (*id).to_string(),
                name: (*name).to_string(),
            })
            .collect()
    }

    /// Why the backend cannot run on this host, or `None` when it can.
    pub fn unavailable_reason(self) -> Option<&'static str> {
        match self {
            // x86_64 macOS under QEMU on Apple silicon is emulated, not virtualised: far too slow to offer.
            BackendKind::Qemu if cfg!(all(target_os = "macos", target_arch = "aarch64")) => {
                Some("on Apple silicon the vz backend runs macOS instead")
            }
            BackendKind::Qemu => None,
            BackendKind::Vz if cfg!(all(target_os = "macos", target_arch = "aarch64")) => None,
            BackendKind::Vz => Some("Apple's Virtualization framework needs an Apple-silicon Mac"),
        }
    }

    /// A new instance of this backend.
    pub fn instantiate(self) -> Box<dyn Backend> {
        match self {
            BackendKind::Qemu => Box::new(qemu::QemuBackend::new()),
            BackendKind::Vz => Box::new(vz::VzBackend::new()),
        }
    }
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a backend does to a device. `dir` is the device's own directory in the store, where its disks,
/// firmware variables and snapshots live.
///
/// The [`Emulator`](crate::Emulator) drives the lifecycle and records state; a backend only acts and reports
/// success or failure. Each call blocks until the action is done (or has failed).
pub trait Backend: Send + Sync {
    /// Which backend this is.
    fn kind(&self) -> BackendKind;
    /// Makes the device's disk and firmware files in `dir`.
    fn create(&self, device: &Device, dir: &Path) -> Result<()>;
    /// Boots the VM.
    fn start(&self, device: &Device, dir: &Path) -> Result<()>;
    /// Shuts the VM down (gracefully first, then forcibly).
    fn stop(&self, device: &Device, dir: &Path) -> Result<()>;
    /// Shuts the VM down as asked: at once when `opts.force`, else gracefully for at most `opts.timeout`.
    fn stop_with(&self, device: &Device, dir: &Path, opts: StopOptions) -> Result<()> {
        let _ = opts;
        self.stop(device, dir)
    }
    /// Whether this backend can run devices on this host (its programs and firmware are there), and its
    /// accelerator.
    fn check(&self) -> HostCheck {
        HostCheck::default()
    }
    /// How the device's VM ended on its own, when it is gone and this backend saw it go (once: the answer is taken).
    fn take_exit(&self, _device: &Device) -> Option<VmExit> {
        None
    }
    /// Whether a running device works: `None` when it does, else what is wrong with it (QEMU's monitor does not
    /// answer, say).
    fn health(&self, _device: &Device, _dir: &Path) -> Result<Option<String>> {
        Ok(None)
    }
    /// Returns the device to its clean state. `running`: whether the VM is to be running afterwards (the device
    /// was running before the reset); otherwise it ends shut down.
    fn reset(&self, device: &Device, dir: &Path, running: bool) -> Result<()>;
    /// Makes `copy`'s files in `copy_dir` as an independent copy of the stopped device `source`'s: a full copy of
    /// its disk (not a backing-file chain), without its snapshots but with its own `clean` baseline taken offline (so a
    /// reset on the copy returns to the moment of duplication). Checks first that the drive has room, and
    /// reports the fraction done (0 to 1) as it copies. On failure it removes what it made.
    fn duplicate(
        &self,
        _source: &Device,
        _source_dir: &Path,
        _copy: &Device,
        _copy_dir: &Path,
        _progress: &dyn Fn(f64),
    ) -> Result<()> {
        not_implemented(self.kind(), "duplicate")
    }
    /// Saves a named snapshot of the device.
    fn snapshot(&self, device: &Device, dir: &Path, name: &str) -> Result<()>;
    /// Returns the device to a saved snapshot. A running device keeps running, a stopped one stays stopped.
    fn restore_snapshot(&self, _device: &Device, _dir: &Path, _name: &str) -> Result<()> {
        not_implemented(self.kind(), "restore_snapshot")
    }
    /// Removes a saved snapshot.
    fn delete_snapshot(&self, _device: &Device, _dir: &Path, _name: &str) -> Result<()> {
        not_implemented(self.kind(), "delete_snapshot")
    }
    /// The device's saved snapshots, oldest first.
    fn snapshots(&self, _device: &Device, _dir: &Path) -> Result<Vec<SnapshotInfo>> {
        not_implemented(self.kind(), "snapshots")
    }
    /// Checks what [`start`](Self::start) needs before the device's state changes, so a missing prerequisite (the OSK
    /// key not entered yet, a QEMU too old for this host) leaves the device `stopped` instead of in `error`.
    fn preflight_start(&self, _device: &Device, _dir: &Path) -> Result<()> {
        Ok(())
    }
    /// Where this backend keeps the OSK key, when it needs one (QEMU does; the Virtualization framework does not).
    fn osk_store(&self) -> Option<Arc<dyn OskStore>> {
        None
    }
    /// What the host can see of the device's install (see [`crate::macos::setup`]).
    fn setup_signals(&self, _device: &Device, _dir: &Path) -> Result<SetupSignals> {
        Ok(SetupSignals::default())
    }
    /// Downloads and verifies macOS `version`'s recovery image into `cache_dir`, so a later `create` finds it. This is
    /// what "Download macOS" does; `create` does it by itself when the image is missing.
    fn download_recovery(&self, _version: &str, _cache_dir: &Path) -> Result<()> {
        not_implemented(self.kind(), "download_recovery")
    }
    /// Ends setup for a **stopped** device: removes the installer and the provisioning disk (which holds the
    /// token) and takes the `clean` snapshot that [`reset`](Self::reset) returns to.
    fn finish_setup(&self, _device: &Device, _dir: &Path) -> Result<()> {
        Ok(())
    }
    /// What the device is running with, or `None` when it is not running.
    fn runtime(&self, _device: &Device, _dir: &Path) -> Result<Option<RuntimeInfo>> {
        Ok(None)
    }
    /// Removes what [`create`](Self::create) made; the store removes `dir` itself afterwards.
    fn delete(&self, device: &Device, dir: &Path) -> Result<()>;

    /// Versions available to install on this host. Restore-based backends can inspect local files.
    fn installable_releases(&self, _data_dir: &Path) -> Vec<MacosRelease> {
        self.kind().macos_versions()
    }
    /// Installs the operating system on a device `create` made, reporting progress (the Virtualization framework:
    /// macOS from an IPSW restore image, which takes many minutes). The default has nothing to install.
    fn install(&self, _device: &Device, _dir: &Path, _progress: Progress<'_>) -> Result<()> {
        Ok(())
    }
    /// The device's picture-stream screen, when it has one instead of an RFB server: a loopback WebSocket with its
    /// own token ([`FramesEndpoint`]). `None` for a device that is not running or has no such screen.
    fn frames(&self, _device: &Device, _dir: &Path) -> Result<Option<FramesEndpoint>> {
        Ok(None)
    }
    /// An in-process viewer of the same pictures [`frames`](Self::frames) serves: the window's seam (MAC-E5).
    fn subscribe_frames(&self, _device: &Device) -> Option<Subscription> {
        None
    }
    /// Open a local interactive display. An old handle must never target a restarted guest.
    fn desktop_display(&self, _device: &Device) -> Option<DesktopDisplay> {
        None
    }
    /// The screen's size now, for a device with a picture-stream screen.
    fn screen_size(&self, _device: &Device) -> Option<(u32, u32)> {
        None
    }
    /// Delivers one input event to a device whose backend takes input itself (no RFB).
    fn send_input(&self, _device: &Device, _dir: &Path, _event: &InputEvent) -> Result<()> {
        not_implemented(self.kind(), "send_input")
    }
    /// Resizes a running device's screen to (at most) `width` x `height` and says what it became.
    fn set_display_live(
        &self,
        _device: &Device,
        _dir: &Path,
        _width: u32,
        _height: u32,
    ) -> Result<(u32, u32)> {
        not_implemented(self.kind(), "set_display_live")
    }
}

/// The body of every stub operation.
pub(crate) fn not_implemented<T>(kind: BackendKind, operation: &'static str) -> Result<T> {
    Err(crate::Error::NotImplemented {
        backend: kind.as_str(),
        operation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exactly_one_backend_is_available_on_any_host() {
        let host = BackendKind::for_host();
        assert_eq!(host.unavailable_reason(), None);
        let other = match host {
            BackendKind::Qemu => BackendKind::Vz,
            BackendKind::Vz => BackendKind::Qemu,
        };
        assert!(other.unavailable_reason().is_some());
    }

    #[test]
    fn qemu_stops_at_macos_26() {
        assert_eq!(BackendKind::Qemu.max_macos_major(), Some(26));
        assert_eq!(BackendKind::Vz.max_macos_major(), None);
        let q: Vec<_> = BackendKind::Qemu
            .macos_versions()
            .into_iter()
            .map(|v| v.version)
            .collect();
        assert_eq!(q, ["26", "15", "14", "13", "12"]);
        assert_eq!(BackendKind::Vz.macos_versions().len(), 5);
        let models = BackendKind::Qemu.models();
        assert!(models.len() > 1);
        assert_eq!(
            models[0].id,
            crate::DeviceModel::default_for(BackendKind::Qemu).0
        );
        assert_eq!(
            BackendKind::Vz.models()[0].id,
            crate::DeviceModel::default_for(BackendKind::Vz).0
        );
    }
}
