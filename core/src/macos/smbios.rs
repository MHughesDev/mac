//! The identity a device presents as a Mac: model, serial number, board serial (MLB), ROM and UUID. OpenCore writes
//! these into the SMBIOS tables and NVRAM (`PlatformInfo/Generic` in `config.plist`), and QEMU is told the same
//! values through `-smbios`.
//!
//! ## Synthetic serials, never real ones
//!
//! No value here is taken from a real Mac or from a list of real serials. Each device gets its own, made from
//! random numbers when the device is created, in the **public format** of Apple's identifiers:
//!
//! - **Serial** (12 characters): `LLL Y W SSS CCCC`, a 3-character plant code, a year-and-half-year letter, a week
//!   letter, 3 characters of sequence number and a 4-character configuration code, in the alphabets of the
//!   documented layout. The date is always **earlier than the model's launch**: no real Mac of this model was built
//!   before it existed, so a generated serial cannot belong to one (a serial that pairs a model's configuration code
//!   with an impossible build date is the usual "format-valid but unregistered" form). The configuration code is
//!   random, not Apple's table.
//! - **MLB** (17 characters): `LLL Y WW NNN CCCC EEEE`, the same idea for the logic board: a plant code, a year
//!   digit, a 2-digit week, then random characters from the alphabet Apple uses (no `I`, no `O`).
//! - **ROM**: the device's network card MAC address (6 bytes), as on real Macs, where the ROM is the primary NIC's
//!   address.
//! - **UUID**: a random version 4 UUID.
//!
//! The values are not checked against Apple's coverage service, and a random value could in principle equal some
//! real Mac's. They are never used to sign in to anything. Do not enter a generated serial anywhere an Apple
//! identity matters.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// A Mac model the emulator can present, and what that takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    /// The model identifier, e.g. `MacPro7,1`.
    pub model: &'static str,
    /// The board identifier (SMBIOS type 2 product, `board-id`).
    pub board_id: &'static str,
    /// The year the model first shipped; serials are dated before it.
    pub launch_year: u16,
    /// The newest macOS major version Apple supports on this model.
    pub max_macos: u32,
}

/// The models offered (the same identifiers as `BackendKind::Qemu.models()`). `max_macos` is the newest release Apple
/// supports on the model; the 2017 iMac Pro stops at macOS 15, the others run macOS 26, the last release for Intel.
/// Board identifiers are the ones OpenCorePkg's `macserial` and Apple's own recovery lists use for each model.
pub const MODELS: &[ModelInfo] = &[
    // The 2019 Mac Pro: the default (see `DeviceModel::default_for`).
    ModelInfo {
        model: "MacPro7,1",
        board_id: "Mac-27AD2F918AE68F61",
        launch_year: 2019,
        max_macos: 26,
    },
    // The 2017 iMac Pro: the models list's historical default; macOS 26 does not support it.
    ModelInfo {
        model: "iMacPro1,1",
        board_id: "Mac-7BA5B2D9E42DDD94",
        launch_year: 2017,
        max_macos: 15,
    },
    // The 16-inch 2019 MacBook Pro (a notebook identity; the VM has no battery or lid).
    ModelInfo {
        model: "MacBookPro16,1",
        board_id: "Mac-E1008331FDC96864",
        launch_year: 2019,
        max_macos: 26,
    },
    // The 2020 iMac.
    ModelInfo {
        model: "iMac20,1",
        board_id: "Mac-CFF7D910A743CAAF",
        launch_year: 2020,
        max_macos: 26,
    },
];

/// Looks a model up by identifier.
pub fn model_info(model: &str) -> Result<&'static ModelInfo> {
    MODELS.iter().find(|m| m.model == model).ok_or_else(|| {
        let known: Vec<&str> = MODELS.iter().map(|m| m.model).collect();
        Error::InvalidSpec(format!(
            "the Mac model {model} is not supported by the QEMU backend; use one of {}",
            known.join(", ")
        ))
    })
}

/// A source of random bytes.
pub trait Entropy {
    fn next_u64(&mut self) -> u64;

    /// A number in `0..n`.
    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

/// The operating system's random numbers (through random UUIDs).
#[derive(Default)]
pub struct OsEntropy;

impl Entropy for OsEntropy {
    fn next_u64(&mut self) -> u64 {
        let b = uuid::Uuid::new_v4().into_bytes();
        u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[7], b[9]])
    }
}

/// A repeatable sequence (splitmix64), for tests.
pub struct SeededEntropy(pub u64);

impl Entropy for SeededEntropy {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// The alphabet of the sequence and configuration characters (no `I`, no `O`).
const ALNUM: &[u8] = b"0123456789ABCDEFGHJKLMNPQRSTUVWXYZ";
/// Plant codes in the format's shape (a letter and two alphanumerics, or three).
const PLANTS: &[&str] = &["C02", "C07", "C17", "CK2", "DMQ", "F5K", "FVF", "G8W"];
/// Year-and-half-year letters, from 2010 on: two per year.
const YEAR_LETTERS: &[u8] = b"CDFGHJKLMNPQRSTVWXYZ";
/// Week letters: weeks 1 to 27 of a half year.
const WEEK_LETTERS: &[u8] = b"123456789CDFGHJKLMNPQRTVWXY";

/// One device's identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Smbios {
    /// The model identifier, e.g. `MacPro7,1`.
    pub model: String,
    /// The board identifier of the model.
    pub board_id: String,
    /// The system serial number (12 characters).
    pub serial: String,
    /// The board serial number, MLB (17 characters).
    pub mlb: String,
    /// The ROM: the NIC's MAC address.
    pub rom: [u8; 6],
    /// The system UUID, uppercase.
    pub uuid: String,
}

impl Smbios {
    /// A new identity for `model`, with the ROM set to `mac` (the device's NIC address, `52:54:00:xx:xx:xx`).
    pub fn generate(model: &str, mac: &str, rng: &mut dyn Entropy) -> Result<Smbios> {
        let info = model_info(model)?;
        let rom = parse_mac(mac)
            .ok_or_else(|| Error::Provision(format!("{mac:?} is not a MAC address")))?;
        Ok(Smbios {
            model: info.model.to_string(),
            board_id: info.board_id.to_string(),
            serial: generate_serial(info, rng),
            mlb: generate_mlb(info, rng),
            rom,
            uuid: generate_uuid(rng),
        })
    }

    /// The ROM as `aa:bb:...` text.
    pub fn rom_text(&self) -> String {
        self.rom
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":")
    }

    /// Checks the formats: what the generator promises and what OpenCore needs.
    pub fn validate(&self) -> Result<()> {
        let bad = |what: &str| Err(Error::Provision(format!("the SMBIOS {what} is malformed")));
        if self.serial.len() != 12 || !self.serial.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return bad("serial");
        }
        if self.mlb.len() != 17 || !self.mlb.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return bad("MLB");
        }
        if uuid::Uuid::parse_str(&self.uuid).is_err() {
            return bad("UUID");
        }
        Ok(())
    }
}

fn pick(rng: &mut dyn Entropy, alphabet: &[u8]) -> char {
    alphabet[rng.below(alphabet.len())] as char
}

/// A year before the model launched: 1 to 4 years earlier, no earlier than 2010 (the format's first year).
fn synthetic_year(info: &ModelInfo, rng: &mut dyn Entropy) -> u16 {
    let back = 1 + rng.below(4) as u16;
    (info.launch_year - back).max(2010)
}

fn generate_serial(info: &ModelInfo, rng: &mut dyn Entropy) -> String {
    let year = synthetic_year(info, rng);
    let half = rng.below(2);
    let year_letter = YEAR_LETTERS[usize::from(year - 2010) * 2 + half] as char;
    let mut s = String::from(PLANTS[rng.below(PLANTS.len())]);
    s.push(year_letter);
    s.push(pick(rng, WEEK_LETTERS));
    for _ in 0..3 {
        s.push(pick(rng, ALNUM));
    }
    for _ in 0..4 {
        s.push(pick(rng, ALNUM));
    }
    s
}

fn generate_mlb(info: &ModelInfo, rng: &mut dyn Entropy) -> String {
    let year = synthetic_year(info, rng);
    let mut s = String::from(PLANTS[rng.below(PLANTS.len())]);
    s.push(char::from(b'0' + (year % 10) as u8));
    s.push_str(&format!("{:02}", 1 + rng.below(52)));
    for _ in 0..3 {
        s.push(pick(rng, b"0123456789"));
    }
    for _ in 0..8 {
        s.push(pick(rng, ALNUM));
    }
    s
}

fn generate_uuid(rng: &mut dyn Entropy) -> String {
    let mut bytes = [0u8; 16];
    for chunk in bytes.chunks_mut(8) {
        chunk.copy_from_slice(&rng.next_u64().to_le_bytes());
    }
    uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .hyphenated()
        .to_string()
        .to_uppercase()
}

/// `aa:bb:cc:dd:ee:ff` to bytes.
pub fn parse_mac(mac: &str) -> Option<[u8; 6]> {
    let mut out = [0u8; 6];
    let mut parts = mac.split(':');
    for slot in &mut out {
        *slot = u8::from_str_radix(parts.next()?, 16).ok()?;
    }
    parts.next().is_none().then_some(out)
}

#[cfg(test)]
mod model_list_tests {
    use super::*;

    #[test]
    fn every_offered_model_has_an_identity_and_the_other_way_round() {
        let offered: Vec<String> = crate::BackendKind::Qemu
            .models()
            .into_iter()
            .map(|m| m.id)
            .collect();
        let mut known: Vec<String> = MODELS.iter().map(|m| m.model.to_string()).collect();
        let mut offered_sorted = offered.clone();
        known.sort();
        offered_sorted.sort();
        assert_eq!(known, offered_sorted);
        // The default is first in the list and is a model macOS 26 runs on.
        assert_eq!(offered[0], "MacPro7,1");
        assert_eq!(model_info("MacPro7,1").unwrap().max_macos, 26);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: &str = "52:54:00:0f:1e:2d";

    fn generate(model: &str, seed: u64) -> Smbios {
        Smbios::generate(model, MAC, &mut SeededEntropy(seed)).unwrap()
    }

    #[test]
    fn formats_are_valid() {
        for seed in 0..200 {
            let s = generate("MacPro7,1", seed);
            s.validate().unwrap();
            assert_eq!(s.serial.len(), 12, "{}", s.serial);
            assert_eq!(s.mlb.len(), 17, "{}", s.mlb);
            for c in s.serial[7..].chars().chain(s.mlb[10..].chars()) {
                assert!(
                    c.is_ascii_digit() || (c.is_ascii_uppercase() && c != 'I' && c != 'O'),
                    "{c} in {} / {}",
                    s.serial,
                    s.mlb
                );
            }
            assert!(s.mlb[3..4].chars().all(|c| c.is_ascii_digit()));
            let week: u32 = s.mlb[4..6].parse().unwrap();
            assert!((1..=52).contains(&week), "{}", s.mlb);
            assert_eq!(s.uuid.len(), 36);
            assert_eq!(s.uuid, s.uuid.to_uppercase());
            assert_eq!(s.uuid.as_bytes()[14], b'4', "a version 4 UUID: {}", s.uuid);
            assert_eq!(s.rom, [0x52, 0x54, 0x00, 0x0f, 0x1e, 0x2d]);
            assert_eq!(s.rom_text(), MAC);
            assert_eq!(s.board_id, "Mac-27AD2F918AE68F61");
        }
    }

    #[test]
    fn serials_are_dated_before_the_model_existed() {
        // The year letter decodes to a year before the launch year, so no real unit of this model has the serial.
        for (model, launch) in [
            ("MacPro7,1", 2019u16),
            ("iMac20,1", 2020),
            ("iMacPro1,1", 2017),
            ("MacBookPro16,1", 2019),
        ] {
            for seed in 0..300 {
                let s = generate(model, seed);
                let letter = s.serial.as_bytes()[3];
                let index = YEAR_LETTERS.iter().position(|&c| c == letter).unwrap();
                let year = 2010 + (index / 2) as u16;
                assert!(year < launch, "{model} {} dated {year}", s.serial);
                let mlb_year_digit = u16::from(s.mlb.as_bytes()[3] - b'0');
                assert!(
                    (1..=4).any(|back| (launch - back) % 10 == mlb_year_digit),
                    "{}",
                    s.mlb
                );
            }
        }
    }

    #[test]
    fn each_device_gets_its_own_and_the_same_seed_repeats() {
        let a = generate("MacPro7,1", 1);
        let b = generate("MacPro7,1", 2);
        assert_ne!(a.serial, b.serial);
        assert_ne!(a.mlb, b.mlb);
        assert_ne!(a.uuid, b.uuid);
        assert_eq!(a, generate("MacPro7,1", 1));
        // The real generator is random too.
        let x = Smbios::generate("MacPro7,1", MAC, &mut OsEntropy).unwrap();
        let y = Smbios::generate("MacPro7,1", MAC, &mut OsEntropy).unwrap();
        assert_ne!(x.serial, y.serial);
        assert_ne!(x.uuid, y.uuid);
    }

    #[test]
    fn unknown_models_and_bad_macs_are_refused() {
        let err = Smbios::generate("MacBookAir1,1", MAC, &mut SeededEntropy(1)).unwrap_err();
        assert!(err.to_string().contains("MacPro7,1"), "{err}");
        assert!(Smbios::generate("MacPro7,1", "nope", &mut SeededEntropy(1)).is_err());
        assert!(parse_mac("52:54:00:0f:1e").is_none());
        assert!(parse_mac("52:54:00:0f:1e:2d:ff").is_none());
        assert!(parse_mac("zz:54:00:0f:1e:2d").is_none());
    }

    #[test]
    fn board_ids_are_well_formed_and_only_the_imac_pro_stops_before_macos_26() {
        for m in MODELS {
            assert!(m.max_macos >= 26 || m.model == "iMacPro1,1", "{}", m.model);
            assert!(m.board_id.starts_with("Mac-") && m.board_id.len() == 20);
        }
    }

    #[test]
    fn validate_rejects_malformed_values() {
        let mut s = generate("MacPro7,1", 3);
        s.serial.pop();
        assert!(s.validate().is_err());
        let mut s = generate("MacPro7,1", 3);
        s.mlb.push('X');
        assert!(s.validate().is_err());
        let mut s = generate("MacPro7,1", 3);
        s.uuid = "nope".into();
        assert!(s.validate().is_err());
    }
}
