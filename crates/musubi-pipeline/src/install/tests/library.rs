use super::super::archive::extract;
use super::super::manifest::{self, Manifest};
use super::super::{Download, InstallError, InstallFailure};
use super::{entry, folder, ids, install, verify};
use crate::cancel::CancellationToken;
use crate::models::ModelFolder;
use flate2::Compression;
use flate2::write::GzEncoder;
use musubi_ingest::PDFIUM_SHA256;
use sha2::{Digest, Sha256};
use std::env::consts::{ARCH, OS};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use tar::{Builder, EntryType, Header};

pub(super) const LIBRARY: &[u8] = b"new library";
pub(super) const ENTRY: &str = "bin/pdfium.dll";
pub(super) const MIB: u64 = 1024 * 1024;

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn header(kind: EntryType, size: u64) -> Header {
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(0o644);
    header.set_size(size);
    header
}

fn tgz(fill: impl FnOnce(&mut Builder<GzEncoder<Vec<u8>>>)) -> Vec<u8> {
    let mut builder = Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    fill(&mut builder);
    builder.into_inner().unwrap().finish().unwrap()
}

fn add(builder: &mut Builder<GzEncoder<Vec<u8>>>, path: &str, contents: &[u8]) {
    let mut header = header(EntryType::Regular, contents.len() as u64);
    builder.append_data(&mut header, path, contents).unwrap();
}

fn good_archive() -> Vec<u8> {
    tgz(|builder| {
        add(builder, "LICENSE", b"license");
        add(builder, ENTRY, LIBRARY);
        add(builder, "lib/pdfium.dll.lib", b"import library");
    })
}

fn declaration(
    id: &str,
    platform: &str,
    bytes: usize,
    archive_sha256: &str,
    sha256: &str,
) -> String {
    format!(
        r#"
[[library]]
id = "{id}"
platform = "{platform}"
url = "https://example.invalid/{id}.tgz"
sha256 = "{archive_sha256}"
entry = "{ENTRY}"
entry_sha256 = "{sha256}"
file = "{id}.dll"
bytes = {bytes}
version = "1"
license = "BSD-3-Clause"
license_url = "https://example.invalid/license"
"#
    )
}

fn other_platform() -> &'static str {
    if OS == "linux" {
        "macos-aarch64"
    } else {
        "linux-x86_64"
    }
}

pub(super) struct Fixture {
    workspace: tempfile::TempDir,
    archive: Vec<u8>,
    manifest: Manifest,
}

impl Fixture {
    pub(super) fn new(archive: Vec<u8>) -> Self {
        let archive_sha256 = sha256(&archive);
        Self::declaring(
            archive,
            &archive_sha256,
            &sha256(LIBRARY),
            &format!("{OS}-{ARCH}"),
        )
    }

    fn declaring(archive: Vec<u8>, archive_sha256: &str, sha256: &str, platform: &str) -> Self {
        let workspace = tempfile::tempdir().unwrap();
        let path = workspace.path().join("manifest.toml");
        let library = declaration("pdfium", platform, archive.len(), archive_sha256, sha256);
        fs::write(&path, format!("model = []\n{library}")).unwrap();
        let manifest = manifest::load(&path).unwrap();
        Self {
            workspace,
            archive,
            manifest,
        }
    }

    /// Deja instalada una versión anterior de los dos archivos.
    pub(super) fn with_previous(self) -> Self {
        fs::create_dir(self.downloads()).unwrap();
        fs::write(self.archive_path(), b"old archive").unwrap();
        fs::write(self.library_path(), b"old library").unwrap();
        self
    }

    fn downloads(&self) -> PathBuf {
        self.workspace.path().join("downloads")
    }

    fn archive_path(&self) -> PathBuf {
        self.downloads().join("pdfium")
    }

    pub(super) fn library_path(&self) -> PathBuf {
        self.downloads().join("pdfium.dll")
    }

    pub(super) fn install(&self) -> Result<String, InstallError> {
        self.install_from(|_| Ok(Cursor::new(self.archive.clone())))
    }

    pub(super) fn install_offline(&self) -> Result<String, InstallError> {
        self.install_from(|_| -> Result<Cursor<Vec<u8>>, _> {
            Err(InstallError::new(
                InstallFailure::Connection,
                "unexpected download",
            ))
        })
    }

    fn install_from<R: Read>(
        &self,
        open: impl FnMut(Download<'_>) -> Result<R, InstallError>,
    ) -> Result<String, InstallError> {
        let mut output = Vec::new();
        install(&self.manifest, &self.downloads(), &mut output, open)?;
        Ok(String::from_utf8(output).unwrap())
    }

    pub(super) fn verify(&self) -> (bool, String) {
        let mut output = Vec::new();
        let valid = verify(&self.manifest, &self.downloads(), &mut output);
        (valid, String::from_utf8(output).unwrap())
    }

    pub(super) fn assert_installed(&self) {
        assert_eq!(fs::read(self.archive_path()).unwrap(), self.archive);
        assert_eq!(fs::read(self.library_path()).unwrap(), LIBRARY);
        assert_only_two_files(&self.downloads());
    }

    fn assert_previous_kept(&self) {
        assert_eq!(fs::read(self.archive_path()).unwrap(), b"old archive");
        assert_eq!(fs::read(self.library_path()).unwrap(), b"old library");
        assert_only_two_files(&self.downloads());
    }
}

/// Ni temporales ni otros archivos del comprimido.
fn assert_only_two_files(downloads: &Path) {
    assert_eq!(fs::read_dir(downloads).unwrap().count(), 2);
}

/// Instala sobre una versión anterior y comprueba que falla sin tocarla.
pub(super) fn assert_rejected(archive: Vec<u8>, diagnostic: &str) {
    let fixture = Fixture::new(archive).with_previous();
    let error = format!("{:#}", fixture.install().unwrap_err());
    assert!(error.contains(diagnostic), "{error}");
    // Los errores no muestran rutas del archivo comprimido.
    assert!(!error.contains("bin/"), "{error}");
    fixture.assert_previous_kept();
}

#[test]
fn install_keeps_the_archive_and_extracts_only_the_library() {
    for previous in [false, true] {
        let mut fixture = Fixture::new(good_archive());
        if previous {
            fixture = fixture.with_previous();
        }
        let output = fixture.install().unwrap();
        assert!(output.contains("licencia: BSD-3-Clause"), "{output}");
        assert!(
            output.contains("pdfium: instalado y verificado"),
            "{output}"
        );
        fixture.assert_installed();
        assert!(fixture.verify().0);

        let output = fixture.install_offline().unwrap();
        assert!(output.contains("pdfium: ya verificado"), "{output}");
    }
}

#[test]
fn a_missing_or_altered_library_is_restored_without_downloading() {
    let fixture = Fixture::new(good_archive());
    fixture.install().unwrap();
    for alter in [
        (|path| fs::remove_file(path).unwrap()) as fn(&Path),
        |path| fs::write(path, b"altered").unwrap(),
    ] {
        alter(&fixture.library_path());
        let output = fixture.install_offline().unwrap();
        assert!(
            output.contains("extraído del archivo ya descargado"),
            "{output}"
        );
        fixture.assert_installed();
    }
}

#[test]
fn a_missing_or_altered_archive_is_downloaded_again() {
    let fixture = Fixture::new(good_archive());
    fixture.install().unwrap();
    for alter in [
        (|path| fs::remove_file(path).unwrap()) as fn(&Path),
        |path| fs::write(path, b"altered").unwrap(),
    ] {
        alter(&fixture.archive_path());
        assert!(fixture.install_offline().is_err());
        assert_eq!(fs::read(fixture.library_path()).unwrap(), LIBRARY);
        fixture.install().unwrap();
        fixture.assert_installed();
    }
}

#[test]
fn a_wrong_archive_digest_keeps_the_previous_files() {
    let platform = format!("{OS}-{ARCH}");
    let fixture = Fixture::declaring(
        good_archive(),
        &sha256(b"other"),
        &sha256(LIBRARY),
        &platform,
    )
    .with_previous();
    let error = format!("{:#}", fixture.install().unwrap_err());
    assert!(
        error.contains("instalar pdfium: SHA-256 distinto"),
        "{error}"
    );
    fixture.assert_previous_kept();
}

#[test]
fn a_wrong_library_digest_keeps_the_previous_files() {
    let archive = good_archive();
    let platform = format!("{OS}-{ARCH}");
    let archive_sha256 = sha256(&archive);
    let fixture =
        Fixture::declaring(archive, &archive_sha256, &sha256(b"other"), &platform).with_previous();
    let error = format!("{:#}", fixture.install().unwrap_err());
    assert!(
        error.contains("extraer pdfium.dll de pdfium: SHA-256 distinto"),
        "{error}"
    );
    fixture.assert_previous_kept();
}

#[test]
fn an_absent_library_is_rejected() {
    // Un nombre parecido no vale.
    assert_rejected(
        tgz(|builder| {
            add(builder, "pdfium.dll", LIBRARY);
            add(builder, "other/bin/pdfium.dll", LIBRARY);
            add(builder, "bin/pdfium.dll.bak", LIBRARY);
        }),
        "no contiene la biblioteca",
    );
}

#[test]
fn a_repeated_library_is_rejected() {
    assert_rejected(
        tgz(|builder| {
            add(builder, ENTRY, LIBRARY);
            add(builder, "LICENSE", b"license");
            add(builder, ENTRY, LIBRARY);
        }),
        "repetida",
    );
}

#[test]
fn a_library_that_is_a_link_or_a_directory_is_rejected() {
    for kind in [EntryType::Symlink, EntryType::Link] {
        assert_rejected(
            tgz(|builder| {
                add(builder, "real.dll", LIBRARY);
                builder
                    .append_link(&mut header(kind, 0), ENTRY, "real.dll")
                    .unwrap();
            }),
            "no es un archivo regular",
        );
    }
    assert_rejected(
        tgz(|builder| {
            builder
                .append_data(&mut header(EntryType::Directory, 0), ENTRY, io::empty())
                .unwrap();
        }),
        "no es un archivo regular",
    );
}

#[test]
fn a_truncated_archive_is_rejected_at_any_point() {
    let complete = good_archive();
    // El último corte solo quita parte de la suma final de gzip.
    // Uno vacío no lo admite el manifiesto.
    for length in [1, 5, complete.len() / 2, complete.len() - 1] {
        assert_rejected(complete[..length].to_vec(), "dañado o incompleto");
    }
}

#[test]
fn a_corrupt_checksum_is_rejected() {
    let mut archive = good_archive();
    let checksum = archive.len() - 8;
    archive[checksum] ^= 1;
    assert_rejected(archive, "dañado o incompleto");
}

#[test]
fn an_oversized_library_is_rejected() {
    let archive = |size| {
        tgz(|builder| {
            let mut header = header(EntryType::Regular, size);
            builder
                .append_data(&mut header, ENTRY, io::repeat(0).take(size))
                .unwrap();
        })
    };
    // Cuentan también la cabecera, de 512 bytes, y el cierre, de 1024.
    let largest = 64 * MIB - 1536;
    let contents = extract(Cursor::new(archive(largest)), ENTRY).unwrap();
    assert_eq!(contents.len() as u64, largest);
    let oversized = archive(largest + 1);
    assert!(oversized.len() < MIB as usize);
    assert_rejected(oversized, "supera 64 MiB");
}

#[test]
fn a_declared_size_without_contents_is_rejected() {
    let archive = tgz(|builder| {
        let mut header = header(EntryType::Regular, u64::MAX / 4);
        header.set_path(ENTRY).unwrap();
        header.set_cksum();
        builder.get_mut().write_all(header.as_bytes()).unwrap();
    });
    assert_rejected(archive, "dañado o incompleto");
}

#[test]
fn a_library_for_another_platform_is_skipped() {
    let other = other_platform();
    let archive = good_archive();
    let archive_sha256 = sha256(&archive);
    let fixture = Fixture::declaring(archive, &archive_sha256, &sha256(LIBRARY), other);

    let notice = format!(
        "pdfium: omitido, es para otra plataforma ({other})\n\
         Ninguna biblioteca del manifiesto es para esta plataforma ({OS}-{ARCH}): \
         no se instala ni se comprueba ningún modelo\n"
    );
    assert_eq!(fixture.install_offline().unwrap(), notice);
    assert_eq!(fixture.verify(), (true, notice));
    assert!(!fixture.downloads().exists());
}

/// Con una biblioteca para esta plataforma, la ajena solo se avisa. Los modelos van
/// antes que las bibliotecas, estén donde estén en el manifiesto.
#[test]
fn only_the_library_for_another_platform_is_left_out() {
    let workspace = tempfile::tempdir().unwrap();
    let archive = good_archive();
    let (archive_sha256, library_sha256) = (sha256(&archive), sha256(LIBRARY));
    let declare = |id, platform| {
        declaration(
            id,
            platform,
            archive.len(),
            &archive_sha256,
            &library_sha256,
        )
    };
    let other = other_platform();
    let libraries = declare("foreign", other) + &declare("pdfium", &format!("{OS}-{ARCH}"));
    let path = workspace.path().join("manifest.toml");
    fs::write(&path, libraries + &entry("model", false)).unwrap();
    let manifest = manifest::load(&path).unwrap();
    let downloads = workspace.path().join("downloads");

    let folder = folder(workspace.path());
    let cancel = CancellationToken::new();
    let needed = [("model", 3), ("pdfium", archive.len() as u64)];
    assert_eq!(ids(&folder.missing_models().unwrap()), needed);
    assert_eq!(ids(&folder.models_to_install(&cancel).unwrap()), needed);

    let mut output = Vec::new();
    install(&manifest, &downloads, &mut output, |source| {
        Ok(Cursor::new(match source.id {
            "model" => b"abc".to_vec(),
            "pdfium" => archive.clone(),
            id => panic!("no se debe descargar {id}"),
        }))
    })
    .unwrap();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        format!(
            "model: descargando (licencia: MIT)\n\
             model: instalado y verificado\n\
             foreign: omitido, es para otra plataforma ({other})\n\
             pdfium: descargando (licencia: BSD-3-Clause)\n\
             pdfium: instalado y verificado\n"
        )
    );

    let mut output = Vec::new();
    assert!(verify(&manifest, &downloads, &mut output));
    assert_eq!(
        String::from_utf8(output).unwrap(),
        format!(
            "model: verificado\n\
             foreign: omitido, es para otra plataforma ({other})\n\
             pdfium (archivo comprimido): verificado\n\
             pdfium (pdfium.dll): verificado\n"
        )
    );
}

#[test]
fn verify_reports_the_archive_and_the_library_without_changing_them() {
    let archive = good_archive();
    let states: [(Option<&[u8]>, &str); 3] = [
        (None, "ausente (requerido)"),
        (Some(b"altered"), "alterado (SHA-256 distinto)"),
        (Some(b""), "verificado"),
    ];
    for (archive_state, archive_message) in states {
        for (library_state, library_message) in states {
            let fixture = Fixture::new(archive.clone());
            fs::create_dir(fixture.downloads()).unwrap();
            let written = |state: Option<&[u8]>, good: &[u8]| {
                state.map(|bytes| if bytes.is_empty() { good } else { bytes }.to_vec())
            };
            let expected = [
                (fixture.archive_path(), written(archive_state, &archive)),
                (fixture.library_path(), written(library_state, LIBRARY)),
            ];
            for (path, contents) in &expected {
                if let Some(contents) = contents {
                    fs::write(path, contents).unwrap();
                }
            }

            let (valid, output) = fixture.verify();
            assert_eq!(
                output,
                format!(
                    "pdfium (archivo comprimido): {archive_message}\n\
                     pdfium (pdfium.dll): {library_message}\n"
                )
            );
            let both = [archive_message, library_message];
            assert_eq!(valid, both == ["verificado"; 2]);
            for (path, contents) in expected {
                assert_eq!(fs::read(path).ok(), contents);
            }
        }
    }
}

/// Una biblioteca abierta sin compartir el borrado, como la que tiene cargada
/// Musubi, no se puede sustituir. Los dos archivos anteriores se conservan.
#[cfg(windows)]
#[test]
fn a_library_in_use_keeps_the_previous_files() {
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_SHARE_READ: u32 = 1;
    let fixture = Fixture::new(good_archive()).with_previous();
    let in_use = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(fixture.library_path())
        .unwrap();
    let error = fixture.install().unwrap_err();
    assert_eq!(error.failure(), InstallFailure::InUse);
    let error = format!("{error:#}");
    assert!(error.contains("Si Musubi está abierto"), "{error}");
    fixture.assert_previous_kept();

    drop(in_use);
    fixture.install().unwrap();
    fixture.assert_installed();
}

/// Musubi solo carga el PDFium que tiene ese nombre y la huella que lleva fijada:
/// el manifiesto tiene que instalar ese mismo. En una plataforma sin huella
/// fijada no instala ninguno.
#[test]
fn the_real_manifest_installs_the_pdfium_that_the_program_loads() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/manifest.toml");
    let manifest = manifest::load(&path).unwrap();
    let installed: Vec<_> = manifest
        .libraries
        .iter()
        .filter(|library| {
            let pdfium = models().pdfium();
            library.is_for_this_platform() && pdfium.file_name() == Some(OsStr::new(&library.file))
        })
        .map(|library| library.entry_sha256.to_lowercase())
        .collect();
    assert_eq!(installed, Vec::from_iter(PDFIUM_SHA256));
}

fn models() -> ModelFolder {
    ModelFolder::new(Path::new("models")).unwrap()
}

/// Los modelos se buscan con los nombres con los que se instalan. `musubi-vision`
/// comprueba las huellas.
#[test]
fn the_real_manifest_installs_the_files_that_the_models_open() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/manifest.toml");
    let manifest = manifest::load(&path).unwrap();
    let files = models().files();
    let (japanese, english) = (files.ocr.japanese, files.ocr.english);
    for (file, id) in [
        (files.detector, "comic-detector"),
        (files.inpainter, "lama-manga"),
        (japanese.encoder, "manga-ocr-encoder"),
        (japanese.cross_kv, "manga-ocr-cross-kv"),
        (japanese.decoder_step, "manga-ocr-decoder-step"),
        (japanese.vocabulary, "manga-ocr-vocabulary"),
        (english.line_detector, "paddle-ocr-line-detector"),
        (english.recognizer, "paddle-ocr-recognizer"),
        (english.characters, "paddle-ocr-recognizer-config"),
    ] {
        assert!(file.is_absolute());
        assert_eq!(file.file_name().unwrap(), id);
        let mut models = manifest.models.iter();
        assert!(models.any(|known| known.id.as_str() == id), "{id}");
    }
    assert!(files.library.is_absolute());
    let library = files.library.file_name().unwrap();
    let installed = manifest
        .libraries
        .iter()
        .any(|known| known.is_for_this_platform() && library == known.file.as_str());
    assert_eq!(installed, cfg!(all(windows, target_arch = "x86_64")));
}
