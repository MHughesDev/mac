//! What this emulator can make (`hello`: images, models, limits) and the checks of a device's resources.
//!
//! The numbers come from the core's spec validation ([`macos_emulator_core::spec::limits`]), so the protocol and the
//! window accept the same devices. The host's CPU count caps `cpus`: neither backend ever gives a VM more CPUs
//! than the host has, and "the most the emulator can give one device" must be true.
//!
//! Each backend has its own catalog: QEMU runs x86_64 macOS up to 26; the Virtualization framework runs arm64 macOS of
//! any version, from the newest Apple offers (`macos-latest`) or from restore images (IPSW files) the person put in
//! the data directory's `ipsw` folder, one image per file (`macos-15.2`).

use std::path::PathBuf;

use macos_emulator_core::backend::vz::ipsw;
use macos_emulator_core::spec::limits;
use macos_emulator_core::{BackendKind, DeviceModel, ImageRef};
use serde_json::{json, Value};

use super::wire::{as_int, PResult, ProtoError};

/// One macOS release the emulator can install.
#[derive(Clone, Debug)]
pub struct Image {
    /// The protocol's id: `macos-26`.
    pub id: String,
    /// The release's name as Apple writes it.
    pub name: String,
    /// The release's version string.
    pub version: String,
    /// Where the core gets the install from.
    pub source: ImageRef,
}

/// One device model.
#[derive(Clone, Debug)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// The model identifier the guest sees (SMBIOS).
    pub identifier: DeviceModel,
    pub display: (u32, u32, u32),
}

/// The images and models on offer.
#[derive(Clone, Debug)]
pub struct Catalog {
    pub images: Vec<Image>,
    pub models: Vec<Model>,
    /// The folder of restore images whose files are images too (Virtualization backend).
    pub ipsw_dir: Option<PathBuf>,
    /// The architecture of the guests, as `hello` says it.
    pub arch: &'static str,
}

/// A range the spec bounds: `{min, max, default}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub min: u64,
    pub max: u64,
    pub default: u64,
}

/// Everything `hello` says about resources.
#[derive(Clone, Debug)]
pub struct Limits {
    pub cpus: Range,
    pub memory_mb: Range,
    pub disk_gb: Range,
    pub width: (u32, u32),
    pub height: (u32, u32),
    pub scales: Vec<u32>,
}

impl Catalog {
    /// The macOS releases an x86_64 guest can run, newest first: macOS 26 is the last for Intel.
    pub fn macos_qemu() -> Self {
        let release = |major: &str, name: &str| Image {
            id: format!("macos-{major}"),
            name: name.into(),
            version: major.into(),
            source: ImageRef::Recovery {
                version: major.into(),
            },
        };
        Catalog {
            images: vec![
                release("26", "macOS Tahoe"),
                release("15", "macOS Sequoia"),
                release("14", "macOS Sonoma"),
                release("13", "macOS Ventura"),
            ],
            models: vec![Model {
                id: "mac-q35".into(),
                name: "Mac (QEMU q35)".into(),
                identifier: DeviceModel("iMacPro1,1".into()),
                display: (1920, 1080, 1),
            }],
            ipsw_dir: None,
            arch: "x86_64",
        }
    }

    /// What the Virtualization framework can run: the newest macOS this Mac supports, and whichever restore images
    /// are in `ipsw_dir`.
    pub fn macos_vz(ipsw_dir: PathBuf) -> Self {
        Catalog {
            images: vec![Image {
                id: "macos-latest".into(),
                name: "macOS (the newest this Mac supports)".into(),
                version: ipsw::LATEST.into(),
                source: ImageRef::Recovery {
                    version: ipsw::LATEST.into(),
                },
            }],
            models: vec![Model {
                id: "mac-vz".into(),
                name: "Mac (Virtualization)".into(),
                identifier: DeviceModel("VirtualMac2,1".into()),
                display: (1920, 1080, 1),
            }],
            ipsw_dir: Some(ipsw_dir),
            arch: "arm64",
        }
    }

    /// The catalog of `backend`; `data_dir` is where the Virtualization backend keeps restore images.
    pub fn for_backend(backend: BackendKind, data_dir: &std::path::Path) -> Self {
        match backend {
            BackendKind::Qemu => Self::macos_qemu(),
            BackendKind::Vz => Self::macos_vz(
                std::env::var_os(macos_emulator_core::backend::vz::config::IPSW_DIR_ENV)
                    .filter(|v| !v.is_empty())
                    .map_or_else(|| data_dir.join("ipsw"), PathBuf::from),
            ),
        }
    }

    /// Every image on offer now: the fixed ones, then one per restore image on disk (a file dropped into the folder
    /// is on offer at the next `hello`).
    pub fn all_images(&self) -> Vec<Image> {
        let mut out = self.images.clone();
        if let Some(dir) = &self.ipsw_dir {
            for f in ipsw::scan(dir) {
                let id = ipsw::image_id(&f.version);
                if out.iter().any(|i| i.id == id) {
                    continue;
                }
                out.push(Image {
                    id,
                    name: format!("macOS {}", f.version),
                    version: f.version.clone(),
                    source: ImageRef::Recovery { version: f.version },
                });
            }
        }
        out
    }

    /// Whether making a device from `image` needs no download: its restore image is on disk already.
    pub fn is_ready(&self, image: &Image) -> bool {
        let Some(dir) = &self.ipsw_dir else {
            return false;
        };
        let ImageRef::Recovery { version } = &image.source else {
            return false;
        };
        let local = ipsw::scan(dir);
        version != ipsw::LATEST && ipsw::find(&local, version).is_some()
    }

    pub fn image(&self, id: &str) -> Option<Image> {
        self.all_images().into_iter().find(|i| i.id == id)
    }

    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.id == id)
    }
}

impl Limits {
    /// The limits of `backend` on a host with `host_cpus` CPUs.
    pub fn for_backend(backend: BackendKind, host_cpus: u32) -> Self {
        let mut l = Self::for_host(host_cpus);
        if backend == BackendKind::Vz {
            // macOS on the Virtualization framework wants 4 GiB and a disk of 64 GiB, and its display has these bounds
            // (the core's own are 640 to 8192 each way, so the height keeps the core's floor).
            l.memory_mb.min = 4096;
            l.disk_gb.min = 64;
            l.width = (800, 6144);
            l.height = (limits::DISPLAY_MIN, 3456);
        }
        l
    }

    /// The limits on a host with `host_cpus` CPUs.
    pub fn for_host(host_cpus: u32) -> Self {
        let cpus_max = u64::from(host_cpus.clamp(limits::CPUS_MIN, limits::CPUS_MAX));
        Limits {
            cpus: Range {
                min: u64::from(limits::CPUS_MIN),
                max: cpus_max,
                default: 4.clamp(1, cpus_max),
            },
            memory_mb: Range {
                min: limits::MEMORY_MIB_MIN,
                max: limits::MEMORY_MIB_MAX,
                default: 8192,
            },
            disk_gb: Range {
                min: limits::DISK_GIB_MIN,
                max: limits::DISK_GIB_MAX,
                default: 80,
            },
            width: (limits::DISPLAY_MIN, limits::DISPLAY_MAX),
            height: (limits::DISPLAY_MIN, limits::DISPLAY_MAX),
            scales: vec![1, 2],
        }
    }

    pub fn to_json(&self) -> Value {
        let r = |r: &Range| json!({"min": r.min, "max": r.max, "default": r.default});
        json!({
            "cpus": r(&self.cpus),
            "memory_mb": r(&self.memory_mb),
            "disk_gb": r(&self.disk_gb),
            "display": {
                "width": {"min": self.width.0, "max": self.width.1},
                "height": {"min": self.height.0, "max": self.height.1},
                "scales": self.scales,
            },
        })
    }
}

/// A whole number of at least 1 within `range`.
pub fn resource(v: Option<&Value>, name: &str, range: &Range) -> PResult<u64> {
    let n = v.and_then(as_int).filter(|&n| n >= 1).ok_or_else(|| {
        ProtoError::bad_params(format!("{name} must be a whole number of at least 1"))
    })? as u64;
    if n < range.min || n > range.max {
        return Err(ProtoError::bad_params(format!(
            "{name} must be {} to {}",
            range.min, range.max
        )));
    }
    Ok(n)
}

/// A display `{width, height, scale?}` in pixels within the limits; `default_scale` when the scale is left out.
pub fn display(v: &Value, limits: &Limits, default_scale: u32) -> PResult<(u32, u32, u32)> {
    let o = v
        .as_object()
        .ok_or_else(|| ProtoError::bad_params("display must be an object"))?;
    let px = |key: &str| -> PResult<i64> {
        o.get(key)
            .and_then(as_int)
            .filter(|&n| n >= 1)
            .ok_or_else(|| {
                ProtoError::bad_params(format!(
                    "display.{key} must be a whole number of at least 1"
                ))
            })
    };
    let (w, h) = (px("width")?, px("height")?);
    let scale = match o.get("scale") {
        None => i64::from(default_scale),
        Some(s) => {
            as_int(s).ok_or_else(|| ProtoError::bad_params("display.scale must be 1, 2 or 3"))?
        }
    };
    check_display(w, h, scale, limits)
}

/// The same checks for plain numbers (`set_display`).
pub fn check_display(w: i64, h: i64, scale: i64, limits: &Limits) -> PResult<(u32, u32, u32)> {
    let within = |v: i64, (lo, hi): (u32, u32)| v >= i64::from(lo) && v <= i64::from(hi);
    if !within(w, limits.width) || !within(h, limits.height) {
        return Err(ProtoError::bad_params(format!(
            "the display must be {} to {} wide and {} to {} high",
            limits.width.0, limits.width.1, limits.height.0, limits.height.1
        )));
    }
    if !limits.scales.iter().any(|&s| i64::from(s) == scale) {
        return Err(ProtoError::bad_params(format!(
            "the scale must be one of {:?}",
            limits.scales
        )));
    }
    Ok((w as u32, h as u32, scale as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_follow_the_core_and_the_host() {
        let l = Limits::for_host(2);
        assert_eq!(
            l.cpus,
            Range {
                min: 1,
                max: 2,
                default: 2
            }
        );
        assert_eq!(Limits::for_host(16).cpus.default, 4);
        assert_eq!(Limits::for_host(1000).cpus.max, 64);
        let j = l.to_json();
        assert_eq!(j["memory_mb"]["max"], limits::MEMORY_MIB_MAX);
        assert_eq!(j["display"]["scales"], json!([1, 2]));
    }

    #[test]
    fn resources_are_whole_numbers_within_range() {
        let r = Range {
            min: 2,
            max: 8,
            default: 4,
        };
        assert_eq!(resource(Some(&json!(8)), "cpus", &r).unwrap(), 8);
        for bad in [
            json!(1),
            json!(9),
            json!(0),
            json!(true),
            json!(4.5),
            json!("4"),
            json!(4.0),
            json!(null),
        ] {
            assert_eq!(
                resource(Some(&bad), "cpus", &r).unwrap_err().code,
                "bad_params",
                "{bad}"
            );
        }
        assert!(resource(None, "cpus", &r).is_err());
    }

    #[test]
    fn displays_are_checked_against_the_limits() {
        let l = Limits::for_host(4);
        assert_eq!(
            display(&json!({"width": 1280, "height": 800}), &l, 1).unwrap(),
            (1280, 800, 1)
        );
        assert_eq!(
            display(&json!({"width": 1280, "height": 800, "scale": 2}), &l, 1)
                .unwrap()
                .2,
            2
        );
        for bad in [
            json!({"width": 0, "height": 100}),
            json!({"width": 100, "height": 100}),
            json!({"width": 9000, "height": 800}),
            json!({"width": 1280, "height": 800, "scale": 3}),
            json!({"width": 1280, "height": 800, "scale": true}),
            json!("big"),
        ] {
            assert_eq!(
                display(&bad, &l, 1).unwrap_err().code,
                "bad_params",
                "{bad}"
            );
        }
    }

    #[test]
    fn the_catalog_has_macos_releases_for_one_model() {
        let c = Catalog::macos_qemu();
        assert_eq!(c.images[0].id, "macos-26");
        assert!(c.image("macos-15").is_some() && c.image("macos-9").is_none());
        assert_eq!(c.model("mac-q35").unwrap().identifier.0, "iMacPro1,1");
        assert_eq!(c.arch, "x86_64");
    }

    #[test]
    fn the_virtualization_catalog_offers_the_latest_and_every_restore_image_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Catalog::macos_vz(tmp.path().to_path_buf());
        assert_eq!(c.arch, "arm64");
        assert_eq!(
            c.all_images()
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["macos-latest"]
        );
        assert!(c.image("macos-15.2").is_none());
        std::fs::write(
            tmp.path().join("UniversalMac_15.2_24C101_Restore.ipsw"),
            b"x",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("UniversalMac_26.1_25B78_Restore.ipsw"),
            b"x",
        )
        .unwrap();
        let ids: Vec<String> = c.all_images().into_iter().map(|i| i.id).collect();
        assert_eq!(ids, ["macos-latest", "macos-26.1", "macos-15.2"]);
        let img = c.image("macos-15.2").unwrap();
        assert_eq!(
            img.source,
            ImageRef::Recovery {
                version: "15.2".into()
            }
        );
        assert!(c.is_ready(&img) && !c.is_ready(&c.image("macos-latest").unwrap()));
        let l = Limits::for_backend(BackendKind::Vz, 8);
        assert_eq!((l.memory_mb.min, l.disk_gb.min, l.width.0), (4096, 64, 800));
    }
}
