//! OpenCore: the boot loader that makes a QEMU machine look like a Mac to macOS.
//!
//! macOS under QEMU boots from UEFI into OpenCore, which loads the Apple-specific drivers, injects the SMBIOS
//! identity ([`Smbios`](super::smbios::Smbios)) and starts macOS's own boot loader. The emulator gives each device a
//! small **OpenCore disk** (an EFI system partition holding OpenCore and its `config.plist`), as a qcow2 file.
//!
//! ## What is pinned, and how
//!
//! `data/assets.json` pins by URL and SHA-256 the OpenCore release and the kexts it loads (Lilu and RestrictEvents,
//! BSD-3-Clause, from acidanthera). They are downloaded on first use into the cache directory and checked against
//! the pinned hash; nothing from them is committed. The `config.plist` **template is the pinned release's own
//! `Docs/Sample.plist`**, so its schema always matches the pinned OpenCore. [`render_config`] applies the edits
//! listed below to it, the same way every time.
//!
//! ## The `config.plist` edits (all of them)
//!
//! - `ACPI`, `DeviceProperties`, `Misc/Tools`, `Misc/Entries`: emptied (QEMU's firmware needs no patches).
//! - `Booter/Quirks`: the set for a recent UEFI firmware (OVMF): `AvoidRuntimeDefrag`, `EnableSafeModeSlide`,
//!   `ProvideCustomSlide`, `RebuildAppleMemoryMap`, `SetupVirtualMap` and `SyncRuntimePermissions` on,
//!   `EnableWriteUnprotector` off.
//! - `Kernel/Add`: the pinned kexts. `Kernel/Quirks`: `AppleCpuPmCfgLock` and `AppleXcpmCfgLock` (a virtual CPU's
//!   power-management MSRs cannot be written), `PanicNoKextDump`, `PowerTimeoutKernelPanic` and
//!   `ProvideCurrentCpuInfo` (macOS reads the CPU and TSC frequency from OpenCore, not from MSRs).
//! - `Misc/Boot`: the built-in text picker, shown for 5 seconds, auxiliary entries (the recovery installer) visible.
//!   `Misc/Security`: `SecureBootModel` `Disabled`, `Vault` `Optional`, `ScanPolicy` 0, `DmgLoading` `Any`,
//!   `AllowSetDefault`. `Misc/Debug`: the watchdog off.
//! - `NVRAM`: `boot-args` `-v keepsyms=1 debug=0x100`, plus `revpatch=sbvmm` when the kexts are on; SIP on
//!   (`csr-active-config` 0).
//! - `PlatformInfo`: `Automatic`, `Generic` with the device's model, serial, MLB, ROM and UUID; every update flag on.
//! - `UEFI`: the drivers `OpenRuntime.efi` and `OpenHfsPlus.efi` (the recovery volume is HFS+); APFS jumpstart on
//!   with no version floor; console output at the device's display size (`WxH@32`).
//!
//! The result is checked in the `real_assets` test with the release's own `ocvalidate`.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use plist::{Dictionary, Value};
use serde::Deserialize;

use super::diskimage::{self, PartitionType};
use super::fetch::{self, ProgressSink, Request};
use super::smbios::Smbios;
use crate::backend::qemu::img::QemuImg;
use crate::error::{Error, Result};

const MANIFEST_JSON: &str = include_str!("../../data/assets.json");

/// One pinned download.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Asset {
    pub name: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub license: String,
    /// For kexts: the bundle's folder name inside the archive.
    #[serde(default)]
    pub bundle: String,
    #[serde(default)]
    pub comment: String,
}

impl Asset {
    fn label(&self) -> String {
        format!("{} {}", self.name, self.version)
    }

    fn file_name(&self) -> String {
        format!("{}-{}.zip", self.name, self.version)
    }
}

/// The pinned OpenCore release and kexts.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    pub opencore: Asset,
    pub kexts: Vec<Asset>,
}

impl Manifest {
    /// The manifest this build pins.
    pub fn pinned() -> Manifest {
        serde_json::from_str(MANIFEST_JSON).expect("data/assets.json is valid")
    }
}

/// The downloaded archives.
#[derive(Clone, Debug)]
pub struct Archives {
    pub opencore: PathBuf,
    pub kexts: Vec<(Asset, PathBuf)>,
}

/// Downloads (or finds, checking the pinned SHA-256) the archives of `manifest` into `cache`. Kexts are fetched
/// only when `with_kexts`.
pub fn fetch_archives(
    manifest: &Manifest,
    cache: &Path,
    with_kexts: bool,
    progress: Option<&ProgressSink>,
) -> Result<Archives> {
    let agent = fetch::agent();
    let get = |a: &Asset| -> Result<PathBuf> {
        let dest = cache.join("opencore").join(a.file_name());
        let req = Request::new(a.label(), &a.url).sha256(&a.sha256);
        fetch::fetch(&agent, &req, &dest, "download", progress)?;
        Ok(dest)
    };
    let opencore = get(&manifest.opencore)?;
    let mut kexts = Vec::new();
    if with_kexts {
        for k in &manifest.kexts {
            kexts.push((k.clone(), get(k)?));
        }
    }
    Ok(Archives { opencore, kexts })
}

fn zip_err(path: &Path, e: zip::result::ZipError) -> Error {
    Error::Provision(format!("{}: {e}", path.display()))
}

fn read_entry(archive: &mut zip::ZipArchive<fs::File>, name: &str, zip: &Path) -> Result<Vec<u8>> {
    let mut f = archive
        .by_name(name)
        .map_err(|e| Error::Provision(format!("{} has no {name}: {e}", zip.display())))?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).map_err(|e| Error::io(zip, e))?;
    Ok(bytes)
}

fn open_zip(path: &Path) -> Result<zip::ZipArchive<fs::File>> {
    let f = fs::File::open(path).map_err(|e| Error::io(path, e))?;
    zip::ZipArchive::new(f).map_err(|e| zip_err(path, e))
}

/// The drivers loaded, in order.
pub const DRIVERS: &[&str] = &["OpenRuntime.efi", "OpenHfsPlus.efi"];

const BOOT_ARGS: &str = "-v keepsyms=1 debug=0x100";

fn dict<'a>(v: &'a mut Value, what: &str) -> Result<&'a mut Dictionary> {
    v.as_dictionary_mut()
        .ok_or_else(|| Error::Provision(format!("Sample.plist: {what} is not a dictionary")))
}

/// Walks `a/b/c` through dictionaries; every step must exist (a changed schema is an error, not a silent skip).
fn at<'a>(root: &'a mut Dictionary, path: &str) -> Result<&'a mut Value> {
    let mut parts = path.split('/');
    let first = parts.next().unwrap_or_default();
    let mut cur = root
        .get_mut(first)
        .ok_or_else(|| Error::Provision(format!("Sample.plist has no {first}")))?;
    let mut walked = first.to_string();
    for part in parts {
        walked = format!("{walked}/{part}");
        cur = dict(cur, &walked)?
            .get_mut(part)
            .ok_or_else(|| Error::Provision(format!("Sample.plist has no {walked}")))?;
    }
    Ok(cur)
}

fn set(root: &mut Dictionary, path: &str, value: impl Into<Value>) -> Result<()> {
    *at(root, path)? = value.into();
    Ok(())
}

fn int(n: i64) -> Value {
    Value::Integer(n.into())
}

/// A copy of the sample's first driver entry with a new path, so the entry has exactly the schema the release has.
fn driver_entry(template: &Dictionary, path: &str) -> Value {
    let mut d = template.clone();
    d.insert("Path".into(), path.into());
    d.insert("Enabled".into(), true.into());
    d.insert("Comment".into(), "macOS Emulator".into());
    d.insert("LoadEarly".into(), false.into());
    d.insert("Arguments".into(), "".into());
    Value::Dictionary(d)
}

/// A copy of the sample's first kext entry for one of the pinned kexts.
fn kext_entry(template: &Dictionary, kext: &Asset, executable: &str) -> Value {
    let mut d = template.clone();
    d.insert("Arch".into(), "x86_64".into());
    d.insert("BundlePath".into(), kext.bundle.clone().into());
    d.insert("Comment".into(), kext.comment.clone().into());
    d.insert("Enabled".into(), true.into());
    d.insert("ExecutablePath".into(), executable.into());
    d.insert("MaxKernel".into(), "".into());
    d.insert("MinKernel".into(), "19.0.0".into());
    d.insert("PlistPath".into(), "Contents/Info.plist".into());
    Value::Dictionary(d)
}

/// Turns the pinned release's `Sample.plist` into the device's `config.plist` (XML bytes). See the module
/// documentation for every edit made. `kexts` are the pinned kexts to load (empty: none).
pub fn render_config(
    sample: &[u8],
    smbios: &Smbios,
    kexts: &[(Asset, String)],
    display: (u32, u32),
) -> Result<Vec<u8>> {
    smbios.validate()?;
    let mut value = Value::from_reader(std::io::Cursor::new(sample))
        .map_err(|e| Error::Provision(format!("Sample.plist: {e}")))?;
    let root = dict(&mut value, "the file")?;
    // The sample's own `#WARNING` comments are keys that start with `#`; OpenCore ignores them, ocvalidate too.
    let comment_keys: Vec<String> = root
        .keys()
        .filter(|k| k.starts_with('#'))
        .cloned()
        .collect();
    for k in comment_keys {
        root.remove(&k);
    }
    let empty = || Value::Array(Vec::new());

    for path in [
        "ACPI/Add",
        "ACPI/Delete",
        "ACPI/Patch",
        "Booter/MmioWhitelist",
        "Booter/Patch",
        "DeviceProperties/Add",
        "DeviceProperties/Delete",
        "Kernel/Block",
        "Kernel/Force",
        "Kernel/Patch",
        "Misc/Entries",
        "Misc/Tools",
        "UEFI/ReservedMemory",
    ] {
        let v = at(root, path)?;
        match v {
            Value::Array(_) => *v = empty(),
            Value::Dictionary(_) => *v = Value::Dictionary(Dictionary::new()),
            _ => {
                return Err(Error::Provision(format!(
                    "Sample.plist: {path} has an unexpected type"
                )))
            }
        }
    }
    for (k, v) in [
        ("AvoidRuntimeDefrag", true),
        ("EnableSafeModeSlide", true),
        ("EnableWriteUnprotector", false),
        ("ProvideCustomSlide", true),
        ("RebuildAppleMemoryMap", true),
        ("SetupVirtualMap", true),
        ("SyncRuntimePermissions", true),
    ] {
        set(root, &format!("Booter/Quirks/{k}"), v)?;
    }

    // Kernel: the kexts and the CPU quirks.
    let template = at(root, "Kernel/Add")?
        .as_array()
        .and_then(|a| a.first())
        .and_then(Value::as_dictionary)
        .cloned()
        .ok_or_else(|| Error::Provision("Sample.plist: Kernel/Add has no entry to copy".into()))?;
    let entries: Vec<Value> = kexts
        .iter()
        .map(|(k, exe)| kext_entry(&template, k, exe))
        .collect();
    set(root, "Kernel/Add", Value::Array(entries))?;
    for k in [
        "AppleCpuPmCfgLock",
        "AppleXcpmCfgLock",
        "PanicNoKextDump",
        "PowerTimeoutKernelPanic",
        "ProvideCurrentCpuInfo",
    ] {
        set(root, &format!("Kernel/Quirks/{k}"), true)?;
    }

    // Misc.
    set(root, "Misc/Boot/PickerMode", "Builtin")?;
    set(root, "Misc/Boot/ShowPicker", true)?;
    set(root, "Misc/Boot/HideAuxiliary", false)?;
    set(root, "Misc/Boot/Timeout", int(5))?;
    set(root, "Misc/Security/SecureBootModel", "Disabled")?;
    set(root, "Misc/Security/Vault", "Optional")?;
    set(root, "Misc/Security/ScanPolicy", int(0))?;
    set(root, "Misc/Security/DmgLoading", "Any")?;
    set(root, "Misc/Security/AllowSetDefault", true)?;
    set(root, "Misc/Debug/DisableWatchDog", true)?;

    // NVRAM: only the Apple boot variables, in the sample's own GUID dictionary.
    const APPLE_BOOT: &str = "7C436110-AB2A-4BBB-A880-FE41995C9F82";
    let mut args = BOOT_ARGS.to_string();
    if !kexts.is_empty() {
        args.push_str(" revpatch=sbvmm");
    }
    let mut boot = Dictionary::new();
    boot.insert("boot-args".into(), args.into());
    boot.insert("csr-active-config".into(), Value::Data(vec![0, 0, 0, 0]));
    boot.insert("prev-lang:kbd".into(), Value::Data(b"en-US:0".to_vec()));
    boot.insert("run-efi-updater".into(), "No".into());
    let mut add = Dictionary::new();
    add.insert(APPLE_BOOT.into(), Value::Dictionary(boot));
    set(root, "NVRAM/Add", Value::Dictionary(add))?;
    set(
        root,
        "NVRAM/Delete",
        Value::Dictionary({
            let mut d = Dictionary::new();
            d.insert(APPLE_BOOT.into(), Value::Array(vec!["boot-args".into()]));
            d
        }),
    )?;
    set(root, "NVRAM/WriteFlash", true)?;

    // PlatformInfo.
    set(root, "PlatformInfo/Automatic", true)?;
    set(root, "PlatformInfo/UpdateDataHub", true)?;
    set(root, "PlatformInfo/UpdateNVRAM", true)?;
    set(root, "PlatformInfo/UpdateSMBIOS", true)?;
    set(root, "PlatformInfo/UpdateSMBIOSMode", "Create")?;
    set(
        root,
        "PlatformInfo/Generic/SystemProductName",
        smbios.model.as_str(),
    )?;
    set(
        root,
        "PlatformInfo/Generic/SystemSerialNumber",
        smbios.serial.as_str(),
    )?;
    set(root, "PlatformInfo/Generic/MLB", smbios.mlb.as_str())?;
    set(
        root,
        "PlatformInfo/Generic/ROM",
        Value::Data(smbios.rom.to_vec()),
    )?;
    set(
        root,
        "PlatformInfo/Generic/SystemUUID",
        smbios.uuid.as_str(),
    )?;
    set(root, "PlatformInfo/Generic/SpoofVendor", true)?;

    // UEFI.
    let driver_template = at(root, "UEFI/Drivers")?
        .as_array()
        .and_then(|a| a.first())
        .and_then(Value::as_dictionary)
        .cloned()
        .ok_or_else(|| {
            Error::Provision("Sample.plist: UEFI/Drivers has no entry to copy".into())
        })?;
    let drivers: Vec<Value> = DRIVERS
        .iter()
        .map(|d| driver_entry(&driver_template, d))
        .collect();
    set(root, "UEFI/Drivers", Value::Array(drivers))?;
    set(root, "UEFI/ConnectDrivers", true)?;
    set(root, "UEFI/APFS/EnableJumpstart", true)?;
    set(root, "UEFI/APFS/MinDate", int(-1))?;
    set(root, "UEFI/APFS/MinVersion", int(-1))?;
    // The device's own display size, not "Max": the guest would otherwise come up at the largest mode the firmware
    // offers (2560x1600) whatever the person chose.
    set(
        root,
        "UEFI/Output/Resolution",
        format!("{}x{}@32", display.0, display.1),
    )?;

    let mut out = Vec::new();
    value
        .to_writer_xml(&mut out)
        .map_err(|e| Error::Provision(format!("config.plist: {e}")))?;
    Ok(out)
}

/// Everything that goes on the OpenCore disk, as `(path, bytes)` pairs.
pub fn disk_files(
    archives: &Archives,
    smbios: &Smbios,
    display: (u32, u32),
) -> Result<Vec<(String, Vec<u8>)>> {
    let mut oc = open_zip(&archives.opencore)?;
    let z = &archives.opencore;
    let mut files = vec![
        (
            "EFI/BOOT/BOOTx64.efi".to_string(),
            read_entry(&mut oc, "X64/EFI/BOOT/BOOTx64.efi", z)?,
        ),
        (
            "EFI/OC/OpenCore.efi".to_string(),
            read_entry(&mut oc, "X64/EFI/OC/OpenCore.efi", z)?,
        ),
    ];
    for d in DRIVERS {
        files.push((
            format!("EFI/OC/Drivers/{d}"),
            read_entry(&mut oc, &format!("X64/EFI/OC/Drivers/{d}"), z)?,
        ));
    }
    let sample = read_entry(&mut oc, "Docs/Sample.plist", z)?;
    let mut loaded = Vec::new();
    for (kext, zip_path) in &archives.kexts {
        let mut a = open_zip(zip_path)?;
        let prefix = format!("{}/", kext.bundle);
        let names: Vec<String> = a
            .file_names()
            .filter(|n| n.starts_with(&prefix) && !n.ends_with('/'))
            .map(str::to_string)
            .collect();
        let mut executable = None;
        for n in names {
            if n.contains("/MacOS/") {
                executable = Some(n[prefix.len()..].to_string());
            }
            files.push((
                format!("EFI/OC/Kexts/{n}"),
                read_entry(&mut a, &n, zip_path)?,
            ));
        }
        let executable = executable
            .ok_or_else(|| Error::Provision(format!("{} has no executable", kext.label())))?;
        loaded.push((kext.clone(), executable));
    }
    files.push((
        "EFI/OC/config.plist".into(),
        render_config(&sample, smbios, &loaded, display)?,
    ));
    Ok(files)
}

/// The size of the OpenCore disk image.
pub const DISK_BYTES: u64 = 64 << 20;

/// Builds the OpenCore disk for one device as a qcow2 file at `out`.
pub fn build_disk(
    archives: &Archives,
    smbios: &Smbios,
    display: (u32, u32),
    img: &QemuImg,
    out: &Path,
) -> Result<()> {
    let files = disk_files(archives, smbios, display)?;
    let raw = out.with_extension("raw.tmp");
    let built = diskimage::write_fat_image(
        &raw,
        DISK_BYTES,
        PartitionType::EfiSystem,
        "OPENCORE",
        |root| {
            for dir in ["EFI/OC/ACPI", "EFI/OC/Tools", "EFI/OC/Resources"] {
                diskimage::mkdir_all(root, dir)?;
            }
            for (path, bytes) in &files {
                diskimage::write_file(root, path, bytes)?;
            }
            Ok(())
        },
    );
    let result = built.and_then(|()| {
        if out.exists() {
            fs::remove_file(out).map_err(|e| Error::io(out, e))?;
        }
        img.convert_raw_to_qcow2(&raw, out)
    });
    let _ = fs::remove_file(&raw);
    result
}

/// A stand-in for `Docs/Sample.plist` with the keys [`render_config`] edits and the sample's shapes, for tests (the
/// real one is 58 KB and lives in the pinned release).
#[doc(hidden)]
pub fn test_sample_plist() -> Vec<u8> {
    {
        let mut root = Dictionary::new();
        root.insert("#WARNING - 1".into(), "comment".into());
        let arr = || Value::Array(vec![Value::Dictionary(Dictionary::new())]);
        let d = |pairs: &[(&str, Value)]| {
            let mut d = Dictionary::new();
            for (k, v) in pairs {
                d.insert((*k).into(), v.clone());
            }
            Value::Dictionary(d)
        };
        let f = Value::Boolean(false);
        root.insert(
            "ACPI".into(),
            d(&[("Add", arr()), ("Delete", arr()), ("Patch", arr())]),
        );
        root.insert(
            "Booter".into(),
            d(&[
                ("MmioWhitelist", arr()),
                ("Patch", arr()),
                (
                    "Quirks",
                    d(&[
                        ("AvoidRuntimeDefrag", f.clone()),
                        ("EnableSafeModeSlide", f.clone()),
                        ("EnableWriteUnprotector", Value::Boolean(true)),
                        ("ProvideCustomSlide", f.clone()),
                        ("RebuildAppleMemoryMap", f.clone()),
                        ("SetupVirtualMap", f.clone()),
                        ("SyncRuntimePermissions", f.clone()),
                    ]),
                ),
            ]),
        );
        root.insert(
            "DeviceProperties".into(),
            d(&[("Add", d(&[])), ("Delete", d(&[]))]),
        );
        root.insert(
            "Kernel".into(),
            d(&[
                (
                    "Add",
                    Value::Array(vec![d(&[
                        ("Arch", "Any".into()),
                        ("BundlePath", "Old.kext".into()),
                        ("Comment", "".into()),
                        ("Enabled", f.clone()),
                        ("ExecutablePath", "".into()),
                        ("MaxKernel", "".into()),
                        ("MinKernel", "".into()),
                        ("PlistPath", "".into()),
                    ])]),
                ),
                ("Block", arr()),
                ("Force", arr()),
                ("Patch", arr()),
                (
                    "Quirks",
                    d(&[
                        ("AppleCpuPmCfgLock", f.clone()),
                        ("AppleXcpmCfgLock", f.clone()),
                        ("PanicNoKextDump", f.clone()),
                        ("PowerTimeoutKernelPanic", f.clone()),
                        ("ProvideCurrentCpuInfo", f.clone()),
                    ]),
                ),
            ]),
        );
        root.insert(
            "Misc".into(),
            d(&[
                ("Entries", arr()),
                ("Tools", arr()),
                (
                    "Boot",
                    d(&[
                        ("PickerMode", "External".into()),
                        ("ShowPicker", f.clone()),
                        ("HideAuxiliary", Value::Boolean(true)),
                        ("Timeout", int(0)),
                    ]),
                ),
                (
                    "Security",
                    d(&[
                        ("SecureBootModel", "Default".into()),
                        ("Vault", "Secure".into()),
                        ("ScanPolicy", int(17760515)),
                        ("DmgLoading", "Signed".into()),
                        ("AllowSetDefault", f.clone()),
                    ]),
                ),
                ("Debug", d(&[("DisableWatchDog", f.clone())])),
            ]),
        );
        root.insert(
            "NVRAM".into(),
            d(&[
                ("Add", d(&[("X", d(&[("a", "b".into())]))])),
                ("Delete", d(&[])),
                ("WriteFlash", f.clone()),
            ]),
        );
        root.insert(
            "PlatformInfo".into(),
            d(&[
                ("Automatic", f.clone()),
                ("UpdateDataHub", f.clone()),
                ("UpdateNVRAM", f.clone()),
                ("UpdateSMBIOS", f.clone()),
                ("UpdateSMBIOSMode", "Custom".into()),
                (
                    "Generic",
                    d(&[
                        ("SystemProductName", "iMac19,1".into()),
                        ("SystemSerialNumber", "W00000000001".into()),
                        ("MLB", "M0000000000000001".into()),
                        ("ROM", Value::Data(vec![0x11, 0x22, 0x33, 0x44, 0x55, 0x66])),
                        ("SystemUUID", "00000000-0000-0000-0000-000000000000".into()),
                        ("SpoofVendor", f.clone()),
                    ]),
                ),
            ]),
        );
        root.insert(
            "UEFI".into(),
            d(&[
                ("ReservedMemory", arr()),
                ("ConnectDrivers", f.clone()),
                (
                    "APFS",
                    d(&[
                        ("EnableJumpstart", f.clone()),
                        ("MinDate", int(0)),
                        ("MinVersion", int(0)),
                    ]),
                ),
                ("Output", d(&[("Resolution", "".into())])),
                (
                    "Drivers",
                    Value::Array(vec![d(&[
                        ("Arguments", "".into()),
                        ("Comment", "".into()),
                        ("Enabled", f.clone()),
                        ("LoadEarly", f.clone()),
                        ("Path", "Old.efi".into()),
                    ])]),
                ),
            ]),
        );
        let mut out = Vec::new();
        Value::Dictionary(root).to_writer_xml(&mut out).unwrap();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::smbios::SeededEntropy;

    #[test]
    fn the_manifest_pins_every_download_by_sha256() {
        let m = Manifest::pinned();
        assert_eq!(m.opencore.name, "OpenCore");
        let all = std::iter::once(&m.opencore).chain(m.kexts.iter());
        for a in all {
            assert!(
                a.url.starts_with("https://github.com/acidanthera/"),
                "{}",
                a.url
            );
            assert!(a.url.contains(&a.version), "{}", a.url);
            assert_eq!(a.sha256.len(), 64, "{}", a.name);
            assert!(a
                .sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
            assert_eq!(a.license, "BSD-3-Clause");
        }
        assert!(m.kexts.iter().any(|k| k.name == "Lilu"));
    }

    fn smbios() -> Smbios {
        Smbios::generate("MacPro7,1", "52:54:00:0f:1e:2d", &mut SeededEntropy(7)).unwrap()
    }

    fn mini_sample() -> Vec<u8> {
        super::test_sample_plist()
    }

    fn lilu() -> (Asset, String) {
        let m = Manifest::pinned();
        (m.kexts[0].clone(), "Contents/MacOS/Lilu".into())
    }

    #[test]
    fn config_plist_carries_the_devices_identity_and_the_edits() {
        let s = smbios();
        let xml = render_config(&mini_sample(), &s, &[lilu()], (1920, 1080)).unwrap();
        assert!(String::from_utf8_lossy(&xml).contains("<string>1920x1080@32</string>"));
        let v = Value::from_reader(std::io::Cursor::new(&xml)).unwrap();
        let root = v.as_dictionary().unwrap();
        assert!(
            !root.keys().any(|k| k.starts_with('#')),
            "comment keys removed"
        );
        let get = |path: &str| -> Value {
            let mut cur = &v;
            for p in path.split('/') {
                cur = cur
                    .as_dictionary()
                    .unwrap()
                    .get(p)
                    .unwrap_or_else(|| panic!("{path}"));
            }
            cur.clone()
        };
        assert_eq!(
            get("PlatformInfo/Generic/SystemProductName").as_string(),
            Some("MacPro7,1")
        );
        assert_eq!(
            get("PlatformInfo/Generic/SystemSerialNumber").as_string(),
            Some(s.serial.as_str())
        );
        assert_eq!(
            get("PlatformInfo/Generic/MLB").as_string(),
            Some(s.mlb.as_str())
        );
        assert_eq!(
            get("PlatformInfo/Generic/SystemUUID").as_string(),
            Some(s.uuid.as_str())
        );
        assert_eq!(get("PlatformInfo/Generic/ROM").as_data(), Some(&s.rom[..]));
        assert_eq!(
            get("PlatformInfo/UpdateSMBIOSMode").as_string(),
            Some("Create")
        );
        assert_eq!(
            get("Misc/Security/SecureBootModel").as_string(),
            Some("Disabled")
        );
        assert_eq!(get("Misc/Security/ScanPolicy").as_signed_integer(), Some(0));
        assert_eq!(
            get("Booter/Quirks/EnableWriteUnprotector").as_boolean(),
            Some(false)
        );
        assert_eq!(
            get("Kernel/Quirks/ProvideCurrentCpuInfo").as_boolean(),
            Some(true)
        );
        assert_eq!(get("UEFI/APFS/MinDate").as_signed_integer(), Some(-1));
        let kexts = get("Kernel/Add");
        let kext = kexts.as_array().unwrap()[0].as_dictionary().unwrap();
        assert_eq!(
            kext.get("BundlePath").unwrap().as_string(),
            Some("Lilu.kext")
        );
        assert_eq!(
            kext.get("ExecutablePath").unwrap().as_string(),
            Some("Contents/MacOS/Lilu")
        );
        let drivers = get("UEFI/Drivers");
        let paths: Vec<&str> = drivers
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                d.as_dictionary()
                    .unwrap()
                    .get("Path")
                    .unwrap()
                    .as_string()
                    .unwrap()
            })
            .collect();
        assert_eq!(paths, DRIVERS);
        let nvram = get("NVRAM/Add/7C436110-AB2A-4BBB-A880-FE41995C9F82/boot-args");
        assert!(nvram.as_string().unwrap().contains("revpatch=sbvmm"));
        assert!(get("ACPI/Add").as_array().unwrap().is_empty());
        // Nothing of the real key or anything else secret is in the file.
        assert!(!String::from_utf8_lossy(&xml).contains("osk"));
    }

    #[test]
    fn without_kexts_nothing_is_loaded_and_no_revpatch() {
        let xml = render_config(&mini_sample(), &smbios(), &[], (1920, 1080)).unwrap();
        let text = String::from_utf8(xml).unwrap();
        assert!(!text.contains("revpatch"));
        assert!(!text.contains("Lilu"));
    }

    #[test]
    fn a_schema_change_is_an_error_not_a_silent_skip() {
        let mut v = Value::from_reader(std::io::Cursor::new(mini_sample())).unwrap();
        v.as_dictionary_mut().unwrap().remove("UEFI");
        let mut bytes = Vec::new();
        v.to_writer_xml(&mut bytes).unwrap();
        let err = render_config(&bytes, &smbios(), &[], (1920, 1080))
            .unwrap_err()
            .to_string();
        assert!(err.contains("UEFI"), "{err}");
    }
}
