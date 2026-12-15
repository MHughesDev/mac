//! Plays DeviceLab's `devicelab-emu/1` conformance vectors (`cli/conformance/v1`, pinned to a device_lab commit by
//! `cli/conformance/DEVICELAB_SHA`) against `macos-emulator --headless`, twice: once as the QEMU profile (on a fake
//! QEMU: an rfb screen) and once as the vz profile (on a fake `vz-helper`: a frames screen), each with its own counts
//! and skips.
//!
//! The format is `docs/api/emulator-protocol-conformance/README.md` in device_lab (matchers, generators, variables,
//! probes, the checks on every line); this file implements it, as DeviceLab's `emu_conformance.py` does.
//!
//! - This binary is its own fake: run under the name `qemu-system-x86_64` or `qemu-img` it acts as that program
//!   (`core/tests/qemu_fake`), and run by cargo it copies itself into a temporary directory under those names and
//!   points the emulator at them.
//! - The vz profile starts the same binary with `MACOS_EMULATOR_BACKEND=vz`; the test binary also acts as the fake
//!   `vz-helper` (`core/tests/vz_fake/fake_helper.rs`), copied under that name. Its frames probes open the screen's
//!   WebSocket with a real client and check the header, a JPEG of the header's size, the 401 and the 400.
//! - Every vector first runs against the real binary, spawned as DeviceLab spawns it (token in the environment,
//!   standard input a pipe). The real catalog has only `interactive` images, so the vectors that need an `automatic`
//!   one (a device ready after `create`: `bridge-to-the-guest`, `setup-done-after-create`, `setup-reset-after-done`)
//!   are skipped there and played against an in-process server whose catalog also has an automatic image (the
//!   stand-in for MAC-E3's install flow).
//! - Skips are counted and printed with their reasons. `cargo test -p macos-emulator-cli --test conformance` runs all;
//!   an argument filters by vector name.

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/vz_fake/fake_helper.rs"]
mod fake_helper;
#[path = "../../core/tests/qemu_fake/fake_img.rs"]
mod fake_img;
#[path = "../../core/tests/qemu_fake/fake_system.rs"]
mod fake_system;

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use macos_emulator_cli::devicelab_emu::catalog::Image;
use macos_emulator_cli::devicelab_emu::setup::SetupFlow;
use macos_emulator_cli::devicelab_emu::{Server, ServerConfig};
use macos_emulator_core::backend::qemu::CLEAN_SNAPSHOT;
use macos_emulator_core::backend::vz::VzBackend;
use macos_emulator_core::rfb::vnc_auth_response;
use macos_emulator_core::{DeviceId, DeviceStore, Emulator, ImageRef, Result as CoreResult};
use serde_json::{json, Value};

const PROTOCOL: &str = "devicelab-emu/1";
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const GUEST_TOKEN: &str = "conformance-guest-token-0123456789abcdef";
const FALLBACK: [(&str, u64); 3] = [("cpus", 2), ("memory_mb", 2048), ("disk_gb", 16)];
const ALWAYS: [&str; 12] = [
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

fn main() {
    let mut args = std::env::args();
    let argv0 = args.next().unwrap_or_default();
    let stem = Path::new(&argv0)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let rest: Vec<String> = args.collect();
    if stem.starts_with("qemu-system") {
        return fake_system::main(rest);
    }
    if stem.starts_with("qemu-img") {
        return fake_img::main(rest);
    }
    if stem.starts_with("vz-helper") {
        return fake_helper::main(rest);
    }
    if rest.iter().any(|a| a == "--list") {
        println!("conformance: test");
        return;
    }
    let filter = rest.iter().find(|a| !a.starts_with('-')).cloned();
    if !run_all(filter.as_deref()) {
        std::process::exit(1);
    }
}

// ----- what a run is made of ------------------------------------------------------------------------------------

enum Fail {
    /// The emulator did not do what the vector says.
    Failure(String),
    /// The emulator does not meet the vector's `requires`.
    Skipped(String),
}

type Res<T> = Result<T, Fail>;

fn fail<T>(msg: impl Into<String>) -> Res<T> {
    Err(Fail::Failure(msg.into()))
}

fn skip<T>(msg: impl Into<String>) -> Res<T> {
    Err(Fail::Skipped(msg.into()))
}

#[derive(Clone)]
struct Target {
    port: u16,
    token: String,
}

struct Vector {
    area: String,
    data: Value,
}

impl Vector {
    fn name(&self) -> &str {
        self.data["name"].as_str().unwrap_or("?")
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("conformance")
}

fn version_dir() -> PathBuf {
    root().join("v1")
}

fn load_vectors() -> Vec<Vector> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(version_dir())
        .expect("cli/conformance/v1 exists")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let doc: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert_eq!(doc["format"], "devicelab-emu-conformance/1", "{f:?}");
        assert_eq!(doc["protocol"], PROTOCOL, "{f:?}");
        let area = doc["area"].as_str().unwrap().to_string();
        assert_eq!(Some(area.as_str()), f.file_stem().and_then(|s| s.to_str()));
        for v in doc["vectors"].as_array().unwrap() {
            out.push(Vector {
                area: area.clone(),
                data: v.clone(),
            });
        }
    }
    out
}

// ----- the fake QEMU and the servers ----------------------------------------------------------------------------

/// The directory with the fake programs and firmware, made once, and the environment that points the emulator at it.
fn fake_env() -> &'static [(String, String)] {
    // The fake GitHub and Apple servers stay up for the whole run: `create` downloads OpenCore and the recovery image
    // from them (the manifest, the recovery URL and the chunklist key are the emulator's test seams).
    type Fakes = (common::fixtures::FakeGithub, common::fixtures::FakeApple);
    type Env = (tempfile::TempDir, Vec<(String, String)>, Fakes);
    static ENV: OnceLock<Env> = OnceLock::new();
    &ENV.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let me = std::env::current_exe().unwrap();
        for name in ["qemu-system-x86_64", "qemu-img"] {
            let exe = if cfg!(windows) {
                format!("{name}.exe")
            } else {
                name.to_string()
            };
            std::fs::copy(&me, dir.path().join(exe)).unwrap();
        }
        std::fs::write(dir.path().join("code.fd"), vec![0u8; 4096]).unwrap();
        std::fs::write(dir.path().join("vars.fd"), vec![0u8; 1024]).unwrap();
        let p = |n: &str| dir.path().join(n).to_string_lossy().into_owned();
        let github = common::fixtures::FakeGithub::start();
        let apple = common::fixtures::FakeApple::start();
        let asset = |a: &macos_emulator_core::macos::opencore::Asset| {
            json!({
                "name": a.name, "version": a.version, "url": a.url, "sha256": a.sha256,
                "license": a.license, "bundle": a.bundle, "comment": a.comment,
            })
        };
        let manifest = json!({
            "opencore": asset(&github.manifest.opencore),
            "kexts": github.manifest.kexts.iter().map(asset).collect::<Vec<_>>(),
        });
        std::fs::write(dir.path().join("assets.json"), manifest.to_string()).unwrap();
        let env = vec![
            (
                "MACOS_EMULATOR_ASSETS_MANIFEST".to_string(),
                p("assets.json"),
            ),
            (
                "MACOS_EMULATOR_RECOVERY_URL".to_string(),
                apple.url().to_string(),
            ),
            (
                "MACOS_EMULATOR_RECOVERY_KEY_N".to_string(),
                common::fixtures::test_key().0.to_str_radix(16),
            ),
            // A key-shaped string that is not the real key.
            (
                "MACOS_EMULATOR_OSK".to_string(),
                "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ".to_string(),
            ),
            (
                "MACOS_EMULATOR_QEMU_DIR".to_string(),
                dir.path().to_string_lossy().into_owned(),
            ),
            ("MACOS_EMULATOR_FIRMWARE_CODE".to_string(), p("code.fd")),
            ("MACOS_EMULATOR_FIRMWARE_VARS".to_string(), p("vars.fd")),
        ];
        (dir, env, (github, apple))
    })
    .1
}

/// Which backend the emulator runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Profile {
    /// QEMU, fake: an rfb screen.
    Qemu,
    /// The Virtualization framework, on a fake `vz-helper`: a frames screen.
    Vz,
}

impl Profile {
    fn label(self) -> &'static str {
        match self {
            Profile::Qemu => "qemu (rfb screen, fake QEMU)",
            Profile::Vz => "vz (frames screen, fake vz-helper)",
        }
    }

    fn env(self) -> &'static [(String, String)] {
        match self {
            Profile::Qemu => fake_env(),
            Profile::Vz => vz_env(),
        }
    }
}

/// The directory with the fake `vz-helper` and the environment that makes `macos-emulator` use it as the vz backend.
fn vz_env() -> &'static [(String, String)] {
    static ENV: OnceLock<(tempfile::TempDir, Vec<(String, String)>)> = OnceLock::new();
    &ENV.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let exe = if cfg!(windows) {
            "vz-helper.exe"
        } else {
            "vz-helper"
        };
        std::fs::copy(std::env::current_exe().unwrap(), dir.path().join(exe)).unwrap();
        let env = vec![
            ("MACOS_EMULATOR_BACKEND".to_string(), "vz".to_string()),
            (
                "MACOS_EMULATOR_VZ_HELPER".to_string(),
                dir.path().join(exe).to_string_lossy().into_owned(),
            ),
        ];
        (dir, env)
    })
    .1
}

fn vz_helper_path() -> PathBuf {
    PathBuf::from(&vz_env()[1].1)
}

struct Real {
    child: Child,
    target: Target,
    _data: tempfile::TempDir,
}

fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut s = String::new();
    for i in 0..3u32 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(i);
        s.push_str(&format!("{:016x}", h.finish()));
    }
    s
}

/// Starts the emulator as DeviceLab does: a fresh token in the environment (or in a 0600 file), standard input a pipe,
/// then the ready line, which must be the only thing on standard output.
fn launch(
    profile: Profile,
    data: &Path,
    via_file: bool,
    extra_env: &[(&str, &str)],
) -> (Child, Target) {
    let token = new_token();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_macos-emulator"));
    cmd.args(["--headless", "--data-dir"]).arg(data);
    let token_file = data.with_extension("token");
    if via_file {
        std::fs::write(&token_file, format!("{token}\n")).unwrap();
        cmd.arg("--token-file").arg(&token_file);
    } else {
        cmd.env("DEVICELAB_EMU_TOKEN", &token);
    }
    let mut child = cmd
        .envs(profile.env().iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .envs(extra_env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the emulator starts");
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let ready: Value =
        serde_json::from_str(line.trim()).unwrap_or_else(|_| panic!("a ready line, got {line:?}"));
    assert_eq!(
        ready,
        json!({"protocol": PROTOCOL, "host": "127.0.0.1", "port": ready["port"]}),
        "{line}"
    );
    let port = ready["port"].as_u64().expect("a port") as u16;
    // DeviceLab removes the token file once the ready line has come.
    let _ = std::fs::remove_file(&token_file);
    // Standard output is drained, as DeviceLab does (and must hold nothing else before the ready line).
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut out, &mut std::io::sink());
    });
    (child, Target { port, token })
}

fn launch_real(profile: Profile) -> Real {
    let data = tempfile::tempdir().unwrap();
    let (child, target) = launch(profile, &data.path().join("data"), false, &[]);
    Real {
        child,
        target,
        _data: data,
    }
}

fn wait_exit(child: &mut Child) -> Option<i32> {
    for _ in 0..200 {
        if let Ok(Some(status)) = child.try_wait() {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    None
}

impl Real {
    /// Ends the emulator as DeviceLab does: its standard input closes, and it exits 0.
    fn finish(mut self) -> bool {
        drop(self.child.stdin.take());
        for _ in 0..600 {
            if let Ok(Some(status)) = self.child.try_wait() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        false
    }
}

/// The install flow of a stand-in automatic image: nothing to install, the baseline right away.
struct AutomaticSetup {
    /// The vz profile: the install makes a device whose disk exists (the fake helper's), then the baseline.
    vz: bool,
}

impl SetupFlow for AutomaticSetup {
    fn automatic(&self, image: &str) -> bool {
        image == "macos-auto"
    }

    fn install(
        &self,
        emulator: &Emulator,
        id: &DeviceId,
        progress: &dyn Fn(&str, Option<f64>),
    ) -> CoreResult<()> {
        if self.vz {
            emulator.install(id, progress)?;
        }
        emulator.snapshot(id, CLEAN_SNAPSHOT)
    }

    fn take_baseline(&self, emulator: &Emulator, id: &DeviceId, _token: &str) -> CoreResult<()> {
        emulator.snapshot(id, CLEAN_SNAPSHOT)
    }
}

struct InProcess {
    server: Server,
    target: Target,
    _data: tempfile::TempDir,
}

fn start_in_process(profile: Profile) -> InProcess {
    let data = tempfile::tempdir().unwrap();
    let token = new_token();
    let store = DeviceStore::open(data.path()).unwrap();
    let emulator = match profile {
        Profile::Qemu => Emulator::for_host(store),
        Profile::Vz => {
            let cfg = macos_emulator_core::backend::vz::config::VzConfig {
                helper: Some(vz_helper_path()),
                ..Default::default()
            };
            Emulator::new(store, Box::new(VzBackend::with_config(cfg)))
        }
    };
    let mut cfg = ServerConfig::new(token.clone(), emulator);
    cfg.catalog.images.insert(
        0,
        Image {
            id: "macos-auto".into(),
            name: "macOS (automatic)".into(),
            version: "0".into(),
            source: ImageRef::Recovery {
                version: if profile == Profile::Vz {
                    "latest"
                } else {
                    "26"
                }
                .into(),
            },
        },
    );
    cfg.setup = Arc::new(AutomaticSetup {
        vz: profile == Profile::Vz,
    });
    let server = Server::new(cfg).expect("the in-process server opens");
    assert!(
        server.backend_problem().is_none(),
        "{:?}",
        server.backend_problem()
    );
    server.start_monitor();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let s = server.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            s.serve_connection(stream);
        }
    });
    InProcess {
        server,
        target: Target { port, token },
        _data: data,
    }
}

// ----- launch and lifetime ----------------------------------------------------------------------------------------

/// What happens around the connection: the token file, `--data-dir` against the environment, and each way the process
/// ends (standard input, SIGTERM, `shutdown`), with a running device stopped on the way out.
fn launch_checks(profile: Profile) -> Result<(), String> {
    let tmp = tempfile::tempdir().unwrap();
    let ps = |r: Res<Value>| {
        r.map_err(|e| match e {
            Fail::Failure(m) | Fail::Skipped(m) => m,
        })
    };

    // The token in a file, and --data-dir winning over MACOS_EMULATOR_DATA_DIR.
    let (data, ignored) = (tmp.path().join("data1"), tmp.path().join("ignored"));
    let (mut child, target) = launch(
        profile,
        &data,
        true,
        &[("MACOS_EMULATOR_DATA_DIR", ignored.to_str().unwrap())],
    );
    if !data.join("devices").is_dir() || ignored.exists() {
        return Err("--data-dir did not win over MACOS_EMULATOR_DATA_DIR".into());
    }
    // A running device is stopped when standard input closes, and a restart finds it stopped.
    let dev = fresh_id("launch-");
    let mut sess =
        Session::open(&target, HashMap::new()).map_err(|_| "cannot connect".to_string())?;
    ps(sess.rpc(
        1,
        "hello",
        json!({"protocol": PROTOCOL, "token": target.token}),
    ))?;
    let hello = probe_hello(&target).map_err(|_| "probe hello".to_string())?;
    let vars = variables(&hello, &target);
    let r = ps(sess.rpc(
        2,
        "create",
        json!({"device": dev, "spec": vars["spec"], "guest_token": GUEST_TOKEN}),
    ))?;
    if r.get("result").is_none() {
        return Err(format!("create: {r}"));
    }
    wait_state(&mut sess, &dev, "stopped")?;
    ps(sess.rpc(3, "start", json!({"device": dev})))?;
    wait_state(&mut sess, &dev, "running")?;
    drop(sess);
    drop(child.stdin.take());
    if wait_exit(&mut child) != Some(0) {
        return Err("closing standard input did not end the emulator with status 0".into());
    }
    let record: Value = serde_json::from_slice(
        &std::fs::read(data.join("devices").join(&dev).join("device.json"))
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if record["state"] != "stopped" {
        return Err(format!(
            "the running device was left {} after the emulator ended",
            record["state"]
        ));
    }
    let (mut child, target) = launch(profile, &data, false, &[]);
    let mut sess =
        Session::open(&target, HashMap::new()).map_err(|_| "cannot connect".to_string())?;
    ps(sess.rpc(
        1,
        "hello",
        json!({"protocol": PROTOCOL, "token": target.token}),
    ))?;
    let listed = ps(sess.rpc(2, "list", json!({})))?;
    let state = listed["result"]["devices"][0]["state"].clone();
    if state != "stopped" || listed["result"]["devices"][0]["id"] != json!(dev) {
        return Err(format!("a restarted emulator lists {listed}"));
    }
    // `shutdown` answers, then the process ends with status 0.
    let r = ps(sess.rpc(3, "shutdown", json!({})))?;
    if r["result"] != json!({}) {
        return Err(format!("shutdown answered {r}"));
    }
    if wait_exit(&mut child) != Some(0) {
        return Err("shutdown did not end the emulator with status 0".into());
    }
    #[cfg(unix)]
    {
        let (mut child, _) = launch(profile, &tmp.path().join("data3"), false, &[]);
        let killed = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .map_err(|e| e.to_string())?;
        if !killed.success() || wait_exit(&mut child) != Some(0) {
            return Err("SIGTERM did not end the emulator with status 0".into());
        }
    }
    Ok(())
}

/// Headless setup, end to end on the fake QEMU: a new device is `required`; starting it makes it `in_progress`; the
/// fake guest agent dials in and answers `health`, and the emulator, with nobody calling it, takes the `clean`
/// baseline and moves the device to `done` (the setup event is sent too), the device still running (a stop afterwards keeps the baseline).
fn headless_setup_check() -> Result<(), String> {
    let tmp = tempfile::tempdir().unwrap();
    let ps = |r: Res<Value>| {
        r.map_err(|e| match e {
            Fail::Failure(m) | Fail::Skipped(m) => m,
        })
    };
    let (mut child, target) = launch(Profile::Qemu, &tmp.path().join("data"), false, &[]);
    let mut sess =
        Session::open(&target, HashMap::new()).map_err(|_| "cannot connect".to_string())?;
    ps(sess.rpc(
        1,
        "hello",
        json!({"protocol": PROTOCOL, "token": target.token}),
    ))?;
    let hello = probe_hello(&target).map_err(|_| "probe hello".to_string())?;
    let vars = variables(&hello, &target);
    let dev = fresh_id("setup-");
    let r = ps(sess.rpc(
        2,
        "create",
        json!({"device": dev, "spec": vars["spec"], "guest_token": GUEST_TOKEN}),
    ))?;
    if r.get("result").is_none() {
        return Err(format!("create: {r}"));
    }
    wait_state(&mut sess, &dev, "stopped")?;
    let setup_of = |sess: &mut Session, n: i64| -> Result<Value, String> {
        let r = ps(sess.rpc(n, "list", json!({})))?;
        Ok(r["result"]["devices"]
            .as_array()
            .and_then(|a| a.iter().find(|d| d["id"] == json!(dev)))
            .map(|d| d["setup"].clone())
            .unwrap_or(Value::Null))
    };
    let first = setup_of(&mut sess, 10)?;
    if first != "required" {
        return Err(format!("a new device's setup is {first}, not required"));
    }
    ps(sess.rpc(11, "start", json!({"device": dev})))?;
    let during = setup_of(&mut sess, 12)?;
    if during != "in_progress" {
        return Err(format!(
            "a starting device's setup is {during}, not in_progress"
        ));
    }
    wait_state(&mut sess, &dev, "running")?;
    // The emulator polls every few seconds; nobody calls anything.
    let mut done = false;
    for i in 0..400 {
        if setup_of(&mut sess, 100 + i)? == "done" {
            done = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !done {
        return Err("setup never became done after the guest agent answered".into());
    }
    wait_state(&mut sess, &dev, "running")?;
    ps(sess.rpc(599, "stop", json!({"device": dev})))?;
    wait_state(&mut sess, &dev, "stopped")?;
    if setup_of(&mut sess, 598)? != "done" {
        return Err("a stop after setup undid it".into());
    }
    // The protocol keeps the baseline out of `snapshot_list`; the core's record says setup is done, which only
    // happens after the `clean` snapshot of the running VM was taken.
    let record: Value = serde_json::from_slice(
        &std::fs::read(
            tmp.path()
                .join("data/devices")
                .join(&dev)
                .join("device.json"),
        )
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if record["setup"] != "done" {
        return Err(format!(
            "the core's record says setup is {}",
            record["setup"]
        ));
    }
    drop(sess);
    drop(child.stdin.take());
    wait_exit(&mut child);
    Ok(())
}

fn wait_state(s: &mut Session, dev: &str, want: &str) -> Result<(), String> {
    for i in 0..100 {
        let r = s
            .rpc(100 + i, "list", json!({}))
            .map_err(|_| "list failed".to_string())?;
        let state = r["result"]["devices"]
            .as_array()
            .and_then(|a| a.iter().find(|d| d["id"] == json!(dev)))
            .map(|d| d["state"].clone());
        if state == Some(json!(want)) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!("{dev} never became {want}"))
}

// ----- running everything ---------------------------------------------------------------------------------------

/// What one profile's run came to.
struct Tally {
    vectors: usize,
    played: usize,
    skipped: usize,
}

fn run_all(filter: Option<&str>) -> bool {
    for (k, v) in fake_env() {
        std::env::set_var(k, v);
    }
    std::env::remove_var("DEVICELAB_EMU_TOKEN");
    let sha = std::fs::read_to_string(root().join("DEVICELAB_SHA")).unwrap();
    let vectors: Vec<Vector> = load_vectors()
        .into_iter()
        .filter(|v| filter.is_none_or(|f| v.name().contains(f)))
        .collect();
    let mut ok = true;
    let mut tallies = Vec::new();
    for profile in [Profile::Qemu, Profile::Vz] {
        let (good, tally) = run_profile(profile, &vectors, sha.trim(), filter);
        ok &= good;
        tallies.push((profile, tally));
    }
    println!("\nconformance, both profiles (DeviceLab {}):", sha.trim());
    for (profile, t) in &tallies {
        println!(
            "  {:<40} {} vectors, {} played, {} skipped",
            profile.label(),
            t.vectors,
            t.played,
            t.skipped
        );
    }
    ok
}

fn run_profile(
    profile: Profile,
    vectors: &[Vector],
    sha: &str,
    filter: Option<&str>,
) -> (bool, Tally) {
    println!(
        "\nconformance [{profile:?}]: {} vectors of DeviceLab {sha} against macos-emulator --headless, {}",
        vectors.len(),
        profile.label()
    );

    let mut ok = true;
    match launch_checks(profile) {
        Ok(()) => println!("ok      launch: ready line, token file, --data-dir, stdin EOF, SIGTERM, shutdown, devices stopped on exit"),
        Err(why) => {
            println!("FAILED  launch: {why}");
            ok = false;
        }
    }
    if profile == Profile::Qemu {
        match headless_setup_check() {
            Ok(()) => println!("ok      setup: required, in_progress, done by itself when the guest agent answers, clean baseline taken"),
            Err(why) => {
                println!("FAILED  setup: {why}");
                ok = false;
            }
        }
    }
    let real = launch_real(profile);
    let mut in_process: Option<InProcess> = None;
    let (mut passed, mut failed) = (0usize, 0usize);
    let mut skips: BTreeMap<String, String> = BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();
    for v in vectors {
        let mut outcome = run_vector(v, &real.target);
        let needs_auto = v.data["requires"]["variables"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x == "automatic_image"));
        if matches!(outcome, Err(Fail::Skipped(_))) && needs_auto {
            let ip = in_process.get_or_insert_with(|| start_in_process(profile));
            outcome = run_vector(v, &ip.target);
        }
        match outcome {
            Ok(()) => {
                passed += 1;
                println!("ok      {}/{}", v.area, v.name());
            }
            Err(Fail::Skipped(why)) => {
                println!("skipped {}/{}: {why}", v.area, v.name());
                skips.insert(format!("{}/{}", v.area, v.name()), why);
            }
            Err(Fail::Failure(why)) => {
                failed += 1;
                println!("FAILED  {}/{}: {why}", v.area, v.name());
                failures.push(format!("{}/{}", v.area, v.name()));
            }
        }
    }
    let ended_clean = real.finish();
    if let Some(ip) = in_process {
        ip.server.shut_down();
    }
    let played = passed + failed;
    println!(
        "\nconformance [{profile:?}]: {} vectors, {} played, {} passed, {} failed, {} skipped (DeviceLab {sha})",
        vectors.len(),
        played,
        passed,
        failed,
        skips.len(),
    );
    let mut by_reason: BTreeMap<&str, usize> = BTreeMap::new();
    for why in skips.values() {
        let reason = why.split_once(": ").map_or(why.as_str(), |(_, r)| r);
        *by_reason.entry(reason).or_default() += 1;
    }
    for (reason, n) in by_reason {
        println!("  skipped {n} x {reason}");
    }
    let tally = Tally {
        vectors: vectors.len(),
        played,
        skipped: skips.len(),
    };
    if !ok {
        return (false, tally);
    }
    if !ended_clean {
        println!("FAILED: the emulator did not exit 0 when its standard input closed");
        return (false, tally);
    }
    if failed > 0 {
        println!("failures: {failures:?}");
        return (false, tally);
    }
    if filter.is_none() && played == 0 {
        println!("FAILED: no vector was played");
        return (false, tally);
    }
    (true, tally)
}

// ----- variables ------------------------------------------------------------------------------------------------

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn fresh_id(prefix: &str) -> String {
    let t = new_token();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}{}{:x}", &t[..6], n % 16)
}

fn variables(hello: &Value, target: &Target) -> HashMap<String, Value> {
    let mut v: HashMap<String, Value> = HashMap::new();
    v.insert("token".into(), json!(target.token));
    v.insert("guest_token".into(), json!(GUEST_TOKEN));
    v.insert("device".into(), json!(fresh_id("conf-")));
    v.insert("device2".into(), json!(fresh_id("conf-")));
    v.insert("missing_device".into(), json!(fresh_id("conf-missing-")));
    let empty = vec![];
    let images = hello["images"].as_array().unwrap_or(&empty);
    let models_all = hello["models"].as_array().unwrap_or(&empty);
    let Some(image) = images
        .iter()
        .find(|i| i["setup"] == "automatic")
        .or_else(|| images.first())
    else {
        return v;
    };
    let runs = |m: &Value, image: &Value| {
        m["images"]
            .as_array()
            .is_none_or(|a| a.contains(&image["id"]))
    };
    let Some(model) = models_all.iter().find(|m| runs(m, image)) else {
        return v;
    };
    v.insert("image".into(), image["id"].clone());
    v.insert("model".into(), model["id"].clone());
    let limits = &hello["limits"];
    for (key, fallback) in FALLBACK {
        let lim = &limits[key];
        if lim.is_object() {
            v.insert(key.into(), lim["default"].clone());
            v.insert(
                format!("over_{key}"),
                json!(lim["max"].as_i64().unwrap() + 1),
            );
            v.insert(
                format!("under_{key}"),
                json!(lim["min"].as_i64().unwrap() - 1),
            );
        } else {
            v.insert(key.into(), json!(fallback));
            v.insert(format!("unbounded_{key}"), json!(64 * fallback));
        }
    }
    let spec = json!({
        "image": v["image"], "model": v["model"], "cpus": v["cpus"],
        "memory_mb": v["memory_mb"], "disk_gb": v["disk_gb"],
    });
    v.insert("spec".into(), spec.clone());
    if image["setup"] == "automatic" {
        v.insert("automatic_image".into(), image["id"].clone());
    }
    for other in images {
        if other["setup"] != "interactive" {
            continue;
        }
        if let Some(m) = models_all.iter().find(|m| runs(m, other)) {
            v.insert("interactive_image".into(), other["id"].clone());
            let mut s = spec.clone();
            s["image"] = other["id"].clone();
            s["model"] = m["id"].clone();
            v.insert("interactive_spec".into(), s);
            break;
        }
    }
    let d = &model["display"];
    let (w, h, scale) = (
        d["width"].as_i64().unwrap(),
        d["height"].as_i64().unwrap(),
        d["scale"].clone(),
    );
    v.insert("width".into(), json!(w));
    v.insert("height".into(), json!(h));
    v.insert("scale".into(), scale.clone());
    v.insert("right_x".into(), json!(w - 1));
    v.insert("bottom_y".into(), json!(h - 1));
    v.insert("outside_x".into(), json!(w));
    if model["fixed_display"] == true {
        v.insert(
            "wrong_display".into(),
            json!({"width": w + 16, "height": h, "scale": scale}),
        );
    } else if limits["display"].is_object() {
        let ld = &limits["display"];
        v.insert(
            "over_width".into(),
            json!(ld["width"]["max"].as_i64().unwrap() + 1),
        );
        let sw = ld["width"]["min"].as_i64().unwrap().max(w - 64);
        let sh = ld["height"]["min"].as_i64().unwrap().max(h - 64);
        v.insert(
            "smaller_display".into(),
            json!({"width": sw, "height": sh, "scale": scale}),
        );
        v.insert("smaller_width".into(), json!(sw));
        v.insert("smaller_height".into(), json!(sh));
    }
    let buttons: Vec<&Value> = model["buttons"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    if let Some(b) = buttons.first() {
        v.insert("button".into(), (*b).clone());
    }
    // Revision 1.1: `shake` is gated by the model's `buttons`, so the variable exists only where the model lists it.
    if buttons.iter().any(|b| *b == "shake") {
        v.insert("shake_button".into(), json!("shake"));
    }
    if let Some(m) = ["home", "power", "volume_up", "volume_down", "shake", "siri"]
        .iter()
        .find(|b| !buttons.iter().any(|x| x == b))
    {
        v.insert("missing_button".into(), json!(m));
    }
    v
}

/// `{"$var": name}` becomes the variable, `{{name}}` in a string its text.
fn resolve(value: &Value, vars: &HashMap<String, Value>) -> Res<Value> {
    Ok(match value {
        Value::String(s) => {
            let mut out = s.clone();
            while let Some(start) = out.find("{{") {
                let end = out[start..]
                    .find("}}")
                    .map(|e| e + start)
                    .ok_or_else(|| Fail::Failure(format!("an unclosed {{{{ in {s:?}")))?;
                let name = &out[start + 2..end];
                let text = match vars.get(name) {
                    Some(Value::String(t)) => t.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => {
                        return fail(format!(
                            "the vector names an unknown variable {{{{{name}}}}}"
                        ))
                    }
                };
                out = format!("{}{}{}", &out[..start], text, &out[end + 2..]);
            }
            Value::String(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| resolve(x, vars)).collect::<Res<_>>()?),
        Value::Object(o) => {
            if o.len() == 1 {
                if let Some(Value::String(name)) = o.get("$var") {
                    return vars.get(name).cloned().map_or_else(
                        || fail(format!("the vector names an unknown variable {name}")),
                        Ok,
                    );
                }
            }
            let mut out = serde_json::Map::new();
            for (k, x) in o {
                out.insert(k.clone(), resolve(x, vars)?);
            }
            Value::Object(out)
        }
        other => other.clone(),
    })
}

// ----- building what is sent ------------------------------------------------------------------------------------

fn expand(value: &Value) -> Value {
    match value {
        Value::Array(a) => Value::Array(a.iter().map(expand).collect()),
        Value::Object(o) => {
            if o.len() == 1 {
                if let Some(g) = o.get("$repeat") {
                    let n = g["count"].as_u64().unwrap() as usize;
                    return json!(g["text"].as_str().unwrap().repeat(n));
                }
                if let Some(g) = o.get("$base64") {
                    let n = g["count"].as_u64().unwrap() as usize;
                    let b = g["byte"].as_u64().unwrap() as u8;
                    return json!(base64::engine::general_purpose::STANDARD.encode(vec![b; n]));
                }
            }
            Value::Object(o.iter().map(|(k, x)| (k.clone(), expand(x))).collect())
        }
        other => other.clone(),
    }
}

/// The message's bytes (framing excluded) and whether the newline follows.
fn encode(message: &Value) -> Res<(Vec<u8>, bool)> {
    if let Some(req) = message.get("request") {
        return Ok((serde_json::to_vec(&expand(req)).unwrap(), true));
    }
    let mut data = Vec::new();
    for seg in message["raw"]
        .as_array()
        .ok_or_else(|| Fail::Failure("a send with no request or raw".into()))?
    {
        if let Some(t) = seg.get("text") {
            data.extend_from_slice(t.as_str().unwrap().as_bytes());
        } else if let Some(b) = seg.get("base64") {
            data.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(b.as_str().unwrap())
                    .unwrap(),
            );
        } else {
            let n = seg["count"].as_u64().unwrap() as usize;
            data.extend_from_slice(seg["repeat"].as_str().unwrap().repeat(n).as_bytes());
        }
    }
    if let Some(n) = message.get("expect_size").and_then(Value::as_u64) {
        if data.len() as u64 != n {
            return fail(format!(
                "the vector builds {} bytes, not its expect_size {n}",
                data.len()
            ));
        }
    }
    let newline = message.get("newline").is_none_or(|n| n != &json!(false));
    Ok((data, newline))
}

// ----- matching -------------------------------------------------------------------------------------------------

fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| strict_eq(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, p)| y.get(k).is_some_and(|q| strict_eq(p, q)))
        }
        _ => a == b,
    }
}

fn json_types(v: &Value) -> Vec<&'static str> {
    match v {
        Value::Null => vec!["null"],
        Value::Bool(_) => vec!["boolean"],
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0) {
                vec!["integer", "number"]
            } else {
                vec!["number"]
            }
        }
        Value::String(_) => vec!["string"],
        Value::Array(_) => vec!["array"],
        Value::Object(_) => vec!["object"],
    }
}

fn in_bounds(n: f64, b: &Value) -> bool {
    let lo = b.get("min").and_then(Value::as_f64).unwrap_or(n);
    let hi = b.get("max").and_then(Value::as_f64).unwrap_or(n);
    lo <= n && n <= hi
}

fn show(v: Option<&Value>) -> String {
    match v {
        None => "missing".into(),
        Some(v) => {
            let s = v.to_string();
            if s.len() > 200 {
                format!(
                    "{}...",
                    &s[..s.char_indices().nth(200).map_or(s.len(), |(i, _)| i)]
                )
            } else {
                s
            }
        }
    }
}

thread_local! {
    static VALIDATORS: std::cell::RefCell<HashMap<PathBuf, Arc<jsonschema::Validator>>> = std::cell::RefCell::default();
}

fn validator(path: &Path) -> Arc<jsonschema::Validator> {
    VALIDATORS.with(|c| {
        c.borrow_mut()
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                let schema: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                Arc::new(
                    jsonschema::draft202012::new(&schema)
                        .unwrap_or_else(|e| panic!("{path:?}: {e}")),
                )
            })
            .clone()
    })
}

/// None when `actual` satisfies matcher `m`, else why not. `actual` is None for a key that is not there.
fn matches(m: &Value, actual: Option<&Value>, dir: &Path, path: &str) -> Option<String> {
    if let Value::Object(o) = m {
        if o.len() == 1 {
            let (op, arg) = o.iter().next().unwrap();
            if op.starts_with('$') {
                return operator(op, arg, actual, dir, path);
            }
        }
    }
    let Some(actual) = actual else {
        return Some(format!("{path}: missing"));
    };
    match m {
        Value::Object(o) => {
            let Value::Object(a) = actual else {
                return Some(format!(
                    "{path}: expected an object, got {}",
                    show(Some(actual))
                ));
            };
            for (k, sub) in o {
                if let Some(why) = matches(sub, a.get(k), dir, &format!("{path}.{k}")) {
                    return Some(why);
                }
            }
            None
        }
        Value::Array(want) => {
            let Value::Array(a) = actual else {
                return Some(format!(
                    "{path}: expected an array of {}, got {}",
                    want.len(),
                    show(Some(actual))
                ));
            };
            if a.len() != want.len() {
                return Some(format!(
                    "{path}: expected an array of {}, got {}",
                    want.len(),
                    show(Some(actual))
                ));
            }
            for (i, (sub, x)) in want.iter().zip(a).enumerate() {
                if let Some(why) = matches(sub, Some(x), dir, &format!("{path}[{i}]")) {
                    return Some(why);
                }
            }
            None
        }
        _ => {
            if strict_eq(m, actual) {
                None
            } else {
                Some(format!("{path}: expected {m}, got {}", show(Some(actual))))
            }
        }
    }
}

fn operator(
    op: &str,
    arg: &Value,
    actual: Option<&Value>,
    dir: &Path,
    path: &str,
) -> Option<String> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    match op {
        "$absent" => {
            return actual.map(|a| format!("{path}: expected no such key, got {}", show(Some(a))));
        }
        "$any_of" => {
            let whys: Vec<Option<String>> = list(arg)
                .iter()
                .map(|s| matches(s, actual, dir, path))
                .collect();
            return if whys.iter().any(Option::is_none) {
                None
            } else {
                Some(whys.into_iter().flatten().collect::<Vec<_>>().join(" / "))
            };
        }
        "$all_of" => {
            for s in list(arg) {
                if let Some(why) = matches(&s, actual, dir, path) {
                    return Some(why);
                }
            }
            return None;
        }
        "$not" => {
            return matches(arg, actual, dir, path)
                .is_none()
                .then(|| format!("{path}: matched what it must not"));
        }
        _ => {}
    }
    let Some(actual) = actual else {
        return Some(format!("{path}: missing"));
    };
    let fail = || {
        Some(format!(
            "{path}: {op} {} does not hold for {}",
            show(Some(arg)),
            show(Some(actual))
        ))
    };
    match op {
        "$any" => None,
        "$eq" => (!strict_eq(arg, actual)).then(fail).flatten(),
        "$type" => {
            let wanted: Vec<String> = match arg {
                Value::String(s) => vec![s.clone()],
                other => list(other)
                    .iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect(),
            };
            let have = json_types(actual);
            if wanted.iter().any(|w| have.contains(&w.as_str())) {
                None
            } else {
                fail()
            }
        }
        "$one_of" => {
            if list(arg).iter().any(|v| strict_eq(v, actual)) {
                None
            } else {
                fail()
            }
        }
        "$contains" | "$not_contains" => {
            let Value::Array(a) = actual else {
                return fail();
            };
            let has: Vec<bool> = list(arg)
                .iter()
                .map(|v| a.iter().any(|x| strict_eq(v, x)))
                .collect();
            let ok = if op == "$contains" {
                has.iter().all(|h| *h)
            } else {
                !has.iter().any(|h| *h)
            };
            if ok {
                None
            } else {
                fail()
            }
        }
        "$includes_text" | "$excludes_text" => {
            let texts: Vec<String> = match arg {
                Value::String(s) => vec![s.clone()],
                other => list(other)
                    .iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect(),
            };
            let Value::String(s) = actual else {
                return fail();
            };
            let has: Vec<bool> = texts.iter().map(|t| s.contains(t.as_str())).collect();
            let ok = if op == "$includes_text" {
                has.iter().all(|h| *h)
            } else {
                !has.iter().any(|h| *h)
            };
            if ok {
                None
            } else {
                fail()
            }
        }
        "$len" => {
            let n = match actual {
                Value::String(s) => s.chars().count(),
                Value::Array(a) => a.len(),
                _ => return fail(),
            };
            if in_bounds(n as f64, arg) {
                None
            } else {
                fail()
            }
        }
        "$base64_len" => {
            let n = actual
                .as_str()
                .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
                .map(|b| b.len());
            match n {
                Some(n) if in_bounds(n as f64, arg) => None,
                _ => fail(),
            }
        }
        "$range" => match actual {
            Value::Number(n) if in_bounds(n.as_f64().unwrap_or(f64::NAN), arg) => None,
            _ => fail(),
        },
        "$each" => {
            let Value::Array(a) = actual else {
                return fail();
            };
            for (i, x) in a.iter().enumerate() {
                if let Some(why) = matches(arg, Some(x), dir, &format!("{path}[{i}]")) {
                    return Some(why);
                }
            }
            None
        }
        "$schema" => {
            let v = validator(&dir.join(arg.as_str().unwrap_or("")));
            let first = v.iter_errors(actual).next().map(|e| {
                let mut why = e.to_string();
                why.truncate(300);
                format!("{path}: {arg}: {why}")
            });
            first
        }
        other => Some(format!("{path}: unknown operator {other}")),
    }
}

// ----- the lines the emulator sends ------------------------------------------------------------------------------

/// The rules every response meets (README, Every response). Returns it parsed.
fn check_response(text: &[u8], token: &str) -> Res<Value> {
    if !token.is_empty() && find(text, token.as_bytes()) {
        return fail("a response contains the token");
    }
    let Ok(resp) = serde_json::from_slice::<Value>(text) else {
        return fail(format!(
            "a response is not JSON: {:?}",
            String::from_utf8_lossy(&text[..text.len().min(200)])
        ));
    };
    let Some(o) = resp.as_object().filter(|o| o.contains_key("id")) else {
        return fail(format!(
            "a response is not an object with an id: {}",
            show(Some(&resp))
        ));
    };
    let id = &o["id"];
    if !(id.is_null() || id.is_i64() || id.is_u64()) {
        return fail(format!(
            "a response id is neither an integer nor null: {id}"
        ));
    }
    if o.contains_key("result") == o.contains_key("error") {
        return fail(format!(
            "a response has not exactly one of result and error: {}",
            show(Some(&resp))
        ));
    }
    if let Some(e) = o.get("error") {
        let ok = e.get("code").is_some_and(Value::is_string)
            && e.get("message").is_some_and(Value::is_string);
        if !ok {
            return fail(format!("an error has no string code and message: {e}"));
        }
        if e.get("details").is_some_and(|d| !d.is_object()) {
            return fail(format!("error details that are not an object: {e}"));
        }
    } else if id.is_null() {
        return fail("a result with id null");
    }
    Ok(resp)
}

fn find(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// The rules every line from the emulator meets (README, Every line). `Ok(true)` for an event.
fn check_line(text: &[u8], target: &Target) -> Res<(bool, Value)> {
    for (secret, what) in [
        (target.token.as_str(), "the control token"),
        (GUEST_TOKEN, "the guest token"),
    ] {
        if find(text, secret.as_bytes()) {
            return fail(format!("a line from the emulator contains {what}"));
        }
    }
    let Ok(msg) = serde_json::from_slice::<Value>(text) else {
        return fail(format!(
            "a line is not JSON: {:?}",
            String::from_utf8_lossy(&text[..text.len().min(200)])
        ));
    };
    if msg.get("event").is_some() && msg.get("id").is_none() {
        if !msg["event"].is_string() || !msg["data"].is_object() {
            return fail(format!(
                "an event without a string event and an object data: {}",
                show(Some(&msg))
            ));
        }
        if msg.get("result").is_some() || msg.get("error").is_some() {
            return fail(format!(
                "an event with a result or an error: {}",
                show(Some(&msg))
            ));
        }
        return Ok((true, msg));
    }
    Ok((false, check_response(text, &target.token)?))
}

// ----- a control connection --------------------------------------------------------------------------------------

struct Session {
    target: Target,
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    vars: HashMap<String, Value>,
    backlog: Vec<Value>,
    bridges: HashMap<String, (BufReader<TcpStream>, TcpStream)>,
}

fn connect(port: u16) -> Res<TcpStream> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let s = TcpStream::connect_timeout(&addr, READ_TIMEOUT)
        .map_err(|e| Fail::Failure(format!("cannot connect: {e}")))?;
    s.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
    s.set_nodelay(true).unwrap();
    Ok(s)
}

fn read_line<R: BufRead>(r: &mut R) -> Res<Vec<u8>> {
    loop {
        let mut buf = Vec::new();
        match r.read_until(b'\n', &mut buf) {
            Ok(0) => return fail("the emulator closed the connection"),
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return fail("nothing came in time")
            }
            Err(e) => return fail(format!("the emulator closed the connection: {e}")),
        }
        if !buf.iter().all(u8::is_ascii_whitespace) {
            return Ok(buf);
        }
    }
}

impl Session {
    fn open(target: &Target, vars: HashMap<String, Value>) -> Res<Session> {
        let writer = connect(target.port)?;
        Ok(Session {
            target: target.clone(),
            reader: BufReader::with_capacity(1 << 20, writer.try_clone().unwrap()),
            writer,
            vars,
            backlog: Vec::new(),
            bridges: HashMap::new(),
        })
    }

    fn step(&mut self, raw_step: &Value) -> Res<()> {
        let step = resolve(raw_step, &self.vars)?;
        if let Some(p) = step.get("probe") {
            let name = p["endpoint"].as_str().unwrap_or("");
            let ep = self.endpoint(name)?;
            return probe(p["check"].as_str().unwrap_or(""), &ep);
        }
        let expect: Vec<Value> = step
            .get("expect")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(send) = step.get("send") {
            if send.get("to").is_some() {
                return self.bridge_step(send, &expect);
            }
            let (data, newline) = encode(send)?;
            let mut out = data;
            if newline {
                out.push(b'\n');
            }
            if self
                .writer
                .write_all(&out)
                .and_then(|()| self.writer.flush())
                .is_err()
                && !(step.get("then_closed") == Some(&json!(true)) && expect.is_empty())
            {
                return fail("the emulator closed the connection");
            }
        }
        let dir = version_dir();
        let mut pending = expect;
        // Events that came during an earlier step count first, oldest first.
        let backlog = std::mem::take(&mut self.backlog);
        for ev in backlog {
            let hit = pending.iter().position(|e| {
                e.get("event")
                    .is_some_and(|m| matches(m, Some(&ev), &dir, "$").is_none())
            });
            match hit {
                Some(i) => {
                    pending.remove(i);
                }
                None => self.backlog.push(ev),
            }
        }
        while !pending.is_empty() {
            let line = read_line(&mut self.reader)?;
            let (is_event, msg) = check_line(&line, &self.target)?;
            if is_event {
                let hit = pending.iter().position(|e| {
                    e.get("event")
                        .is_some_and(|m| matches(m, Some(&msg), &dir, "$").is_none())
                });
                match hit {
                    Some(i) => {
                        pending.remove(i);
                    }
                    None => self.backlog.push(msg),
                }
                continue;
            }
            let whys: Vec<Option<String>> = pending
                .iter()
                .map(|e| match e.get("response") {
                    Some(m) => matches(m, Some(&msg), &dir, "$"),
                    None => Some("an event".into()),
                })
                .collect();
            let Some(i) = whys.iter().position(Option::is_none) else {
                let why = whys.into_iter().flatten().collect::<Vec<_>>().join("; ");
                return fail(format!("unexpected response {}: {why}", show(Some(&msg))));
            };
            if let Some(cap) = pending[i].get("capture").and_then(Value::as_object) {
                for (name, ptr) in cap {
                    let Some(v) = msg.pointer(ptr.as_str().unwrap_or("")) else {
                        return fail(format!("cannot capture {ptr} from {}", show(Some(&msg))));
                    };
                    self.vars.insert(name.clone(), v.clone());
                }
            }
            pending.remove(i);
        }
        if step.get("then_closed") == Some(&json!(true)) {
            let mut rest = Vec::new();
            match self.reader.read_to_end(&mut rest) {
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return fail("the emulator did not close the connection")
                }
                Err(_) => rest.clear(), // a reset is a close
            }
            if !rest.iter().all(u8::is_ascii_whitespace) {
                return fail(format!(
                    "the emulator sent more before closing: {:?}",
                    String::from_utf8_lossy(&rest[..rest.len().min(200)])
                ));
            }
        }
        Ok(())
    }

    fn endpoint(&self, name: &str) -> Res<Value> {
        match self.vars.get(name) {
            Some(v) if v.is_object() => Ok(v.clone()),
            _ => fail(format!("no endpoint captured as {name}")),
        }
    }

    fn bridge_step(&mut self, send: &Value, expect: &[Value]) -> Res<()> {
        let name = send["to"].as_str().unwrap_or("").to_string();
        let ep = self.endpoint(&name)?;
        if ep["host"] != "127.0.0.1" {
            return fail(format!(
                "the guest bridge is not on 127.0.0.1: {}",
                show(Some(&ep))
            ));
        }
        if ep["transport"] != "vsock-lines" {
            return skip(format!(
                "{} guest bridges are not served here",
                ep["transport"]
            ));
        }
        if !self.bridges.contains_key(&name) {
            let w = connect(ep["port"].as_u64().unwrap_or(0) as u16)?;
            self.bridges
                .insert(name.clone(), (BufReader::new(w.try_clone().unwrap()), w));
        }
        let mut msg = send.clone();
        msg.as_object_mut().unwrap().remove("to");
        let (mut data, _) = encode(&msg)?;
        data.push(b'\n');
        let (reader, writer) = self.bridges.get_mut(&name).unwrap();
        writer
            .write_all(&data)
            .map_err(|e| Fail::Failure(format!("the guest bridge: {e}")))?;
        let dir = version_dir();
        for e in expect {
            let Some(m) = e.get("response") else {
                return fail("a step sent over a guest bridge expects responses only");
            };
            let line = read_line(reader)?;
            let resp = check_response(&line, GUEST_TOKEN)?;
            if let Some(why) = matches(m, Some(&resp), &dir, "$") {
                return fail(format!("guest response {}: {why}", show(Some(&resp))));
            }
        }
        Ok(())
    }

    fn rpc(&mut self, id: i64, method: &str, params: Value) -> Res<Value> {
        let line =
            serde_json::to_vec(&json!({"id": id, "method": method, "params": params})).unwrap();
        self.writer
            .write_all(&line)
            .and_then(|()| self.writer.write_all(b"\n"))
            .map_err(|e| Fail::Failure(e.to_string()))?;
        loop {
            let raw = read_line(&mut self.reader)?;
            let (is_event, msg) = check_line(&raw, &self.target)?;
            if is_event {
                self.backlog.push(msg);
            } else if msg["id"] == json!(id) {
                return Ok(msg);
            }
        }
    }
}

// ----- probes of the endpoints the emulator hands out ---------------------------------------------------------------

fn probe(check: &str, ep: &Value) -> Res<()> {
    match check {
        "rfb-auth" => probe_rfb(ep, false),
        "rfb-wrong-password" => probe_rfb(ep, true),
        "frames-jpeg" | "frames-h264" | "frames-unauthorized" | "frames-bad-encoding" => {
            probe_frames(check, ep)
        }
        other => fail(format!("unknown probe {other}")),
    }
}

/// The WebSocket client of the frames probes: opens `url` plus `query` with `token` as the bearer (or none), and says
/// what the upgrade came to.
fn ws_open(
    ep: &Value,
    query: &str,
    token: Option<&str>,
) -> Result<tungstenite::WebSocket<TcpStream>, tungstenite::Error> {
    use tungstenite::client::IntoClientRequest;
    let url = ep["url"].as_str().unwrap_or("");
    let mut req = format!("{url}{query}").into_client_request()?;
    if let Some(t) = token {
        req.headers_mut()
            .insert("authorization", format!("Bearer {t}").parse().unwrap());
    }
    let port = url
        .strip_prefix("ws://127.0.0.1:")
        .and_then(|r| r.split('/').next())
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(0);
    let stream = TcpStream::connect(("127.0.0.1", port)).map_err(tungstenite::Error::Io)?;
    stream
        .set_read_timeout(Some(READ_TIMEOUT))
        .map_err(tungstenite::Error::Io)?;
    tungstenite::client(req, stream)
        .map(|(ws, _)| ws)
        .map_err(|e| match e {
            tungstenite::HandshakeError::Failure(e) => e,
            tungstenite::HandshakeError::Interrupted(_) => tungstenite::Error::ConnectionClosed,
        })
}

fn refused_with(
    r: Result<tungstenite::WebSocket<TcpStream>, tungstenite::Error>,
    status: u16,
) -> Res<()> {
    match r {
        Err(tungstenite::Error::Http(resp)) if resp.status().as_u16() == status => Ok(()),
        Err(tungstenite::Error::Http(resp)) => fail(format!(
            "the upgrade was refused with HTTP {}, not {status}",
            resp.status()
        )),
        Err(e) => fail(format!("the upgrade failed without an HTTP answer: {e}")),
        Ok(_) => fail(format!(
            "the upgrade succeeded; it must be refused with {status}"
        )),
    }
}

/// The width and height a JPEG picture says it has (its start-of-frame marker).
fn jpeg_size(b: &[u8]) -> Option<(u64, u64)> {
    if b.len() < 4 || b[..2] != [0xff, 0xd8] {
        return None;
    }
    let mut i = 2;
    while i + 9 < b.len() {
        if b[i] != 0xff {
            return None;
        }
        let marker = b[i + 1];
        if (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker) {
            let h = u64::from(u16::from_be_bytes([b[i + 5], b[i + 6]]));
            let w = u64::from(u16::from_be_bytes([b[i + 7], b[i + 8]]));
            return Some((w, h));
        }
        i += 2 + usize::from(u16::from_be_bytes([b[i + 2], b[i + 3]]));
    }
    None
}

fn probe_frames(check: &str, ep: &Value) -> Res<()> {
    if ep["kind"] != "frames"
        || !ep["url"]
            .as_str()
            .is_some_and(|u| u.starts_with("ws://127.0.0.1:"))
    {
        return fail(format!(
            "not a frames endpoint on 127.0.0.1: {}",
            show(Some(ep))
        ));
    }
    let token = ep["token"].as_str().unwrap_or("");
    let encodings = ep["encodings"].as_array().cloned().unwrap_or_default();
    let offers = |e: &str| encodings.iter().any(|x| x == e);
    match check {
        "frames-unauthorized" => {
            refused_with(ws_open(ep, "", None), 401)?;
            refused_with(ws_open(ep, "", Some("not-the-token")), 401)
        }
        "frames-bad-encoding" => refused_with(ws_open(ep, "?encoding=gif", Some(token)), 400),
        "frames-h264" => {
            if !offers("h264") {
                return skip("the frames endpoint does not offer h264");
            }
            fail("this runner does not play h264 endpoints")
        }
        _ => {
            if !offers("jpeg") {
                return fail("the frames endpoint does not offer jpeg");
            }
            let mut ws = ws_open(ep, "?encoding=jpeg", Some(token))
                .map_err(|e| Fail::Failure(format!("the frames socket did not open: {e}")))?;
            let head = match ws.read() {
                Ok(tungstenite::Message::Text(t)) => serde_json::from_str::<Value>(t.as_str())
                    .map_err(|e| Fail::Failure(format!("the header is not JSON: {e}")))?,
                other => return fail(format!("the first message is not a text header: {other:?}")),
            };
            let want = json!({
                "type": "header", "encoding": "jpeg", "mime": "image/jpeg",
                "width": ep["width"], "height": ep["height"],
            });
            if head != want {
                return fail(format!("the header is {head}, not {want}"));
            }
            match ws.read() {
                Ok(tungstenite::Message::Binary(b)) => match jpeg_size(&b) {
                    Some((w, h)) if json!(w) == ep["width"] && json!(h) == ep["height"] => Ok(()),
                    Some((w, h)) => fail(format!(
                        "the picture is {w}x{h}, the descriptor says {}x{}",
                        ep["width"], ep["height"]
                    )),
                    None => fail("the first binary message is not a JPEG picture"),
                },
                other => fail(format!(
                    "the second message is not a binary picture: {other:?}"
                )),
            }
        }
    }
}

fn read_exact(s: &mut TcpStream, n: usize) -> Res<Vec<u8>> {
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf)
        .map_err(|_| Fail::Failure(format!("the RFB server did not send {n} more bytes")))?;
    Ok(buf)
}

fn probe_rfb(ep: &Value, wrong: bool) -> Res<()> {
    if ep["kind"] != "rfb" || ep["host"] != "127.0.0.1" {
        return fail(format!(
            "not an RFB endpoint on 127.0.0.1: {}",
            show(Some(ep))
        ));
    }
    let mut s = connect(ep["port"].as_u64().unwrap_or(0) as u16)?;
    let version = read_exact(&mut s, 12)?;
    if !version.starts_with(b"RFB 003.") {
        return fail(format!("not an RFB server: {version:?}"));
    }
    s.write_all(b"RFB 003.008\n").unwrap();
    let n = read_exact(&mut s, 1)?[0] as usize;
    if n == 0 {
        return fail("the RFB server offers no security type");
    }
    let types = read_exact(&mut s, n)?;
    if types.contains(&1) {
        return fail("the RFB server offers security type None");
    }
    if !types.contains(&2) {
        return fail(format!(
            "the RFB server does not offer VNC authentication: {types:?}"
        ));
    }
    s.write_all(&[2]).unwrap();
    let challenge: [u8; 16] = read_exact(&mut s, 16)?.try_into().unwrap();
    let real = ep["password"].as_str().unwrap_or("");
    let password = if wrong {
        if real == "wrong-pw" {
            "other-pw"
        } else {
            "wrong-pw"
        }
    } else {
        real
    };
    s.write_all(&vnc_auth_response(password, &challenge))
        .unwrap();
    let status = u32::from_be_bytes(read_exact(&mut s, 4)?.try_into().unwrap());
    if wrong {
        return if status == 0 {
            fail("the RFB server took a wrong password")
        } else {
            Ok(())
        };
    }
    if status != 0 {
        return fail("the RFB server refused the descriptor's password");
    }
    s.write_all(&[1]).unwrap();
    let size = read_exact(&mut s, 4)?;
    let (w, h) = (
        u16::from_be_bytes([size[0], size[1]]),
        u16::from_be_bytes([size[2], size[3]]),
    );
    if (json!(w), json!(h)) != (ep["width"].clone(), ep["height"].clone()) {
        return fail(format!(
            "the RFB screen is {w}x{h}, the descriptor says {}x{}",
            ep["width"], ep["height"]
        ));
    }
    Ok(())
}

// ----- running a vector ---------------------------------------------------------------------------------------------

fn hello_step() -> Value {
    json!({
        "send": {"request": {"id": 0, "method": "hello", "params": {"protocol": PROTOCOL, "token": "{{token}}"}}},
        "expect": [{"response": {"id": 0, "result": {"capabilities": {"$type": "array"}}}}],
    })
}

fn probe_hello(target: &Target) -> Res<Value> {
    let mut s = Session::open(target, HashMap::new())?;
    let resp = s.rpc(
        0,
        "hello",
        json!({"protocol": PROTOCOL, "token": target.token}),
    )?;
    match resp.get("result") {
        Some(r) => Ok(r.clone()),
        None => fail(format!("the probe hello failed: {}", show(Some(&resp)))),
    }
}

/// Why a vector's `requires` does not hold for this emulator.
fn unmet(requires: &Value, hello: &Value, vars: &HashMap<String, Value>) -> Option<String> {
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut caps = strings(&hello["capabilities"]);
    caps.extend(ALWAYS.iter().map(|s| s.to_string()));
    let screens = strings(&hello["screens"]);
    let missing = |want: Vec<String>, have: &[String]| {
        want.into_iter()
            .filter(|w| !have.contains(w))
            .collect::<Vec<_>>()
    };
    let present = |want: Vec<String>, have: &[String]| {
        want.into_iter()
            .filter(|w| have.contains(w))
            .collect::<Vec<_>>()
    };
    let var_names: Vec<String> = vars.keys().cloned().collect();
    let checks = [
        (
            missing(strings(&requires["capabilities"]), &caps),
            "capabilities not listed",
        ),
        (
            present(strings(&requires["capabilities_absent"]), &caps),
            "capabilities listed",
        ),
        (
            missing(strings(&requires["screens"]), &screens),
            "screens not served",
        ),
        (
            present(strings(&requires["screens_absent"]), &screens),
            "screens served",
        ),
        (
            missing(strings(&requires["variables"]), &var_names),
            "variables that do not apply",
        ),
    ];
    let whys: Vec<String> = checks
        .into_iter()
        .filter(|(names, _)| !names.is_empty())
        .map(|(names, what)| format!("{what}: {names:?}"))
        .collect();
    (!whys.is_empty()).then(|| whys.join("; "))
}

/// Stops (forced) and deletes the vector's devices, whatever state they were left in. Answers are not checked.
fn cleanup(target: &Target, devices: &[String]) {
    let Ok(mut s) = Session::open(target, HashMap::new()) else {
        return;
    };
    if s.rpc(
        1,
        "hello",
        json!({"protocol": PROTOCOL, "token": target.token}),
    )
    .is_err()
    {
        return;
    }
    let mut rid = 2;
    for dev in devices {
        for _ in 0..200 {
            rid += 1;
            let Ok(listed) = s.rpc(rid, "list", json!({})) else {
                return;
            };
            let rec = listed["result"]["devices"]
                .as_array()
                .and_then(|a| a.iter().find(|d| d["id"] == json!(dev)))
                .cloned();
            let Some(rec) = rec else { break };
            rid += 1;
            let state = rec["state"].as_str().unwrap_or("");
            let sent = match state {
                "stopped" | "error" => s.rpc(rid, "delete", json!({"device": dev})),
                "starting" | "running" | "stopping" => {
                    let r = s.rpc(rid, "stop", json!({"device": dev, "force": true}));
                    std::thread::sleep(Duration::from_millis(50));
                    r
                }
                _ => {
                    std::thread::sleep(Duration::from_millis(50));
                    Ok(Value::Null)
                }
            };
            if sent.is_err() {
                return;
            }
        }
    }
}

fn run_vector(vector: &Vector, target: &Target) -> Res<()> {
    let hello = probe_hello(target)?;
    let vars = variables(&hello, target);
    if let Some(why) = unmet(&vector.data["requires"], &hello, &vars) {
        return skip(format!("{}: {why}", vector.name()));
    }
    let devices = [
        vars["device"].as_str().unwrap().to_string(),
        vars["device2"].as_str().unwrap().to_string(),
    ];
    let result = (|| {
        let mut s = Session::open(target, vars)?;
        let mut steps: Vec<(String, Value)> = vector.data["steps"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, st)| (format!("step {i}"), st.clone()))
            .collect();
        if vector.data["preamble"].as_str().unwrap_or("hello") == "hello" {
            steps.insert(0, ("the preamble's hello".into(), hello_step()));
        }
        for (label, step) in steps {
            match s.step(&step) {
                Ok(()) => {}
                Err(Fail::Failure(e)) => return fail(format!("{label}: {e}")),
                Err(skipped) => return Err(skipped),
            }
        }
        Ok(())
    })();
    cleanup(target, &devices);
    result
}
