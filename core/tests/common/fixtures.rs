//! Test fixtures: fake release archives, a fake Apple recovery server and the signing key it uses.

#![allow(dead_code)]

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use macos_emulator_core::macos::opencore::{self, Asset, Manifest};
use macos_emulator_core::macos::recovery;
use num_bigint::BigUint;
use sha2::{Digest, Sha256};

use super::fake_http::{Req, Resp, Server};

/// A throwaway RSA-2048 key the fake Apple server signs chunklists with (the tests tell the client to trust it).
const TEST_N: &str = "bf8752d80e8cbaa5a9b4642762d1786eb5c0bb3af87be78715d42b4f457f711ae182f60b267fea0ae8e27aa7c8fde267068e6b4370a955b9e62e5b5a4c917f4f535380531b84b7d8ab23213b48404409df5d3efa2ad58419751209257bcedf7ed877a13217364788bad9581badd5a3472a713f1bd93f880f4e29c629b94d9213ae86f2c954081652abaab29f8aad41c6b271c3547046c4dcf08410c291a35db3ab120864bab20d6f139eacb8010198b92786170d01ac7b937f6d3b71004550f721d0628fa799dd9d9b2b68a8ac48fabc02f68a7e54b20fdfe076d8d5c330d0b3b955777379528d87c9253b570654fbf21ec8a2cbfa6411fb3fbf42ead253306d";
const TEST_D: &str = "56bd0257b6bf25084182e098b5b807c29bad5d1da7caf55fc812fe4a383f2f09ed7751d65ae933251db2f3b968dd11db76aca90731ce7e74623a3c44f8c82bcfd0fccff0d35597ad18542088a87ff2504648046d6758ab2a9c4a3eba2b07d54facd900b79eab8659f5c4d8923077c02a4a9e5ee64dcce7e18694849a00c190957098e66f7b5989f83c4ff4a7881d9f98f4b1ef1c6ebb0b44949012e68a2c9d5b07893c02e20ce9f9da5ca106bf5be23081539dd54f8c371d53d27e587b23e910e8ebabe486007a210d6f40a37d002a85f4e253344e8a99b499553508463acbff2b2d025b9099ae32fae73b96eb7756c0f697b1e315e1c98916b0c5e23fd74041";

pub fn test_key() -> (BigUint, BigUint) {
    (
        BigUint::parse_bytes(TEST_N.as_bytes(), 16).unwrap(),
        BigUint::parse_bytes(TEST_D.as_bytes(), 16).unwrap(),
    )
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut out));
        let opts = zip::write::SimpleFileOptions::default();
        for (name, bytes) in entries {
            z.start_file(*name, opts).unwrap();
            z.write_all(bytes).unwrap();
        }
        z.finish().unwrap();
    }
    out
}

pub fn fake_opencore_zip() -> Vec<u8> {
    let sample = opencore::test_sample_plist();
    zip_bytes(&[
        ("X64/EFI/BOOT/BOOTx64.efi", b"fake boot"),
        ("X64/EFI/OC/OpenCore.efi", b"fake opencore"),
        ("X64/EFI/OC/Drivers/OpenRuntime.efi", b"fake runtime"),
        ("X64/EFI/OC/Drivers/OpenHfsPlus.efi", b"fake hfs"),
        ("Docs/Sample.plist", &sample),
    ])
}

pub fn fake_kext_zip(bundle: &str, exe: &str) -> Vec<u8> {
    let info = format!("{bundle}/Contents/Info.plist");
    let bin = format!("{bundle}/Contents/MacOS/{exe}");
    let dsym = format!("{bundle}.dSYM/Contents/Info.plist");
    zip_bytes(&[
        (&info, b"<plist/>"),
        (&bin, b"kext binary"),
        (&dsym, b"symbols"),
    ])
}

/// Deterministic pseudo-random bytes.
pub fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

/// GitHub's release downloads, played locally: serves the fake archives and gives the manifest that pins them.
pub struct FakeGithub {
    pub server: Server,
    pub manifest: Manifest,
}

impl FakeGithub {
    pub fn start() -> FakeGithub {
        let oc = fake_opencore_zip();
        let lilu = fake_kext_zip("Lilu.kext", "Lilu");
        let re = fake_kext_zip("RestrictEvents.kext", "RestrictEvents");
        let files = Arc::new(vec![
            ("/oc.zip".to_string(), oc.clone()),
            ("/lilu.zip".to_string(), lilu.clone()),
            ("/re.zip".to_string(), re.clone()),
        ]);
        let server = Server::start(
            move |req| match files.iter().find(|(p, _)| *p == req.path) {
                Some((_, b)) => Resp::bytes(req, b, true),
                None => Resp::status(404),
            },
        );
        let mut manifest = Manifest::pinned();
        let pin = |a: &mut Asset, path: &str, bytes: &[u8]| {
            a.url = format!("{}{path}", server.base);
            a.sha256 = sha256_hex(bytes);
        };
        pin(&mut manifest.opencore, "/oc.zip", &oc);
        pin(&mut manifest.kexts[0], "/lilu.zip", &lilu);
        pin(&mut manifest.kexts[1], "/re.zip", &re);
        FakeGithub { server, manifest }
    }
}

/// What the fake Apple server does, changeable while it runs.
#[derive(Default)]
pub struct AppleBehavior {
    /// The product number the server offers (changes mean "Apple published a new build").
    pub product: String,
    /// Cut the image download off after this many bytes, once.
    pub truncate_dmg_once: Option<usize>,
    /// Flip a byte in the image.
    pub corrupt_image: bool,
    /// Serve a wrong signature on the chunklist.
    pub bad_signature: bool,
    /// Ignore `Range` on the image.
    pub no_ranges: bool,
}

pub struct FakeApple {
    pub server: Server,
    pub behavior: Arc<Mutex<AppleBehavior>>,
    /// The board ids the client asked for.
    pub boards: Arc<Mutex<Vec<String>>>,
    pub asks: Arc<AtomicUsize>,
}

pub const IMAGE_LEN: usize = 3 * (1 << 20) + 123;
pub const CHUNK: usize = 1 << 20;

/// The image the fake server serves for `board`.
pub fn image_for(board: &str) -> Vec<u8> {
    let seed = board
        .bytes()
        .fold(7u64, |a, b| a.wrapping_mul(131).wrapping_add(u64::from(b)));
    noise(seed, IMAGE_LEN)
}

impl FakeApple {
    pub fn start() -> FakeApple {
        let behavior = Arc::new(Mutex::new(AppleBehavior {
            product: "062-00001".into(),
            ..Default::default()
        }));
        let boards = Arc::new(Mutex::new(Vec::<String>::new()));
        let asks = Arc::new(AtomicUsize::new(0));
        let (b, bo, a) = (behavior.clone(), boards.clone(), asks.clone());
        let (n, d) = test_key();
        let server = Server::start(move |req: &Req| {
            let base = format!("http://{}", req.header("host").unwrap_or("127.0.0.1"));
            match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/") => {
                    Resp::ok("").header("Set-Cookie", "session=SESSION-1; Path=/; Max-Age=3600")
                }
                ("POST", "/InstallationPayload/RecoveryImage") => {
                    if req.header("cookie") != Some("session=SESSION-1")
                        || req.header("user-agent") != Some("InternetRecovery/1.0")
                    {
                        return Resp::status(403);
                    }
                    let body = String::from_utf8_lossy(&req.body).to_string();
                    let field = |k: &str| {
                        body.lines()
                            .find_map(|l| l.strip_prefix(&format!("{k}=")))
                            .map(str::to_string)
                    };
                    // The request has the fields Apple's firmware sends, in the documented shapes.
                    let ok = field("cid").is_some_and(|v| v.len() == 16)
                        && field("k").is_some_and(|v| v.len() == 64)
                        && field("fg").is_some_and(|v| v.len() == 64)
                        && field("sn").as_deref() == Some("00000000000000000")
                        && field("os").as_deref() == Some("latest");
                    let (Some(bid), true) = (field("bid"), ok) else {
                        return Resp::status(400);
                    };
                    bo.lock().unwrap().push(bid.clone());
                    a.fetch_add(1, Ordering::SeqCst);
                    let product = b.lock().unwrap().product.clone();
                    Resp::ok(format!(
                        "AP: {product}\nAU: {base}/dl/{bid}/BaseSystem.dmg\nAH: aaaa\nAT: image-token\nCU: {base}/dl/{bid}/BaseSystem.chunklist\nCH: bbbb\nCT: list-token\n"
                    ))
                }
                ("GET", p) if p.starts_with("/dl/") => {
                    let rest = p.trim_start_matches("/dl/");
                    let (bid, file) = rest.split_once('/').unwrap_or_default();
                    let beh = b.lock().unwrap();
                    let mut image = image_for(bid);
                    if beh.corrupt_image {
                        image[CHUNK + 5] ^= 0xff;
                    }
                    match file {
                        "BaseSystem.chunklist" => {
                            if req.header("cookie") != Some("AssetToken=list-token") {
                                return Resp::status(403);
                            }
                            // The chunks are those of the good image: a corrupt image must not match.
                            let good = image_for(bid);
                            let bad = beh.bad_signature;
                            let list = recovery::build_chunklist(&good, CHUNK, &|digest| {
                                let mut sig = recovery::sign_digest(digest, &n, &d);
                                if bad {
                                    sig[10] ^= 1;
                                }
                                sig
                            });
                            Resp::bytes(req, &list, true)
                        }
                        "BaseSystem.dmg" => {
                            if req.header("cookie") != Some("AssetToken=image-token") {
                                return Resp::status(403);
                            }
                            let ranges = !beh.no_ranges;
                            let resp = Resp::bytes(req, &image, ranges);
                            drop(beh);
                            let mut beh = b.lock().unwrap();
                            match beh.truncate_dmg_once.take() {
                                Some(n) => resp.truncated(n),
                                None => resp,
                            }
                        }
                        _ => Resp::status(404),
                    }
                }
                _ => Resp::status(404),
            }
        });
        FakeApple {
            server,
            behavior,
            boards,
            asks,
        }
    }

    pub fn url(&self) -> &str {
        &self.server.base
    }
}
