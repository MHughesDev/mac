//! Downloads: a blocking HTTP client with progress, resume after an interruption and SHA-256 checks.
//!
//! - **Resume.** A download writes to `<name>.part` and renames it when it is complete and verified. When a
//!   `.part` file exists (the process was killed, the network dropped), the next call asks the server for the rest
//!   with a `Range` request and appends. A server that ignores `Range` (answers 200) makes the download start over.
//! - **Checks.** When the caller knows the file's SHA-256 ([`Request::sha256`]) it is checked over the whole file
//!   after the last byte; a mismatch deletes the file and fails. A file that is already in place with the right hash
//!   is not downloaded again.
//! - **Progress.** The callback gets the bytes done and the total (when the server says), at most about ten times a
//!   second, and once at the end.
//! - **Proxies** come from the usual environment variables (`HTTPS_PROXY`, `NO_PROXY`).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// One thing to download.
#[derive(Clone, Debug)]
pub struct Request {
    /// What the person sees in messages and progress ("OpenCore 1.0.8").
    pub what: String,
    pub url: String,
    /// Extra request headers (Apple's recovery download needs a cookie).
    pub headers: Vec<(String, String)>,
    /// The expected SHA-256 of the whole file, lowercase hex, when known.
    pub sha256: Option<String>,
}

impl Request {
    pub fn new(what: impl Into<String>, url: impl Into<String>) -> Self {
        Request {
            what: what.into(),
            url: url.into(),
            headers: Vec::new(),
            sha256: None,
        }
    }

    pub fn sha256(mut self, hex: impl Into<String>) -> Self {
        self.sha256 = Some(hex.into().to_ascii_lowercase());
        self
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

/// How far a download is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The stage word DeviceLab's `progress` event uses: `download`, `install`, `provision`.
    pub stage: &'static str,
    /// What is being worked on.
    pub what: String,
    pub done: u64,
    /// `None` when the total is unknown.
    pub total: Option<u64>,
}

impl Progress {
    /// 0 to 1, or `None` when the total is unknown.
    pub fn fraction(&self) -> Option<f64> {
        self.total
            .filter(|t| *t > 0)
            .map(|t| (self.done as f64 / t as f64).min(1.0))
    }
}

/// Receives progress. Cheap to clone and share.
#[derive(Clone)]
pub struct ProgressSink(Arc<dyn Fn(&Progress) + Send + Sync>);

impl ProgressSink {
    pub fn new(f: impl Fn(&Progress) + Send + Sync + 'static) -> Self {
        ProgressSink(Arc::new(f))
    }

    pub fn report(&self, p: &Progress) {
        (self.0)(p)
    }
}

impl std::fmt::Debug for ProgressSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProgressSink")
    }
}

/// The HTTP client every download uses.
// rustls marks the ring provider deprecated for lacking post-quantum key exchange; downloads of pinned, hash-checked files do not need it.
#[allow(deprecated)]
pub fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(30)))
        // A stalled connection fails after a minute without bytes; the next call resumes.
        .timeout_per_read(Some(Duration::from_secs(60)))
        .user_agent("macos-emulator")
        // The operating system's trust store, so a company proxy's certificate works as it does for the browser.
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                // ring, not aws-lc: it builds on Windows without NASM or a C toolchain beyond the default.
                .unversioned_rustls_crypto_provider(std::sync::Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .build(),
        )
        .build();
    ureq::Agent::new_with_config(config)
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// The SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Downloads `req` to `dest` (resuming, checking the SHA-256 when given). Does nothing when `dest` exists and
/// matches the SHA-256; without a SHA-256 an existing `dest` is trusted (callers that cannot check must verify
/// themselves, see [`fetch_part`]).
pub fn fetch(
    agent: &ureq::Agent,
    req: &Request,
    dest: &Path,
    stage: &'static str,
    progress: Option<&ProgressSink>,
) -> Result<()> {
    if let Some(want) = &req.sha256 {
        if dest.is_file() && sha256_file(dest).is_ok_and(|have| &have == want) {
            return Ok(());
        }
    } else if dest.is_file() {
        return Ok(());
    }
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
    }
    let part = part_path(dest);
    fetch_part(agent, req, &part, stage, progress)?;
    if let Some(want) = &req.sha256 {
        let have = sha256_file(&part).map_err(|e| Error::io(&part, e))?;
        if &have != want {
            let _ = fs::remove_file(&part);
            return Err(Error::download(
                &req.what,
                format!("the file's SHA-256 is {have}, not the pinned {want}; it was deleted"),
            ));
        }
    }
    fs::rename(&part, dest).map_err(|e| Error::io(dest, e))
}

/// Downloads into `part`, resuming when it already holds a prefix. Returns the file's length. Does not verify
/// anything: the caller does, then moves the file into place (or deletes it).
pub fn fetch_part(
    agent: &ureq::Agent,
    req: &Request,
    part: &Path,
    stage: &'static str,
    progress: Option<&ProgressSink>,
) -> Result<u64> {
    let have = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    let fail = |m: String| Error::download(&req.what, m);
    let mut call = agent.get(&req.url);
    for (k, v) in &req.headers {
        call = call.header(k, v);
    }
    if have > 0 {
        call = call.header("Range", format!("bytes={have}-"));
    }
    let mut resp = call.call().map_err(|e| fail(format!("{}: {e}", req.url)))?;
    let status = resp.status().as_u16();
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let (mut offset, total) = match status {
        206 => {
            // `Content-Range: bytes <from>-<to>/<total>`; it must continue exactly where the part ends.
            let range = header("content-range").unwrap_or_default();
            let from = range
                .strip_prefix("bytes ")
                .and_then(|r| r.split('-').next())
                .and_then(|n| n.trim().parse::<u64>().ok());
            if from != Some(have) {
                return Err(fail(format!(
                    "the server resumed at {from:?}, not at byte {have}"
                )));
            }
            let total = range.rsplit('/').next().and_then(|n| n.parse::<u64>().ok());
            (have, total)
        }
        200 => {
            let len = header("content-length").and_then(|n| n.parse::<u64>().ok());
            (0, len)
        }
        416 if have > 0 => {
            // Asked for bytes past the end: the part is the whole file (or longer, so wrong). Start over once.
            let _ = fs::remove_file(part);
            return fetch_part(agent, req, part, stage, progress);
        }
        s => return Err(fail(format!("{} answered HTTP {s}", req.url))),
    };
    let mut file = if offset == 0 {
        File::create(part).map_err(|e| Error::io(part, e))?
    } else {
        OpenOptions::new()
            .append(true)
            .open(part)
            .map_err(|e| Error::io(part, e))?
    };
    let report = |done: u64| {
        if let Some(p) = progress {
            p.report(&Progress {
                stage,
                what: req.what.clone(),
                done,
                total,
            });
        }
    };
    report(offset);
    let mut reader = resp.body_mut().as_reader();
    let mut buf = vec![0u8; 256 * 1024];
    let mut last = Instant::now();
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| fail(format!("the connection broke after {offset} bytes: {e}")))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| Error::io(part, e))?;
        offset += n as u64;
        if last.elapsed() >= Duration::from_millis(100) {
            report(offset);
            last = Instant::now();
        }
    }
    file.flush().map_err(|e| Error::io(part, e))?;
    if let Some(total) = total {
        if offset < total {
            return Err(fail(format!(
                "the connection ended after {offset} of {total} bytes; run it again to resume"
            )));
        }
    }
    report(offset);
    Ok(offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_part_names() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("a.bin");
        fs::write(&f, b"abc").unwrap();
        assert_eq!(
            sha256_file(&f).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(part_path(&f), tmp.path().join("a.bin.part"));
    }

    #[test]
    fn progress_fraction() {
        let p = |done, total| Progress {
            stage: "download",
            what: "x".into(),
            done,
            total,
        };
        assert_eq!(p(5, Some(10)).fraction(), Some(0.5));
        assert_eq!(p(5, None).fraction(), None);
        assert_eq!(p(20, Some(10)).fraction(), Some(1.0));
        assert_eq!(p(0, Some(0)).fraction(), None);
    }
}
