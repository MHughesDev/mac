//! What a device is made of: CPUs, memory, disk, display, the macOS image and the Mac model it presents.
//!
//! DeviceLab decides these numbers in headless mode (ADR-0030: DeviceLab owns resource allocation); the backend
//! applies them and reports what it actually got (MAC-E2, MAC-E4).

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::backend::BackendKind;
use crate::error::{Error, Result};

/// The macOS version a new device installs: the last release for Intel Macs, so every backend can run it.
pub const DEFAULT_MACOS: &str = "26";

/// The smallest and largest values [`DeviceSpec::validate`] accepts.
pub mod limits {
    pub const NAME_MAX_CHARS: usize = 64;
    pub const CPUS_MIN: u32 = 1;
    pub const CPUS_MAX: u32 = 64;
    /// macOS does not install with less.
    pub const MEMORY_MIB_MIN: u64 = 2048;
    pub const MEMORY_MIB_MAX: u64 = 512 * 1024;
    /// A macOS install with room for a few apps.
    pub const DISK_GIB_MIN: u64 = 32;
    pub const DISK_GIB_MAX: u64 = 4096;
    pub const DISPLAY_MIN: u32 = 640;
    pub const DISPLAY_MAX: u32 = 8192;
}

/// A device's full description.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSpec {
    /// What the person calls it; shown in the device manager.
    pub name: String,
    /// The Mac model the guest sees.
    pub model: DeviceModel,
    /// Where macOS comes from.
    pub image: ImageRef,
    pub cpus: u32,
    pub memory_mib: u64,
    pub disk_gib: u64,
    pub display: DisplaySpec,
}

impl DeviceSpec {
    /// A spec with the default resources for `backend`: 4 CPUs, 8 GiB of memory, an 80 GiB disk and a 1920x1080
    /// display, installing macOS [`DEFAULT_MACOS`] from recovery.
    pub fn new(name: impl Into<String>, backend: BackendKind) -> Self {
        DeviceSpec {
            name: name.into(),
            model: DeviceModel::default_for(backend),
            image: ImageRef::Recovery {
                version: DEFAULT_MACOS.to_string(),
            },
            cpus: 4,
            memory_mib: 8192,
            disk_gib: 80,
            display: DisplaySpec::default(),
        }
    }

    /// Checks the spec against [`limits`]; the error names the first rule it breaks.
    pub fn validate(&self) -> Result<()> {
        use limits::*;
        let bad = |msg: String| Err(Error::InvalidSpec(msg));
        let name = self.name.trim();
        if name.is_empty() {
            return bad("the name is empty".into());
        }
        if name.chars().count() > NAME_MAX_CHARS {
            return bad(format!(
                "the name is longer than {NAME_MAX_CHARS} characters"
            ));
        }
        if self.model.0.trim().is_empty() {
            return bad("the model is empty".into());
        }
        match &self.image {
            ImageRef::Recovery { version } if version.trim().is_empty() => {
                return bad("the macOS version is empty".into());
            }
            ImageRef::Disk { path } if path.as_os_str().is_empty() => {
                return bad("the disk image path is empty".into());
            }
            _ => {}
        }
        if !(CPUS_MIN..=CPUS_MAX).contains(&self.cpus) {
            return bad(format!("cpus must be {CPUS_MIN} to {CPUS_MAX}"));
        }
        if !(MEMORY_MIB_MIN..=MEMORY_MIB_MAX).contains(&self.memory_mib) {
            return bad(format!(
                "memory_mib must be {MEMORY_MIB_MIN} to {MEMORY_MIB_MAX}"
            ));
        }
        if !(DISK_GIB_MIN..=DISK_GIB_MAX).contains(&self.disk_gib) {
            return bad(format!("disk_gib must be {DISK_GIB_MIN} to {DISK_GIB_MAX}"));
        }
        let d = &self.display;
        if !(DISPLAY_MIN..=DISPLAY_MAX).contains(&d.width)
            || !(DISPLAY_MIN..=DISPLAY_MAX).contains(&d.height)
        {
            return bad(format!(
                "the display must be {DISPLAY_MIN} to {DISPLAY_MAX} pixels each way"
            ));
        }
        Ok(())
    }
}

/// The guest's screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplaySpec {
    /// Pixels.
    pub width: u32,
    /// Pixels.
    pub height: u32,
    /// Whether macOS should treat it as a Retina display (2x points).
    pub hidpi: bool,
}

impl Default for DisplaySpec {
    fn default() -> Self {
        DisplaySpec {
            width: 1920,
            height: 1080,
            hidpi: false,
        }
    }
}

/// The Mac model identifier the guest sees (SMBIOS on QEMU and OpenCore, the platform on the Virtualization
/// framework), for example `MacPro7,1`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceModel(pub String);

impl DeviceModel {
    /// The model a new device gets on `backend`.
    ///
    /// `MacPro7,1` (the 2019 Mac Pro) on QEMU, not the earlier placeholder `iMacPro1,1`: macOS 26 does not support
    /// the iMac Pro, and the guest checks its model. The 2019 Mac Pro is on Apple's macOS 26 list, is the board
    /// OpenCorePkg's own tooling treats as the "recent Mac" (so Apple's recovery server answers it with macOS 26),
    /// and is a workstation without a built-in display or battery, which suits a VM. `iMac20,1` is also offered
    /// ([`smbios::MODELS`](crate::macos::smbios::MODELS)).
    pub fn default_for(backend: BackendKind) -> Self {
        DeviceModel(
            match backend {
                BackendKind::Qemu => "MacPro7,1",
                BackendKind::Vz => "VirtualMac2,1",
            }
            .to_string(),
        )
    }
}

impl fmt::Display for DeviceModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a device's macOS comes from. The emulator ships no macOS: the person downloads it from Apple (MAC-E3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageRef {
    /// Install this macOS version (for example `"15"`) from recovery downloaded from Apple's servers.
    Recovery { version: String },
    /// Boot an existing disk image the person already has.
    Disk { path: PathBuf },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> DeviceSpec {
        DeviceSpec::new("Work Mac", BackendKind::Qemu)
    }

    #[test]
    fn defaults_are_valid() {
        spec().validate().unwrap();
        DeviceSpec::new("ARM Mac", BackendKind::Vz)
            .validate()
            .unwrap();
    }

    #[test]
    fn each_rule_is_enforced() {
        type Case = (fn(&mut DeviceSpec), &'static str);
        let cases: Vec<Case> = vec![
            (|s| s.name = "  ".into(), "name is empty"),
            (|s| s.name = "x".repeat(65), "longer than 64"),
            (|s| s.model = DeviceModel(String::new()), "model is empty"),
            (
                |s| {
                    s.image = ImageRef::Recovery {
                        version: String::new(),
                    }
                },
                "version is empty",
            ),
            (
                |s| {
                    s.image = ImageRef::Disk {
                        path: PathBuf::new(),
                    }
                },
                "path is empty",
            ),
            (|s| s.cpus = 0, "cpus"),
            (|s| s.cpus = 65, "cpus"),
            (|s| s.memory_mib = 1024, "memory_mib"),
            (|s| s.disk_gib = 8, "disk_gib"),
            (|s| s.display.width = 320, "display"),
            (|s| s.display.height = 10_000, "display"),
        ];
        for (break_it, want) in cases {
            let mut s = spec();
            break_it(&mut s);
            let err = s.validate().unwrap_err().to_string();
            assert!(err.contains(want), "{err:?} should mention {want:?}");
        }
    }

    #[test]
    fn json_shape_is_stable() {
        let json = serde_json::to_value(spec()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "name": "Work Mac",
                "model": "MacPro7,1",
                "image": {"kind": "recovery", "version": "26"},
                "cpus": 4,
                "memory_mib": 8192,
                "disk_gib": 80,
                "display": {"width": 1920, "height": 1080, "hidpi": false},
            })
        );
        let back: DeviceSpec = serde_json::from_value(json).unwrap();
        assert_eq!(back, spec());
    }
}
