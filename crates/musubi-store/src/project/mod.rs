//! Proyecto de capítulo en disco (§4.5) y su base `project.sqlite` (§6.2).
//!
//! ```text
//! <capítulo>.musubi/
//! ├── project.sqlite
//! ├── pages/<PageId>/assets/<sha256>
//! ├── cache/
//! └── exports/
//! ```
//!
//! Junto a `project.sqlite` aparecen archivos de servicio que no son datos
//! del capítulo: `project.sqlite-wal` y `-shm` de SQLite y `project.lock`,
//! el bloqueo entre aperturas (véase `lock`).
//!
//! Toda modificación pasa por [`Project::commit`]: una transacción
//! `IMMEDIATE` comprueba la revisión de partida, aplica las escrituras del
//! [`ChapterWriter`], registra cada cambio de entidad en `project_events` con
//! su estado anterior y posterior, valida con el dominio las páginas, notas y
//! parches afectados y confirma la revisión nueva. Si algo falla no queda
//! nada escrito. Las lecturas públicas usan una transacción de lectura, de
//! modo que todo lo que devuelve un método procede de la misma instantánea.
//! Las operaciones son bloqueantes: el pipeline las ejecuta fuera de los
//! trabajadores asíncronos (§3.2).

mod read;
mod units;
mod writer;

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use musubi_domain::{
    AssetRef, Chapter, ChapterContent, CleanPatch, CulturalNote, Page, PageContent, PageId, Panel,
    TextRegion, UnitState,
};
use rusqlite::{Connection, TransactionBehavior, params};

use crate::assets::{AssetKey, AssetStore, CheckDepth, PAGES_DIRECTORY};
use crate::codec::{self, wire_names};
use crate::error::{DatabaseKind, StoreError};
use crate::lock::{LOCK_FILE, ProjectLock};
use crate::paths::{self, DirectoryState};
use crate::revision::{CommandKind, Committed, Precondition, ProjectRevision};
use crate::schema::{self, OpenMode};
use crate::series::SeriesSnapshot;

use read::{
    insert_revision, load_chapter_content, load_page_content, read_applied_series, read_chapter,
    read_history, read_in_use, read_protected, read_registered, registered_len,
};
use units::read_units;
pub use writer::ChapterWriter;

pub const PROJECT_DATABASE: &str = "project.sqlite";
pub const CACHE_DIRECTORY: &str = "cache";
pub const EXPORTS_DIRECTORY: &str = "exports";

/// Prefijo del directorio hermano en el que se prepara un proyecto nuevo.
const STAGING_PREFIX: &str = ".musubi-create-";

// ---------------------------------------------------------------------------
// Historial

/// Entidad registrada en `project_events`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntityKind {
    Chapter,
    /// Versión de la serie aplicada al capítulo.
    Series,
    Page,
    Panel,
    Region,
    Note,
    Patch,
}

wire_names!(EntityKind, entity_name, entity_from_name, {
    EntityKind::Chapter => "chapter",
    EntityKind::Series => "series",
    EntityKind::Page => "page",
    EntityKind::Panel => "panel",
    EntityKind::Region => "region",
    EntityKind::Note => "note",
    EntityKind::Patch => "patch",
});

impl EntityKind {
    pub const fn name(self) -> &'static str {
        entity_name(self)
    }

    fn from_name(name: &str) -> Option<Self> {
        entity_from_name(name)
    }

    /// Entidades cuyo orden persistido (`position` o `apply_order`) se
    /// guarda en el historial.
    const fn ordered(self) -> bool {
        match self {
            Self::Panel | Self::Region | Self::Note | Self::Patch => true,
            Self::Chapter | Self::Series | Self::Page => false,
        }
    }
}

/// Estado completo de una entidad en un punto del historial.
#[derive(Debug, Clone, PartialEq)]
pub enum EntitySnapshot {
    Chapter(Chapter),
    Series(SeriesSnapshot),
    Page(Page),
    Panel(Panel),
    Region(Box<TextRegion>),
    Note(Box<CulturalNote>),
    Patch(CleanPatch),
}

/// Cambio de una entidad dentro de una revisión. `before` es `None` en una
/// creación y `after` es `None` en un borrado. Con las posiciones basta para
/// deshacer o rehacer el cambio en otra sesión (S1.5).
#[derive(Debug, Clone, PartialEq)]
pub struct EntityChange {
    pub entity: EntityKind,
    pub entity_id: String,
    pub before: Option<EntitySnapshot>,
    pub after: Option<EntitySnapshot>,
    /// Posición persistida (`position` de viñetas, regiones y notas;
    /// `apply_order` de parches) antes y después del cambio.
    pub before_position: Option<u64>,
    pub after_position: Option<u64>,
    /// Recursos que usan el estado anterior o el posterior.
    pub assets: Vec<AssetKey>,
}

/// Revisión confirmada con el comando que la produjo y sus cambios.
#[derive(Debug, Clone, PartialEq)]
pub struct RevisionRecord {
    pub revision: ProjectRevision,
    pub parent: Option<ProjectRevision>,
    pub command: CommandKind,
    pub created_at_ms: i64,
    pub changes: Vec<EntityChange>,
}

/// Estado persistido de una unidad de trabajo y los recursos que produjo.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredUnit {
    pub state: UnitState,
    pub outputs: Vec<AssetRef>,
    /// Revisión en la que se confirmó por última vez.
    pub revision: ProjectRevision,
}

// ---------------------------------------------------------------------------
// Comprobación de recursos

/// Problema de un recurso registrado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetProblemKind {
    /// No existe en disco.
    Missing,
    /// Existe pero su tamaño o su huella no coinciden.
    Corrupt,
    /// La ruta no es un archivo regular (por ejemplo, un enlace).
    NotRegularFile,
}

/// Recurso registrado que no se puede usar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetProblem {
    pub asset: AssetKey,
    pub kind: AssetProblemKind,
    /// `true` si lo referencia el estado vigente: una página, una región, un
    /// parche o la salida de una unidad de trabajo. `false` si solo lo
    /// referencian el historial o el registro de recursos (por ejemplo, la
    /// máscara anterior a una corrección); no impide trabajar, pero impide
    /// restaurar ese estado.
    pub in_use: bool,
}

/// Resultado de comprobar los recursos de un proyecto.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetReport {
    /// Recursos registrados comprobados.
    pub checked: usize,
    /// Recursos referenciados ausentes o dañados.
    pub problems: Vec<AssetProblem>,
    /// Recursos en disco sin referencia confirmada.
    pub orphans: Vec<AssetKey>,
    /// Temporales de publicaciones interrumpidas.
    pub temporaries: usize,
    /// Entradas desconocidas o directorios que no son reales; se dejan
    /// intactos.
    pub unknown_entries: usize,
}

impl AssetReport {
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty() && self.orphans.is_empty() && self.temporaries == 0
    }
}

/// Resultado de retirar recursos huérfanos. Un fallo al borrar un archivo
/// no interrumpe la limpieza: se informa y se continúa.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub removed: Vec<AssetKey>,
    pub removed_temporaries: usize,
    /// Huérfanos que no se pudieron borrar.
    pub failed: Vec<AssetKey>,
    pub failed_temporaries: usize,
}

// ---------------------------------------------------------------------------
// Proyecto

/// Proyecto abierto: base del capítulo, recursos y bloqueo compartido.
pub struct Project {
    connection: Connection,
    assets: AssetStore,
    root: PathBuf,
    /// Se suelta después de cerrar la conexión.
    lock: ProjectLock,
}

impl fmt::Debug for Project {
    /// No muestra la ruta del proyecto.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Project").finish_non_exhaustive()
    }
}

impl Project {
    /// Crea la estructura `.musubi` en un directorio vacío o inexistente con
    /// la revisión 1, que contiene el capítulo y la versión de serie
    /// aplicada.
    ///
    /// El proyecto se prepara en un directorio hermano temporal
    /// (`.musubi-create-*`) y se renombra al destino solo cuando está
    /// completo: una creación interrumpida nunca deja un proyecto a medias en
    /// el destino, como mucho ese directorio hermano, que se puede borrar.
    pub fn create(
        directory: impl AsRef<Path>,
        chapter: &Chapter,
        series: &SeriesSnapshot,
    ) -> Result<Self, StoreError> {
        if chapter.series_id != series.series().id {
            return Err(StoreError::IdentityMismatch);
        }
        let directory = directory.as_ref();
        let replace_empty = match fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                if fs::read_dir(directory)?.next().is_some() {
                    return Err(StoreError::AlreadyExists);
                }
                true
            }
            Ok(_) => return Err(StoreError::AlreadyExists),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        let parent = match directory.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        fs::create_dir_all(parent)?;
        let staging = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempdir_in(parent)?;
        initialize(staging.path(), chapter, series)?;
        paths::sync_directory(staging.path())?;
        if replace_empty {
            fs::remove_dir(directory).map_err(|_| StoreError::AlreadyExists)?;
        }
        let staged = staging.keep();
        if let Err(error) = fs::rename(&staged, directory) {
            let _ = fs::remove_dir_all(&staged);
            return Err(match error.kind() {
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::DirectoryNotEmpty => {
                    StoreError::AlreadyExists
                }
                _ => error.into(),
            });
        }
        // El proyecto ya está completo en su destino. Si la sincronización
        // del padre fallara, un corte de energía posterior podría perder el
        // renombrado, pero ahora no hay nada que deshacer: se ignora el
        // fallo en lugar de devolver un error que haría creer que la
        // creación no ocurrió.
        let _ = paths::sync_directory(parent);
        let (project, _) = Self::open(directory)?;
        Ok(project)
    }

    /// Abre un proyecto existente, aplica las migraciones pendientes y hace
    /// una comprobación rápida de sus recursos.
    pub fn open(directory: impl AsRef<Path>) -> Result<(Self, AssetReport), StoreError> {
        let not_found = StoreError::NotFound {
            entity: "el proyecto",
        };
        let root = fs::canonicalize(directory.as_ref()).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                not_found.clone()
            } else {
                StoreError::from(error)
            }
        })?;
        if paths::directory_state(&root)? != DirectoryState::Real {
            return Err(not_found);
        }
        if !paths::regular_file_or_missing(&root.join(PROJECT_DATABASE))? {
            return Err(not_found);
        }
        for subdirectory in [PAGES_DIRECTORY, CACHE_DIRECTORY, EXPORTS_DIRECTORY] {
            paths::ensure_directory(&root.join(subdirectory))?;
        }
        let lock = ProjectLock::acquire_shared(&root.join(LOCK_FILE))?;
        let connection = schema::open(
            &root.join(PROJECT_DATABASE),
            DatabaseKind::Project,
            OpenMode::Existing,
        )?;
        let project = Self {
            connection,
            assets: AssetStore::new(&root),
            root,
            lock,
        };
        {
            let transaction = project.connection.unchecked_transaction()?;
            read_chapter(&transaction)?;
            read_applied_series(&transaction)?;
        }
        let report = project.check_assets(CheckDepth::Quick)?;
        Ok((project, report))
    }

    pub fn assets(&self) -> &AssetStore {
        &self.assets
    }

    /// Directorio de resultados intermedios reutilizables (`cache/`).
    pub fn cache_directory(&self) -> PathBuf {
        self.root.join(CACHE_DIRECTORY)
    }

    /// Directorio de exportaciones (`exports/`).
    pub fn exports_directory(&self) -> PathBuf {
        self.root.join(EXPORTS_DIRECTORY)
    }

    /// Ejecuta lecturas en una transacción de lectura y devuelve también la
    /// revisión de esa misma instantánea.
    fn read<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<(T, ProjectRevision), StoreError> {
        let transaction = self.connection.unchecked_transaction()?;
        let revision = read_chapter(&transaction)?.revision;
        let value = read(&transaction)?;
        Ok((value, revision))
    }

    pub fn revision(&self) -> Result<ProjectRevision, StoreError> {
        Ok(self.read(|_| Ok(()))?.1)
    }

    pub fn chapter(&self) -> Result<Chapter, StoreError> {
        Ok(self
            .read(|connection| Ok(read_chapter(connection)?.chapter))?
            .0)
    }

    /// Versión de la serie aplicada al capítulo y sus datos.
    pub fn applied_series(&self) -> Result<SeriesSnapshot, StoreError> {
        Ok(self.read(read_applied_series)?.0)
    }

    /// Capítulo completo, validado con el dominio, y la revisión a la que
    /// corresponde.
    pub fn load(&self) -> Result<(ChapterContent, ProjectRevision), StoreError> {
        let (content, revision) = self.read(load_chapter_content)?;
        content.validate()?;
        Ok((content, revision))
    }

    /// Página con sus viñetas y regiones y la revisión a la que corresponde.
    pub fn page(&self, page_id: PageId) -> Result<(PageContent, ProjectRevision), StoreError> {
        let (page, revision) = self.read(|connection| load_page_content(connection, page_id))?;
        let page = page.ok_or(StoreError::NotFound {
            entity: "la página",
        })?;
        Ok((page, revision))
    }

    pub fn unit_states(&self) -> Result<Vec<StoredUnit>, StoreError> {
        Ok(self.read(|connection| read_units(connection, None))?.0)
    }

    /// Historial completo en orden de revisión.
    pub fn history(&self) -> Result<Vec<RevisionRecord>, StoreError> {
        Ok(self.read(read_history)?.0)
    }

    /// Lee un recurso confirmado, acotado a su tamaño registrado y
    /// comprobando su huella.
    pub fn read_asset(&self, asset: &AssetRef) -> Result<Vec<u8>, StoreError> {
        let (length, _) =
            self.read(|connection| registered_len(connection, AssetKey::from(*asset)))?;
        let length = length.ok_or(StoreError::NotFound {
            entity: "el recurso",
        })?;
        self.assets.read(asset, length)
    }

    /// Confirma un comando o una unidad del pipeline en una transacción
    /// corta. Si `apply` no cambia nada no se crea una revisión.
    pub fn commit<T>(
        &mut self,
        precondition: Precondition,
        command: &CommandKind,
        apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
    ) -> Result<Committed<ProjectRevision, T>, StoreError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = read_chapter(&transaction)?;
        let guarded = match precondition {
            Precondition::Revision(expected) if expected != row.revision => {
                return Err(StoreError::RevisionConflict {
                    expected: expected.get(),
                    current: row.revision.get(),
                });
            }
            Precondition::Revision(_) => true,
            Precondition::CheckedByCaller => false,
        };
        let next = row.revision.next()?;
        insert_revision(&transaction, next, Some(row.revision), command)?;
        let mut writer = ChapterWriter::new(&transaction, &self.assets, next, row.chapter, guarded);
        let value = apply(&mut writer)?;
        if writer.writes == 0 {
            return Ok(Committed {
                version: row.revision,
                changed: false,
                value,
            });
        }
        writer.validate()?;
        transaction.execute(
            "UPDATE chapter SET revision = ?1 WHERE singleton = 1",
            [next.to_sql()?],
        )?;
        transaction.commit()?;
        Ok(Committed {
            version: next,
            changed: true,
            value,
        })
    }

    /// Comprueba los recursos registrados y busca huérfanos sin borrar nada.
    pub fn check_assets(&self, depth: CheckDepth) -> Result<AssetReport, StoreError> {
        let ((registered, in_use, protected), _) = self.read(|connection| {
            Ok((
                read_registered(connection)?,
                read_in_use(connection)?,
                read_protected(connection)?,
            ))
        })?;
        let mut report = AssetReport {
            checked: registered.len(),
            ..AssetReport::default()
        };
        for (key, byte_len) in &registered {
            let kind = match self.assets.check(*key, *byte_len, depth) {
                Ok(()) => continue,
                Err(StoreError::MissingAsset) => AssetProblemKind::Missing,
                Err(StoreError::CorruptAsset) => AssetProblemKind::Corrupt,
                Err(StoreError::InvalidAsset | StoreError::UnsafePath) => {
                    AssetProblemKind::NotRegularFile
                }
                Err(other) => return Err(other),
            };
            report.problems.push(AssetProblem {
                asset: *key,
                kind,
                in_use: in_use.contains(key),
            });
        }
        let scan = self.assets.scan()?;
        report.orphans = AssetStore::orphans(&scan, &protected)
            .map(|(key, _)| *key)
            .collect();
        report.temporaries = scan.temporaries.len();
        report.unknown_entries = scan.unknown;
        Ok(report)
    }

    /// Retira los recursos en disco sin ninguna referencia y los temporales
    /// de publicaciones interrumpidas.
    ///
    /// * Exige el bloqueo exclusivo del proyecto: falla con
    ///   [`StoreError::ProjectInUse`] si hay otra apertura, en este proceso o
    ///   en otro, que pudiera tener una publicación sin confirmar.
    /// * Antes de borrar comprueba la integridad de la base
    ///   (`quick_check` y `foreign_key_check`) y aborta sin borrar nada si
    ///   hay infracciones.
    /// * Conserva la unión del registro de recursos, el estado vigente, las
    ///   salidas de unidades y el historial.
    /// * Un fallo al borrar un archivo no interrumpe la limpieza; el informe
    ///   enumera lo borrado y lo que falló.
    pub fn remove_orphans(&mut self) -> Result<CleanupReport, StoreError> {
        let _exclusive = self.lock.exclusive()?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        schema::check_integrity(&transaction)?;
        schema::check_foreign_keys(&transaction)?;
        let protected = read_protected(&transaction)?;
        let scan = self.assets.scan()?;
        let mut report = CleanupReport::default();
        for (key, path) in AssetStore::orphans(&scan, &protected) {
            match paths::remove_file(path) {
                Ok(()) => report.removed.push(*key),
                Err(_) => report.failed.push(*key),
            }
        }
        for path in &scan.temporaries {
            match paths::remove_file(path) {
                Ok(()) => report.removed_temporaries += 1,
                Err(_) => report.failed_temporaries += 1,
            }
        }
        drop(transaction);
        Ok(report)
    }
}

/// Crea la estructura y la base de un proyecto nuevo en `root`, que está
/// vacío, y cierra la conexión.
fn initialize(root: &Path, chapter: &Chapter, series: &SeriesSnapshot) -> Result<(), StoreError> {
    for subdirectory in [PAGES_DIRECTORY, CACHE_DIRECTORY, EXPORTS_DIRECTORY] {
        fs::create_dir(root.join(subdirectory))?;
    }
    let canonical = fs::canonicalize(root)?;
    let assets = AssetStore::new(&canonical);
    let mut connection = schema::open(
        &root.join(PROJECT_DATABASE),
        DatabaseKind::Project,
        OpenMode::Create,
    )?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let revision = ProjectRevision::FIRST;
    insert_revision(
        &transaction,
        revision,
        None,
        &CommandKind::new("project.create")?,
    )?;
    let chapter_json = codec::canonical(&codec::chapter(chapter));
    let snapshot_json = series.canonical();
    transaction.execute(
        "INSERT INTO chapter(singleton, id, series_id, data, revision, series_version,
                             series_snapshot, series_fingerprint)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            chapter.id.to_string(),
            chapter.series_id.to_string(),
            chapter_json,
            revision.to_sql()?,
            series.version().to_sql()?,
            snapshot_json,
            series.fingerprint().as_bytes().as_slice(),
        ],
    )?;
    ChapterWriter::new(&transaction, &assets, revision, chapter.clone(), true).record_creation(
        &chapter_json,
        &series.series().id.to_string(),
        &snapshot_json,
    )?;
    transaction.commit()?;
    drop(connection);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn entity_names_round_trip() {
        let all = [
            EntityKind::Chapter,
            EntityKind::Series,
            EntityKind::Page,
            EntityKind::Panel,
            EntityKind::Region,
            EntityKind::Note,
            EntityKind::Patch,
        ];
        let names: BTreeSet<_> = all.iter().map(|kind| kind.name()).collect();
        assert_eq!(names.len(), all.len());
        for kind in all {
            assert_eq!(EntityKind::from_name(kind.name()), Some(kind));
        }
    }
}
