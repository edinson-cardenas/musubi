//! Archivos locales que se comprueban antes de usarlos.
//!
//! `musubi-ingest/src/pdf/library.rs` tiene su propia copia de esta política,
//! porque los crates de etapa no dependen entre sí (§3.1): una corrección de
//! seguridad hay que hacerla en las dos.

use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::{Component, Path, PathBuf, Prefix};

use sha2::{Digest, Sha256};

use crate::ModelError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileFailure {
    Missing,
    /// La ruta es relativa o lleva a una red.
    NotLocal,
    Unreadable(io::ErrorKind),
}

impl From<io::Error> for FileFailure {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            kind => Self::Unreadable(kind),
        }
    }
}

/// Archivo en un disco del equipo. En Windows no se puede modificar, sustituir
/// ni borrar mientras exista este valor, así que lo comprobado es lo que se usa.
///
/// **Límite.** ONNX Runtime y el cargador de Windows reciben la ruta, no el
/// archivo abierto, y la biblioteca estándar no da la ruta de un archivo ya
/// abierto. Quien pueda sustituir una carpeta de esa ruta por un enlace justo
/// entre resolverla y bloquear el archivo, y deshacerlo después, haría que se
/// comprobara un archivo y se usara otro. Hace falta permiso de escritura en las
/// carpetas de Musubi mientras se ejecuta.
#[derive(Debug)]
pub(crate) struct LocalFile {
    path: PathBuf,
    file: File,
}

impl LocalFile {
    pub(crate) fn open(path: &Path) -> Result<Self, FileFailure> {
        let path = local_path(path, |path| fs::canonicalize(path))?;
        if !fs::metadata(&path)?.is_file() {
            return Err(FileFailure::Unreadable(io::ErrorKind::InvalidInput));
        }
        let file = open_locked(&path)?;
        Ok(Self { path, file })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// SHA-256 en hexadecimal. Lee por bloques; se llama una vez, al abrir.
    pub(crate) fn sha256(&self) -> Result<String, FileFailure> {
        let mut hasher = Sha256::new();
        io::copy(
            &mut BufReader::with_capacity(1 << 20, &self.file),
            &mut hasher,
        )?;
        Ok(format!("{:x}", hasher.finalize()))
    }

    /// Los primeros `limit` bytes, o todos si hay menos.
    pub(crate) fn read(&self, limit: u64) -> Result<Vec<u8>, FileFailure> {
        let mut bytes = Vec::new();
        (&self.file).take(limit).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

/// Texto del recurso `id`, si su huella es `sha256`. Lee como mucho `limit` bytes: de un archivo
/// mayor solo se lee el principio y su huella no coincide.
pub(crate) fn read_text(
    id: &'static str,
    path: &Path,
    limit: u64,
    sha256: &str,
) -> Result<String, ModelError> {
    let bytes = LocalFile::open(path).and_then(|file| file.read(limit));
    let bytes = bytes.map_err(|failure| failure.of(id))?;
    if format!("{:x}", Sha256::digest(&bytes)) != sha256 {
        return Err(ModelError::FingerprintMismatch { id });
    }
    String::from_utf8(bytes).map_err(|_| ModelError::FingerprintMismatch { id })
}

/// Ruta real, que tiene que estar en un disco del equipo: en una red, el
/// bloqueo depende del servidor, que podría cambiar el archivo ya comprobado.
pub(crate) fn local_path(
    path: &Path,
    canonicalize: impl Fn(&Path) -> io::Result<PathBuf>,
) -> Result<PathBuf, FileFailure> {
    // Una ruta relativa dependería de la carpeta de trabajo, y resolver una de
    // red esperaría a un servidor.
    if !path.is_absolute() || !is_on_disk(path) {
        return Err(FileFailure::NotLocal);
    }
    let path = canonicalize(path)?;
    // Una unidad asignada o un enlace también pueden llevar a una red.
    if is_on_disk(&path) {
        Ok(path)
    } else {
        Err(FileFailure::NotLocal)
    }
}

/// La ruta absoluta empieza en la letra de una unidad. En otros sistemas no se
/// detectan los montajes de red.
fn is_on_disk(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => {
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        _ => !cfg!(windows),
    }
}

fn open_locked(path: &Path) -> io::Result<File> {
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
