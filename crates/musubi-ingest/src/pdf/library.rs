//! Biblioteca PDFium: comprobación y carga.
//!
//! `musubi-vision/src/resource.rs` copia esta política: corregir las dos.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::OnceLock;

use musubi_domain::Fingerprint;
use musubi_domain::stages::ingest::PdfFailure;
use pdfium_render::prelude::Pdfium;
use sha2::{Digest, Sha256};

/// SHA-256 de la única biblioteca PDFium que se carga en esta plataforma, en
/// hexadecimal, o `None` si la plataforma no tiene ninguna.
///
/// Está en el programa y no en `models/manifest.toml` porque esa carpeta se
/// busca donde se ejecuta Musubi: una carpeta ajena podría traer su propia
/// biblioteca con su propia huella.
pub const PDFIUM_SHA256: Option<&str> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some("b9324fe77556753e24443b8ff1d03b39a3aa01ccd6e56e7debb82922438e8965")
} else {
    None
};

/// Un archivo mayor no es la biblioteca y no hace falta leerlo.
const MAX_LIBRARY_BYTES: u64 = 64 * 1024 * 1024;

/// Carga la biblioteca la primera vez y después devuelve la misma.
///
/// La ruta se comprueba siempre, aunque ya esté cargada, para que el resultado
/// no dependa de lo que se haya abierto antes. Quien llama tiene el turno de
/// PDFium ([`super::turn`]).
pub(super) fn load(path: Option<&Path>) -> Result<&'static Pdfium, PdfFailure> {
    static LOADED: OnceLock<Pdfium> = OnceLock::new();

    let library = verify(path, PDFIUM_SHA256)?;
    if let Some(pdfium) = LOADED.get() {
        return Ok(pdfium);
    }
    let pdfium = library.load()?;
    Ok(LOADED.get_or_init(|| pdfium))
}

/// Biblioteca comprobada. En Windows, el archivo no se puede modificar ni
/// borrar mientras exista este valor.
pub(super) struct Verified {
    path: PathBuf,
    _file: File,
}

impl Verified {
    /// Se carga desde el valor, y no desde su ruta, para que siga bloqueada.
    fn load(&self) -> Result<Pdfium, PdfFailure> {
        Pdfium::bind_to_library(&self.path)
            .map(Pdfium::new)
            .map_err(|_| PdfFailure::LibraryInvalid)
    }
}

/// Comprueba la huella.
pub(super) fn verify(path: Option<&Path>, expected: Option<&str>) -> Result<Verified, PdfFailure> {
    let expected = expected.ok_or(PdfFailure::UnsupportedPlatform)?;
    let path = path.ok_or(PdfFailure::LibraryMissing)?;
    let path = local_path(path, |path| fs::canonicalize(path))?;
    if !fs::metadata(&path).map_err(failure)?.is_file() {
        return Err(PdfFailure::LibraryInvalid);
    }
    let file = open_locked(&path).map_err(failure)?;
    let mut hasher = Sha256::new();
    let length = io::copy(&mut (&file).take(MAX_LIBRARY_BYTES + 1), &mut hasher)
        .map_err(|_| PdfFailure::LibraryInvalid)?;
    let fingerprint = Fingerprint::from_bytes(hasher.finalize().into());
    if length > MAX_LIBRARY_BYTES || fingerprint.to_hex() != expected {
        return Err(PdfFailure::LibraryInvalid);
    }
    Ok(Verified { path, _file: file })
}

/// Ruta real, que tiene que estar en un disco del equipo: en una red, el
/// bloqueo depende del servidor, que podría cambiar el archivo ya comprobado.
pub(super) fn local_path(
    path: &Path,
    canonicalize: impl Fn(&Path) -> io::Result<PathBuf>,
) -> Result<PathBuf, PdfFailure> {
    // Una ruta relativa dependería de la carpeta de trabajo, y resolver una de
    // red esperaría a un servidor.
    if !path.is_absolute() || !is_on_disk(path) {
        return Err(PdfFailure::LibraryInvalid);
    }
    let path = canonicalize(path).map_err(failure)?;
    // Una unidad asignada o un enlace también pueden llevar a una red.
    if is_on_disk(&path) {
        Ok(path)
    } else {
        Err(PdfFailure::LibraryInvalid)
    }
}

fn failure(error: io::Error) -> PdfFailure {
    match error.kind() {
        io::ErrorKind::NotFound => PdfFailure::LibraryMissing,
        _ => PdfFailure::LibraryInvalid,
    }
}

/// La ruta absoluta empieza en la letra de una unidad. En otros sistemas no se
/// detectan los montajes de red.
pub(super) fn is_on_disk(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => {
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        _ => !cfg!(windows),
    }
}

/// Abre un archivo para leerlo. En Windows, nadie puede escribir en él,
/// sustituirlo ni borrarlo hasta que se cierre.
pub(super) fn open_locked(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path)
}
