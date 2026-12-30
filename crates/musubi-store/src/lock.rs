//! Bloqueos del proyecto entre aperturas y entre procesos.
//!
//! # Apertura del proyecto
//!
//! Cada [`crate::Project`] abierto mantiene un bloqueo compartido sobre
//! `<proyecto>/project.lock` durante toda su vida. El archivo acompaña a
//! `project.sqlite` en la raíz, como sus `-wal` y `-shm`, y no forma parte de
//! los datos del capítulo (§4.5): se crea al abrir y se puede borrar con el
//! proyecto cerrado. Debe ser un archivo regular con un único enlace.
//!
//! La retirada de huérfanos exige el bloqueo exclusivo, que solo se obtiene
//! si ninguna otra apertura del proyecto sigue viva, en este proceso o en
//! otro. Las publicaciones solo se hacen a través del [`crate::AssetStore`]
//! que presta un `Project` abierto (no se puede clonar ni sobrevivir al
//! proyecto) o de un [`crate::AssetPublisher`], que cuenta como otra apertura
//! porque mantiene su propio bloqueo compartido. Así que toda publicación sin
//! confirmar pertenece a una apertura que mantiene su bloqueo compartido y
//! nunca se confunde con un huérfano. Un [`crate::AssetReader`] mantiene
//! también el suyo, así que la limpieza nunca coincide con sus lecturas.
//!
//! Se prefirió al umbral de antigüedad porque no depende de relojes ni de
//! suponer cuánto dura una etapa: una publicación puede quedar sin confirmar
//! durante una inferencia larga. Los bloqueos son consultivos: protegen
//! frente a otras instancias de Musubi, no frente a programas ajenos.
//!
//! # Ejecución remota
//!
//! Un proyecto admite una sola ejecución remota a la vez (§6.5): dos
//! ejecuciones simultáneas podrían enviar la misma unidad y duplicar el
//! cargo. [`RemoteRunGuard`] mantiene un bloqueo exclusivo sobre
//! `<proyecto>/remote.lock`, un archivo distinto con las mismas
//! comprobaciones, que se crea la primera vez que hace falta. No interfiere
//! con las aperturas, las confirmaciones ni la limpieza de huérfanos.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

use crate::error::StoreError;
use crate::paths::{regular_file_or_missing, single_link};

/// Nombre del archivo de bloqueo en la raíz del proyecto.
pub(crate) const LOCK_FILE: &str = "project.lock";

/// Nombre del archivo de bloqueo de las ejecuciones remotas.
pub(crate) const REMOTE_LOCK_FILE: &str = "remote.lock";

/// Abre un archivo de bloqueo sin seguir enlaces, y lo crea si falta. El
/// archivo abierto y la ruta deben ser el mismo archivo regular, sin enlaces
/// simbólicos ni otros enlaces duros.
fn open_lock_file(path: &Path) -> Result<File, StoreError> {
    regular_file_or_missing(path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        // Abre el propio punto de análisis si lo fuera, sin seguirlo.
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    let current = std::fs::symlink_metadata(path)?;
    if !opened.file_type().is_file()
        || !current.file_type().is_file()
        || !single_link(&opened)
        || !same_file(&opened, &current)
    {
        return Err(StoreError::UnsafePath);
    }
    Ok(file)
}

/// Bloqueo compartido de una apertura del proyecto.
pub(crate) struct ProjectLock {
    file: File,
}

impl std::fmt::Debug for ProjectLock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProjectLock")
            .finish_non_exhaustive()
    }
}

impl ProjectLock {
    /// Abre el archivo de bloqueo y toma el bloqueo compartido. Falla con
    /// [`StoreError::ProjectInUse`] si otro proceso está limpiando.
    pub(crate) fn acquire_shared(path: &Path) -> Result<Self, StoreError> {
        let file = open_lock_file(path)?;
        match file.try_lock_shared() {
            Ok(()) => Ok(Self { file }),
            Err(TryLockError::WouldBlock) => Err(StoreError::ProjectInUse),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    /// Cambia a bloqueo exclusivo mientras viva el guardián devuelto. Falla
    /// con [`StoreError::ProjectInUse`] si hay otra apertura del proyecto.
    pub(crate) fn exclusive(&mut self) -> Result<ExclusiveGuard<'_>, StoreError> {
        self.file.unlock()?;
        match self.file.try_lock() {
            Ok(()) => Ok(ExclusiveGuard { lock: self }),
            Err(error) => {
                // Se recupera el bloqueo compartido antes de informar.
                self.file.lock_shared()?;
                match error {
                    TryLockError::WouldBlock => Err(StoreError::ProjectInUse),
                    TryLockError::Error(error) => Err(error.into()),
                }
            }
        }
    }
}

#[cfg(unix)]
fn same_file(opened: &std::fs::Metadata, current: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (opened.dev(), opened.ino()) == (current.dev(), current.ino())
}

/// En Windows el archivo se abre sin seguir puntos de análisis, así que
/// basta con que ambos sean archivos regulares.
#[cfg(not(unix))]
fn same_file(_opened: &std::fs::Metadata, _current: &std::fs::Metadata) -> bool {
    true
}

/// Bloqueo exclusivo temporal; al soltarse vuelve al compartido.
pub(crate) struct ExclusiveGuard<'a> {
    lock: &'a mut ProjectLock,
}

impl Drop for ExclusiveGuard<'_> {
    fn drop(&mut self) {
        // Si la vuelta al compartido fallara, la apertura seguiría sin
        // bloqueo: solo permitiría que otro proceso limpiara antes, nunca
        // pierde datos confirmados.
        if self.lock.file.unlock().is_ok() {
            let _ = self.lock.file.lock_shared();
        }
    }
}

/// Exclusión de las ejecuciones remotas de un proyecto.
///
/// Lo entrega [`crate::Project::begin_remote_run`]. Mientras existe, ningún
/// otro intento sobre el mismo proyecto lo obtiene, en esta apertura, en otra
/// del mismo proceso o en otro proceso. No toma prestado el proyecto: se puede
/// mover a otro hilo y conservar durante las confirmaciones. El bloqueo se
/// libera al soltarlo y, si el proceso termina antes, lo libera el sistema.
#[must_use = "la exclusión termina al soltar el guardián"]
pub struct RemoteRunGuard {
    file: File,
}

impl std::fmt::Debug for RemoteRunGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RemoteRunGuard")
            .finish_non_exhaustive()
    }
}

impl RemoteRunGuard {
    /// Toma el bloqueo exclusivo sin esperar. Falla con
    /// [`StoreError::RemoteRunInProgress`] si ya hay un guardián vivo.
    pub(crate) fn acquire(path: &Path) -> Result<Self, StoreError> {
        let file = open_lock_file(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(TryLockError::WouldBlock) => Err(StoreError::RemoteRunInProgress),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }
}

impl Drop for RemoteRunGuard {
    fn drop(&mut self) {
        // Cerrar el archivo también libera el bloqueo, pero Windows no
        // garantiza que lo haga de inmediato.
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_access_needs_a_single_opening() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(LOCK_FILE);
        let mut first = ProjectLock::acquire_shared(&path).unwrap();
        let second = ProjectLock::acquire_shared(&path).unwrap();
        assert_eq!(first.exclusive().err(), Some(StoreError::ProjectInUse));
        drop(second);
        {
            let _guard = first.exclusive().unwrap();
            assert_eq!(
                ProjectLock::acquire_shared(&path).err(),
                Some(StoreError::ProjectInUse)
            );
        }
        // Tras soltar el exclusivo vuelve a admitir aperturas compartidas.
        ProjectLock::acquire_shared(&path).unwrap();
    }

    #[test]
    fn the_lock_must_be_a_regular_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(LOCK_FILE);
        std::fs::create_dir(&path).unwrap();
        assert_eq!(
            ProjectLock::acquire_shared(&path).err(),
            Some(StoreError::UnsafePath)
        );
        assert_eq!(
            RemoteRunGuard::acquire(&path).err(),
            Some(StoreError::UnsafePath)
        );
    }

    #[test]
    fn a_remote_run_excludes_any_other_until_it_is_dropped() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(REMOTE_LOCK_FILE);
        let guard = RemoteRunGuard::acquire(&path).unwrap();
        assert_eq!(
            RemoteRunGuard::acquire(&path).err(),
            Some(StoreError::RemoteRunInProgress)
        );
        drop(guard);
        drop(RemoteRunGuard::acquire(&path).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_does_not_follow_links() {
        let directory = tempfile::tempdir().unwrap();
        let outside = directory.path().join("outside");
        std::fs::write(&outside, b"").unwrap();
        let path = directory.path().join(LOCK_FILE);
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert_eq!(
            ProjectLock::acquire_shared(&path).err(),
            Some(StoreError::UnsafePath)
        );
        assert_eq!(
            RemoteRunGuard::acquire(&path).err(),
            Some(StoreError::UnsafePath)
        );
        let hard = directory.path().join("hard.lock");
        std::fs::hard_link(&outside, &hard).unwrap();
        assert_eq!(
            ProjectLock::acquire_shared(&hard).err(),
            Some(StoreError::UnsafePath)
        );
        assert_eq!(
            RemoteRunGuard::acquire(&hard).err(),
            Some(StoreError::UnsafePath)
        );
    }
}
