//! Getting macOS onto a device: everything MAC-E3 adds to the QEMU backend.
//!
//! | Module | What |
//! | --- | --- |
//! | [`osk`] | The OSK key: validated, kept in the OS keychain |
//! | [`smbios`] | A synthetic Mac identity per device (model, serial, MLB, ROM, UUID) |
//! | [`opencore`] | The pinned OpenCore release and kexts, `config.plist`, the OpenCore disk |
//! | [`recovery`] | macOS recovery images from Apple's servers, verified |
//! | [`fetch`] | The resumable, hash-checked downloads both use |
//! | [`provision`] | The disk that carries the guest agent and token into the guest |
//! | [`setup`] | The device's setup phase (`required`, `in_progress`, `done`) and how it is detected |
//! | [`diskimage`] | GPT + FAT32 images, written without mounting anything |
//!
//! The steps for a person are in `docs/macos-setup.md`.

pub mod diskimage;
pub mod fetch;
pub mod opencore;
pub mod osk;
pub mod provision;
pub mod recovery;
pub mod secret;
pub mod setup;
pub mod smbios;

use std::path::PathBuf;
use std::sync::Arc;

use self::fetch::ProgressSink;
use self::opencore::Manifest;
use self::osk::{KeyringOskStore, OskStore};

/// Where the guest agent package is looked for, besides [`ProvisionConfig::agent_pkg`].
pub const AGENT_PKG_ENV: &str = "MACOS_EMULATOR_AGENT_PKG";
/// Overrides Apple's recovery server (for a mirror or a test).
pub const RECOVERY_URL_ENV: &str = "MACOS_EMULATOR_RECOVERY_URL";
/// A JSON file (the shape of `core/data/assets.json`) that replaces the pinned OpenCore and kext downloads. For a
/// mirror or a test; the sha256 values in it are still checked.
pub const MANIFEST_ENV: &str = "MACOS_EMULATOR_ASSETS_MANIFEST";
/// The RSA modulus (hex) that recovery chunklists are checked against instead of Apple's, with exponent 65537. For a
/// test's fake Apple server; unset in normal use.
pub const RECOVERY_KEY_ENV: &str = "MACOS_EMULATOR_RECOVERY_KEY_N";
/// The OSK key, for headless mode, which cannot ask (the `devicelab-emu/1` protocol has no field for it). It is read
/// from the environment of the emulator's own process, kept in memory, never logged or written to disk. The
/// window asks the person once and keeps the key in the OS keychain instead.
pub const OSK_ENV: &str = "MACOS_EMULATOR_OSK";
/// `0` leaves the kexts (Lilu, RestrictEvents) out of OpenCore's config.
pub const KEXTS_ENV: &str = "MACOS_EMULATOR_OC_KEXTS";

/// Everything the QEMU backend needs to get macOS onto a device.
#[derive(Clone, Debug)]
pub struct ProvisionConfig {
    /// Where downloads are kept (OpenCore, kexts, recovery images). `None`: `<data dir>/cache`, found from the
    /// device's directory.
    pub cache_dir: Option<PathBuf>,
    /// The pinned OpenCore release and kexts.
    pub manifest: Manifest,
    /// Apple's recovery server.
    pub recovery_url: String,
    /// Checks chunklist signatures against this key instead of Apple's (a fake server in tests).
    pub recovery_key: Option<num_bigint::BigUint>,
    /// Where the OSK key lives.
    pub osk: Arc<dyn OskStore>,
    /// The guest agent's `.pkg`, to put on the provisioning disk.
    pub agent_pkg: Option<PathBuf>,
    /// Load Lilu and RestrictEvents in OpenCore.
    pub kexts: bool,
    /// Receives download progress.
    pub progress: Option<ProgressSink>,
}

impl Default for ProvisionConfig {
    fn default() -> Self {
        ProvisionConfig {
            cache_dir: None,
            manifest: Manifest::pinned(),
            recovery_url: recovery::DEFAULT_BASE_URL.to_string(),
            recovery_key: None,
            osk: Arc::new(KeyringOskStore::new()),
            agent_pkg: None,
            kexts: true,
            progress: None,
        }
    }
}

impl ProvisionConfig {
    /// The defaults, with the environment variables applied.
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let mut cfg = ProvisionConfig {
            agent_pkg: var(AGENT_PKG_ENV).map(PathBuf::from),
            ..ProvisionConfig::default()
        };
        if let Some(url) = var(RECOVERY_URL_ENV).and_then(|v| v.into_string().ok()) {
            cfg.recovery_url = url;
        }
        if let Some(path) = var(MANIFEST_ENV) {
            match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|t| serde_json::from_str::<Manifest>(&t).map_err(|e| e.to_string()))
            {
                Ok(m) => cfg.manifest = m,
                Err(e) => eprintln!("macos-emulator: ignoring {MANIFEST_ENV}: {e}"),
            }
        }
        if let Some(n) = var(RECOVERY_KEY_ENV).and_then(|v| v.into_string().ok()) {
            match num_bigint::BigUint::parse_bytes(n.trim().as_bytes(), 16) {
                Some(n) => cfg.recovery_key = Some(n),
                None => eprintln!("macos-emulator: ignoring {RECOVERY_KEY_ENV}: not hexadecimal"),
            }
        }
        if let Some(key) = var(OSK_ENV).and_then(|v| v.into_string().ok()) {
            // The message never holds the key.
            match osk::validate_osk(&key) {
                Ok(()) => cfg.osk = Arc::new(osk::MemoryOskStore::with(secret::Secret::new(key))),
                Err(_) => eprintln!("macos-emulator: ignoring {OSK_ENV}: not a valid OSK key"),
            }
        }
        if var(KEXTS_ENV).is_some_and(|v| v == "0") {
            cfg.kexts = false;
        }
        cfg
    }
}
