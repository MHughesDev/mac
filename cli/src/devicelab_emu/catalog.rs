//! What this emulator can make (`hello`: images, models, limits) and the checks of a device's resources.
//!
//! The numbers come from the core's spec validation ([`macos_emulator_core::spec::limits`]), so the protocol and the
//! window accept the same devices. The host's CPU count caps `cpus`: the QEMU backend never gives a VM more CPUs
//! than the host has, and "the most the emulator can give one device" must be true.

use macos_emulator_core::spec::limits;
use macos_emulator_core::{DeviceModel, ImageRef};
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
        }
    }

    pub fn image(&self, id: &str) -> Option<&Image> {
        self.images.iter().find(|i| i.id == id)
    }

    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.id == id)
    }
}

impl Limits {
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
    }
}
