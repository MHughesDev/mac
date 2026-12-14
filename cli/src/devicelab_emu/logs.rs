//! The emulator's log lines (`logs`), kept per device and for the emulator itself, and the redaction of secrets.
//!
//! No line, error message or event text may carry the control token, a guest token or a screen password
//! (emulator-protocol.md, Security): every secret the emulator holds is registered here, and [`Logs::redact`]
//! replaces it with `***` in text that came from elsewhere (QEMU's output, a core error) before it is logged or
//! sent.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use serde_json::{json, Value};

use super::time;

/// Lines kept per log; the spec asks for at least 1000.
const KEEP: usize = 2000;

#[derive(Clone, Debug)]
struct Entry {
    ts: i64,
    level: &'static str,
    source: String,
    device: Option<String>,
    message: String,
}

#[derive(Default)]
struct Inner {
    lines: HashMap<Option<String>, VecDeque<Entry>>,
    last_ts: HashMap<Option<String>, i64>,
    secrets: Vec<String>,
}

/// All logs of one emulator process.
#[derive(Default)]
pub struct Logs {
    inner: Mutex<Inner>,
}

impl Logs {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers a secret to hide from every text that passes [`redact`](Self::redact). Too-short values are
    /// ignored: they would blank ordinary words.
    pub fn add_secret(&self, secret: &str) {
        if secret.len() >= 6 {
            let mut g = self.lock();
            if !g.secrets.iter().any(|s| s == secret) {
                g.secrets.push(secret.to_string());
            }
        }
    }

    pub fn remove_secret(&self, secret: &str) {
        self.lock().secrets.retain(|s| s != secret);
    }

    /// `text` with every registered secret replaced by `***`.
    pub fn redact(&self, text: &str) -> String {
        let g = self.lock();
        let mut out = text.to_string();
        for s in &g.secrets {
            if out.contains(s.as_str()) {
                out = out.replace(s.as_str(), "***");
            }
        }
        out
    }

    /// Adds a line to the emulator's log (`device` None) or a device's, and writes it to standard error.
    pub fn log(&self, device: Option<&str>, level: &'static str, source: &str, message: &str) {
        let message = self.redact(message);
        let mut g = self.lock();
        let key = device.map(String::from);
        let mut ts = time::now_micros();
        if let Some(&last) = g.last_ts.get(&key) {
            if ts <= last {
                ts = last + 1; // strictly later than the line before
            }
        }
        g.last_ts.insert(key.clone(), ts);
        eprintln!(
            "{} {level:<7} {source}{}: {message}",
            time::rfc3339(ts),
            device.map(|d| format!(" [{d}]")).unwrap_or_default()
        );
        let q = g.lines.entry(key).or_default();
        q.push_back(Entry {
            ts,
            level,
            source: source.to_string(),
            device: device.map(String::from),
            message,
        });
        while q.len() > KEEP {
            q.pop_front();
        }
    }

    /// The lines of one log strictly after `since` (microseconds), at most `limit`, and whether more follow.
    pub fn query(
        &self,
        device: Option<&str>,
        since: Option<i64>,
        limit: usize,
    ) -> (Vec<Value>, bool) {
        let g = self.lock();
        let Some(q) = g.lines.get(&device.map(String::from)) else {
            return (vec![], false);
        };
        let mut matching = q.iter().filter(|e| since.is_none_or(|s| e.ts > s));
        let entries: Vec<Value> = matching
            .by_ref()
            .take(limit)
            .map(|e| {
                json!({
                    "ts": time::rfc3339(e.ts),
                    "level": e.level,
                    "source": e.source,
                    "device": e.device,
                    "message": e.message,
                })
            })
            .collect();
        let more = matching.next().is_some();
        (entries, more)
    }

    /// Forgets a deleted device's lines.
    pub fn drop_device(&self, device: &str) {
        let mut g = self.lock();
        let key = Some(device.to_string());
        g.lines.remove(&key);
        g.last_ts.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_strictly_increasing_and_since_reads_each_line_once() {
        let logs = Logs::new();
        for i in 0..50 {
            logs.log(None, "info", "emulator", &format!("line {i}"));
        }
        let (all, more) = logs.query(None, None, 1000);
        assert_eq!((all.len(), more), (50, false));
        let ts: Vec<&str> = all.iter().map(|e| e["ts"].as_str().unwrap()).collect();
        assert!(ts.windows(2).all(|w| w[0] < w[1]), "{ts:?}");
        let (page, more) = logs.query(None, None, 10);
        assert_eq!((page.len(), more), (10, true));
        let last = time::parse_rfc3339(page[9]["ts"].as_str().unwrap()).unwrap();
        let (rest, more) = logs.query(None, Some(last), 1000);
        assert_eq!((rest.len(), more), (40, false));
        assert_eq!(rest[0]["message"], "line 10");
        // A device's log is separate and goes with the device.
        logs.log(Some("d1"), "warning", "qemu", "hello");
        assert_eq!(logs.query(Some("d1"), None, 5).0[0]["device"], "d1");
        assert_eq!(logs.query(None, None, 1000).0.len(), 50);
        logs.drop_device("d1");
        assert!(logs.query(Some("d1"), None, 5).0.is_empty());
    }

    #[test]
    fn secrets_become_stars() {
        let logs = Logs::new();
        logs.add_secret("tok-0123456789abcdefABCDEF");
        logs.add_secret("x7Kp2qLm");
        logs.add_secret("ab"); // too short to hide
        logs.log(
            None,
            "error",
            "qemu",
            "failed with tok-0123456789abcdefABCDEF and x7Kp2qLm, ab",
        );
        let (e, _) = logs.query(None, None, 5);
        assert_eq!(e[0]["message"], "failed with *** and ***, ab");
        logs.remove_secret("x7Kp2qLm");
        assert_eq!(logs.redact("x7Kp2qLm"), "x7Kp2qLm");
    }

    #[test]
    fn only_the_newest_lines_are_kept() {
        let logs = Logs::new();
        for i in 0..(KEEP + 10) {
            logs.log(None, "debug", "emulator", &i.to_string());
        }
        let (all, _) = logs.query(None, None, 1000);
        assert_eq!(all[0]["message"], "10");
    }
}
