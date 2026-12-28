use anyhow::{Context, Result, anyhow, ensure};
use flate2::read::GzDecoder;
use std::io::{self, Read};
use tar::Archive;

/// Límite de todo el contenido descomprimido, no solo de la entrada buscada.
const MAX_UNPACKED_MIB: u64 = 64;

/// Extrae en memoria el archivo `entry` de un `.tar.gz`.
///
/// Las rutas del archivo comprimido solo se comparan: ninguna llega al disco.
pub(super) fn extract(compressed: impl Read, entry: &str) -> Result<Vec<u8>> {
    let unpacked = GzDecoder::new(compressed).take(MAX_UNPACKED_MIB * 1024 * 1024);
    let mut archive = Archive::new(unpacked);
    let found = find(&mut archive, entry);

    // Leer hasta el final comprueba también la suma de gzip.
    let mut rest = archive.into_inner();
    let drained = io::copy(&mut rest, &mut io::sink());
    ensure!(
        rest.limit() > 0,
        "El contenido del archivo comprimido supera {MAX_UNPACKED_MIB} MiB"
    );
    let contents = found?;
    drained.map_err(damaged)?;
    Ok(contents)
}

fn find(archive: &mut Archive<impl Read>, name: &str) -> Result<Vec<u8>> {
    let mut found = None;
    for entry in archive.entries().map_err(damaged)? {
        let mut entry = entry.map_err(damaged)?;
        if entry.path_bytes() != name.as_bytes() {
            continue;
        }
        ensure!(
            entry.header().entry_type().is_file(),
            "La biblioteca no es un archivo regular dentro del archivo comprimido"
        );
        ensure!(
            found.is_none(),
            "La biblioteca está repetida en el archivo comprimido"
        );
        let mut contents = Vec::new();
        entry.read_to_end(&mut contents).map_err(damaged)?;
        found = Some(contents);
    }
    found.context("El archivo comprimido no contiene la biblioteca")
}

/// El error original puede llevar rutas del archivo comprimido.
fn damaged(error: io::Error) -> anyhow::Error {
    anyhow!(io::Error::from(error.kind())).context("El archivo comprimido está dañado o incompleto")
}
