mod library;
mod zip;

use super::error::Context;
use super::manifest::{self, Manifest};
use super::{Download, InstallError, InstallEvent, InstallFailure};
use crate::cancel::CancellationToken;
use crate::models::ModelFolder;
use std::cell::Cell;
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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
bytes = 3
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

/// Instala sin cancelar y escribe lo mismo que la CLI.
fn install<R: Read>(
    manifest: &Manifest,
    downloads: &Path,
    output: &mut Vec<u8>,
    source: impl FnMut(Download<'_>) -> Result<R, InstallError>,
) -> Result<(), InstallError> {
    let mut tell = |event: InstallEvent<'_>| {
        if !matches!(event, InstallEvent::Received { .. }) {
            writeln!(output, "{event}").unwrap();
        }
    };
    let cancel = CancellationToken::new();
    super::install(manifest, downloads, source, &cancel, &mut tell)
}

fn verify(manifest: &Manifest, downloads: &Path, output: &mut Vec<u8>) -> bool {
    let cancel = CancellationToken::new();
    super::verify(manifest, downloads, &cancel, &mut |event| {
        writeln!(output, "{event}").unwrap()
    })
}

/// La consola cuenta cada recurso en el orden del manifiesto, no primero todos
/// los verificados.
#[test]
fn the_console_output_follows_the_manifest_order() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("manifest.toml");
    fs::write(&path, entry("second", false) + &entry("first", false)).unwrap();
    let manifest = manifest::load(&path).unwrap();
    let downloads = workspace.path().join("downloads");
    fs::create_dir(&downloads).unwrap();
    // «first» ya está bien; «second», que va antes en el manifiesto, falta.
    fs::write(downloads.join("first"), b"abc").unwrap();

    let mut output = Vec::new();
    install(&manifest, &downloads, &mut output, |source| {
        assert_eq!(source.id, "second");
        Ok(Cursor::new(b"abc"))
    })
    .unwrap();
    let lines: Vec<_> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let at = |text: &str| lines.iter().position(|line| line.starts_with(text));
    let installed = at("second: instalado y verificado").unwrap();
    let verified = at("first: ya verificado").unwrap();
    assert!(installed < verified, "{lines:?}");
}

/// La verificación también cuenta en el orden del manifiesto.
#[test]
fn the_verification_output_follows_the_manifest_order() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("manifest.toml");
    fs::write(&path, entry("second", false) + &entry("first", false)).unwrap();
    let manifest = manifest::load(&path).unwrap();
    let downloads = workspace.path().join("downloads");
    fs::create_dir(&downloads).unwrap();
    fs::write(downloads.join("first"), b"abc").unwrap();

    let mut output = Vec::new();
    assert!(!verify(&manifest, &downloads, &mut output));
    let text = String::from_utf8(output).unwrap();
    let missing = text.find("second: ausente (requerido)").unwrap();
    let verified = text.find("first: verificado").unwrap();
    assert!(missing < verified, "{text}");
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

fn folder(workspace: &Path) -> ModelFolder {
    ModelFolder::new(workspace).unwrap()
}

/// Lo que falta se sabe sin leer los archivos, y se cuenta cuánto se descargó.
#[test]
fn what_is_missing_is_known_before_downloading_and_counted_while_doing_it() {
    let workspace = tempfile::tempdir().unwrap();
    let (_, downloads) = sample_assets(workspace.path());
    let folder = folder(workspace.path());
    let [missing] = &folder.missing_models().unwrap()[..] else {
        panic!("falta un recurso");
    };
    assert_eq!((missing.id.as_str(), missing.bytes), ("sample", 3));
    assert_eq!(missing.license, "Apache-2.0");
    assert_eq!(missing.license_url, "https://example.invalid/license");
    assert!(!downloads.exists());

    let mut received = Vec::new();
    let source = |Download { id, url, bytes }: Download<'_>| {
        let expected = ("sample", "https://example.invalid/fixture", 3);
        assert_eq!((id, url, bytes), expected);
        Ok(Cursor::new(b"ab").chain(Cursor::new(b"c")))
    };
    let count = |event: InstallEvent<'_>| {
        if let InstallEvent::Received { bytes, total } = event {
            received.push((bytes, total));
        }
    };
    let cancel = CancellationToken::new();
    folder.install_models(source, &cancel, count).unwrap();
    assert_eq!(received, [(2, 3), (3, 3)]);
    assert_eq!(folder.missing_models().unwrap(), []);
    // Del mismo tamaño solo se nota al comprobar las huellas.
    assert_eq!(folder.models_to_install(&cancel).unwrap(), []);
    fs::write(downloads.join("sample"), b"bad").unwrap();
    assert_eq!(folder.missing_models().unwrap(), []);
    let [damaged] = &folder.models_to_install(&cancel).unwrap()[..] else {
        panic!("hay uno dañado");
    };
    assert_eq!((damaged.id.as_str(), damaged.bytes), ("sample", 3));
    assert!(!folder.verify_models(&cancel, |_| {}).unwrap());
    folder.install_models(source, &cancel, |_| {}).unwrap();
    assert_eq!(fs::read(downloads.join("sample")).unwrap(), b"abc");
    fs::write(downloads.join("sample"), b"corto").unwrap();
    assert_eq!(folder.missing_models().unwrap().len(), 1);
}

#[test]
fn cancelling_stops_the_download_and_keeps_the_previous_resource() {
    let workspace = tempfile::tempdir().unwrap();
    let (_, downloads) = sample_assets(workspace.path());
    fs::create_dir(&downloads).unwrap();
    fs::write(downloads.join("sample"), b"previous").unwrap();
    let cancel = CancellationToken::new();
    let source = |_: Download<'_>| {
        Ok(Cursor::new(b"a")
            .chain(Cursor::new(b"b"))
            .chain(Cursor::new(b"c")))
    };
    let stop = |event: InstallEvent<'_>| {
        if matches!(event, InstallEvent::Received { bytes: 2, .. }) {
            cancel.cancel();
        }
    };
    let error = folder(workspace.path())
        .install_models(source, &cancel, stop)
        .unwrap_err();
    assert_eq!(error.failure(), InstallFailure::Cancelled);
    assert_eq!(fs::read(downloads.join("sample")).unwrap(), b"previous");
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 1);

    // Ya cancelada, no llega a pedir nada.
    let source = |_: Download<'_>| -> Result<Cursor<&[u8]>, _> { panic!("no se pide") };
    let error = folder(workspace.path())
        .install_models(source, &cancel, |_| {})
        .unwrap_err();
    assert_eq!(error.failure(), InstallFailure::Cancelled);
}

/// Si el programa se cerró a mitad de una descarga, su temporal no se queda para
/// siempre. Uno reciente puede ser de otra instalación en marcha.
#[test]
fn only_old_leftovers_are_removed() {
    let workspace = tempfile::tempdir().unwrap();
    let (_, downloads) = sample_assets(workspace.path());
    fs::create_dir(&downloads).unwrap();
    let old = SystemTime::now() - Duration::from_secs(2 * 60 * 60);
    for (name, is_old) in [
        (".musubi-model-a", true),
        (".musubi-model-b", false),
        ("otro", true),
    ] {
        let file = fs::File::create(downloads.join(name)).unwrap();
        if is_old {
            file.set_modified(old).unwrap();
        }
    }
    let source = |_: Download<'_>| Ok(Cursor::new(b"abc"));
    folder(workspace.path())
        .install_models(source, &CancellationToken::new(), |_| {})
        .unwrap();
    let mut left: Vec<_> = fs::read_dir(&downloads)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, [".musubi-model-b", "otro", "sample"]);
}

/// Consultar lo que falta también limpia, aunque no se llegue a instalar.
#[test]
fn asking_what_is_missing_removes_old_leftovers() {
    let workspace = tempfile::tempdir().unwrap();
    let (_, downloads) = sample_assets(workspace.path());
    fs::create_dir(&downloads).unwrap();
    let old = SystemTime::now() - Duration::from_secs(2 * 60 * 60);
    let leftover = fs::File::create(downloads.join(".musubi-model-a")).unwrap();
    leftover.set_modified(old).unwrap();
    drop(leftover);
    assert_eq!(folder(workspace.path()).missing_models().unwrap().len(), 1);
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 0);
}

/// Cada fallo dice qué puede hacer el usuario.
#[test]
fn failures_are_told_apart() {
    struct Failing(io::ErrorKind);
    impl Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(self.0.into())
        }
    }

    let workspace = tempfile::tempdir().unwrap();
    let folder = folder(workspace.path());
    assert_eq!(
        folder.missing_models().unwrap_err().failure(),
        InstallFailure::Folder
    );
    sample_assets(workspace.path());
    let install = |body: Result<Box<dyn Read>, InstallError>| {
        let mut body = Some(body);
        let source = |_: Download<'_>| body.take().unwrap();
        let installed = folder.install_models(source, &CancellationToken::new(), |_| {});
        installed.unwrap_err().failure()
    };
    let refused = InstallError::new(InstallFailure::Connection, "sin red");
    assert_eq!(install(Err(refused)), InstallFailure::Connection);
    let cut = Failing(io::ErrorKind::PermissionDenied);
    assert_eq!(install(Ok(Box::new(cut))), InstallFailure::Connection);
    let wrong = Cursor::new(b"bad");
    assert_eq!(install(Ok(Box::new(wrong))), InstallFailure::Mismatch);

    let full: Result<(), _> = Err(io::Error::from(io::ErrorKind::StorageFull));
    let full = full
        .context("al guardar")
        .context("al instalar")
        .unwrap_err();
    assert_eq!(full.failure(), InstallFailure::Space);
    assert!(format!("{full:#}").starts_with("al instalar: al guardar: "));
}

fn entry(id: &str, optional: bool) -> String {
    format!(
        r#"
[[model]]
id = "{id}"
role = "test"
url = "https://example.invalid/{id}"
sha256 = "{GOOD_SHA256}"
bytes = 3
version = "1"
license = "MIT"
license_url = "https://example.invalid/license"
optional = {optional}
"#
    )
}

fn library_entry(platform: &str) -> String {
    format!(
        r#"
[[library]]
id = "library"
platform = "{platform}"
url = "https://example.invalid/library"
sha256 = "{GOOD_SHA256}"
bytes = 3
entry = "bin/library.dll"
entry_sha256 = "{GOOD_SHA256}"
file = "library.dll"
version = "1"
license = "MIT"
license_url = "https://example.invalid/license"
"#
    )
}

fn here() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn ids(missing: &[super::MissingModel]) -> Vec<(&str, u64)> {
    missing
        .iter()
        .map(|it| (it.id.as_str(), it.bytes))
        .collect()
}

/// Lo que se enseña antes de aceptar es lo mismo que se descarga.
#[test]
fn the_plan_counts_only_what_will_be_downloaded() {
    let workspace = tempfile::tempdir().unwrap();
    let models = entry("ready", false) + &entry("absent", false) + &entry("extra", true);
    fs::write(
        workspace.path().join("manifest.toml"),
        models + &library_entry(&here()),
    )
    .unwrap();
    let downloads = workspace.path().join("downloads");
    fs::create_dir(&downloads).unwrap();
    fs::write(downloads.join("ready"), b"abc").unwrap();
    let folder = folder(workspace.path());
    let cancel = CancellationToken::new();
    // Que falte uno opcional no es motivo para ofrecer la instalación.
    let missing = folder.missing_models().unwrap();
    assert_eq!(ids(&missing), [("absent", 3), ("library", 3)]);
    let planned = folder.models_to_install(&cancel).unwrap();
    assert_eq!(ids(&planned), [("absent", 3), ("extra", 3), ("library", 3)]);

    // La biblioteca no se puede extraer de `abc`: basta para ver la cuenta.
    let mut received = Vec::new();
    let count = |event: InstallEvent<'_>| {
        if let InstallEvent::Received { bytes, total } = event {
            received.push((bytes, total));
        }
    };
    let source = |_: Download<'_>| Ok(Cursor::new(b"abc"));
    let error = folder.install_models(source, &cancel, count).unwrap_err();
    assert_eq!(error.failure(), InstallFailure::Mismatch);
    assert_eq!(received, [(3, 9), (6, 9), (9, 9)]);
    // Con el archivo comprimido, extraer la biblioteca no descarga nada.
    fs::write(downloads.join("library"), b"abc").unwrap();
    let planned = folder.models_to_install(&cancel).unwrap();
    assert_eq!(ids(&planned), [("library", 0)]);
}

#[test]
fn models_that_could_not_be_used_here_are_not_offered() {
    let workspace = tempfile::tempdir().unwrap();
    let write = |contents: String| {
        fs::write(workspace.path().join("manifest.toml"), contents).unwrap();
        folder(workspace.path()).missing_models().unwrap().len()
    };
    let other = if cfg!(windows) {
        "linux-x86_64"
    } else {
        "windows-x86_64"
    };
    assert_eq!(write(entry("model", false) + &library_entry(other)), 0);
    assert_eq!(write(entry("model", false) + &library_entry(&here())), 2);

    // Tampoco se ofrecen para descargar ni se descargan.
    assert_eq!(write(entry("model", false) + &library_entry(other)), 0);
    let folder = folder(workspace.path());
    // Un temporal abandonado se limpia también cuando no hay nada que instalar.
    let downloads = workspace.path().join("downloads");
    fs::create_dir(&downloads).unwrap();
    let leftover = downloads.join(".musubi-model-old");
    fs::File::create(&leftover)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(2 * 60 * 60))
        .unwrap();
    let mut output = Vec::new();
    let complete = folder
        .verify_models(&CancellationToken::new(), |event| {
            writeln!(output, "{event}").unwrap()
        })
        .unwrap();
    let notice = format!("library: omitido, es para otra plataforma ({other})");
    assert!(complete && String::from_utf8(output).unwrap().contains(&notice));
    let cancel = CancellationToken::new();
    assert!(folder.models_to_install(&cancel).unwrap().is_empty());
    folder
        .install_models(
            |_: Download<'_>| -> Result<Cursor<&[u8]>, InstallError> {
                panic!("no se debe descargar nada para otra plataforma");
            },
            &cancel,
            |_| {},
        )
        .unwrap();
    assert!(!leftover.exists());
}
