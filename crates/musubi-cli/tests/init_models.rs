use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use std::env::consts::{ARCH, OS};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const GOOD_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn entry(id: &str, optional: bool) -> String {
    format!(
        r#"
[[model]]
id = "{id}"
role = "test"
url = "https://example.invalid/test"
sha256 = "{GOOD_SHA256}"
bytes = 3
version = "test"
license = "Apache-2.0"
license_url = "https://example.invalid/license"
optional = {optional}
"#
    )
}

/// Biblioteca de esta plataforma cuyo archivo comprimido y contenido tienen
/// las huellas de `tgz` y de `abc`.
fn library(id: &str, file: &str) -> String {
    let archive = tgz();
    let bytes = archive.len();
    let archive_sha256 = format!("{:x}", Sha256::digest(archive));
    format!(
        r#"
[[library]]
id = "{id}"
platform = "{OS}-{ARCH}"
url = "https://example.invalid/library.tgz"
sha256 = "{archive_sha256}"
bytes = {bytes}
entry = "bin/lib.dll"
entry_sha256 = "{GOOD_SHA256}"
file = "{file}"
version = "test"
license = "BSD-3-Clause"
license_url = "https://example.invalid/license"
"#
    )
}

fn tgz() -> Vec<u8> {
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(3);
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    builder
        .append_data(&mut header, "bin/lib.dll", &b"abc"[..])
        .unwrap();
    builder.into_inner().unwrap().finish().unwrap()
}

fn manifest_in(directory: &Path, contents: &str) {
    fs::create_dir(directory.join("models")).unwrap();
    fs::write(directory.join("models/manifest.toml"), contents).unwrap();
}

fn musubi(directory: &Path, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_musubi"))
        .current_dir(directory)
        .arg("init-models")
        .args(flags)
        .output()
        .unwrap()
}

#[test]
fn verify_reports_all_local_states_and_only_missing_optional_does_not_fail() {
    let workspace = tempfile::tempdir().unwrap();
    manifest_in(
        workspace.path(),
        &[
            entry("correct", false),
            entry("not-installed", true),
            entry("required", false),
            entry("corrupted", true),
        ]
        .concat(),
    );
    let downloads = workspace.path().join("models/downloads");
    fs::create_dir(&downloads).unwrap();
    fs::write(downloads.join("correct"), b"abc").unwrap();
    fs::write(downloads.join("corrupted"), b"bad").unwrap();

    let output = musubi(workspace.path(), &["--verify"]);
    assert!(!output.status.success(), "{output:?}");
    let status = String::from_utf8_lossy(&output.stdout);
    assert!(status.contains("correct: verificado"), "{status}");
    assert!(
        status.contains("not-installed: ausente (opcional)"),
        "{status}"
    );
    assert!(status.contains("required: ausente (requerido)"), "{status}");
    assert!(status.contains("corrupted: alterado"), "{status}");
    assert_eq!(fs::read(downloads.join("corrupted")).unwrap(), b"bad");

    fs::write(downloads.join("required"), b"abc").unwrap();
    let output = musubi(workspace.path(), &["--verify"]);
    assert!(
        !output.status.success(),
        "an altered optional artifact must fail"
    );

    fs::write(downloads.join("corrupted"), b"abc").unwrap();
    let output = musubi(workspace.path(), &["--verify"]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn a_deleted_library_is_restored_from_its_archive_by_the_binary() {
    let workspace = tempfile::tempdir().unwrap();
    manifest_in(
        workspace.path(),
        &[entry("model", false), library("lib", "lib.dll")].concat(),
    );
    let downloads = workspace.path().join("models/downloads");
    fs::create_dir(&downloads).unwrap();
    fs::write(downloads.join("model"), b"abc").unwrap();
    fs::write(downloads.join("lib"), tgz()).unwrap();

    let output = musubi(workspace.path(), &["--verify"]);
    assert!(!output.status.success(), "{output:?}");
    let status = String::from_utf8_lossy(&output.stdout);
    assert!(
        status.contains("lib (archivo comprimido): verificado"),
        "{status}"
    );
    assert!(status.contains("lib (lib.dll): ausente"), "{status}");

    let output = musubi(workspace.path(), &[]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(downloads.join("lib.dll")).unwrap(), b"abc");
    let output = musubi(workspace.path(), &["--verify"]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn verify_never_creates_model_download_directory() {
    for optional in [true, false] {
        let workspace = tempfile::tempdir().unwrap();
        manifest_in(workspace.path(), &entry("not-installed", optional));
        let output = musubi(workspace.path(), &["--verify"]);
        assert_eq!(output.status.success(), optional, "{output:?}");
        assert!(!workspace.path().join("models/downloads").exists());
    }
}

#[test]
fn install_rejects_invalid_manifest_before_touching_downloads() {
    for (content, diagnostic) in [
        (entry("../escape", false), "ID no válido"),
        (
            [entry("duplicate", false), entry("duplicate", true)].concat(),
            "ID duplicado",
        ),
        (
            entry("invalid-hash", false).replace(GOOD_SHA256, "abc"),
            "64 dígitos hexadecimales",
        ),
        (
            entry("insecure", false).replace("https:", "http:"),
            "URL HTTPS absoluta",
        ),
        (
            [entry("same", false), library("same", "a.dll")].concat(),
            "ID duplicado",
        ),
        (
            [
                entry("model", false),
                library("one", "same.dll"),
                library("two", "same.dll"),
            ]
            .concat(),
            "file está repetido",
        ),
        (
            [entry("model", false), library("lib", "../lib.dll")].concat(),
            "nombre de archivo con extensión",
        ),
        (
            [
                entry("model", false),
                library("lib", "lib.dll").replace("bin/lib", "../lib"),
            ]
            .concat(),
            "ruta relativa",
        ),
        (
            [
                entry("model", false),
                library("lib", "lib.dll").replace(ARCH, "typo"),
            ]
            .concat(),
            "plataforma conocida",
        ),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        manifest_in(workspace.path(), &content);
        let output = musubi(workspace.path(), &[]);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(diagnostic),
            "{output:?}"
        );
        assert!(!workspace.path().join("models/downloads").exists());
    }
}

#[test]
fn invalid_manifest_never_prints_url_credentials_or_raw_source() {
    let original = entry("sample", false);
    for bad in [
        original.replace(
            "https://example.invalid/test",
            "https://user:private-marker@example.invalid/test",
        ),
        original.replace("\"https://example.invalid/test\"", "private-marker"),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        manifest_in(workspace.path(), &bad);
        let output = musubi(workspace.path(), &["--verify"]);
        assert!(!output.status.success(), "{output:?}");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private-marker"));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("private-marker"));
    }
}

#[cfg(unix)]
#[test]
fn install_rejects_a_download_directory_link() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    manifest_in(workspace.path(), &entry("sample", false));
    std::os::unix::fs::symlink(outside.path(), workspace.path().join("models/downloads")).unwrap();

    let output = musubi(workspace.path(), &[]);
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("sin enlaces"));
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}
