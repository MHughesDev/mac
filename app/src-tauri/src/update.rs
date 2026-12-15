//! The update check (MAC-E6): asks GitHub whether a newer release exists and says so. It never downloads or
//! installs anything: the window shows a notice with a link to the release page, and the person decides.
//!
//! The release feed is read through [`ReleaseSource`], so tests use a fake. [`HttpSource`] is the real one: one GET
//! of `/repos/MHughesDev/mac/releases/latest`, which GitHub answers with the newest published release that is
//! neither a draft nor a pre-release.

use std::io::Read;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The repository the releases are in.
pub const REPOSITORY: &str = "MHughesDev/mac";
/// Where the check asks, unless `MACOS_EMULATOR_UPDATE_URL` names another server (tests, mirrors).
pub const DEFAULT_API: &str = "https://api.github.com";
/// The environment variable that replaces [`DEFAULT_API`].
pub const API_ENV: &str = "MACOS_EMULATOR_UPDATE_URL";
/// The answer is a small JSON document; anything bigger is not GitHub's.
const MAX_BODY: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

/// A release newer than the running app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateNotice {
    /// The running version.
    pub current: String,
    /// The newer version, without the leading `v`.
    pub latest: String,
    /// The release's page on GitHub (never a download link: the person chooses what to install).
    pub url: String,
    /// The release's title, when it has one.
    pub name: Option<String>,
}

/// Where the newest release comes from.
pub trait ReleaseSource {
    /// The JSON GitHub gives for the latest release, or `None` when the repository has no release yet.
    fn latest_release(&self) -> Result<Option<String>, String>;
}

/// GitHub's API over HTTP.
pub struct HttpSource {
    api: String,
}

impl HttpSource {
    pub fn new(api: impl Into<String>) -> Self {
        HttpSource {
            api: api.into().trim_end_matches('/').to_string(),
        }
    }

    /// GitHub, or the server `MACOS_EMULATOR_UPDATE_URL` names.
    pub fn from_env() -> Self {
        Self::new(std::env::var(API_ENV).unwrap_or_else(|_| DEFAULT_API.to_string()))
    }
}

impl ReleaseSource for HttpSource {
    fn latest_release(&self) -> Result<Option<String>, String> {
        let url = format!("{}/repos/{REPOSITORY}/releases/latest", self.api);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .build()
            .into();
        let mut response = agent
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header(
                "User-Agent",
                concat!("macos-emulator/", env!("CARGO_PKG_VERSION")),
            )
            .call()
            .map_err(|e| format!("could not reach {url}: {e}"))?;
        let status = response.status().as_u16();
        match status {
            200 => {
                let mut body = String::new();
                response
                    .body_mut()
                    .as_reader()
                    .take(MAX_BODY)
                    .read_to_string(&mut body)
                    .map_err(|e| format!("could not read the answer from {url}: {e}"))?;
                Ok(Some(body))
            }
            404 => Ok(None),
            other => Err(format!("{url} answered HTTP {other}")),
        }
    }
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    name: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// A version as `MAJOR.MINOR.PATCH`, with an optional leading `v` and an optional pre-release suffix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    /// A final release sorts after its own pre-releases.
    is_final: bool,
}

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let text = text.split('+').next()?; // build metadata does not count
        let (numbers, suffix) = match text.split_once('-') {
            Some((n, s)) => (n, Some(s)),
            None => (text, None),
        };
        let mut parts = numbers.split('.');
        let mut next = || -> Option<u64> {
            let p = parts.next()?;
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()
        };
        let (major, minor, patch) = (next()?, next()?, next()?);
        if parts.next().is_some() || suffix.is_some_and(str::is_empty) {
            return None;
        }
        Some(Version {
            major,
            minor,
            patch,
            is_final: suffix.is_none(),
        })
    }
}

/// Whether `url` is a page of this repository's releases (the only kind the window opens).
pub fn is_release_url(url: &str) -> bool {
    let prefix = format!("https://github.com/{REPOSITORY}/releases");
    match url.strip_prefix(&prefix) {
        Some(rest) => {
            (rest.is_empty() || rest.starts_with('/'))
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
        }
        None => false,
    }
}

/// Compares the running version with the newest release. `Ok(None)`: up to date, no release, or a release that is
/// a draft or pre-release. `Err`: the source failed or its answer was not a release; the caller may ignore it.
pub fn check(current: &str, source: &dyn ReleaseSource) -> Result<Option<UpdateNotice>, String> {
    let running = Version::parse(current)
        .ok_or_else(|| format!("the running version {current:?} is not MAJOR.MINOR.PATCH"))?;
    let Some(body) = source.latest_release()? else {
        return Ok(None);
    };
    let release: Release =
        serde_json::from_str(&body).map_err(|e| format!("the release answer is not JSON: {e}"))?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let newest = Version::parse(&release.tag_name)
        .ok_or_else(|| format!("the release tag {:?} is not a version", release.tag_name))?;
    if newest <= running {
        return Ok(None);
    }
    if !is_release_url(&release.html_url) {
        return Err(format!(
            "the release page {:?} is not on github.com/{REPOSITORY}",
            release.html_url
        ));
    }
    Ok(Some(UpdateNotice {
        current: current.trim().trim_start_matches('v').to_string(),
        latest: release.tag_name.trim().trim_start_matches('v').to_string(),
        url: release.html_url,
        name: release.name.filter(|n| !n.trim().is_empty()),
    }))
}

/// Opens a release page in the person's browser. Only a [`is_release_url`] address is accepted.
pub fn open_release_page(url: &str) -> Result<(), String> {
    if !is_release_url(url) {
        return Err("only this project's release pages can be opened".into());
    }
    #[cfg(target_os = "windows")]
    let mut cmd = {
        // `start` is a cmd builtin; the URL holds only letters, digits and `/._-`, so cmd's quoting cannot matter.
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("could not open {url}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    struct Fixed(Result<Option<String>, String>);
    impl ReleaseSource for Fixed {
        fn latest_release(&self) -> Result<Option<String>, String> {
            self.0.clone()
        }
    }

    fn release(tag: &str) -> String {
        format!(
            r#"{{"tag_name":"{tag}","name":"macOS Emulator {tag}","html_url":"https://github.com/MHughesDev/mac/releases/tag/{tag}","draft":false,"prerelease":false,"assets":[]}}"#
        )
    }

    #[test]
    fn versions_order_numerically() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("v1.0.0") > v("0.99.99"));
        assert!(v("1.2.3") == v("v1.2.3"));
        assert!(v("1.0.0") > v("1.0.0-rc.1"));
        assert!(v("1.0.0+build5") == v("1.0.0"));
        for bad in [
            "", "1", "1.2", "1.2.3.4", "a.b.c", "1.2.x", "1.2.3-", "-1.0.0", "1..3",
        ] {
            assert!(Version::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn a_newer_release_gives_a_notice() {
        let notice = check("0.1.0", &Fixed(Ok(Some(release("v0.2.0")))))
            .unwrap()
            .unwrap();
        assert_eq!(notice.current, "0.1.0");
        assert_eq!(notice.latest, "0.2.0");
        assert_eq!(
            notice.url,
            "https://github.com/MHughesDev/mac/releases/tag/v0.2.0"
        );
        assert_eq!(notice.name.as_deref(), Some("macOS Emulator v0.2.0"));
    }

    #[test]
    fn the_same_or_an_older_release_gives_nothing() {
        assert_eq!(
            check("0.2.0", &Fixed(Ok(Some(release("v0.2.0"))))),
            Ok(None)
        );
        assert_eq!(
            check("0.3.0", &Fixed(Ok(Some(release("v0.2.0"))))),
            Ok(None)
        );
    }

    #[test]
    fn no_release_yet_gives_nothing() {
        assert_eq!(check("0.1.0", &Fixed(Ok(None))), Ok(None));
    }

    #[test]
    fn drafts_and_prereleases_are_ignored() {
        for flag in ["draft", "prerelease"] {
            let body = release("v9.0.0")
                .replace(&format!("\"{flag}\":false"), &format!("\"{flag}\":true"));
            assert_eq!(check("0.1.0", &Fixed(Ok(Some(body)))), Ok(None), "{flag}");
        }
    }

    #[test]
    fn a_bad_answer_is_an_error_not_a_notice() {
        assert!(check("0.1.0", &Fixed(Ok(Some("<html>".into())))).is_err());
        assert!(check("0.1.0", &Fixed(Ok(Some(release("nightly"))))).is_err());
        assert!(check("0.1.0", &Fixed(Err("offline".into()))).is_err());
        assert!(check("dev", &Fixed(Ok(Some(release("v1.0.0"))))).is_err());
        let foreign = release("v1.0.0").replace(
            "https://github.com/MHughesDev/mac/",
            "https://evil.example/",
        );
        assert!(check("0.1.0", &Fixed(Ok(Some(foreign)))).is_err());
    }

    #[test]
    fn only_this_projects_release_pages_are_release_urls() {
        assert!(is_release_url(
            "https://github.com/MHughesDev/mac/releases/tag/v0.2.0"
        ));
        assert!(is_release_url("https://github.com/MHughesDev/mac/releases"));
        for bad in [
            "http://github.com/MHughesDev/mac/releases/tag/v1",
            "https://github.com/MHughesDev/mac/releases-evil",
            "https://github.com/MHughesDev/mac/releases/tag/v1&calc",
            "https://github.com/MHughesDev/mac/releases/tag/v1 x",
            "https://github.com/other/mac/releases/tag/v1",
            "file:///etc/passwd",
        ] {
            assert!(!is_release_url(bad), "{bad}");
        }
        assert!(open_release_page("https://example.com").is_err());
    }

    /// A fake GitHub on a loopback port: answers each request with the next canned response and records the
    /// request line and headers.
    struct FakeServer {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
    }

    fn fake_server(responses: Vec<(u16, String)>) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for (status, body) in responses {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                seen.lock().unwrap().push(head);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let mut stream = stream;
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        FakeServer { base, requests }
    }

    #[test]
    fn the_http_source_asks_for_the_latest_release_and_finds_an_update() {
        let server = fake_server(vec![(200, release("v0.2.0"))]);
        let notice = check("0.1.0", &HttpSource::new(&server.base))
            .unwrap()
            .unwrap();
        assert_eq!(notice.latest, "0.2.0");
        let requests = server.requests.lock().unwrap();
        assert!(
            requests[0].starts_with("GET /repos/MHughesDev/mac/releases/latest HTTP/1.1"),
            "{}",
            requests[0]
        );
        assert!(
            requests[0]
                .to_lowercase()
                .contains("user-agent: macos-emulator/"),
            "{}",
            requests[0]
        );
    }

    #[test]
    fn the_http_source_treats_404_as_no_release_and_other_statuses_as_errors() {
        let server = fake_server(vec![
            (404, "{}".into()),
            (500, "oops".into()),
            (403, "rate limited".into()),
        ]);
        let source = HttpSource::new(&server.base);
        assert_eq!(check("0.1.0", &source), Ok(None));
        assert!(check("0.1.0", &source).unwrap_err().contains("HTTP 500"));
        assert!(check("0.1.0", &source).unwrap_err().contains("HTTP 403"));
    }

    #[test]
    fn the_http_source_reports_an_unreachable_server() {
        // A port nothing listens on: bind, note the port, drop the listener.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let err = check(
            "0.1.0",
            &HttpSource::new(format!("http://127.0.0.1:{port}")),
        )
        .unwrap_err();
        assert!(err.contains("could not reach"), "{err}");
    }
}
