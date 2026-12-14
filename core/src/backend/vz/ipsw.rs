//! Restore images (IPSW files): the ones on disk and what their names say.
//!
//! Apple names them `UniversalMac_<version>_<build>_Restore.ipsw`. The version in the name is what the emulator
//! offers as an image (`macos-15.2`), so a person can drop any IPSW into the folder and get that macOS, with no
//! list to keep up to date. The special image `macos-latest` asks Apple (through the helper) for the newest one
//! this Mac supports and downloads it into the same folder.

use std::path::{Path, PathBuf};

/// The version that means "the newest macOS this Mac can run".
pub const LATEST: &str = "latest";

/// One restore image on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ipsw {
    pub path: PathBuf,
    /// `15.2`, from the file name.
    pub version: String,
    pub build: Option<String>,
}

/// The version (and build) a restore image's file name says.
pub fn parse_name(file_name: &str) -> Option<(String, Option<String>)> {
    let stem = file_name.strip_suffix(".ipsw")?;
    let is_version = |t: &str| {
        !t.is_empty()
            && t.split('.').count() <= 3
            && t.split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let parts: Vec<&str> = stem.split('_').collect();
    let at = parts.iter().position(|t| is_version(t))?;
    let build = parts
        .get(at + 1)
        .filter(|b| {
            b.len() >= 4
                && b.bytes().all(|c| c.is_ascii_alphanumeric())
                && b.bytes().next().is_some_and(|c| c.is_ascii_digit())
                && **b != "Restore"
        })
        .map(|b| b.to_string());
    Some((parts[at].to_string(), build))
}

/// The restore images in `dir`, newest version first. A folder that does not exist has none.
pub fn scan(dir: &Path) -> Vec<Ipsw> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<Ipsw> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (version, build) = parse_name(&name)?;
            e.path().is_file().then(|| Ipsw {
                path: e.path(),
                version,
                build,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        key(&b.version)
            .cmp(&key(&a.version))
            .then(a.path.cmp(&b.path))
    });
    out.dedup_by(|a, b| a.version == b.version);
    out
}

fn key(version: &str) -> Vec<u32> {
    version.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// The image for `version` (`15.2`; or `15`, which matches the newest 15.x).
pub fn find<'a>(images: &'a [Ipsw], version: &str) -> Option<&'a Ipsw> {
    images.iter().find(|i| i.version == version).or_else(|| {
        images
            .iter()
            .find(|i| i.version.split('.').next() == Some(version))
    })
}

/// The protocol image id of a version: `macos-15.2`.
pub fn image_id(version: &str) -> String {
    format!("macos-{version}")
}

/// The file name the helper's download of `url` is kept under, when its last path segment is a restore image name.
pub fn name_from_url(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let last = path.rsplit('/').next()?;
    parse_name(last).map(|_| last.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_names_give_version_and_build() {
        assert_eq!(
            parse_name("UniversalMac_15.2_24C101_Restore.ipsw"),
            Some(("15.2".into(), Some("24C101".into())))
        );
        assert_eq!(
            parse_name("UniversalMac_26.0.1_25A362_Restore.ipsw"),
            Some(("26.0.1".into(), Some("25A362".into())))
        );
        assert_eq!(parse_name("macos_14.ipsw"), Some(("14".into(), None)));
        assert_eq!(parse_name("notes.txt"), None);
        assert_eq!(parse_name("mine.ipsw"), None);
    }

    #[test]
    fn the_folder_is_scanned_newest_first_and_versions_are_found() {
        let tmp = tempfile::tempdir().unwrap();
        for n in [
            "UniversalMac_14.6_23G80_Restore.ipsw",
            "UniversalMac_15.2_24C101_Restore.ipsw",
            "UniversalMac_15.1_24B83_Restore.ipsw",
            "readme.txt",
        ] {
            std::fs::write(tmp.path().join(n), b"x").unwrap();
        }
        let images = scan(tmp.path());
        let versions: Vec<&str> = images.iter().map(|i| i.version.as_str()).collect();
        assert_eq!(versions, ["15.2", "15.1", "14.6"]);
        assert_eq!(find(&images, "15.1").unwrap().version, "15.1");
        assert_eq!(find(&images, "15").unwrap().version, "15.2");
        assert!(find(&images, "13").is_none());
        assert!(scan(&tmp.path().join("nope")).is_empty());
        assert_eq!(image_id("15.2"), "macos-15.2");
    }

    #[test]
    fn a_download_keeps_the_name_in_its_url() {
        assert_eq!(
            name_from_url(
                "https://updates.cdn-apple.com/x/UniversalMac_15.2_24C101_Restore.ipsw?a=b"
            ),
            Some("UniversalMac_15.2_24C101_Restore.ipsw".into())
        );
        assert_eq!(name_from_url("https://example.com/download"), None);
    }
}
