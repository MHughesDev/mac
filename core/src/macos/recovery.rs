//! macOS recovery images from Apple's recovery servers, for the macOS versions an Intel guest can run (10.15 to 26).
//!
//! This is Apple's "Internet Recovery" protocol, as the Mac firmware speaks it. It is written here from the
//! protocol, and checked against OpenCorePkg's `macrecovery.py` (BSD-3-Clause; see `NOTICE`), which documents the
//! requests and the chunklist format. Nothing is copied from it except two facts it publishes: the board identifiers
//! in [`RELEASES`] (from its `boards.json`) and Apple's chunklist public key.
//!
//! ## The protocol
//!
//! 1. `GET {base}/` returns a session cookie (`Set-Cookie: session=...`).
//! 2. `POST {base}/InstallationPayload/RecoveryImage` with that cookie and a text body of
//!    `cid=`, `sn=`, `bid=`, `k=`, `fg=` and `os=` lines (one per line): a random client id, the (all-zero) board serial,
//!    a board identifier, two random 64-digit hex strings and `os=latest`. The answer is `Key: value` lines:
//!    `AP` (product), `AU` and `AT` (the image URL and its asset token), `AH` (its hash), `CU`, `CT` and `CH` (the
//!    same for the chunklist).
//! 3. `GET` of each URL with the cookie `AssetToken=<token>`.
//!
//! Which macOS the server returns depends on the board identifier: with `os=latest` it returns the newest macOS that
//! board supports. [`RELEASES`] therefore names, for each version, a board whose newest macOS is that version.
//!
//! ## Checks
//!
//! The chunklist lists the SHA-256 of every chunk of the image and is signed by Apple (RSA-2048,
//! PKCS#1 v1.5 with SHA-256). The download is accepted only when the chunklist's signature verifies against Apple's
//! public key and every chunk of the image matches. `AH` and `CH` are recorded but not interpreted: Apple does not
//! document them. The endpoint is plain HTTP, as Apple's firmware uses it; the signature, not the transport, is what
//! protects the image.
//!
//! ## Resume
//!
//! Each file downloads to `<name>.part` and is renamed once verified. A `.part` file left by an interrupted run is
//! continued with a `Range` request, if Apple's server is still offering the same product (recorded in
//! `state.json`); otherwise it is discarded. A resumed image that then fails the chunk check is downloaded once
//! more from the start.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::fetch::{self, ProgressSink, Request};
use super::smbios::{Entropy, OsEntropy};
use crate::error::{Error, Result};

/// Apple's recovery server.
pub const DEFAULT_BASE_URL: &str = "http://osrecovery.apple.com";
const ZERO_SERIAL: &str = "00000000000000000";

/// One macOS version the recovery servers can give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacosRelease {
    /// `26`, `15`, ..., `10.15`.
    pub major: &'static str,
    pub name: &'static str,
    /// A board whose newest macOS is this version (OpenCorePkg's `boards.json`).
    pub board_id: &'static str,
}

/// Oldest to newest. x86_64 guests stop at 26 ([`BackendKind::max_macos_major`](crate::BackendKind)).
pub const RELEASES: &[MacosRelease] = &[
    MacosRelease {
        major: "10.15",
        name: "macOS Catalina",
        board_id: "Mac-66F35F19FE2A0D05",
    },
    MacosRelease {
        major: "11",
        name: "macOS Big Sur",
        board_id: "Mac-BE0E8AC46FE800CC",
    },
    MacosRelease {
        major: "12",
        name: "macOS Monterey",
        board_id: "Mac-9AE82516C7C6B903",
    },
    MacosRelease {
        major: "13",
        name: "macOS Ventura",
        board_id: "Mac-EE2EBD4B90B839A8",
    },
    MacosRelease {
        major: "14",
        name: "macOS Sonoma",
        board_id: "Mac-827FAC58A8FDFA22",
    },
    MacosRelease {
        major: "15",
        name: "macOS Sequoia",
        board_id: "Mac-0CFF9C7C2B63DF8D",
    },
    MacosRelease {
        major: "26",
        name: "macOS Tahoe",
        board_id: "Mac-27AD2F918AE68F61",
    },
];

/// The release for a version string: `26`, `26.1`, `15.4.1`, `10.15`, `10.15.7`.
pub fn release_for(version: &str) -> Result<&'static MacosRelease> {
    let mut parts = version.trim().split('.');
    let first = parts.next().unwrap_or_default();
    let key = if first == "10" {
        format!("10.{}", parts.next().unwrap_or_default())
    } else {
        first.to_string()
    };
    RELEASES.iter().find(|r| r.major == key).ok_or_else(|| {
        let known: Vec<&str> = RELEASES.iter().map(|r| r.major).collect();
        Error::InvalidSpec(format!(
            "macOS {version} cannot be downloaded: the versions are {}",
            known.join(", ")
        ))
    })
}

/// Apple's public key for chunklist signatures (RSA-2048, e = 65537), as published in `macrecovery.py`.
const APPLE_KEY_HEX: &str = "C3E748CAD9CD384329E10E25A91E43E1A762FF529ADE578C935BDDF9B13F2179D4855E6FC89E9E29CA12517D17DFA1EDCE0BEBF0EA7B461FFE61D94E2BDF72C196F89ACD3536B644064014DAE25A15DB6BB0852ECBD120916318D1CCDEA3C84C92ED743FC176D0BACA920D3FCF3158AFF731F88CE0623182A8ED67E650515F75745909F07D415F55FC15A35654D118C55A462D37A3ACDA08612F3F3F6571761EFCCBCC299AEE99B3A4FD6212CCFFF5EF37A2C334E871191F7E1C31960E010A54E86FA3F62E6D6905E1CD57732410A3EB0C6B4DEFDABE9F59BF1618758C751CD56CEF851D1C0EAA1C558E37AC108DA9089863D20E2E7E4BF475EC66FE6B3EFDCF";

/// The key that checks chunklist signatures.
pub static APPLE_KEY: LazyLock<BigUint> = LazyLock::new(|| {
    BigUint::parse_bytes(APPLE_KEY_HEX.as_bytes(), 16).expect("the built-in key is hexadecimal")
});

/// What the server offered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageInfo {
    pub product: String,
    pub image_url: String,
    pub image_token: String,
    pub image_hash: String,
    pub chunklist_url: String,
    pub chunklist_token: String,
    pub chunklist_hash: String,
}

/// A downloaded and verified recovery image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryImage {
    pub major: String,
    /// Apple's product number for the image (`AP`), e.g. `062-12345`.
    pub product: String,
    pub dmg: PathBuf,
    pub chunklist: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Done {
    major: String,
    product: String,
    image_hash: String,
    chunklist_hash: String,
}

#[derive(Serialize, Deserialize)]
struct State {
    product: String,
}

const DMG: &str = "BaseSystem.dmg";
const CHUNKLIST: &str = "BaseSystem.chunklist";
const DONE: &str = "recovery.json";
const STATE: &str = "state.json";

/// Talks to a recovery server.
pub struct RecoveryClient {
    agent: ureq::Agent,
    base: String,
    key: BigUint,
    progress: Option<ProgressSink>,
}

impl RecoveryClient {
    pub fn new(base_url: &str) -> Self {
        RecoveryClient {
            agent: fetch::agent(),
            base: base_url.trim_end_matches('/').to_string(),
            key: APPLE_KEY.clone(),
            progress: None,
        }
    }

    /// Checks chunklist signatures against `key` instead of Apple's (a fake server in tests signs with its own).
    pub fn with_public_key(mut self, key: BigUint) -> Self {
        self.key = key;
        self
    }

    pub fn with_progress(mut self, sink: Option<ProgressSink>) -> Self {
        self.progress = sink;
        self
    }

    fn fail(what: &str, message: impl Into<String>) -> Error {
        Error::download(what, message)
    }

    /// Step 1 and 2: a session, then the image the server offers for `board_id`.
    pub fn image_info(&self, board_id: &str) -> Result<ImageInfo> {
        let what = "Apple's recovery server";
        let resp = self
            .agent
            .get(&format!("{}/", self.base))
            .header("Connection", "close")
            .header("User-Agent", "InternetRecovery/1.0")
            .call()
            .map_err(|e| Self::fail(what, format!("{}: {e}", self.base)))?;
        if resp.status().as_u16() >= 400 {
            return Err(Self::fail(what, format!("HTTP {}", resp.status())));
        }
        let session = resp
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .map(str::trim)
            .find(|c| c.starts_with("session="))
            .map(str::to_string)
            .ok_or_else(|| Self::fail(what, "the server sent no session cookie"))?;
        let mut rng = OsEntropy;
        let body = [
            ("cid", random_hex(&mut rng, 16)),
            ("sn", ZERO_SERIAL.to_string()),
            ("bid", board_id.to_string()),
            ("k", random_hex(&mut rng, 64)),
            ("fg", random_hex(&mut rng, 64)),
            ("os", "latest".to_string()),
        ]
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n");
        let mut resp = self
            .agent
            .post(&format!("{}/InstallationPayload/RecoveryImage", self.base))
            .header("Connection", "close")
            .header("User-Agent", "InternetRecovery/1.0")
            .header("Cookie", &session)
            .header("Content-Type", "text/plain")
            .send(body)
            .map_err(|e| Self::fail(what, e.to_string()))?;
        if resp.status().as_u16() >= 400 {
            return Err(Self::fail(
                what,
                format!(
                    "HTTP {} for the board {board_id}; Apple may have retired it",
                    resp.status()
                ),
            ));
        }
        let text = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| Self::fail(what, e.to_string()))?;
        parse_image_info(&text)
    }

    /// Whether `dir` already holds a verified image.
    pub fn cached(dir: &Path) -> Option<RecoveryImage> {
        let done: Done = serde_json::from_slice(&fs::read(dir.join(DONE)).ok()?).ok()?;
        let (dmg, chunklist) = (dir.join(DMG), dir.join(CHUNKLIST));
        (dmg.is_file() && chunklist.is_file()).then_some(RecoveryImage {
            major: done.major,
            product: done.product,
            dmg,
            chunklist,
        })
    }

    /// Downloads and verifies the recovery image for `version` into `dir`, resuming an interrupted download. An image
    /// already there is returned without touching the network.
    pub fn download(&self, version: &str, dir: &Path) -> Result<RecoveryImage> {
        let release = release_for(version)?;
        if let Some(done) = Self::cached(dir) {
            if done.major == release.major {
                return Ok(done);
            }
        }
        fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        let info = self.image_info(release.board_id)?;
        self.discard_parts_of_other_products(dir, &info)?;
        let name = format!("{} recovery image", release.name);

        // The chunklist first: small, and it says what the image must be.
        let cnk = dir.join(CHUNKLIST);
        let cnk_part = dir.join(format!("{CHUNKLIST}.part"));
        let cnk_req = Request::new(format!("{name} (chunklist)"), &info.chunklist_url)
            .header("Cookie", format!("AssetToken={}", info.chunklist_token));
        fetch::fetch_part(
            &self.agent,
            &cnk_req,
            &cnk_part,
            "download",
            self.progress.as_ref(),
        )?;
        let chunks = match read_chunklist(&cnk_part, &self.key) {
            Ok(c) => c,
            Err(e) => {
                let _ = fs::remove_file(&cnk_part);
                return Err(e);
            }
        };

        let dmg = dir.join(DMG);
        let dmg_part = dir.join(format!("{DMG}.part"));
        let dmg_req = Request::new(&name, &info.image_url)
            .header("Cookie", format!("AssetToken={}", info.image_token));
        for attempt in 0..2 {
            let resumed = fs::metadata(&dmg_part)
                .map(|m| m.len() > 0)
                .unwrap_or(false);
            fetch::fetch_part(
                &self.agent,
                &dmg_req,
                &dmg_part,
                "download",
                self.progress.as_ref(),
            )?;
            match verify_image(&dmg_part, &chunks, self.progress.as_ref(), &name) {
                Ok(()) => break,
                Err(e) => {
                    let _ = fs::remove_file(&dmg_part);
                    if !(resumed && attempt == 0) {
                        return Err(e);
                    }
                }
            }
        }
        fs::rename(&cnk_part, &cnk).map_err(|e| Error::io(&cnk, e))?;
        fs::rename(&dmg_part, &dmg).map_err(|e| Error::io(&dmg, e))?;
        let done = Done {
            major: release.major.to_string(),
            product: info.product.clone(),
            image_hash: info.image_hash,
            chunklist_hash: info.chunklist_hash,
        };
        let json = serde_json::to_vec_pretty(&done).map_err(|source| Error::Record {
            path: dir.join(DONE),
            source,
        })?;
        fs::write(dir.join(DONE), json).map_err(|e| Error::io(dir.join(DONE), e))?;
        let _ = fs::remove_file(dir.join(STATE));
        Ok(RecoveryImage {
            major: done.major,
            product: done.product,
            dmg,
            chunklist: cnk,
        })
    }

    /// A `.part` file belongs to the product the server was offering when it started; if the server now offers
    /// another, the old bytes are of no use.
    fn discard_parts_of_other_products(&self, dir: &Path, info: &ImageInfo) -> Result<()> {
        let state_path = dir.join(STATE);
        let earlier: Option<State> = fs::read(&state_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if earlier.is_none_or(|s| s.product != info.product) {
            for f in [format!("{DMG}.part"), format!("{CHUNKLIST}.part")] {
                let _ = fs::remove_file(dir.join(f));
            }
        }
        let json = serde_json::to_vec(&State {
            product: info.product.clone(),
        })
        .map_err(|source| Error::Record {
            path: state_path.clone(),
            source,
        })?;
        fs::write(&state_path, json).map_err(|e| Error::io(&state_path, e))
    }
}

fn random_hex(rng: &mut dyn Entropy, len: usize) -> String {
    (0..len)
        .map(|_| {
            char::from_digit(rng.below(16) as u32, 16)
                .unwrap_or('0')
                .to_ascii_uppercase()
        })
        .collect()
}

/// Parses the server's `Key: value` lines.
pub fn parse_image_info(text: &str) -> Result<ImageInfo> {
    let mut map = std::collections::HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(": ") {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let get = |k: &str| {
        map.get(k).cloned().ok_or_else(|| {
            Error::download(
                "Apple's recovery server",
                format!("its answer has no {k} line"),
            )
        })
    };
    Ok(ImageInfo {
        product: get("AP")?,
        image_url: get("AU")?,
        image_token: get("AT")?,
        image_hash: get("AH")?,
        chunklist_url: get("CU")?,
        chunklist_token: get("CT")?,
        chunklist_hash: get("CH")?,
    })
}

/// One entry of a chunklist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub size: u32,
    pub sha256: [u8; 32],
}

const HEADER_LEN: usize = 0x24;
const CHUNK_LEN: usize = 0x24;
const SIGNATURE_LEN: usize = 256;
/// The DigestInfo prefix of an RSASSA-PKCS1-v1_5 SHA-256 signature.
const SHA256_DIGEST_INFO: [u8; 19] = [
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

/// Parses a chunklist and checks its digest and Apple's signature (against `key`).
pub fn read_chunklist(path: &Path, key: &BigUint) -> Result<Vec<Chunk>> {
    let bytes = fs::read(path).map_err(|e| Error::io(path, e))?;
    parse_chunklist(&bytes, key)
}

pub fn parse_chunklist(bytes: &[u8], key: &BigUint) -> Result<Vec<Chunk>> {
    let bad = |m: &str| Error::download("the recovery chunklist", m.to_string());
    if bytes.len() < HEADER_LEN || &bytes[..4] != b"CNKL" {
        return Err(bad("it is not a chunklist"));
    }
    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
    let (header_size, version, method, sig_method) = (u32_at(4), bytes[8], bytes[9], bytes[10]);
    let count = u64_at(12);
    let (chunk_offset, sig_offset) = (u64_at(20), u64_at(28));
    if header_size as usize != HEADER_LEN || version != 1 || method != 1 {
        return Err(bad("an unknown chunklist version"));
    }
    let count = usize::try_from(count).map_err(|_| bad("too many chunks"))?;
    let table_end = count
        .checked_mul(CHUNK_LEN)
        .and_then(|n| n.checked_add(HEADER_LEN))
        .ok_or_else(|| bad("too many chunks"))?;
    if count == 0 || chunk_offset != HEADER_LEN as u64 || sig_offset != table_end as u64 {
        return Err(bad("its layout is wrong"));
    }
    let digest = Sha256::digest(
        bytes
            .get(..table_end)
            .ok_or_else(|| bad("it is truncated"))?,
    );
    match sig_method {
        1 => {
            let sig = bytes
                .get(table_end..table_end + SIGNATURE_LEN)
                .ok_or_else(|| bad("it is truncated"))?;
            if bytes.len() != table_end + SIGNATURE_LEN {
                return Err(bad("it has bytes after the signature"));
            }
            if !signature_valid(sig, &digest, key) {
                return Err(bad("Apple's signature does not verify"));
            }
        }
        2 => return Err(bad("it is not signed")),
        _ => return Err(bad("an unknown signature method")),
    }
    Ok((0..count)
        .map(|i| {
            let o = HEADER_LEN + i * CHUNK_LEN;
            Chunk {
                size: u32_at(o),
                sha256: bytes[o + 4..o + 36].try_into().unwrap(),
            }
        })
        .collect())
}

/// RSASSA-PKCS1-v1_5 with SHA-256, signature stored little-endian (Apple's order).
fn signature_valid(sig_le: &[u8], digest: &[u8], key: &BigUint) -> bool {
    let s = BigUint::from_bytes_le(sig_le);
    if &s >= key {
        return false;
    }
    let m = s.modpow(&BigUint::from(65537u32), key);
    let mut expected = vec![0x01];
    expected.extend(std::iter::repeat_n(
        0xff,
        SIGNATURE_LEN - 3 - SHA256_DIGEST_INFO.len() - 32,
    ));
    expected.push(0x00);
    expected.extend_from_slice(&SHA256_DIGEST_INFO);
    expected.extend_from_slice(digest);
    m == BigUint::from_bytes_be(&expected)
}

/// Checks `dmg` chunk by chunk against `chunks`; the file must end exactly where the chunklist does.
pub fn verify_image(
    dmg: &Path,
    chunks: &[Chunk],
    progress: Option<&ProgressSink>,
    what: &str,
) -> Result<()> {
    let mut f = File::open(dmg).map_err(|e| Error::io(dmg, e))?;
    let total: u64 = chunks.iter().map(|c| u64::from(c.size)).sum();
    let mut done = 0u64;
    let mut buf = Vec::new();
    for (i, c) in chunks.iter().enumerate() {
        buf.resize(c.size as usize, 0);
        f.read_exact(&mut buf)
            .map_err(|_| Error::download(what, format!("the image ends inside chunk {}", i + 1)))?;
        if Sha256::digest(&buf).as_slice() != c.sha256 {
            return Err(Error::download(
                what,
                format!(
                    "chunk {} of the image does not match its signed hash",
                    i + 1
                ),
            ));
        }
        done += u64::from(c.size);
        if let (Some(p), true) = (progress, i % 64 == 0 || i + 1 == chunks.len()) {
            p.report(&fetch::Progress {
                stage: "verify",
                what: what.to_string(),
                done,
                total: Some(total),
            });
        }
    }
    let mut extra = [0u8; 1];
    if f.read(&mut extra).map_err(|e| Error::io(dmg, e))? != 0 {
        return Err(Error::download(
            what,
            "the image is longer than its chunklist",
        ));
    }
    Ok(())
}

/// Builds a chunklist for `image` (chunks of `chunk_size`) signed by `sign` over its digest: what a fake server in
/// tests serves.
#[doc(hidden)]
pub fn build_chunklist(
    image: &[u8],
    chunk_size: usize,
    sign: &dyn Fn(&[u8]) -> Vec<u8>,
) -> Vec<u8> {
    let chunks: Vec<&[u8]> = image.chunks(chunk_size).collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"CNKL");
    out.extend_from_slice(&(HEADER_LEN as u32).to_le_bytes());
    out.extend_from_slice(&[1, 1, 1, 0]);
    out.extend_from_slice(&(chunks.len() as u64).to_le_bytes());
    out.extend_from_slice(&(HEADER_LEN as u64).to_le_bytes());
    out.extend_from_slice(&((HEADER_LEN + chunks.len() * CHUNK_LEN) as u64).to_le_bytes());
    for c in &chunks {
        out.extend_from_slice(&(c.len() as u32).to_le_bytes());
        out.extend_from_slice(&Sha256::digest(c));
    }
    let digest = Sha256::digest(&out);
    out.extend_from_slice(&sign(&digest));
    out
}

/// The signature of `digest` under the private exponent `d` of `n`, little-endian, 256 bytes (tests).
#[doc(hidden)]
pub fn sign_digest(digest: &[u8], n: &BigUint, d: &BigUint) -> Vec<u8> {
    let mut em = vec![0x01];
    em.extend(std::iter::repeat_n(
        0xff,
        SIGNATURE_LEN - 3 - SHA256_DIGEST_INFO.len() - 32,
    ));
    em.push(0x00);
    em.extend_from_slice(&SHA256_DIGEST_INFO);
    em.extend_from_slice(digest);
    let sig = BigUint::from_bytes_be(&em).modpow(d, n);
    let mut le = sig.to_bytes_le();
    le.resize(SIGNATURE_LEN, 0);
    le
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_up_to_macos_26() {
        for (v, major) in [
            ("26", "26"),
            ("26.1", "26"),
            ("15.4.1", "15"),
            ("14", "14"),
            ("10.15", "10.15"),
            ("10.15.7", "10.15"),
            ("11.7.10", "11"),
        ] {
            assert_eq!(release_for(v).unwrap().major, major, "{v}");
        }
        for bad in ["27", "10.9", "10", "", "tahoe", "9"] {
            assert!(release_for(bad).is_err(), "{bad}");
        }
        assert_eq!(RELEASES.last().unwrap().major, "26");
        for r in RELEASES {
            assert!(r.board_id.starts_with("Mac-"), "{}", r.major);
        }
        assert_eq!(
            release_for("26").unwrap().board_id,
            super::super::smbios::model_info("MacPro7,1")
                .unwrap()
                .board_id
        );
    }

    #[test]
    fn the_servers_answer_is_parsed() {
        let text = "AP: 062-12345\nAU: http://x/a.dmg\nAH: 11\nAT: tok1\nCU: http://x/a.chunklist\nCH: 22\nCT: tok2\n";
        let info = parse_image_info(text).unwrap();
        assert_eq!(info.product, "062-12345");
        assert_eq!(info.image_token, "tok1");
        assert_eq!(info.chunklist_token, "tok2");
        let err = parse_image_info("AP: 1\n").unwrap_err().to_string();
        assert!(err.contains("AU"), "{err}");
    }

    #[test]
    fn apples_key_is_a_2048_bit_number() {
        assert_eq!(APPLE_KEY.bits(), 2048);
    }

    #[test]
    fn random_ids_are_uppercase_hex() {
        let s = random_hex(&mut OsEntropy, 64);
        assert_eq!(s.len(), 64);
        assert!(s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));
    }
}
