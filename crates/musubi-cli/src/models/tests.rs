use std::cell::Cell;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use musubi_pipeline::Download;

const GOOD_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn entry(id: &str) -> String {
    format!(
        r#"
[[model]]
id = "{id}"
role = "test"
url = "https://example.invalid/fixture"
sha256 = "{GOOD_SHA256}"
bytes = 3
version = "2"
license = "Apache-2.0"
license_url = "https://example.invalid/license"
optional = false
"#
    )
}

fn sample_assets(workspace: &Path) -> PathBuf {
    fs::write(workspace.join("manifest.toml"), entry("sample")).unwrap();
    workspace.join("downloads")
}

/// La consola cuenta cada recurso, pero no los bytes que van llegando.
#[test]
fn install_writes_one_line_per_step() {
    let workspace = tempfile::tempdir().unwrap();
    let manifest = workspace.path().join("manifest.toml");
    fs::write(manifest, entry("absent") + &entry("ready")).unwrap();
    let downloads = workspace.path().join("downloads");
    fs::create_dir(&downloads).unwrap();
    fs::write(downloads.join("ready"), b"abc").unwrap();

    let mut output = Vec::new();
    super::run(workspace.path(), false, &mut output, || {
        |_: Download<'_>| Ok(Cursor::new(b"abc"))
    })
    .unwrap();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "absent: descargando (licencia: Apache-2.0)\n\
         absent: instalado y verificado\n\
         ready: ya verificado\n"
    );
}

#[test]
fn verify_dispatch_never_initializes_or_calls_the_download_source() {
    let workspace = tempfile::tempdir().unwrap();
    let downloads = sample_assets(workspace.path());
    let mut cli = crate::command();
    let matches = cli
        .try_get_matches_from_mut(["musubi", "init-models", "--verify"])
        .unwrap();
    let (initializations, requests) = (Cell::new(0), Cell::new(0));
    let mut output = Vec::new();

    let result = crate::dispatch(&mut cli, &matches, workspace.path(), &mut output, || {
        initializations.set(initializations.get() + 1);
        |_: Download<'_>| {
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
    let downloads = sample_assets(workspace.path());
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
        || |_: Download<'_>| Ok(Cursor::new(b"abc")),
    );
    // Non-recursive removal unlinks the junction without touching its target.
    fs::remove_dir(&downloads).unwrap();

    assert!(format!("{:#}", result.unwrap_err()).contains("sin enlaces"));
    assert_eq!(fs::read(&sentinel).unwrap(), b"outside resource");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

/// Con la salida cerrada no se siguen descargando cientos de megabytes.
#[test]
fn a_closed_output_stops_the_installation() {
    struct Closed;
    impl std::io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let workspace = tempfile::tempdir().unwrap();
    let downloads = sample_assets(workspace.path());
    let source = || |_: Download<'_>| -> Result<Cursor<&[u8]>, _> { panic!("se descarga") };
    let error = super::run(workspace.path(), false, &mut Closed, source).unwrap_err();
    let error = error.downcast_ref::<std::io::Error>().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    assert_eq!(fs::read_dir(downloads).unwrap().count(), 0);
}
