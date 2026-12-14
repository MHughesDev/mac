//! Downloads against fake servers on 127.0.0.1: the pinned OpenCore assets (a fake GitHub) and Apple's recovery
//! protocol (a fake Apple). Nothing here touches the network.

mod common;

use std::fs;
use std::sync::{Arc, Mutex};

use common::fake_http::{Resp, Server};
use common::fixtures::*;
use macos_emulator_core::macos::fetch::{self, Progress, ProgressSink, Request};
use macos_emulator_core::macos::opencore;
use macos_emulator_core::macos::recovery::{self, RecoveryClient};
use macos_emulator_core::Error;

fn client(apple: &FakeApple) -> RecoveryClient {
    RecoveryClient::new(apple.url()).with_public_key(test_key().0)
}

fn collect() -> (ProgressSink, Arc<Mutex<Vec<Progress>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    (
        ProgressSink::new(move |p| s.lock().unwrap().push(p.clone())),
        seen,
    )
}

// ----- plain downloads --------------------------------------------------------------------------------------------

#[test]
fn a_download_is_checked_against_its_sha256_and_reports_progress() {
    let body = noise(1, 700_000);
    let b = body.clone();
    let server = Server::start(move |req| Resp::bytes(req, &b, true));
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("out/file.bin");
    let (sink, seen) = collect();
    let req = Request::new("a file", format!("{}/f", server.base))
        .sha256(sha256_hex(&body).to_uppercase());
    fetch::fetch(&fetch::agent(), &req, &dest, "download", Some(&sink)).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), body);
    assert!(!dest.with_file_name("file.bin.part").exists());
    let seen = seen.lock().unwrap();
    let last = seen.last().unwrap();
    assert_eq!((last.done, last.total), (700_000, Some(700_000)));
    assert_eq!(last.stage, "download");
    assert_eq!(last.fraction(), Some(1.0));
    assert!(seen.windows(2).all(|w| w[0].done <= w[1].done), "monotonic");

    // Already in place with the right hash: not downloaded again.
    let before = server.hits("/f");
    fetch::fetch(&fetch::agent(), &req, &dest, "download", None).unwrap();
    assert_eq!(server.hits("/f"), before);
}

#[test]
fn a_wrong_hash_deletes_the_file_and_fails() {
    let server = Server::start(|_| Resp::ok("not what was pinned"));
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("f.bin");
    let req = Request::new("OpenCore 9.9", format!("{}/f", server.base)).sha256("00".repeat(32));
    let err = fetch::fetch(&fetch::agent(), &req, &dest, "download", None).unwrap_err();
    assert!(matches!(err, Error::Download { .. }), "{err}");
    let msg = err.to_string();
    assert!(
        msg.contains("OpenCore 9.9") && msg.contains("SHA-256"),
        "{msg}"
    );
    assert!(!dest.exists());
    assert!(
        !tmp.path().join("f.bin.part").exists(),
        "the bad bytes are not kept"
    );
}

#[test]
fn an_interrupted_download_resumes_with_a_range_request() {
    let body = noise(2, 900_000);
    let b = body.clone();
    let cut = Arc::new(Mutex::new(Some(300_000usize)));
    let server = Server::start(move |req| {
        let resp = Resp::bytes(req, &b, true);
        match cut.lock().unwrap().take() {
            Some(n) => resp.truncated(n),
            None => resp,
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("f.bin");
    let req = Request::new("big file", format!("{}/f", server.base)).sha256(sha256_hex(&body));
    let err = fetch::fetch(&fetch::agent(), &req, &dest, "download", None).unwrap_err();
    assert!(matches!(err, Error::Download { .. }), "{err}");
    let part = tmp.path().join("f.bin.part");
    let have = fs::metadata(&part).unwrap().len();
    assert!(have > 0 && have < 900_000, "a prefix was kept: {have}");

    fetch::fetch(&fetch::agent(), &req, &dest, "download", None).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), body);
    let second = server.requests().pop().unwrap();
    assert_eq!(
        second.header("range"),
        Some(format!("bytes={have}-").as_str())
    );
}

#[test]
fn a_server_that_ignores_range_restarts_the_download() {
    let body = noise(3, 400_000);
    let b = body.clone();
    let server = Server::start(move |req| Resp::bytes(req, &b, false));
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("f.bin");
    fs::write(tmp.path().join("f.bin.part"), &body[..1000]).unwrap();
    let req = Request::new("f", format!("{}/f", server.base)).sha256(sha256_hex(&body));
    fetch::fetch(&fetch::agent(), &req, &dest, "download", None).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), body);
}

#[test]
fn http_errors_are_download_errors() {
    let server = Server::start(|_| Resp::status(404));
    let tmp = tempfile::tempdir().unwrap();
    let req = Request::new("missing", format!("{}/nope", server.base));
    let err = fetch::fetch(
        &fetch::agent(),
        &req,
        &tmp.path().join("x"),
        "download",
        None,
    )
    .unwrap_err();
    assert!(err.to_string().contains("HTTP 404"), "{err}");
}

// ----- OpenCore assets --------------------------------------------------------------------------------------------

#[test]
fn opencore_assets_are_fetched_by_their_pinned_hashes() {
    let gh = FakeGithub::start();
    let tmp = tempfile::tempdir().unwrap();
    let archives = opencore::fetch_archives(&gh.manifest, tmp.path(), true, None).unwrap();
    assert!(archives.opencore.is_file());
    assert_eq!(archives.kexts.len(), 2);
    // A second call finds them in the cache.
    let hits = gh.server.hits("/");
    opencore::fetch_archives(&gh.manifest, tmp.path(), true, None).unwrap();
    assert_eq!(gh.server.hits("/"), hits);

    // A tampered pin fails, and nothing bad stays in the cache.
    let mut bad = gh.manifest.clone();
    bad.opencore.sha256 = "ab".repeat(32);
    bad.opencore.version = "0.0.1".into();
    let err = opencore::fetch_archives(&bad, tmp.path(), false, None).unwrap_err();
    assert!(err.to_string().contains("pinned"), "{err}");
    assert!(!tmp.path().join("opencore/OpenCore-0.0.1.zip").exists());
}

// ----- Apple's recovery protocol ----------------------------------------------------------------------------------

#[test]
fn recovery_downloads_verifies_and_asks_the_right_board() {
    let apple = FakeApple::start();
    let tmp = tempfile::tempdir().unwrap();
    let (sink, seen) = collect();
    let c = client(&apple).with_progress(Some(sink));
    let image = c.download("26.1", &tmp.path().join("26")).unwrap();
    let board = recovery::release_for("26").unwrap().board_id;
    assert_eq!(apple.boards.lock().unwrap().as_slice(), [board]);
    assert_eq!(image.product, "062-00001");
    assert_eq!(fs::read(&image.dmg).unwrap(), image_for(board));
    assert!(image.chunklist.is_file());
    assert!(!tmp.path().join("26/BaseSystem.dmg.part").exists());
    let seen = seen.lock().unwrap();
    let stages: Vec<&str> = seen.iter().map(|p| p.stage).collect();
    assert!(
        stages.contains(&"download") && stages.contains(&"verify"),
        "{stages:?}"
    );
    assert!(seen.iter().any(|p| p.stage == "download"
        && p.what.contains("Tahoe")
        && p.done as usize == IMAGE_LEN));

    // Cached: no second trip to Apple.
    let again = c.download("26", &tmp.path().join("26")).unwrap();
    assert_eq!(again.dmg, image.dmg);
    assert_eq!(apple.asks.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(RecoveryClient::cached(&tmp.path().join("26")).is_some());
}

#[test]
fn every_release_up_to_macos_26_asks_for_its_own_board() {
    let apple = FakeApple::start();
    let tmp = tempfile::tempdir().unwrap();
    let c = client(&apple);
    for r in recovery::RELEASES {
        c.download(r.major, &tmp.path().join(r.major)).unwrap();
    }
    let asked = apple.boards.lock().unwrap().clone();
    let want: Vec<&str> = recovery::RELEASES.iter().map(|r| r.board_id).collect();
    assert_eq!(asked, want);
    let err = c.download("27", &tmp.path().join("27")).unwrap_err();
    assert!(matches!(err, Error::InvalidSpec(_)), "{err}");
}

#[test]
fn an_interrupted_recovery_download_resumes() {
    let apple = FakeApple::start();
    apple.behavior.lock().unwrap().truncate_dmg_once = Some(1_500_000);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("15");
    let c = client(&apple);
    let err = c.download("15", &dir).unwrap_err();
    assert!(matches!(err, Error::Download { .. }), "{err}");
    let have = fs::metadata(dir.join("BaseSystem.dmg.part")).unwrap().len();
    assert!(have > 0 && (have as usize) < IMAGE_LEN, "{have}");
    assert!(RecoveryClient::cached(&dir).is_none());

    let image = c.download("15", &dir).unwrap();
    let board = recovery::release_for("15").unwrap().board_id;
    assert_eq!(fs::read(image.dmg).unwrap(), image_for(board));
    let ranged = apple
        .server
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("BaseSystem.dmg"))
        .filter_map(|r| r.header("range").map(str::to_string))
        .collect::<Vec<_>>();
    assert_eq!(ranged, [format!("bytes={have}-")]);
}

#[test]
fn a_new_product_discards_the_old_partial_download() {
    let apple = FakeApple::start();
    apple.behavior.lock().unwrap().truncate_dmg_once = Some(1_000_000);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("14");
    let c = client(&apple);
    c.download("14", &dir).unwrap_err();
    assert!(dir.join("BaseSystem.dmg.part").exists());
    // Apple publishes a new build between the two attempts.
    apple.behavior.lock().unwrap().product = "062-00002".into();
    let image = c.download("14", &dir).unwrap();
    assert_eq!(image.product, "062-00002");
    let ranged = apple
        .server
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("BaseSystem.dmg") && r.header("range").is_some())
        .count();
    assert_eq!(ranged, 0, "the old bytes were not reused");
}

#[test]
fn a_corrupt_image_is_rejected_and_not_kept() {
    let apple = FakeApple::start();
    apple.behavior.lock().unwrap().corrupt_image = true;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("13");
    let err = client(&apple).download("13", &dir).unwrap_err().to_string();
    assert!(
        err.contains("chunk 2") && err.contains("signed hash"),
        "{err}"
    );
    assert!(!dir.join("BaseSystem.dmg").exists());
    assert!(!dir.join("BaseSystem.dmg.part").exists());
    assert!(RecoveryClient::cached(&dir).is_none());
}

#[test]
fn a_chunklist_with_the_wrong_signature_is_rejected() {
    let apple = FakeApple::start();
    apple.behavior.lock().unwrap().bad_signature = true;
    let tmp = tempfile::tempdir().unwrap();
    let err = client(&apple)
        .download("12", &tmp.path().join("12"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("signature"), "{err}");
    assert!(!tmp.path().join("12/BaseSystem.chunklist").exists());

    // And a chunklist signed by someone else is not Apple's.
    let apple = FakeApple::start();
    let err = RecoveryClient::new(apple.url())
        .download("12", &tmp.path().join("12b"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("signature"), "{err}");
}

#[test]
fn a_server_without_range_support_still_finishes_a_resumed_recovery_download() {
    let apple = FakeApple::start();
    {
        let mut b = apple.behavior.lock().unwrap();
        b.truncate_dmg_once = Some(800_000);
        b.no_ranges = true;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("11");
    let c = client(&apple);
    c.download("11", &dir).unwrap_err();
    let image = c.download("11", &dir).unwrap();
    assert!(image.dmg.is_file());
}

#[test]
fn the_apple_server_refusing_a_board_is_a_clear_error() {
    let server = Server::start(|req| match req.path.as_str() {
        "/" => Resp::ok("").header("Set-Cookie", "session=x"),
        _ => Resp::status(404),
    });
    let tmp = tempfile::tempdir().unwrap();
    let err = RecoveryClient::new(&server.base)
        .download("26", &tmp.path().join("26"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("HTTP 404") && err.contains("Mac-27AD2F918AE68F61"),
        "{err}"
    );

    let server = Server::start(|_| Resp::ok("hello"));
    let err = RecoveryClient::new(&server.base)
        .download("26", &tmp.path().join("26b"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("session cookie"), "{err}");
}
