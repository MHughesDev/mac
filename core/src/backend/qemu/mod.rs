//! The QEMU backend: macOS as an x86_64 guest under QEMU, on Windows, Linux and Intel Macs.
//!
//! - **Machine** ([`machine`]): q35, a Haswell-class Intel CPU, an AHCI disk, a vmxnet3 NIC, USB keyboard and
//!   tablet, VGA, VNC on loopback with a password, QMP on a Unix socket (loopback TCP on Windows).
//! - **Acceleration** ([`accel`]): KVM on Linux, WHPX on Windows, HVF on Intel Macs; TCG otherwise, reported as
//!   `slow` in the device's [`RuntimeInfo`].
//! - **Disks** ([`img`]): qcow2 made and grown with `qemu-img`; the UEFI variables are a qcow2 copy of the
//!   firmware's template, so `savevm` can snapshot every writable drive.
//! - **Lifecycle**: start; stop is the ACPI power button, then QMP `quit`, then a kill; reset returns to the `clean`
//!   snapshot when there is one and otherwise to a blank disk; snapshots are QMP human-monitor `savevm` / `loadvm` /
//!   `delvm` while running and `qemu-img snapshot` while stopped.
//! - **Resources**: the spec's CPUs (at most the host's), memory and disk size are applied, and what QEMU reports
//!   back over QMP is the device's [`Applied`].
//!
//! OpenCore, the Apple SMC key and getting macOS are MAC-E3: until then a device boots the UEFI firmware alone.
//! macOS guests stop at macOS 26, the last release for Intel.
//!
//! Files in the device's directory:
//!
//! ```text
//! disk.qcow2       the system disk (snapshots live inside it)
//! efi-vars.qcow2   the UEFI variables
//! runtime.json     while running: the accelerator, the applied resources, VNC and QMP endpoints (owner-only)
//! qemu.pid         while running: QEMU's process id
//! qmp.sock         while running, on Linux and macOS: QMP
//! qemu.log         QEMU's own messages from the last start
//! serial.log       the guest's serial console
//! ```

pub mod accel;
pub mod config;
pub mod img;
pub mod machine;
pub mod process;
pub mod qmp;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;

use self::accel::{AccelChoice, Accelerator};
use self::config::{QemuConfig, QmpTransport, QEMU_IMG, QEMU_SYSTEM};
use self::img::{QemuImg, SnapshotOp};
use self::machine::{MachineConfig, DISK_FILE, PID_FILE, VARS_FILE};
use self::qmp::{Qmp, QmpEndpoint};
use super::{
    Applied, Backend, BackendKind, HostCheck, RuntimeInfo, SnapshotInfo, StopOptions, VmExit,
    VncEndpoint,
};
use crate::device::Device;
use crate::error::{Error, Result};
use crate::spec::ImageRef;

/// The snapshot [`reset`](Backend::reset) returns to, when the device has one (MAC-E3 takes it after macOS is
/// installed). Without it, reset gives the device a blank disk and fresh UEFI variables.
pub const CLEAN_SNAPSHOT: &str = "clean";

const RUNTIME_FILE: &str = "runtime.json";
const QEMU_LOG: &str = "qemu.log";
const QMP_SOCKET: &str = "qmp.sock";
const GIB: u64 = 1024 * 1024 * 1024;
/// Unix socket paths are limited to about 104 bytes (macOS) or 108 (Linux).
const UNIX_PATH_MAX: usize = 100;
/// How long a single QMP connection attempt waits for the greeting.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a killed QEMU has to disappear.
const KILL_TIMEOUT: Duration = Duration::from_secs(10);

/// What `runtime.json` holds while the device runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct QemuRuntime {
    info: RuntimeInfo,
    qmp: QmpEndpoint,
}

/// The QEMU backend.
pub struct QemuBackend {
    config: QemuConfig,
    accel: OnceLock<AccelChoice>,
    /// The QEMU processes this backend started, by device id. A QEMU left by an earlier run of the emulator is not
    /// here; it is reached through `runtime.json` instead.
    children: Mutex<HashMap<String, Child>>,
    /// How a QEMU this backend started ended on its own, until [`Backend::take_exit`] takes it.
    exits: Mutex<HashMap<String, VmExit>>,
}

impl Default for QemuBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl QemuBackend {
    /// A backend configured from the environment ([`QemuConfig::from_env`]).
    pub fn new() -> Self {
        Self::with_config(QemuConfig::from_env())
    }

    pub fn with_config(config: QemuConfig) -> Self {
        QemuBackend {
            config,
            accel: OnceLock::new(),
            children: Mutex::new(HashMap::new()),
            exits: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> &QemuConfig {
        &self.config
    }

    fn img(&self) -> Result<QemuImg> {
        Ok(QemuImg {
            path: self.config.tool(QEMU_IMG)?,
        })
    }

    /// The accelerator, detected once per backend.
    pub fn accelerator(&self) -> Result<AccelChoice> {
        if let Some(c) = self.accel.get() {
            return Ok(c.clone());
        }
        let qemu = self.config.tool(QEMU_SYSTEM)?;
        let host = if self.config.accel.is_some() {
            accel::HostAccel::default()
        } else {
            accel::detect(&qemu)
        };
        Ok(self
            .accel
            .get_or_init(|| accel::choose(self.config.accel, &host))
            .clone())
    }

    // ----- disks -------------------------------------------------------------------------------------------------

    /// A fresh disk and fresh UEFI variables (replacing any there were).
    fn make_disks(&self, device: &Device, dir: &Path) -> Result<()> {
        let img = self.img()?;
        let firmware = self.config.firmware()?;
        let size = device.spec.disk_gib * GIB;
        let disk = dir.join(DISK_FILE);
        let vars = dir.join(VARS_FILE);
        for f in [&disk, &vars] {
            remove_if_exists(f)?;
        }
        match &device.spec.image {
            // MAC-E3 turns the recovery download into an installer; until then the disk starts blank.
            ImageRef::Recovery { .. } => img.create(&disk, size, None)?,
            ImageRef::Disk { path } => {
                let path = fs::canonicalize(path).map_err(|e| Error::io(path, e))?;
                let info = img.info(&path, None)?;
                if info.virtual_size > size {
                    return Err(Error::InvalidSpec(format!(
                        "the disk image is {} GiB, larger than the device's {} GiB disk",
                        info.virtual_size.div_ceil(GIB),
                        device.spec.disk_gib
                    )));
                }
                // The person's image stays untouched: the device writes to an overlay on top of it.
                img.create(&disk, size, Some((&path, &info.format)))?;
            }
        }
        img.convert_raw_to_qcow2(&firmware.vars_template, &vars)
    }

    /// Grows the disk to the spec's size when the spec grew; a disk never shrinks.
    fn fit_disk(&self, img: &QemuImg, device: &Device, dir: &Path) -> Result<u64> {
        let disk = dir.join(DISK_FILE);
        let want = device.spec.disk_gib * GIB;
        let have = img.info(&disk, Some("qcow2"))?.virtual_size;
        if have < want {
            img.resize(&disk, want)?;
            return Ok(want);
        }
        if have > want {
            return Err(Error::InvalidSpec(format!(
                "the disk is {} GiB and cannot shrink to {} GiB",
                have / GIB,
                device.spec.disk_gib
            )));
        }
        Ok(have)
    }

    // ----- runtime state -----------------------------------------------------------------------------------------

    fn load_runtime(dir: &Path) -> Option<QemuRuntime> {
        let bytes = fs::read(dir.join(RUNTIME_FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn save_runtime(dir: &Path, rt: &QemuRuntime) -> Result<()> {
        let path = dir.join(RUNTIME_FILE);
        let json = serde_json::to_vec_pretty(rt).map_err(|source| Error::Record {
            path: path.clone(),
            source,
        })?;
        write_private(&path, &json)
    }

    /// Whether the device's QEMU is up: the child this backend started has not exited, or (for a QEMU from an
    /// earlier run) its QMP answers.
    fn is_alive(&self, device: &Device, dir: &Path) -> bool {
        let key = device.id.0.clone();
        {
            let mut children = self.children.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(child) = children.get_mut(&key) {
                match child.try_wait() {
                    Ok(None) => return true,
                    other => {
                        children.remove(&key);
                        let exit = match other {
                            Ok(Some(status)) if status.success() => VmExit::Clean,
                            Ok(Some(status)) => VmExit::Crashed(format!("QEMU exited ({status})")),
                            _ => VmExit::Unknown,
                        };
                        self.exits
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(key, exit);
                        return false;
                    }
                }
            }
        }
        match Self::load_runtime(dir) {
            Some(rt) => Qmp::connect(&rt.qmp, CONNECT_TIMEOUT).is_ok(),
            None => false,
        }
    }

    fn qmp(&self, dir: &Path) -> Result<Qmp> {
        let rt = Self::load_runtime(dir)
            .ok_or_else(|| Error::backend("qemu", "the device is not running"))?;
        Qmp::connect(&rt.qmp, CONNECT_TIMEOUT)
    }

    /// Waits up to `timeout` for the device's QEMU to exit.
    fn wait_exit(&self, device: &Device, dir: &Path, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if !self.is_alive(device, dir) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Ends QEMU: the ACPI power button first when `graceful`, then `quit`, then a kill. Then clears the runtime
    /// files. Succeeds at once when QEMU is not running.
    fn shut_down(&self, device: &Device, dir: &Path, graceful: bool) -> Result<()> {
        self.shut_down_within(device, dir, graceful, self.config.powerdown_timeout)
    }

    /// [`shut_down`](Self::shut_down) with `powerdown` as the time the guest has after the power button.
    fn shut_down_within(
        &self,
        device: &Device,
        dir: &Path,
        graceful: bool,
        powerdown: Duration,
    ) -> Result<()> {
        if self.is_alive(device, dir) {
            let mut gone = false;
            if graceful {
                if let Ok(mut q) = self.qmp(dir) {
                    if q.execute("system_powerdown", None, CONNECT_TIMEOUT).is_ok() {
                        drop(q);
                        gone = self.wait_exit(device, dir, powerdown);
                    }
                }
            }
            if !gone {
                if let Ok(mut q) = self.qmp(dir) {
                    // QEMU may close the connection before it answers; either way the wait decides.
                    let _ = q.execute("quit", None, CONNECT_TIMEOUT);
                    drop(q);
                    gone = self.wait_exit(device, dir, self.config.quit_timeout);
                }
            }
            if !gone {
                self.kill(device, dir);
                if !self.wait_exit(device, dir, KILL_TIMEOUT) {
                    return Err(Error::backend(
                        "qemu",
                        "QEMU did not exit after the power button, quit and kill",
                    ));
                }
            }
        }
        self.reap(device);
        self.clear_runtime(dir);
        Ok(())
    }

    fn kill(&self, device: &Device, dir: &Path) {
        let mut children = self.children.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(child) = children.get_mut(&device.id.0) {
            let _ = child.kill();
            return;
        }
        drop(children);
        let pid = Self::load_runtime(dir)
            .and_then(|rt| rt.info.pid)
            .or_else(|| read_pid(dir));
        if let Some(pid) = pid {
            process::kill_pid(pid);
        }
    }

    fn reap(&self, device: &Device) {
        let child = self
            .children
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&device.id.0);
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn clear_runtime(&self, dir: &Path) {
        if let Some(QemuRuntime {
            qmp: QmpEndpoint::Unix(sock),
            ..
        }) = Self::load_runtime(dir)
        {
            let _ = fs::remove_file(sock);
        }
        for f in [RUNTIME_FILE, PID_FILE, QMP_SOCKET] {
            let _ = fs::remove_file(dir.join(f));
        }
    }

    /// Where QMP will listen: as QEMU is told (relative to the device directory when possible) and as this process
    /// connects to it.
    fn qmp_endpoint(&self, device: &Device, dir: &Path) -> Result<(QmpEndpoint, QmpEndpoint)> {
        match self.config.qmp {
            QmpTransport::Tcp => {
                let port = process::free_loopback_port().map_err(|e| Error::io("127.0.0.1", e))?;
                Ok((QmpEndpoint::Tcp(port), QmpEndpoint::Tcp(port)))
            }
            QmpTransport::Unix => {
                let in_dir = absolute(dir).join(QMP_SOCKET);
                if in_dir.as_os_str().len() <= UNIX_PATH_MAX {
                    let _ = fs::remove_file(&in_dir);
                    Ok((
                        QmpEndpoint::Unix(PathBuf::from(QMP_SOCKET)),
                        QmpEndpoint::Unix(in_dir),
                    ))
                } else {
                    // A deep data directory: the socket goes to the temporary directory instead.
                    let p = std::env::temp_dir().join(format!("macos-emulator-{}.qmp", device.id));
                    let _ = fs::remove_file(&p);
                    Ok((QmpEndpoint::Unix(p.clone()), QmpEndpoint::Unix(p)))
                }
            }
        }
    }

    /// The tail of QEMU's log, for error messages.
    fn log_tail(dir: &Path) -> String {
        let text = fs::read_to_string(dir.join(QEMU_LOG)).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(5)..].join("; ");
        if tail.is_empty() {
            "QEMU printed nothing".into()
        } else {
            tail
        }
    }

    /// After QMP answers: the VNC password, the VNC port, and what the VM actually got.
    #[allow(clippy::too_many_arguments)]
    fn finish_start(
        &self,
        img: &QemuImg,
        device: &Device,
        dir: &Path,
        endpoint: &QmpEndpoint,
        choice: &AccelChoice,
        mut notes: Vec<String>,
        guest_channel: Option<u16>,
    ) -> Result<QemuRuntime> {
        let t = CONNECT_TIMEOUT;
        let mut q = Qmp::connect(endpoint, t)?;
        let password = process::random_secret(8);
        q.execute(
            "set_password",
            Some(json!({"protocol": "vnc", "password": password})),
            t,
        )?;
        let vnc = q.execute("query-vnc", None, t)?;
        let port = vnc
            .get("service")
            .and_then(|s| {
                s.as_str()
                    .and_then(|s| s.parse::<u16>().ok())
                    .or(s.as_u64().map(|p| p as u16))
            })
            .ok_or_else(|| Error::backend("qemu", format!("query-vnc gave no port: {vnc}")))?;
        let host = vnc
            .get("host")
            .and_then(|h| h.as_str())
            .unwrap_or(machine::LOOPBACK)
            .to_string();
        if host != machine::LOOPBACK {
            return Err(Error::backend(
                "qemu",
                format!("VNC listens on {host}, not on loopback"),
            ));
        }
        let cpus = q
            .execute("query-cpus-fast", None, t)?
            .as_array()
            .map(|a| a.len() as u32)
            .unwrap_or(0);
        let memory = q
            .execute("query-memory-size-summary", None, t)?
            .get("base-memory")
            .and_then(|m| m.as_u64())
            .unwrap_or(0);
        drop(q);
        let disk = img.info(&dir.join(DISK_FILE), Some("qcow2"))?.virtual_size;
        let applied = Applied {
            cpus,
            memory_mib: memory / (1024 * 1024),
            disk_gib: disk / GIB,
        };
        if applied.memory_mib != device.spec.memory_mib {
            notes.push(format!(
                "QEMU reports {} MiB of memory, not the {} MiB asked for",
                applied.memory_mib, device.spec.memory_mib
            ));
        }
        let pid = read_pid(dir).or_else(|| {
            self.children
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&device.id.0)
                .map(Child::id)
        });
        Ok(QemuRuntime {
            info: RuntimeInfo {
                accelerator: choice.accel.as_str().into(),
                slow: choice.accel.is_slow(),
                accelerator_reason: choice.reason.clone(),
                applied,
                vnc: Some(VncEndpoint {
                    host,
                    port,
                    password,
                }),
                guest_channel,
                pid,
                notes,
                started_at: now(),
            },
            qmp: endpoint.clone(),
        })
    }

    fn spawn_and_wait(
        &self,
        device: &Device,
        dir: &Path,
        qemu: &Path,
        args: &[String],
        endpoint: &QmpEndpoint,
    ) -> Result<()> {
        let log =
            fs::File::create(dir.join(QEMU_LOG)).map_err(|e| Error::io(dir.join(QEMU_LOG), e))?;
        let mut cmd = Command::new(qemu);
        cmd.args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log));
        process::hide_console(&mut cmd);
        let child = cmd
            .spawn()
            .map_err(|e| Error::backend("qemu", format!("starting {}: {e}", qemu.display())))?;
        self.children
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(device.id.0.clone(), child);
        let deadline = Instant::now() + self.config.start_timeout;
        loop {
            let exited = {
                let mut children = self.children.lock().unwrap_or_else(|e| e.into_inner());
                match children.get_mut(&device.id.0).map(Child::try_wait) {
                    Some(Ok(None)) => None,
                    Some(Ok(Some(status))) => Some(status.to_string()),
                    Some(Err(e)) => Some(e.to_string()),
                    None => Some("it went away".into()),
                }
            };
            if let Some(status) = exited {
                self.reap(device);
                return Err(Error::backend(
                    "qemu",
                    format!("QEMU exited at start ({status}): {}", Self::log_tail(dir)),
                ));
            }
            if Qmp::connect(endpoint, CONNECT_TIMEOUT).is_ok() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                self.reap(device);
                return Err(Error::backend(
                    "qemu",
                    format!(
                        "QMP did not answer within {} s: {}",
                        self.config.start_timeout.as_secs(),
                        Self::log_tail(dir)
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Offline snapshot operation on every qcow2 file of the device that has (or, to create, can take) it.
    fn offline_snapshot(&self, dir: &Path, op: SnapshotOp, name: &str) -> Result<()> {
        let img = self.img()?;
        for (i, file) in [DISK_FILE, VARS_FILE].into_iter().enumerate() {
            let path = dir.join(file);
            let has = img.info(&path, Some("qcow2"))?.snapshot(name).is_some();
            match op {
                SnapshotOp::Create => {
                    // Same name again replaces the old one, as savevm does.
                    if has {
                        img.snapshot(SnapshotOp::Delete, name, &path)?;
                    }
                    img.snapshot(op, name, &path)?;
                }
                // The disk must have it; the variables may not (an older device, or a snapshot made elsewhere).
                _ if has => img.snapshot(op, name, &path)?,
                _ if i == 0 => return Err(no_snapshot(name)),
                _ => {}
            }
        }
        Ok(())
    }

    fn find_snapshot(&self, dir: &Path, name: &str) -> Result<img::ImageSnapshot> {
        self.img()?
            .info(&dir.join(DISK_FILE), Some("qcow2"))?
            .snapshot(name)
            .cloned()
            .ok_or_else(|| no_snapshot(name))
    }

    fn hmp_silent(&self, dir: &Path, line: &str) -> Result<()> {
        let out = self.qmp(dir)?.hmp(line, self.config.command_timeout)?;
        if out.trim().is_empty() {
            Ok(())
        } else {
            Err(Error::backend("qemu", format!("{line}: {}", out.trim())))
        }
    }

    fn running_accel(dir: &Path) -> Option<Accelerator> {
        Self::load_runtime(dir).and_then(|rt| Accelerator::parse(&rt.info.accelerator))
    }
}

impl Backend for QemuBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Qemu
    }

    fn create(&self, device: &Device, dir: &Path) -> Result<()> {
        self.config.tool(QEMU_SYSTEM)?;
        fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        self.make_disks(device, dir)
    }

    fn duplicate(
        &self,
        _source: &Device,
        source_dir: &Path,
        _copy: &Device,
        copy_dir: &Path,
        progress: &dyn Fn(f64),
    ) -> Result<()> {
        let img = self.img()?;
        let (disk, vars) = (source_dir.join(DISK_FILE), source_dir.join(VARS_FILE));
        let info = img.info(&disk, Some("qcow2"))?;
        // The copy is flat: an overlay on the person's image grows to hold what it was reading from there, so
        // the room needed is the whole chain's bytes (an upper bound: the copy skips unallocated space).
        let mut needed = info.actual_size;
        let mut next = info.backing_filename;
        for _ in 0..8 {
            let Some(name) = next else { break };
            let base = source_dir.join(&name);
            let base_info = img.info(&base, None)?;
            needed = needed.saturating_add(base_info.actual_size);
            next = base_info.backing_filename;
        }
        fs::create_dir_all(copy_dir).map_err(|e| Error::io(copy_dir, e))?;
        crate::disk::ensure_space(copy_dir, needed)?;
        let made = [copy_dir.join(DISK_FILE), copy_dir.join(VARS_FILE)];
        let result = (|| {
            img.convert_qcow2_copy(&disk, &made[0], &|f| progress(f * 0.99))?;
            img.convert_qcow2_copy(&vars, &made[1], &|_| {})?;
            // The copy's reset baseline: what it is now, taken offline as a fresh device's is after setup.
            self.offline_snapshot(copy_dir, SnapshotOp::Create, CLEAN_SNAPSHOT)?;
            progress(1.0);
            Ok(())
        })();
        if result.is_err() {
            for f in &made {
                let _ = fs::remove_file(f);
            }
        }
        result
    }

    fn start(&self, device: &Device, dir: &Path) -> Result<()> {
        // A restart (from `quarantined`, or `error` with QEMU still up) ends the old QEMU first.
        self.shut_down(device, dir, false)?;
        self.exits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&device.id.0);
        let qemu = self.config.tool(QEMU_SYSTEM)?;
        let img = self.img()?;
        let firmware = self.config.firmware()?;
        self.fit_disk(&img, device, dir)?;
        let choice = self.accelerator()?;
        let mut notes = accel::host_notes(choice.accel);
        let host_cpus = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
        let cpus = device.spec.cpus.min(host_cpus);
        if cpus < device.spec.cpus {
            notes.push(format!(
                "{} CPUs asked for, {cpus} given: the host has {host_cpus}",
                device.spec.cpus
            ));
        }
        // The loopback ports are picked here and bound by QEMU a moment later, so another process can take one in
        // between: when QEMU exits at once because a port is in use, pick again.
        let mut attempt = 0;
        let (connect_ep, guest_channel) = loop {
            attempt += 1;
            let (arg_ep, connect_ep) = self.qmp_endpoint(device, dir)?;
            let cfg = MachineConfig {
                name: device.id.0.clone(),
                accel: choice.accel,
                cpu: self
                    .config
                    .cpu
                    .clone()
                    .unwrap_or_else(|| machine::cpu_model(choice.accel)),
                cpus,
                memory_mib: device.spec.memory_mib,
                firmware_code: absolute(&firmware.code),
                display: device.spec.display,
                qmp: arg_ep,
                guest_channel: Some(
                    process::free_loopback_port().map_err(|e| Error::io("127.0.0.1", e))?,
                ),
            };
            let guest_channel = cfg.guest_channel;
            let args = machine::build_args(&cfg);
            match self.spawn_and_wait(device, dir, &qemu, &args, &connect_ep) {
                Ok(()) => break (connect_ep, guest_channel),
                Err(e) if attempt < 5 && port_in_use(&e) => continue,
                Err(e) => return Err(e),
            }
        };
        match self.finish_start(
            &img,
            device,
            dir,
            &connect_ep,
            &choice,
            notes,
            guest_channel,
        ) {
            Ok(rt) => {
                if let Err(e) = Self::save_runtime(dir, &rt) {
                    self.reap(device);
                    self.clear_runtime(dir);
                    return Err(e);
                }
                Ok(())
            }
            Err(e) => {
                self.reap(device);
                self.clear_runtime(dir);
                Err(e)
            }
        }
    }

    fn stop(&self, device: &Device, dir: &Path) -> Result<()> {
        self.shut_down(device, dir, true)
    }

    fn stop_with(&self, device: &Device, dir: &Path, opts: StopOptions) -> Result<()> {
        let powerdown = opts.timeout.unwrap_or(self.config.powerdown_timeout);
        self.shut_down_within(device, dir, !opts.force, powerdown)
    }

    fn take_exit(&self, device: &Device) -> Option<VmExit> {
        self.exits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&device.id.0)
    }

    fn check(&self) -> HostCheck {
        let mut check = HostCheck::default();
        let problem = [QEMU_SYSTEM, QEMU_IMG]
            .iter()
            .find_map(|t| self.config.tool(t).err())
            .or_else(|| self.config.firmware().err());
        match problem {
            Some(e) => check.problem = Some(e.to_string()),
            None => check.accelerator = self.accelerator().ok().map(|c| c.accel.as_str().into()),
        }
        check
    }

    fn health(&self, device: &Device, dir: &Path) -> Result<Option<String>> {
        if !self.is_alive(device, dir) {
            return Ok(Some("QEMU is not running.".into()));
        }
        let status = self
            .qmp(dir)
            .and_then(|mut q| q.execute("query-status", None, CONNECT_TIMEOUT));
        Ok(match status {
            Ok(_) => None,
            Err(e) => Some(format!("QEMU's monitor does not answer: {e}")),
        })
    }

    fn reset(&self, device: &Device, dir: &Path, running: bool) -> Result<()> {
        let clean = self
            .img()?
            .info(&dir.join(DISK_FILE), Some("qcow2"))?
            .snapshot(CLEAN_SNAPSHOT)
            .cloned();
        if let Some(s) = &clean {
            // The running VM goes straight back to the clean memory state.
            if running && s.vm_state_size > 0 && self.is_alive(device, dir) {
                return self.hmp_silent(dir, &format!("loadvm {CLEAN_SNAPSHOT}"));
            }
        }
        self.shut_down(device, dir, false)?;
        match clean {
            Some(_) => self.offline_snapshot(dir, SnapshotOp::Apply, CLEAN_SNAPSHOT)?,
            None => self.make_disks(device, dir)?,
        }
        if running {
            self.start(device, dir)?;
        }
        Ok(())
    }

    fn snapshot(&self, device: &Device, dir: &Path, name: &str) -> Result<()> {
        validate_snapshot_name(name)?;
        if self.is_alive(device, dir) {
            if Self::running_accel(dir) == Some(Accelerator::Whpx) {
                return Err(Error::backend(
                    "qemu",
                    "WHPX cannot save a running VM's memory; stop the device to take a snapshot",
                ));
            }
            self.hmp_silent(dir, &format!("savevm {name}"))
        } else {
            self.offline_snapshot(dir, SnapshotOp::Create, name)
        }
    }

    fn restore_snapshot(&self, device: &Device, dir: &Path, name: &str) -> Result<()> {
        validate_snapshot_name(name)?;
        let snap = self.find_snapshot(dir, name)?;
        if self.is_alive(device, dir) {
            if snap.vm_state_size == 0 {
                return Err(Error::backend(
                    "qemu",
                    format!(
                        "snapshot {name} was taken while stopped; stop the device to restore it"
                    ),
                ));
            }
            self.hmp_silent(dir, &format!("loadvm {name}"))
        } else {
            self.offline_snapshot(dir, SnapshotOp::Apply, name)
        }
    }

    fn delete_snapshot(&self, device: &Device, dir: &Path, name: &str) -> Result<()> {
        validate_snapshot_name(name)?;
        self.find_snapshot(dir, name)?;
        if self.is_alive(device, dir) {
            self.hmp_silent(dir, &format!("delvm {name}"))
        } else {
            self.offline_snapshot(dir, SnapshotOp::Delete, name)
        }
    }

    fn snapshots(&self, _device: &Device, dir: &Path) -> Result<Vec<SnapshotInfo>> {
        let info = self.img()?.info(&dir.join(DISK_FILE), Some("qcow2"))?;
        let mut out: Vec<SnapshotInfo> = info
            .snapshots
            .into_iter()
            .map(|s| SnapshotInfo {
                name: s.name,
                created_at: s.date_sec,
                includes_memory: s.vm_state_size > 0,
            })
            .collect();
        out.sort_by(|a, b| (a.created_at, &a.name).cmp(&(b.created_at, &b.name)));
        Ok(out)
    }

    fn runtime(&self, device: &Device, dir: &Path) -> Result<Option<RuntimeInfo>> {
        if !self.is_alive(device, dir) {
            return Ok(None);
        }
        Ok(Self::load_runtime(dir).map(|rt| rt.info))
    }

    fn delete(&self, device: &Device, dir: &Path) -> Result<()> {
        self.shut_down(device, dir, false)?;
        for f in [DISK_FILE, VARS_FILE] {
            remove_if_exists(&dir.join(f))?;
        }
        Ok(())
    }
}

/// Whether a failed start says QEMU could not bind a port it was given because something else holds it.
fn port_in_use(e: &Error) -> bool {
    let text = e.to_string().to_lowercase();
    text.contains("exited at start")
        && [
            "address already in use",
            "addrinuse",
            "only one usage of each socket address",
        ]
        .iter()
        .any(|m| text.contains(m))
}

/// Snapshot names go onto HMP command lines, so only a safe set of characters is allowed.
pub fn validate_snapshot_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidSpec(format!(
            "snapshot names are 1 to 128 letters, digits, '-', '_' or '.'; {name:?} is not"
        )))
    }
}

fn no_snapshot(name: &str) -> Error {
    Error::backend("qemu", format!("the device has no snapshot named {name}"))
}

fn read_pid(dir: &Path) -> Option<u32> {
    fs::read_to_string(dir.join(PID_FILE))
        .ok()
        .and_then(|s| s.trim().parse().ok())
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::io(path, e)),
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Writes a file only this user can read (it holds the VNC password).
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| Error::io(&tmp, e))?;
    f.write_all(bytes).map_err(|e| Error::io(&tmp, e))?;
    drop(f);
    fs::rename(&tmp, path).map_err(|e| Error::io(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_names_are_safe_for_hmp() {
        for good in ["clean", "before-update_2.1", &"x".repeat(64)] {
            validate_snapshot_name(good).unwrap();
        }
        for bad in ["", "a b", "x;quit", "naïve", "a\nb", &"x".repeat(129)] {
            assert!(validate_snapshot_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_missing_qemu_is_reported_at_create() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = QemuBackend::with_config(QemuConfig {
            qemu_dir: Some(tmp.path().join("no-qemu-here")),
            ..Default::default()
        });
        let device = Device::new(
            crate::DeviceSpec::new("Mac", BackendKind::Qemu),
            BackendKind::Qemu,
        );
        let err = backend.create(&device, &tmp.path().join("d")).unwrap_err();
        assert!(matches!(err, Error::MissingTool { .. }), "{err}");
        assert!(err.to_string().contains("qemu-system-x86_64"), "{err}");
    }
}
