use super::super::archive::extract;
use super::library::{ENTRY, Fixture, LIBRARY, MIB, assert_rejected};
use std::fs;
use std::io::{self, Cursor, Read};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

type Writer = ZipWriter<Cursor<Vec<u8>>>;

/// Campos de la cabecera de una entrada en el directorio central.
const SYSTEM: usize = 5;
const FLAGS: usize = 8;
const METHOD: usize = 10;
const SIZE: usize = 24;
const ATTRIBUTES: usize = 38;

fn zip(fill: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut writer = Writer::new(Cursor::default());
    fill(&mut writer);
    writer.finish().unwrap().into_inner()
}

fn add(writer: &mut Writer, path: &str, contents: impl Read) {
    add_with(writer, path, contents, CompressionMethod::Deflated);
}

fn add_with(writer: &mut Writer, path: &str, mut contents: impl Read, method: CompressionMethod) {
    let options = SimpleFileOptions::default().compression_method(method);
    writer.start_file(path, options).unwrap();
    io::copy(&mut contents, writer).unwrap();
}

fn good_zip() -> Vec<u8> {
    zip(|writer| {
        add(writer, "LICENSE", &b"license"[..]);
        add(writer, ENTRY, LIBRARY);
        add(writer, "lib/pdfium.dll.lib", &b"import library"[..]);
    })
}

fn position(bytes: &[u8], wanted: &[u8]) -> usize {
    bytes
        .windows(wanted.len())
        .position(|window| window == wanted)
        .unwrap()
}

/// ZIP que solo contiene la biblioteca, con esos campos cambiados.
fn patched(contents: impl Read, fields: &[(usize, &[u8])]) -> Vec<u8> {
    let mut archive = zip(|writer| add(writer, ENTRY, contents));
    let header = position(&archive, b"PK\x01\x02");
    for (offset, value) in fields {
        archive[header + offset..][..value.len()].copy_from_slice(value);
    }
    archive
}

#[test]
fn a_zip_is_recognized_by_its_contents_and_installed() {
    let stored = zip(|writer| add_with(writer, ENTRY, LIBRARY, CompressionMethod::Stored));
    for archive in [good_zip(), stored] {
        // La URL del manifiesto acaba en `.tgz`.
        let fixture = Fixture::new(archive).with_previous();
        let output = fixture.install().unwrap();
        assert!(
            output.contains("pdfium: instalado y verificado"),
            "{output}"
        );
        fixture.assert_installed();
        assert!(fixture.verify().0);
    }
}

#[test]
fn a_missing_library_is_restored_from_the_zip_without_downloading() {
    let fixture = Fixture::new(good_zip());
    fixture.install().unwrap();
    fs::remove_file(fixture.library_path()).unwrap();
    let output = fixture.install_offline().unwrap();
    assert!(
        output.contains("extraído del archivo ya descargado"),
        "{output}"
    );
    fixture.assert_installed();
}

#[test]
fn an_unknown_format_is_rejected() {
    for contents in [&b"7z\xbc\xaf\x27\x1c"[..], b"PK\x07\x08", b"<html></html>"] {
        assert_rejected(contents.to_vec(), "no es un .tar.gz ni un ZIP");
    }
}

#[test]
fn an_absent_library_is_rejected() {
    let similar = zip(|writer| {
        add(writer, "pdfium.dll", LIBRARY);
        add(writer, "other/bin/pdfium.dll", LIBRARY);
        add(writer, "bin/pdfium.dll.bak", LIBRARY);
        add(writer, "BIN/pdfium.dll", LIBRARY);
        add(writer, "bin\\pdfium.dll", LIBRARY);
    });
    for archive in [similar, zip(|_| ())] {
        assert_rejected(archive, "no contiene la biblioteca");
    }
}

#[test]
fn a_repeated_library_is_rejected() {
    // `ZipWriter` no repite nombres: se cambia después uno de igual longitud.
    let other = ENTRY.replace("dll", "xyz");
    let mut archive = zip(|writer| {
        add(writer, ENTRY, LIBRARY);
        add(writer, &other, LIBRARY);
    });
    // En la cabecera local y en el directorio central.
    for _ in 0..2 {
        let start = position(&archive, other.as_bytes());
        archive[start..][..ENTRY.len()].copy_from_slice(ENTRY.as_bytes());
    }
    assert_rejected(archive, "nombres repetidos");
}

#[test]
fn a_library_that_is_a_link_or_a_directory_is_rejected() {
    const DOS: &[u8] = &[0];
    const UNIX: &[u8] = &[3];
    let unix = |mode: u32| (mode << 16).to_le_bytes();
    let options = SimpleFileOptions::default();
    for archive in [
        zip(|writer| writer.add_symlink(ENTRY, "real.dll", options).unwrap()),
        zip(|writer| writer.add_directory(ENTRY, options).unwrap()),
        // Directorios sin la barra final, y una tubería.
        patched(LIBRARY, &[(SYSTEM, UNIX), (ATTRIBUTES, &unix(0o040_755))]),
        patched(LIBRARY, &[(SYSTEM, DOS), (ATTRIBUTES, &[0x10, 0, 0, 0])]),
        patched(LIBRARY, &[(SYSTEM, UNIX), (ATTRIBUTES, &unix(0o010_644))]),
    ] {
        assert_rejected(archive, "no es un archivo regular");
    }
}

#[test]
fn an_encrypted_library_is_rejected() {
    assert_rejected(patched(LIBRARY, &[(FLAGS, &[1, 0])]), "cifrada");
}

#[test]
fn an_unsupported_compression_method_is_rejected() {
    // bzip2, LZMA, Zstandard y uno que no existe.
    for method in [12_u16, 14, 93, 0xfffe] {
        assert_rejected(
            patched(LIBRARY, &[(METHOD, &method.to_le_bytes())]),
            "método de compresión no admitido",
        );
    }
}

#[test]
fn a_truncated_zip_is_rejected_at_any_point() {
    let complete = good_zip();
    for length in [3, 5, complete.len() / 2, complete.len() - 1] {
        assert_rejected(complete[..length].to_vec(), "dañado o incompleto");
    }
}

#[test]
fn corrupt_contents_are_rejected() {
    let mut archive = zip(|writer| add_with(writer, ENTRY, LIBRARY, CompressionMethod::Stored));
    let contents = position(&archive, LIBRARY);
    archive[contents] ^= 1;
    assert_rejected(archive, "dañado o incompleto");
}

#[test]
fn the_limit_counts_the_unpacked_bytes_and_not_the_declared_size() {
    let limit = 64 * MIB;
    let zeros = |size| io::repeat(0).take(size);
    let largest = extract(Cursor::new(patched(zeros(limit), &[])), ENTRY).unwrap();
    assert_eq!(largest.len() as u64, limit);
    let oversized = patched(zeros(limit + 1), &[]);
    assert!(oversized.len() < MIB as usize);
    assert_rejected(oversized, "supera 64 MiB");
    assert_rejected(
        patched(zeros(limit), &[(SIZE, &3_u32.to_le_bytes())]),
        "dañado o incompleto",
    );

    let declared = (65 * MIB as u32).to_le_bytes();
    let fixture = Fixture::new(patched(LIBRARY, &[(SIZE, &declared)]));
    fixture.install().unwrap();
    fixture.assert_installed();
}
