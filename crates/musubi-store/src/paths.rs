//! Contención de rutas del proyecto y operaciones de archivo seguras.
//!
//! Un `.musubi` puede venir de otra persona o estar dañado, así que su
//! contenido se trata como entrada no confiable: los directorios del proyecto
//! deben ser directorios reales (ni enlaces simbólicos ni uniones de Windows),
//! las bases y sus archivos `-wal`/`-shm` deben ser archivos regulares y
//! nunca se cambian los atributos de un archivo con más de un enlace duro.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::error::StoreError;

/// Estado de una ruta que debería ser un directorio real.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirectoryState {
    Real,
    Missing,
}

/// Comprueba sin seguir enlaces que `path` es un directorio real o no existe.
pub(crate) fn directory_state(path: &Path) -> Result<DirectoryState, StoreError> {
    match fs::symlink_metadata(path) {
        // `is_dir` es falso para enlaces simbólicos y uniones.
        Ok(metadata) if metadata.file_type().is_dir() => Ok(DirectoryState::Real),
        Ok(_) => Err(StoreError::UnsafePath),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(DirectoryState::Missing),
        Err(error) => Err(error.into()),
    }
}

/// Crea `path` si falta, sin seguir enlaces, y exige que sea un directorio
/// real. Su padre ya debe haberse comprobado.
pub(crate) fn ensure_directory(path: &Path) -> Result<(), StoreError> {
    if directory_state(path)? == DirectoryState::Real {
        return Ok(());
    }
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        // Otro proceso pudo crearlo entre la comprobación y la creación.
        Err(error) if error.kind() == ErrorKind::AlreadyExists => match directory_state(path)? {
            DirectoryState::Real => Ok(()),
            DirectoryState::Missing => Err(StoreError::UnsafePath),
        },
        Err(error) => Err(error.into()),
    }
}

/// Exige que `path`, si existe, sea un archivo regular. Devuelve si existe.
pub(crate) fn regular_file_or_missing(path: &Path) -> Result<bool, StoreError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(true),
        Ok(_) => Err(StoreError::UnsafePath),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Si el archivo tiene un único enlace duro, de modo que cambiar sus
/// atributos no afecta a ningún archivo fuera del proyecto.
///
/// En Windows la biblioteca estándar estable no expone el número de enlaces
/// y obtenerlo exigiría código `unsafe` o una dependencia nueva; allí se
/// supone un único enlace (véase la deuda registrada en S1.2).
#[cfg(unix)]
pub(crate) fn single_link(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink() == 1
}

#[cfg(not(unix))]
pub(crate) fn single_link(_metadata: &fs::Metadata) -> bool {
    true
}

/// Marca un recurso como de solo lectura si aún no lo es. Es idempotente y
/// rechaza archivos que no sean regulares o que tengan varios enlaces.
pub(crate) fn seal(path: &Path) -> Result<(), StoreError> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(StoreError::InvalidAsset);
    }
    let mut permissions = metadata.permissions();
    if permissions.readonly() {
        return Ok(());
    }
    if !single_link(&metadata) {
        return Err(StoreError::InvalidAsset);
    }
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions)?;
    Ok(())
}

/// Borra un archivo regular. En Windows retira antes el atributo de solo
/// lectura, salvo que el archivo tenga varios enlaces duros.
pub(crate) fn remove_file(path: &Path) -> Result<(), StoreError> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(StoreError::InvalidAsset);
    }
    clear_readonly(path, &metadata)?;
    fs::remove_file(path)?;
    Ok(())
}

#[cfg(windows)]
fn clear_readonly(path: &Path, metadata: &fs::Metadata) -> Result<(), StoreError> {
    let mut permissions = metadata.permissions();
    if permissions.readonly() && single_link(metadata) {
        // En Windows solo retira el atributo de solo lectura; no concede
        // permisos a otros usuarios como ocurriría en Unix.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// En Unix borrar depende del directorio, no de los permisos del archivo.
#[cfg(not(windows))]
fn clear_readonly(_path: &Path, _metadata: &fs::Metadata) -> Result<(), StoreError> {
    Ok(())
}

/// Lleva un archivo cerrado y completo a `target`, en el mismo volumen, sin
/// sustituir nunca lo que ya haya: falla con [`StoreError::AlreadyExists`]
/// aunque lo cree otro proceso en ese momento. Quien llama sincroniza el
/// directorio.
///
/// En Windows y Linux es un renombrado que rechaza un destino existente, que
/// no necesita enlaces duros y funciona en exFAT. Donde el sistema no lo
/// ofrece se usa un enlace duro y, si tampoco lo hay, falla sin publicar.
pub(crate) fn publish_new(staged: PathBuf, target: &Path) -> Result<(), StoreError> {
    tempfile::TempPath::try_from_path(staged)?
        .persist_noclobber(target)
        .map_err(|error| match error.error.kind() {
            ErrorKind::AlreadyExists => StoreError::AlreadyExists,
            _ => error.error.into(),
        })
}

/// Hace duradera la creación o el renombrado de entradas de un directorio.
#[cfg(unix)]
pub(crate) fn sync_directory(directory: &Path) -> Result<(), StoreError> {
    fs::File::open(directory)?.sync_all()?;
    Ok(())
}

/// En Windows, `FlushFileBuffers` sobre un directorio exige abrirlo con
/// `FILE_FLAG_BACKUP_SEMANTICS` y acceso de escritura; con solo lectura
/// falla con «acceso denegado». No requiere código `unsafe`.
#[cfg(windows)]
pub(crate) fn sync_directory(directory: &Path) -> Result<(), StoreError> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let handle = fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(directory)?;
    handle.sync_all()?;
    Ok(())
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn sync_directory(_directory: &Path) -> Result<(), StoreError> {
    Ok(())
}

/// Comprueba que la ruta canónica de un directorio es exactamente la
/// esperada: ningún componente intermedio resuelve a otro sitio.
pub(crate) fn exact_location(directory: &Path, expected: &Path) -> Result<(), StoreError> {
    if fs::canonicalize(directory)? == expected {
        Ok(())
    } else {
        Err(StoreError::UnsafePath)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealing_is_idempotent_and_removal_clears_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("asset");
        fs::write(&path, b"bytes").unwrap();
        seal(&path).unwrap();
        seal(&path).unwrap();
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        remove_file(&path).unwrap();
        assert!(!path.exists());
    }

    /// El destino puede aparecer después de la comprobación previa.
    #[test]
    fn publishing_never_replaces_an_existing_entry() {
        let directory = tempfile::tempdir().unwrap();
        let [staged, file, folder] =
            ["staged", "file", "folder"].map(|name| directory.path().join(name));
        fs::write(&file, b"de otro proceso").unwrap();
        fs::create_dir(&folder).unwrap();
        for target in [&file, &folder] {
            fs::write(&staged, b"nuevo").unwrap();
            assert_eq!(
                publish_new(staged.clone(), target),
                Err(StoreError::AlreadyExists)
            );
        }
        assert_eq!(fs::read(&file).unwrap(), b"de otro proceso");
        fs::write(&staged, b"nuevo").unwrap();
        let free = directory.path().join("free");
        publish_new(staged.clone(), &free).unwrap();
        assert_eq!(fs::read(&free).unwrap(), b"nuevo");
        assert!(!staged.exists());
    }

    #[test]
    fn directories_are_synchronised() {
        let directory = tempfile::tempdir().unwrap();
        sync_directory(directory.path()).unwrap();
    }

    #[test]
    fn a_file_is_not_a_directory() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("file");
        fs::write(&path, b"").unwrap();
        assert_eq!(directory_state(&path), Err(StoreError::UnsafePath));
        assert_eq!(ensure_directory(&path), Err(StoreError::UnsafePath));
        assert_eq!(
            directory_state(&directory.path().join("missing")),
            Ok(DirectoryState::Missing)
        );
        assert_eq!(regular_file_or_missing(&path), Ok(true));
        assert_eq!(
            regular_file_or_missing(directory.path()),
            Err(StoreError::UnsafePath)
        );
    }

    #[cfg(unix)]
    #[test]
    fn hard_linked_files_keep_their_attributes() {
        let directory = tempfile::tempdir().unwrap();
        let outside = directory.path().join("outside");
        let inside = directory.path().join("inside");
        fs::write(&outside, b"user file").unwrap();
        fs::hard_link(&outside, &inside).unwrap();
        assert_eq!(seal(&inside), Err(StoreError::InvalidAsset));
        assert!(!fs::metadata(&outside).unwrap().permissions().readonly());
    }
}
