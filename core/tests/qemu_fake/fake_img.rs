//! A fake `qemu-img`. A "qcow2" file is a small JSON document (`FakeImage`); anything else is a raw image whose
//! size is its length. Every run is appended to `fake-tools.log` next to the file it worked on.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FakeSnapshot {
    pub name: String,
    pub vm_state_size: u64,
    pub date_sec: u64,
    /// The disk's `content` when the snapshot was taken (a stand-in for the disk's bytes).
    #[serde(default)]
    pub content: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FakeImage {
    pub fake: String,
    pub virtual_size: u64,
    pub backing: Option<(String, String)>,
    pub snapshots: Vec<FakeSnapshot>,
    /// What `info` reports as the bytes on the host (tests set it to play an install).
    #[serde(default)]
    pub actual_size: u64,
    /// A stand-in for the disk's bytes: `convert` keeps it, `snapshot -c` saves it, `snapshot -a` puts it back.
    #[serde(default)]
    pub content: String,
}

impl FakeImage {
    pub fn load(path: &Path) -> Option<FakeImage> {
        let img: FakeImage = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        (img.fake == "qcow2").then_some(img)
    }

    pub fn save(&self, path: &Path) {
        fs::write(path, serde_json::to_vec_pretty(self).unwrap()).unwrap();
    }

    pub fn new(size: u64) -> FakeImage {
        FakeImage {
            fake: "qcow2".into(),
            virtual_size: size,
            ..Default::default()
        }
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn fail(msg: &str) -> ! {
    eprintln!("qemu-img: {msg}");
    std::process::exit(1)
}

fn log(file: &Path, args: &[String]) {
    let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("fake-tools.log"))
    {
        let _ = writeln!(f, "qemu-img {}", args.join(" "));
    }
}

pub fn main(args: Vec<String>) {
    let positional: Vec<&String> = {
        // Drop flags and the values of flags that take one.
        let mut out = Vec::new();
        let mut it = args.iter().skip(1);
        while let Some(a) = it.next() {
            match a.as_str() {
                "-f" | "-F" | "-b" | "-O" | "-c" | "-a" | "-d" => {
                    it.next();
                }
                s if s.starts_with('-') => {}
                _ => out.push(a),
            }
        }
        out
    };
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    match args.first().map(String::as_str) {
        Some("create") => {
            let file = PathBuf::from(positional[0]);
            let size: u64 = positional[1].parse().unwrap_or_else(|_| fail("bad size"));
            let mut img = FakeImage::new(size);
            if let (Some(b), Some(f)) = (value("-b"), value("-F")) {
                img.backing = Some((b, f));
            }
            log(&file, &args);
            img.save(&file);
        }
        Some("convert") => {
            let src = PathBuf::from(positional[0]);
            let dst = PathBuf::from(positional[1]);
            let len = fs::metadata(&src)
                .unwrap_or_else(|e| fail(&format!("{}: {e}", src.display())))
                .len();
            log(&dst, &args);
            // A raw source (the OpenCore and provisioning disks) is kept beside the result so tests can read the
            // FAT volume the backend built.
            if value("-f").as_deref() == Some("raw") {
                let mut keep = dst.clone().into_os_string();
                keep.push(".raw");
                fs::copy(&src, PathBuf::from(keep)).unwrap();
            }
            // Like the real one: a qcow2 source becomes a flat qcow2 (no backing file, and no internal snapshots
            // since there is no `-l`); anything else is raw, as long as it is.
            let mut img = match FakeImage::load(&src) {
                Some(src_img) => FakeImage {
                    content: src_img.content,
                    ..FakeImage::new(src_img.virtual_size)
                },
                None => FakeImage::new(len),
            };
            img.backing = None;
            if args.iter().any(|a| a == "-p") {
                // `-p` rewrites one line with carriage returns.
                for pct in ["0.00", "25.00", "50.00", "75.00", "100.00"] {
                    print!("    ({pct}/100%)\r");
                }
                println!();
            }
            if std::env::var_os("FAKE_IMG_CONVERT_FAILS").is_some() {
                // A partial file is left behind, as a real failure can.
                img.save(&dst);
                fail("error while writing the copy");
            }
            img.save(&dst);
        }
        Some("info") => {
            let file = PathBuf::from(positional[0]);
            let out = match FakeImage::load(&file) {
                Some(img) => {
                    let mut v = json!({
                        "filename": file.display().to_string(),
                        "format": "qcow2",
                        "virtual-size": img.virtual_size,
                        "actual-size": std::env::var("FAKE_IMG_ACTUAL_SIZE")
                            .ok()
                            .and_then(|v| v.parse::<u64>().ok())
                            .unwrap_or(img.actual_size),
                    });
                    if let Some((b, _)) = &img.backing {
                        v["backing-filename"] = json!(b);
                    }
                    if !img.snapshots.is_empty() {
                        v["snapshots"] = img
                            .snapshots
                            .iter()
                            .enumerate()
                            .map(|(i, s)| {
                                json!({
                                    "id": (i + 1).to_string(),
                                    "name": s.name,
                                    "vm-state-size": s.vm_state_size,
                                    "date-sec": s.date_sec,
                                    "date-nsec": 0,
                                    "vm-clock-sec": 0,
                                    "vm-clock-nsec": 0,
                                })
                            })
                            .collect();
                    }
                    v
                }
                None => {
                    let len = fs::metadata(&file)
                        .unwrap_or_else(|e| fail(&format!("{}: {e}", file.display())))
                        .len();
                    json!({"filename": file.display().to_string(), "format": "raw", "virtual-size": len})
                }
            };
            println!("{out}");
        }
        Some("resize") => {
            let file = PathBuf::from(positional[0]);
            let size: u64 = positional[1].parse().unwrap_or_else(|_| fail("bad size"));
            let mut img = FakeImage::load(&file).unwrap_or_else(|| fail("not a qcow2 image"));
            if size < img.virtual_size {
                fail("Use the --shrink option to perform a shrink operation.");
            }
            log(&file, &args);
            img.virtual_size = size;
            img.save(&file);
        }
        Some("snapshot") => {
            let file = PathBuf::from(positional[0]);
            if args.iter().any(|a| a == "-f") {
                fail("unrecognized option '-f'");
            }
            let mut img = FakeImage::load(&file).unwrap_or_else(|| fail("not a qcow2 image"));
            log(&file, &args);
            if let Some(name) = value("-c") {
                img.snapshots.push(FakeSnapshot {
                    name,
                    vm_state_size: 0,
                    date_sec: now(),
                    content: img.content.clone(),
                });
            } else if let Some(name) = value("-a") {
                match img.snapshots.iter().find(|s| s.name == name) {
                    Some(s) => img.content = s.content.clone(),
                    None => fail(&format!(
                        "Could not apply snapshot '{name}': No such file or directory"
                    )),
                }
            } else if let Some(name) = value("-d") {
                let before = img.snapshots.len();
                img.snapshots.retain(|s| s.name != name);
                if img.snapshots.len() == before {
                    fail(&format!("Could not delete snapshot '{name}'"));
                }
            }
            img.save(&file);
        }
        other => fail(&format!("unsupported command {other:?}")),
    }
}
