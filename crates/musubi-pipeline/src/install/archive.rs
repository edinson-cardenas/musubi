use super::error::{InstallError, InstallFailure, ensure};
use flate2::read::GzDecoder;
use std::io::{self, Read, Seek};
use tar::Archive;
use zip::read::ZipFileEntry;
use zip::result::ZipError;
use zip::{CompressionMethod, ZipArchive};

/// Límite de lo que se descomprime: todo el contenido de un `.tar.gz`, que se
/// lee entero, o solo la entrada buscada de un ZIP.
const MAX_UNPACKED_MIB: u64 = 64;

/// Extrae en memoria el archivo `entry` de un `.tar.gz` o de un ZIP, que se
/// distinguen por su firma.
///
/// Las rutas del archivo comprimido solo se comparan: ninguna llega al disco.
pub(super) fn extract(
    mut compressed: impl Read + Seek,
    entry: &str,
) -> Result<Vec<u8>, InstallError> {
    let mut signature = [0; 4];
    compressed.read_exact(&mut signature).map_err(damaged)?;
    compressed.rewind().map_err(damaged)?;
    match &signature {
        [0x1f, 0x8b, ..] => extract_tar_gz(compressed, entry),
        // La segunda es la de un ZIP vacío.
        b"PK\x03\x04" | b"PK\x05\x06" => extract_zip(compressed, entry),
        _ => Err(mismatch("El archivo comprimido no es un .tar.gz ni un ZIP")),
    }
}

fn extract_tar_gz(compressed: impl Read, entry: &str) -> Result<Vec<u8>, InstallError> {
    let mut archive = Archive::new(limited(GzDecoder::new(compressed)));
    let found = find(&mut archive, entry);

    // Leer hasta el final comprueba también la suma de gzip.
    let mut rest = archive.into_inner();
    let drained = io::copy(&mut rest, &mut io::sink());
    check_limit(&rest)?;
    let contents = found?;
    drained.map_err(damaged)?;
    Ok(contents)
}

fn find(archive: &mut Archive<impl Read>, name: &str) -> Result<Vec<u8>, InstallError> {
    let mut found = None;
    for entry in archive.entries().map_err(damaged)? {
        let mut entry = entry.map_err(damaged)?;
        if entry.path_bytes() != name.as_bytes() {
            continue;
        }
        check_regular(entry.header().entry_type().is_file())?;
        ensure!(
            found.is_none(),
            Mismatch,
            "La biblioteca está repetida en el archivo comprimido"
        );
        let mut contents = Vec::new();
        entry.read_to_end(&mut contents).map_err(damaged)?;
        found = Some(contents);
    }
    found.ok_or_else(|| mismatch(ABSENT))
}

fn extract_zip(compressed: impl Read + Seek, name: &str) -> Result<Vec<u8>, InstallError> {
    let mut archive = ZipArchive::new(compressed).map_err(damaged)?;
    // Se rechaza cualquiera: `zip` avisa de que los hay, pero no dice cuáles son.
    ensure!(
        !archive.has_duplicate_names(),
        Mismatch,
        "El archivo comprimido tiene nombres repetidos"
    );
    let directory = format!("{name}/");
    let index = archive
        .index_for_name_raw(name.as_bytes())
        .or_else(|| archive.index_for_name_raw(directory.as_bytes()))
        .ok_or_else(|| mismatch(ABSENT))?;

    let entry = archive.by_index_data(index).map_err(damaged)?;
    check_regular(is_regular(&entry))?;
    ensure!(
        !entry.encrypted(),
        Mismatch,
        "La biblioteca está cifrada dentro del archivo comprimido"
    );
    ensure!(
        matches!(
            entry.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ),
        Mismatch,
        "La biblioteca usa un método de compresión no admitido"
    );

    let mut unpacked = limited(archive.by_index(index).map_err(damaged)?);
    let mut contents = Vec::new();
    // Leer hasta el final comprueba también el CRC.
    let read = unpacked.read_to_end(&mut contents);
    check_limit(&unpacked)?;
    read.map_err(damaged)?;
    Ok(contents)
}

/// `is_file` de `zip` solo reconoce un directorio por la barra final.
fn is_regular(entry: &ZipFileEntry<'_>) -> bool {
    const TYPE: u32 = 0o170_000;
    const REGULAR: u32 = 0o100_000;
    // Sin tipo declarado, como en los ZIP hechos en Windows, es un archivo.
    let kind = entry.unix_mode().map_or(0, |mode| mode & TYPE);
    !entry.is_dir() && matches!(kind, 0 | REGULAR)
}

fn check_regular(regular: bool) -> Result<(), InstallError> {
    ensure!(
        regular,
        Mismatch,
        "La biblioteca no es un archivo regular dentro del archivo comprimido"
    );
    Ok(())
}

const ABSENT: &str = "El archivo comprimido no contiene la biblioteca";

fn limited<R: Read>(unpacked: R) -> io::Take<R> {
    // Un byte más, para saber si se pasa.
    unpacked.take(MAX_UNPACKED_MIB * 1024 * 1024 + 1)
}

/// Cuenta los bytes leídos, no el tamaño que declara el archivo.
fn check_limit<R>(unpacked: &io::Take<R>) -> Result<(), InstallError> {
    ensure!(
        unpacked.limit() > 0,
        Mismatch,
        "El contenido del archivo comprimido supera {MAX_UNPACKED_MIB} MiB"
    );
    Ok(())
}

/// El error original puede llevar rutas del archivo comprimido: solo se conserva
/// su tipo.
fn damaged(error: impl Into<ZipError>) -> InstallError {
    let kind = io::Error::from(error.into()).kind();
    let cause = io::Error::from(kind);
    InstallError::new(
        InstallFailure::Mismatch,
        format!("El archivo comprimido está dañado o incompleto: {cause}"),
    )
}

fn mismatch(message: &str) -> InstallError {
    InstallError::new(InstallFailure::Mismatch, message)
}
