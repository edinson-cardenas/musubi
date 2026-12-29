mod library;
mod zip;

use super::install;
use super::manifest::{self, Manifest};
use std::cell::Cell;
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};

const GOOD_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn sample_assets(workspace: &Path) -> (Manifest, PathBuf) {
    let downloads = workspace.join("downloads");
    let data = format!(
        r#"
[[model]]
id = "sample"
role = "test"
url = "https://example.invalid/fixture"
sha256 = "{GOOD_SHA256}"
version = "2"
license = "Apache-2.0"
license_url = "https://example.invalid/license"
optional = false
"#
    );
    let path = workspace.join("manifest.toml");
    fs::write(&path, data).unwrap();
    (manifest::load(&path).unwrap(), downloads)
}

#[test]
fn mocked_install_checks_hash_replaces_old_resource_and_reuses_verified_file() {
    let workspace = tempfile::tempdir().unwrap();
    let (manifest, downloads) = sample_assets(workspace.path());
    fs::create_dir(&downloads).unwrap();
    let active = downloads.join("sample");
    fs::write(&active, b"old resource").unwrap();

    let mut output = Vec::new();
    install(&manifest, &downloads, &mut output, |_| {
        Ok(Cursor::new(b"abc"))
    })
    .unwrap();
    assert_eq!(fs::read(&active).unwrap(), b"abc");
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 1);
    assert!(String::from_utf8_lossy(&output).contains("licencia: Apache-2.0"));

    let mut output = Vec::new();
    install::<Cursor<&[u8]>>(&manifest, &downloads, &mut output, |_| {
        panic!("a file with a verified digest must not be downloaded again");
    })
    .unwrap();
    assert!(String::from_utf8_lossy(&output).contains("ya verificado"));
}

#[test]
fn wrong_digest_keeps_previous_resource_and_cleans_temporary_file() {
    let workspace = tempfile::tempdir().unwrap();
    let (manifest, downloads) = sample_assets(workspace.path());
    fs::create_dir(&downloads).unwrap();
    let active = downloads.join("sample");
    let previous = b"existing resource from the previous manifest revision";
    fs::write(&active, previous).unwrap();

    let error = install(&manifest, &downloads, &mut Vec::new(), |_| {
        Ok(Cursor::new(b"bad"))
    })
    .unwrap_err();
    assert!(format!("{error:#}").contains("SHA-256 distinto"));
    assert_eq!(fs::read(&active).unwrap(), previous);
    assert_eq!(fs::read_dir(downloads).unwrap().count(), 1);
}

#[test]
fn interrupted_transfer_never_activates_partial_data_or_discloses_source_error() {
    struct InterruptedSource<'a> {
        active: &'a Path,
        observed: &'a Cell<bool>,
    }

    impl Read for InterruptedSource<'_> {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            assert_eq!(fs::read(self.active).unwrap(), b"previous-good-value");
            self.observed.set(true);
            Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "private-url-marker",
            ))
        }
    }

    let workspace = tempfile::tempdir().unwrap();
    let (manifest, downloads) = sample_assets(workspace.path());
    fs::create_dir(&downloads).unwrap();
    let active = downloads.join("sample");
    fs::write(&active, b"previous-good-value").unwrap();
    let observed = Cell::new(false);

    let error = install(&manifest, &downloads, &mut Vec::new(), |_| {
        Ok(Cursor::new(b"ab").chain(InterruptedSource {
            active: &active,
            observed: &observed,
        }))
    })
    .unwrap_err();
    assert!(observed.get());
    let diagnostic = format!("{error:#}");
    assert!(diagnostic.contains("transferencia del recurso no se completó"));
    assert!(!diagnostic.contains("private-url-marker"));
    assert_eq!(fs::read(&active).unwrap(), b"previous-good-value");
    assert_eq!(fs::read_dir(downloads).unwrap().count(), 1);
}

#[test]
fn verify_dispatch_never_initializes_or_calls_the_download_source() {
    let workspace = tempfile::tempdir().unwrap();
    let (_, downloads) = sample_assets(workspace.path());
    let mut cli = crate::command();
    let matches = cli
        .try_get_matches_from_mut(["musubi", "init-models", "--verify"])
        .unwrap();
    let (initializations, requests) = (Cell::new(0), Cell::new(0));
    let mut output = Vec::new();

    let result = crate::dispatch(&mut cli, &matches, workspace.path(), &mut output, || {
        initializations.set(initializations.get() + 1);
        |_: &str| {
            requests.set(requests.get() + 1);
            Ok(Cursor::new(b"abc"))
        }
    });

    assert!(result.is_err());
    assert!(String::from_utf8_lossy(&output).contains("sample: ausente (requerido)"));
    assert_eq!((initializations.get(), requests.get()), (0, 0));
    assert!(!downloads.exists());
}

#[cfg(windows)]
#[test]
fn install_dispatch_rejects_junction_without_writing_to_its_target() {
    use std::process::Command;

    let workspace = tempfile::tempdir().unwrap();
    let (_, downloads) = sample_assets(workspace.path());
    let outside = workspace.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let sentinel = outside.join("sample");
    fs::write(&sentinel, b"outside resource").unwrap();
    let mut cli = crate::command();
    let matches = cli
        .try_get_matches_from_mut(["musubi", "init-models"])
        .unwrap();
    let created = Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "New-Item -ItemType Junction -Path $env:MUSUBI_TEST_JUNCTION -Target $env:MUSUBI_TEST_TARGET -ErrorAction Stop | Out-Null",
        ])
        .env("MUSUBI_TEST_JUNCTION", &downloads)
        .env("MUSUBI_TEST_TARGET", &outside)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");

    let result = crate::dispatch(
        &mut cli,
        &matches,
        workspace.path(),
        &mut Vec::new(),
        || |_: &str| Ok(Cursor::new(b"abc")),
    );
    // Non-recursive removal unlinks the junction without touching its target.
    fs::remove_dir(&downloads).unwrap();

    assert!(format!("{:#}", result.unwrap_err()).contains("sin enlaces"));
    assert_eq!(fs::read(&sentinel).unwrap(), b"outside resource");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}
