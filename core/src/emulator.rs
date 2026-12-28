//! The emulator: the store and a backend, driving each device through its lifecycle. Both clients (the window and
//! headless mode) call this and nothing below it.

use std::sync::Arc;

use crate::backend::{
    Backend, BackendKind, HostCheck, RuntimeInfo, SnapshotInfo, StopOptions, VmExit,
};
use crate::device::{Device, DeviceId};
use crate::error::{Error, Result};
use crate::macos::osk;
use crate::macos::setup::{self, Assessment, GuestProbe, NoGuestProbe, SetupSignals, SetupState};
use crate::spec::{DeviceSpec, DisplaySpec};
use crate::state::{DeviceState, Event};
use crate::store::DeviceStore;

/// The store plus the backend this host runs.
pub struct Emulator {
    store: DeviceStore,
    backend: Box<dyn Backend>,
    probe: Arc<dyn GuestProbe>,
}

/// Where a device's setup stands, with what the host can see of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetupStatus {
    pub state: SetupState,
    pub signals: SetupSignals,
    /// The install copied the system (a hint; see [`crate::macos::setup`]).
    pub installed_hint: bool,
}

impl Emulator {
    /// An emulator over `store` with `backend`.
    pub fn new(store: DeviceStore, backend: Box<dyn Backend>) -> Self {
        Emulator {
            store,
            backend,
            probe: Arc::new(NoGuestProbe),
        }
    }

    /// Uses `probe` to ask the guest whether its agent is up (setup detection). MAC-E4 provides one over the guest
    /// bridge; until then none answers.
    pub fn with_guest_probe(mut self, probe: Arc<dyn GuestProbe>) -> Self {
        self.probe = probe;
        self
    }

    /// An emulator over `store` with this host's backend ([`BackendKind::for_host`]).
    pub fn for_host(store: DeviceStore) -> Self {
        Self::new(store, BackendKind::for_host().instantiate())
    }

    pub fn store(&self) -> &DeviceStore {
        &self.store
    }

    pub fn backend_kind(&self) -> BackendKind {
        self.backend.kind()
    }

    /// Images a new device can actually install, including locally available restore images.
    pub fn installable_releases(&self) -> Vec<crate::MacosRelease> {
        self.backend.installable_releases(self.store.root())
    }

    pub fn list(&self) -> Result<Vec<Device>> {
        self.store.list()
    }

    pub fn get(&self, id: &DeviceId) -> Result<Device> {
        self.store.get(id)
    }

    /// Creates a device: validates the spec, records it as `creating`, has the backend make its files, and leaves
    /// it `stopped`. When the backend fails, nothing is kept.
    pub fn create(&self, spec: DeviceSpec) -> Result<Device> {
        self.create_with_id(DeviceId::random(), spec)
    }

    /// [`create`](Self::create) with the id the caller chose (headless mode: DeviceLab chooses every id). An id
    /// that is not well formed is [`Error::NotFound`] (as everywhere), one that is taken [`Error::AlreadyExists`].
    pub fn create_with_id(&self, id: DeviceId, spec: DeviceSpec) -> Result<Device> {
        self.create_inner(id, spec, None)
    }

    /// DeviceLab validates and stores its own guest credential. QEMU builds
    /// the provisioning disk during create, before the headless server can
    /// write its private token file. Supply that same credential to the disk
    /// builder without copying it into the desktop record.
    pub fn create_for_lab(
        &self,
        id: DeviceId,
        spec: DeviceSpec,
        guest_token: &str,
    ) -> Result<Device> {
        if guest_token.is_empty() {
            return Err(Error::InvalidSpec("Missing guest credential".into()));
        }
        self.create_inner(id, spec, Some(guest_token))
    }

    /// Create a device ready to power on. Keep it in `creating` until any offline installation
    /// (the VZ restore) succeeds. Headless callers prepare the guest channel before calling
    /// `install` separately, so their existing two-step flow stays unchanged.
    pub fn create_prepared(
        &self,
        spec: DeviceSpec,
        progress: crate::backend::Progress<'_>,
    ) -> Result<Device> {
        self.check_spec(&spec)?;
        let device = Device::new(spec, self.backend.kind());
        self.store.prepare_desktop(device, |device, dir| {
            self.backend.create(device, dir)?;
            self.backend.install(device, dir, progress)
        })
    }

    fn create_inner(
        &self,
        id: DeviceId,
        spec: DeviceSpec,
        lab_token: Option<&str>,
    ) -> Result<Device> {
        if !id.is_well_formed() {
            return Err(Error::InvalidSpec(format!("{:?} is not a device id", id.0)));
        }
        match self.store.get(&id) {
            Ok(_) => return Err(Error::AlreadyExists(id.0)),
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        self.check_spec(&spec)?;
        let kind = self.backend.kind();
        let mut device = Device::with_id(id, spec, kind);
        self.store.save(&device)?;
        let dir = self.store.device_dir(&device.id)?;
        let created = match (kind, lab_token) {
            (BackendKind::Qemu, Some(token)) => {
                let provisioning = Device {
                    guest_token: crate::macos::secret::Secret::new(token),
                    ..device.clone()
                };
                self.backend.create(&provisioning, &dir)
            }
            _ => self.backend.create(&device, &dir),
        };
        if let Err(e) = created {
            let _ = self.store.remove(&device.id);
            return Err(e);
        }
        device.state = device.state.apply(Event::Created)?;
        self.store.save(&device)?;
        Ok(device)
    }

    /// Duplicates a stopped device under `name`: the same settings and a full, independent copy of its disk
    /// (never a backing-file chain), without its snapshots but with its own `clean` baseline (the copy as it is, so a
    /// reset returns to the moment of duplication), and for a Virtualization device a fresh machine identifier. The drive must have room for the copy; `progress`
    /// gets the fraction done (0 to 1) while the disk copies. The copy ends `stopped`; when anything fails
    /// nothing is kept.
    pub fn duplicate(&self, id: &DeviceId, name: &str, progress: &dyn Fn(f64)) -> Result<Device> {
        let source = self.store.get(id)?;
        if !matches!(
            source.state,
            DeviceState::Stopped | DeviceState::Error | DeviceState::Quarantined
        ) {
            return Err(Error::InvalidSpec(format!(
                "stop the device before duplicating it; it is {}",
                source.state
            )));
        }
        let mut spec = source.spec.clone();
        spec.name = name.to_string();
        self.check_spec(&spec)?;
        let mut copy = Device::new(spec, self.backend.kind());
        // Copy the installation state, while keeping the new id and guest credential.
        copy.setup = source.setup;
        let source_dir = self.store.device_dir(&source.id)?;
        self.store.prepare_desktop(copy, |copy, copy_dir| {
            self.backend
                .duplicate(&source, &source_dir, copy, copy_dir, progress)
        })
    }

    /// The spec rules: the core's limits, and the newest macOS this backend runs.
    fn check_spec(&self, spec: &DeviceSpec) -> Result<()> {
        spec.validate()?;
        let kind = self.backend.kind();
        if !kind.models().iter().any(|m| m.id == spec.model.0) {
            return Err(Error::InvalidSpec(format!(
                "the {kind} backend does not offer the model {}",
                spec.model
            )));
        }
        // The model's own newest macOS (the 2017 iMac Pro stops at 15). Only the QEMU backend has identities to check.
        if kind == BackendKind::Qemu {
            if let (Ok(info), crate::spec::ImageRef::Recovery { version }) =
                (crate::macos::smbios::model_info(&spec.model.0), &spec.image)
            {
                let major = version
                    .split('.')
                    .next()
                    .and_then(|m| m.parse::<u32>().ok());
                if major.is_some_and(|m| m > info.max_macos) {
                    return Err(Error::InvalidSpec(format!(
                        "{} runs macOS up to {}, not {version}; pick another model or an older macOS",
                        spec.model, info.max_macos
                    )));
                }
            }
        }
        if let (Some(max), crate::spec::ImageRef::Recovery { version }) =
            (kind.max_macos_major(), &spec.image)
        {
            let major = version
                .split('.')
                .next()
                .and_then(|m| m.parse::<u32>().ok());
            if major.is_some_and(|m| m > max) {
                return Err(Error::InvalidSpec(format!(
                    "the {kind} backend runs macOS up to {max}, not {version}"
                )));
            }
        }
        Ok(())
    }

    /// Edits a device's settings (the device manager's "Edit"). The device must be `stopped`, `error` or
    /// `quarantined`: the backend applies the new numbers at the next start. The macOS image and the disk's
    /// creation cannot change after the fact, and the disk can grow but never shrink.
    pub fn update(&self, id: &DeviceId, spec: DeviceSpec) -> Result<Device> {
        self.check_spec(&spec)?;
        let mut device = self.store.get(id)?;
        if !matches!(
            device.state,
            DeviceState::Stopped | DeviceState::Error | DeviceState::Quarantined
        ) {
            return Err(Error::InvalidSpec(format!(
                "stop the device before editing it; it is {}",
                device.state
            )));
        }
        if spec.image != device.spec.image {
            return Err(Error::InvalidSpec(
                "the macOS image cannot change once the device is made".into(),
            ));
        }
        if spec.disk_gib < device.spec.disk_gib {
            return Err(Error::InvalidSpec(format!(
                "the disk can grow but not shrink (it is {} GiB)",
                device.spec.disk_gib
            )));
        }
        device.spec = spec;
        self.store.save(&device)?;
        Ok(device)
    }

    /// Boots a `stopped` (or `error`, or `quarantined`) device; it ends `running`. A device whose setup is
    /// `required` boots into the installer and its setup becomes `in_progress`.
    ///
    /// Fails before anything changes when a prerequisite is missing: for example [`Error::OskRequired`] until the
    /// person has entered the OSK key ([`set_osk`](Self::set_osk)).
    pub fn start(&self, id: &DeviceId) -> Result<Device> {
        let device = self.store.get(id)?;
        // Only a state that can start gets checked; an invalid transition is reported as such below.
        if device.state.apply(Event::Start).is_ok() {
            let dir = self.store.device_dir(id)?;
            self.backend.preflight_start(&device, &dir)?;
        }
        let mut device = self.run(id, Event::Start, Event::Started, |b, d, dir| {
            b.start(d, dir)
        })?;
        if device.setup == SetupState::Required {
            device.setup = SetupState::InProgress;
            self.store.save(&device)?;
        }
        Ok(device)
    }

    /// Stores the OSK key in the system keychain, once, after checking its format. The key is Apple's and the
    /// emulator never ships it: the person types it at first setup. Never logged.
    pub fn set_osk(&self, key: &str) -> Result<()> {
        let store = self
            .backend
            .osk_store()
            .ok_or_else(|| Error::InvalidSpec("this backend does not use an OSK key".into()))?;
        osk::save_osk(store.as_ref(), key)
    }

    /// Removes the stored OSK key (the person asked to forget it).
    pub fn clear_osk(&self) -> Result<()> {
        match self.backend.osk_store() {
            Some(store) => store.delete(),
            None => Ok(()),
        }
    }

    /// Whether the OSK key is stored (true also when this backend needs none).
    pub fn osk_stored(&self) -> Result<bool> {
        match self.backend.osk_store() {
            Some(store) => Ok(store.get()?.is_some()),
            None => Ok(true),
        }
    }

    /// Downloads macOS `version`'s recovery image from Apple (verified, resumable) into the emulator's cache, so
    /// creating a device from it needs no download. `create` downloads it by itself when it is missing.
    pub fn download_recovery(&self, version: &str) -> Result<()> {
        self.backend
            .download_recovery(version, &self.store.root().join("cache"))
    }

    /// Where the device's setup stands.
    pub fn setup_status(&self, id: &DeviceId) -> Result<SetupStatus> {
        let device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        let mut signals = self.backend.setup_signals(&device, &dir)?;
        if device.setup == SetupState::InProgress && device.state == DeviceState::Running {
            signals.agent_ready = self.probe.agent_ready(&device, &dir);
        }
        Ok(SetupStatus {
            state: device.setup,
            signals,
            installed_hint: signals.installed(),
        })
    }

    /// Looks at an `in_progress` setup and, when the install and first boot are detected, finishes it (see
    /// [`crate::macos::setup`]). Clients call this now and then while the person works in the installer. Returns the
    /// setup state afterwards.
    pub fn poll_setup(&self, id: &DeviceId) -> Result<SetupState> {
        let status = self.setup_status(id)?;
        match setup::assess(status.state, &status.signals, false) {
            Assessment::Finished => self.finish_setup(id).map(|d| d.setup),
            Assessment::Waiting => Ok(status.state),
        }
    }

    /// The person says macOS is installed and has reached its first desktop: finishes an `in_progress` setup now,
    /// without waiting for the guest agent.
    pub fn complete_setup(&self, id: &DeviceId) -> Result<Device> {
        let device = self.store.get(id)?;
        if setup::assess(device.setup, &SetupSignals::default(), true) != Assessment::Finished {
            return Err(Error::InvalidSpec(format!(
                "setup is {}; only a setup that is in progress can be completed",
                device.setup
            )));
        }
        self.finish_setup(id)
    }

    /// Finishes an `in_progress` setup of a device that keeps running (headless mode, where the guest agent has
    /// reported in): takes the `clean` baseline of the live VM and marks setup `done`. The installer and provisioning
    /// disks stay attached (the baseline's saved state expects them); the window's own flow stops the device and
    /// drops them instead ([`complete_setup`](Self::complete_setup)).
    pub fn finish_setup_running(&self, id: &DeviceId) -> Result<Device> {
        let mut device = self.store.get(id)?;
        if device.setup != SetupState::InProgress || device.state != DeviceState::Running {
            return Err(Error::InvalidSpec(format!(
                "setup is {} and the device is {}; only a running device whose setup is in progress can finish",
                device.setup, device.state
            )));
        }
        self.snapshot(id, crate::backend::qemu::CLEAN_SNAPSHOT)?;
        device.setup = SetupState::Done;
        self.store.save(&device)?;
        Ok(device)
    }

    /// Stops the device, lets the backend take the `clean` baseline and drop the installer and the token disk, and
    /// marks setup `done`.
    fn finish_setup(&self, id: &DeviceId) -> Result<Device> {
        if self.store.get(id)?.state == DeviceState::Running {
            self.stop(id)?;
        }
        let mut device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        self.backend.finish_setup(&device, &dir)?;
        device.setup = SetupState::Done;
        self.store.save(&device)?;
        Ok(device)
    }

    /// Shuts a device down; it ends `stopped`.
    pub fn stop(&self, id: &DeviceId) -> Result<Device> {
        self.run(id, Event::Stop, Event::Stopped, |b, d, dir| b.stop(d, dir))
    }

    /// Shuts a device down as asked: at once with `opts.force`, else gracefully for at most `opts.timeout`; it ends
    /// `stopped`.
    pub fn stop_with(&self, id: &DeviceId, opts: StopOptions) -> Result<Device> {
        self.run(id, Event::Stop, Event::Stopped, |b, d, dir| {
            b.stop_with(d, dir, opts)
        })
    }

    /// Powers the device's VM off at once without touching the device's recorded state: the way to cut short a
    /// stop or a start that another thread is running through [`stop_with`](Self::stop_with) or
    /// [`start`](Self::start), which then end as usual.
    pub fn power_off(&self, id: &DeviceId) -> Result<()> {
        let device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        self.backend.stop_with(&device, &dir, StopOptions::FORCE)
    }

    /// Whether the backend can run devices on this host, and its accelerator.
    pub fn check(&self) -> HostCheck {
        self.backend.check()
    }

    /// Whether a running device works: `None` when it does, else what is wrong.
    pub fn device_health(&self, id: &DeviceId) -> Result<Option<String>> {
        let device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        self.backend.health(&device, &dir)
    }

    /// Notices a VM that ended on its own: when the device is recorded `running` but its VM is gone, records the
    /// device `stopped` (the guest shut itself down, or the backend does not know how it ended) or `error` (the VM
    /// crashed), and says which. `None` when nothing changed.
    pub fn reconcile(&self, id: &DeviceId) -> Result<Option<VmExit>> {
        let mut device = self.store.get(id)?;
        if device.state != DeviceState::Running {
            return Ok(None);
        }
        let dir = self.store.device_dir(id)?;
        if self.backend.runtime(&device, &dir)?.is_some() {
            return Ok(None);
        }
        let exit = self.backend.take_exit(&device).unwrap_or(VmExit::Unknown);
        let event = match exit {
            VmExit::Crashed(_) => Event::Fail,
            VmExit::Clean | VmExit::Unknown => Event::ObservedStopped,
        };
        device.state = device.state.apply(event)?;
        self.store.save(&device)?;
        Ok(Some(exit))
    }

    /// Records the display a device has from its next start on. Allowed while it is `stopped`, `error` or
    /// `running` (a running device is resized live by its guest agent; this keeps the size for the next boot).
    pub fn set_display(&self, id: &DeviceId, display: DisplaySpec) -> Result<Device> {
        let mut device = self.store.get(id)?;
        if !matches!(
            device.state,
            DeviceState::Stopped | DeviceState::Error | DeviceState::Running
        ) {
            return Err(Error::InvalidSpec(format!(
                "the display of a {} device cannot be changed here",
                device.state
            )));
        }
        let mut spec = device.spec.clone();
        spec.display = display;
        spec.validate()?;
        device.spec = spec;
        self.store.save(&device)?;
        Ok(device)
    }

    /// Resets a device to its clean state; a running device ends `running`, any other ends `stopped`. A failed
    /// reset quarantines the device, as in DeviceLab.
    pub fn reset(&self, id: &DeviceId) -> Result<Device> {
        let running = self.store.get(id)?.state == DeviceState::Running;
        let done = if running {
            Event::ResetRunning
        } else {
            Event::ResetStopped
        };
        let mut device = self.run(id, Event::Reset, done, |b, d, dir| b.reset(d, dir, running))?;
        // Before setup is done there is no baseline: a reset gives the blank disk and the installer again.
        if device.setup != SetupState::Done {
            device.setup = if device.state == DeviceState::Running {
                SetupState::InProgress
            } else {
                SetupState::Required
            };
            self.store.save(&device)?;
        }
        Ok(device)
    }

    /// A `running` or `stopped` device and its directory: snapshots need a settled device.
    fn settled(&self, id: &DeviceId, name: &str) -> Result<(Device, std::path::PathBuf)> {
        let device = self.store.get(id)?;
        if !matches!(device.state, DeviceState::Running | DeviceState::Stopped) {
            return Err(Error::InvalidSpec(format!(
                "snapshots need a running or stopped device; this one is {}",
                device.state
            )));
        }
        if name.trim().is_empty() {
            return Err(Error::InvalidSpec("the snapshot name is empty".into()));
        }
        let dir = self.store.device_dir(id)?;
        Ok((device, dir))
    }

    /// Saves a named snapshot of a `running` or `stopped` device (with its memory when running). A snapshot does
    /// not change the state; the same name again replaces the old snapshot.
    pub fn snapshot(&self, id: &DeviceId, name: &str) -> Result<()> {
        let (device, dir) = self.settled(id, name)?;
        self.backend.snapshot(&device, &dir, name)
    }

    /// Returns a `running` or `stopped` device to a snapshot; it keeps its state.
    pub fn restore_snapshot(&self, id: &DeviceId, name: &str) -> Result<()> {
        let (device, dir) = self.settled(id, name)?;
        self.backend.restore_snapshot(&device, &dir, name)
    }

    /// Removes a snapshot of a `running` or `stopped` device.
    pub fn delete_snapshot(&self, id: &DeviceId, name: &str) -> Result<()> {
        let (device, dir) = self.settled(id, name)?;
        self.backend.delete_snapshot(&device, &dir, name)
    }

    /// The device's snapshots, oldest first.
    pub fn snapshots(&self, id: &DeviceId) -> Result<Vec<SnapshotInfo>> {
        let device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        self.backend.snapshots(&device, &dir)
    }

    /// What a running device is running with (accelerator, applied resources, VNC endpoint), or `None` when its
    /// VM is not up.
    pub fn runtime(&self, id: &DeviceId) -> Result<Option<RuntimeInfo>> {
        let device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        self.backend.runtime(&device, &dir)
    }

    /// Installs the operating system on a device `create` made (the Virtualization framework: macOS from an IPSW),
    /// reporting progress. Nothing to do on a backend that has none.
    pub fn install(&self, id: &DeviceId, progress: crate::backend::Progress<'_>) -> Result<()> {
        let device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        self.backend.install(&device, &dir, progress)
    }

    /// The picture-stream screen of a running device, for a backend that has one instead of RFB.
    pub fn frames(&self, id: &DeviceId) -> Result<Option<crate::frames::FramesEndpoint>> {
        let device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        self.backend.frames(&device, &dir)
    }

    /// An in-process viewer of the same pictures: the window's seam (the window draws what the `frames` screen
    /// serves).
    pub fn subscribe_frames(&self, id: &DeviceId) -> Result<Option<crate::frames::Subscription>> {
        let device = self.store.get(id)?;
        Ok(self.backend.subscribe_frames(&device))
    }

    /// Open the window's frame subscription and input handle on the same running guest.
    pub fn desktop_display(&self, id: &DeviceId) -> Result<Option<crate::backend::DesktopDisplay>> {
        let device = self.store.get(id)?;
        Ok(self.backend.desktop_display(&device))
    }

    /// The screen's size of a running device with a picture-stream screen.
    pub fn screen_size(&self, id: &DeviceId) -> Result<Option<(u32, u32)>> {
        let device = self.store.get(id)?;
        Ok(self.backend.screen_size(&device))
    }

    /// Sends one input event to a device whose backend takes input itself (no RFB screen).
    pub fn send_input(&self, id: &DeviceId, event: &crate::backend::InputEvent) -> Result<()> {
        let device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        self.backend.send_input(&device, &dir, event)
    }

    /// Resizes a running device's screen live; the size it became.
    pub fn set_display_live(&self, id: &DeviceId, width: u32, height: u32) -> Result<(u32, u32)> {
        let device = self.store.get(id)?;
        let dir = self.store.device_dir(id)?;
        self.backend.set_display_live(&device, &dir, width, height)
    }

    /// Deletes a device and its files.
    pub fn delete(&self, id: &DeviceId) -> Result<()> {
        let mut device = self.store.get(id)?;
        let before = device.state;
        device.state = before.apply(Event::Delete)?;
        self.store.save(&device)?;
        let dir = self.store.device_dir(id)?;
        if let Err(e) = self.backend.delete(&device, &dir) {
            // Nothing was deleted: the device stays as it was. Any other failure leaves it in error.
            device.state = if e.is_not_implemented() {
                before
            } else {
                DeviceState::Error
            };
            self.store.save(&device)?;
            return Err(e);
        }
        self.store.remove(id)
    }

    /// Applies `begin`, calls the backend, then applies `done` on success. On failure the device goes to `error`
    /// (a failed reset to `quarantined`), except when the backend did nothing ([`Error::NotImplemented`]): then it
    /// keeps the state it had.
    fn run(
        &self,
        id: &DeviceId,
        begin: Event,
        done: Event,
        act: impl FnOnce(&dyn Backend, &Device, &std::path::Path) -> Result<()>,
    ) -> Result<Device> {
        let mut device = self.store.get(id)?;
        let before = device.state;
        device.state = before.apply(begin)?;
        self.store.save(&device)?;
        let dir = self.store.device_dir(id)?;
        match act(self.backend.as_ref(), &device, &dir) {
            Ok(()) => device.state = device.state.apply(done)?,
            Err(e) => {
                device.state = if e.is_not_implemented() {
                    before
                } else if begin == Event::Reset {
                    device.state.apply(Event::ResetFailed)?
                } else {
                    device.state.apply(Event::Fail)?
                };
                self.store.save(&device)?;
                return Err(e);
            }
        }
        self.store.save(&device)?;
        Ok(device)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use super::*;

    /// A backend that succeeds, or fails the operations named in `fail`, and records what it was asked.
    #[derive(Default)]
    struct FakeBackend {
        fail: Vec<&'static str>,
        calls: Mutex<Vec<String>>,
        expected_guest: Option<crate::macos::secret::Secret>,
    }

    impl FakeBackend {
        fn act(&self, op: &'static str) -> Result<()> {
            self.calls.lock().unwrap().push(op.to_string());
            if self.fail.contains(&op) {
                Err(Error::io("fake", std::io::Error::other(op)))
            } else {
                Ok(())
            }
        }
    }

    impl Backend for FakeBackend {
        fn kind(&self) -> BackendKind {
            BackendKind::Qemu
        }
        fn create(&self, device: &Device, dir: &Path) -> Result<()> {
            if let Some(expected) = &self.expected_guest {
                assert_eq!(&device.guest_token, expected);
            }
            std::fs::write(dir.join("disk.img"), b"").unwrap();
            self.act("create")
        }
        fn install(
            &self,
            device: &Device,
            _: &Path,
            progress: crate::backend::Progress<'_>,
        ) -> Result<()> {
            assert_eq!(device.state, DeviceState::Creating);
            self.act("install")?;
            progress("installed", Some(1.0));
            Ok(())
        }
        fn start(&self, _: &Device, _: &Path) -> Result<()> {
            self.act("start")
        }
        fn stop(&self, _: &Device, _: &Path) -> Result<()> {
            self.act("stop")
        }
        fn reset(&self, _: &Device, _: &Path, _: bool) -> Result<()> {
            self.act("reset")
        }
        fn snapshot(&self, _: &Device, _: &Path, _: &str) -> Result<()> {
            self.act("snapshot")
        }
        fn restore_snapshot(&self, _: &Device, _: &Path, _: &str) -> Result<()> {
            self.act("restore_snapshot")
        }
        fn delete_snapshot(&self, _: &Device, _: &Path, _: &str) -> Result<()> {
            self.act("delete_snapshot")
        }
        fn delete(&self, _: &Device, _: &Path) -> Result<()> {
            self.act("delete")
        }
    }

    fn emulator(backend: impl Backend + 'static) -> (tempfile::TempDir, Emulator) {
        let tmp = tempfile::tempdir().unwrap();
        let store = DeviceStore::open(tmp.path()).unwrap();
        (tmp, Emulator::new(store, Box::new(backend)))
    }

    fn spec() -> DeviceSpec {
        DeviceSpec::new("Mac", BackendKind::Qemu)
    }

    #[test]
    fn lab_provisions_qemu_with_its_credential_without_adding_it_to_the_record() {
        let marker = crate::macos::secret::Secret::random_token();
        let (_tmp, emu) = emulator(FakeBackend {
            expected_guest: Some(marker.clone()),
            ..Default::default()
        });
        let id = DeviceId::random();
        assert!(emu.create_for_lab(id.clone(), spec(), "").is_err());
        assert!(emu.list().unwrap().is_empty());
        let created = emu
            .create_for_lab(id.clone(), spec(), marker.expose())
            .unwrap();
        assert_ne!(created.guest_token, marker);
        assert_eq!(emu.get(&id).unwrap(), created);
        assert!(!serde_json::to_string(&created)
            .unwrap()
            .contains(marker.expose()));
    }

    #[test]
    fn prepared_device_installs_before_becoming_startable() {
        let (_tmp, emu) = emulator(FakeBackend::default());
        let reported = std::cell::Cell::new(false);
        let d = emu
            .create_prepared(spec(), &|_, fraction| reported.set(fraction == Some(1.0)))
            .unwrap();
        assert!(reported.get());
        assert_eq!(d.state, DeviceState::Stopped);
        assert_eq!(d.setup, SetupState::Required);
        assert_eq!(emu.start(&d.id).unwrap().setup, SetupState::InProgress);
        let ready = emu.complete_setup(&d.id).unwrap();
        assert_eq!(ready.state, DeviceState::Stopped);
        assert_eq!(ready.setup, SetupState::Done);
        assert!(emu.complete_setup(&d.id).is_err());
    }

    #[test]
    fn interrupted_desktop_install_can_be_retried_after_restart() {
        const CHILD: &str = "MACOS_EMULATOR_TEST_INTERRUPTED_INSTALL";
        if let Some(root) = std::env::var_os(CHILD) {
            let store = DeviceStore::open(root).unwrap();
            let emu = Emulator::new(store, Box::<FakeBackend>::default());
            // Exit inside the install callback. No stack unwinding or cleanup.
            let _ = emu.create_prepared(spec(), &|_, _| std::process::exit(73));
            panic!("the installer did not run");
        }
        let (tmp, emu) = emulator(FakeBackend::default());
        let existing = emu.create(spec()).unwrap();
        drop(emu);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "emulator::tests::interrupted_desktop_install_can_be_retried_after_restart",
            ])
            .env(CHILD, tmp.path())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(73));
        let store = DeviceStore::open(tmp.path()).unwrap();
        let emu = Emulator::new(store, Box::<FakeBackend>::default());
        assert_eq!(emu.list().unwrap(), std::slice::from_ref(&existing));
        let partial = tmp
            .path()
            .join("preparing")
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(partial.join("disk.img").is_file());
        let retry = emu
            .create_prepared(spec(), &|_, _| {
                assert_eq!(emu.list().unwrap(), std::slice::from_ref(&existing));
            })
            .unwrap();
        assert_eq!(emu.get(&retry.id).unwrap(), retry);
        assert_eq!(retry.state, DeviceState::Stopped);
        assert_eq!(emu.list().unwrap().len(), 2);
        assert!(partial.join("disk.img").is_file());
    }

    #[test]
    fn failed_offline_install_removes_only_the_new_device() {
        let (_tmp, emu) = emulator(FakeBackend {
            fail: vec!["install"],
            ..Default::default()
        });
        let existing = emu.create(spec()).unwrap();
        assert!(emu.create_prepared(spec(), &|_, _| {}).is_err());
        assert_eq!(emu.list().unwrap(), vec![existing]);
        assert_eq!(
            emu.store()
                .root()
                .join("preparing")
                .read_dir()
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn full_lifecycle_with_a_working_backend() {
        let (_tmp, emu) = emulator(FakeBackend::default());
        let d = emu.create(spec()).unwrap();
        assert_eq!(d.state, DeviceState::Stopped);
        assert_eq!(emu.list().unwrap(), vec![d.clone()]);
        assert_eq!(emu.start(&d.id).unwrap().state, DeviceState::Running);
        emu.snapshot(&d.id, "clean").unwrap();
        emu.restore_snapshot(&d.id, "clean").unwrap();
        emu.delete_snapshot(&d.id, "clean").unwrap();
        assert_eq!(emu.get(&d.id).unwrap().state, DeviceState::Running);
        assert_eq!(emu.runtime(&d.id).unwrap(), None);
        assert_eq!(emu.reset(&d.id).unwrap().state, DeviceState::Running);
        assert_eq!(emu.stop(&d.id).unwrap().state, DeviceState::Stopped);
        assert_eq!(emu.reset(&d.id).unwrap().state, DeviceState::Stopped);
        assert!(matches!(
            emu.stop(&d.id),
            Err(Error::InvalidTransition { .. })
        ));
        emu.delete(&d.id).unwrap();
        assert!(emu.list().unwrap().is_empty());
    }

    #[test]
    fn backend_failures_move_the_device_like_devicelab() {
        let (_tmp, emu) = emulator(FakeBackend {
            fail: vec!["start", "reset"],
            ..Default::default()
        });
        let d = emu.create(spec()).unwrap();
        assert!(emu.start(&d.id).is_err());
        assert_eq!(emu.get(&d.id).unwrap().state, DeviceState::Error);
        assert!(emu.reset(&d.id).is_err());
        assert_eq!(emu.get(&d.id).unwrap().state, DeviceState::Quarantined);
    }

    #[test]
    fn a_failed_create_keeps_nothing() {
        let (_tmp, emu) = emulator(FakeBackend {
            fail: vec!["create"],
            ..Default::default()
        });
        assert!(emu.create(spec()).is_err());
        assert!(emu.list().unwrap().is_empty());
    }

    #[test]
    fn create_refuses_bad_specs_and_too_new_macos_on_qemu() {
        let (_tmp, emu) = emulator(FakeBackend::default());
        let mut s = spec();
        s.cpus = 0;
        assert!(matches!(emu.create(s), Err(Error::InvalidSpec(_))));
        let mut s = spec();
        s.image = crate::spec::ImageRef::Recovery {
            version: "27".into(),
        };
        let err = emu.create(s).unwrap_err().to_string();
        assert!(err.contains("up to 26"), "{err}");
        assert!(emu.list().unwrap().is_empty());
    }

    #[test]
    fn update_edits_a_stopped_device_within_the_rules() {
        let (_tmp, emu) = emulator(FakeBackend::default());
        let d = emu.create(spec()).unwrap();
        let mut s = d.spec.clone();
        s.name = "Renamed".into();
        s.cpus = 2;
        s.memory_mib = 4096;
        s.disk_gib = 100;
        s.display.hidpi = true;
        let edited = emu.update(&d.id, s.clone()).unwrap();
        assert_eq!(edited.spec, s);
        assert_eq!(emu.get(&d.id).unwrap().spec, s);
        assert_eq!(edited.id, d.id);

        let mut bad = s.clone();
        bad.disk_gib = 50;
        assert!(emu
            .update(&d.id, bad)
            .unwrap_err()
            .to_string()
            .contains("shrink"));
        let mut bad = s.clone();
        bad.image = crate::spec::ImageRef::Recovery {
            version: "15".into(),
        };
        assert!(emu
            .update(&d.id, bad)
            .unwrap_err()
            .to_string()
            .contains("image"));
        let mut bad = s.clone();
        bad.cpus = 0;
        assert!(emu.update(&d.id, bad).is_err());
        assert_eq!(
            emu.get(&d.id).unwrap().spec,
            s,
            "a refused edit changes nothing"
        );

        emu.start(&d.id).unwrap();
        assert!(emu
            .update(&d.id, s)
            .unwrap_err()
            .to_string()
            .contains("stop the device"));
    }

    #[test]
    fn snapshot_needs_a_settled_device_and_a_name() {
        let (_tmp, emu) = emulator(FakeBackend::default());
        let d = emu.create(spec()).unwrap();
        assert!(emu.snapshot(&d.id, " ").is_err());
        let mut busy = emu.get(&d.id).unwrap();
        busy.state = DeviceState::Starting;
        emu.store().save(&busy).unwrap();
        assert!(emu.snapshot(&d.id, "s").is_err());
        assert!(emu.restore_snapshot(&d.id, "s").is_err());
        assert!(emu.delete_snapshot(&d.id, "s").is_err());
    }
}
