//! The pinned OpenCore release and kexts, for real: downloads them from GitHub, checks the pinned hashes, builds the
//! device's OpenCore files from the release's own `Docs/Sample.plist`, and runs the release's own `ocvalidate`
//! (Linux build) over the generated `config.plist`. This is what catches a pin bumped without updating the
//! `config.plist` edits.
//!
//! Skipped unless `MACOS_EMULATOR_REAL_ASSETS=1`. Needs the network; the CI `qemu` job runs it.

use std::io::Read;
use std::path::Path;

use macos_emulator_core::macos::opencore::{self, Manifest};
use macos_emulator_core::macos::smbios::{OsEntropy, Smbios};

fn enabled() -> bool {
    std::env::var("MACOS_EMULATOR_REAL_ASSETS").is_ok_and(|v| v == "1")
}

#[test]
fn the_pinned_assets_download_and_the_generated_config_validates() {
    if !enabled() {
        eprintln!("skipped: set MACOS_EMULATOR_REAL_ASSETS=1");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let manifest = Manifest::pinned();
    let archives = opencore::fetch_archives(&manifest, tmp.path(), true, None).unwrap();
    let smbios = Smbios::generate("MacPro7,1", "52:54:00:0f:1e:2d", &mut OsEntropy).unwrap();
    let files = opencore::disk_files(&archives, &smbios, (1920, 1080)).unwrap();
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    for want in [
        "EFI/BOOT/BOOTx64.efi",
        "EFI/OC/OpenCore.efi",
        "EFI/OC/Drivers/OpenRuntime.efi",
        "EFI/OC/Drivers/OpenHfsPlus.efi",
        "EFI/OC/Kexts/Lilu.kext/Contents/Info.plist",
        "EFI/OC/Kexts/Lilu.kext/Contents/MacOS/Lilu",
        "EFI/OC/Kexts/RestrictEvents.kext/Contents/MacOS/RestrictEvents",
        "EFI/OC/config.plist",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    assert!(
        names.iter().all(|n| !n.contains(".dSYM")),
        "no debug symbols on the disk"
    );

    // Lay the files out as on the disk and validate the config next to them.
    let efi = tmp.path().join("disk");
    for (name, bytes) in &files {
        let p = efi.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }
    for dir in ["ACPI", "Tools", "Resources"] {
        std::fs::create_dir_all(efi.join("EFI/OC").join(dir)).unwrap();
    }
    if !cfg!(target_os = "linux") {
        eprintln!("ocvalidate check skipped: only the Linux build is run here");
        return;
    }
    let tool = tmp.path().join("ocvalidate");
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&archives.opencore).unwrap()).unwrap();
    let mut bytes = Vec::new();
    zip.by_name("Utilities/ocvalidate/ocvalidate.linux")
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    std::fs::write(&tool, bytes).unwrap();
    make_executable(&tool);
    let out = std::process::Command::new(&tool)
        .arg(efi.join("EFI/OC/config.plist"))
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("{text}");
    assert!(
        out.status.success() && text.contains("No issues found"),
        "ocvalidate: {text}"
    );
}

#[cfg(unix)]
fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(not(unix))]
fn make_executable(_: &Path) {}
