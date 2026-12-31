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
//! del capítulo: `project.sqlite-wal` y `-shm` de SQLite, `project.lock`, el
//! bloqueo entre aperturas, y `remote.lock`, el de las ejecuciones remotas
//! (véase `lock`).
//!
//! Toda modificación pasa por [`Project::commit`]: una transacción
//! `IMMEDIATE` comprueba las revisiones de partida de los alcances que toca
//! el comando ([`crate::RevisionScope`]), aplica las escrituras del
//! [`ChapterWriter`], registra cada cambio de entidad en `project_events` con
//! su estado anterior y posterior, valida con el dominio las páginas, notas y
//! parches afectados y confirma la revisión nueva, que pasa a ser la de cada
//! alcance cambiado. Si algo falla no queda nada escrito. Las lecturas
//! públicas usan una transacción de lectura, de modo que todo lo que devuelve
//! un método, incluidas sus revisiones, procede de la misma instantánea.
//! Las operaciones son bloqueantes: el pipeline las ejecuta fuera de los
//! trabajadores asíncronos (§3.2).

mod history;
mod import;
mod read;
mod units;
mod writer;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use musubi_domain::{
    AssetRef, Chapter, ChapterContent, CleanPatch, CulturalNote, Page, PageContent, PageId,
    PageNote, Panel, PanelConflictRecord, ReconciliationPlan, RegionConflictRecord, StageKind,
    TextRegion, UnitResult, UnitScope, UnitState, UnitStatus,
};
use rusqlite::{Connection, TransactionBehavior, params};

use crate::assets::{AssetKey, AssetStore, CheckDepth, PAGES_DIRECTORY, PublishedAsset};
use crate::codec::{self, wire_names};
use crate::error::{DatabaseKind, StoreError};
use crate::lock::{LOCK_FILE, ProjectLock, REMOTE_LOCK_FILE, RemoteRunGuard};
use crate::paths::{self, DirectoryState};
use crate::revision::{
    CommandKind, Committed, Precondition, ProjectRevision, RevisionScope, Revisions,
};
use crate::schema::{self, OpenMode};
use crate::series::SeriesSnapshot;

use history::insert_action;
pub use history::{ConflictChange, EditorialAction, EditorialHistory, HistoryEntry, NextEdits};
pub use import::{ImportSlot, ImportState};
use read::{
    ChapterRow, ConflictElement, insert_revision, load_chapter_content, load_page_content,
    page_notes, read_all_revisions, read_applied_series, read_archived_notes, read_archived_panels,
    read_archived_patches, read_archived_regions, read_chapter, read_conflicts,
    read_dismissed_panels, read_dismissed_regions, read_history, read_in_use, read_page_revision,
    read_protected, read_registered, registered_len,
};
use units::read_units;
pub use writer::{ChapterWriter, LostDetections, ResolvedConflict};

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

    /// Entidades que se pueden archivar (§4.4).
    const fn archivable(self) -> bool {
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
/// creación y `after` es `None` en un borrado. Un archivado o una
/// restauración guardan el mismo estado antes y después y cambian solo
/// `before_archived` y `after_archived`. Con las posiciones y esas marcas
/// basta para deshacer o rehacer el cambio en otra sesión
/// ([`Project::undo`]).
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
    /// La viñeta, región, nota o parche estaba archivado antes o después del cambio.
    pub before_archived: bool,
    pub after_archived: bool,
    /// La región o viñeta estaba descartada por el editor antes o después del cambio.
    /// Implica que estaba archivada.
    pub before_dismissed: bool,
    pub after_dismissed: bool,
    /// Recursos que usan el estado anterior o el posterior.
    pub assets: Vec<AssetKey>,
}

/// Alcances cuya revisión debe declarar la confirmación de un plan de
/// reconciliación: las páginas de [`ReconciliationPlan::required_pages`].
pub trait RequiredScopes {
    fn required_scopes(&self) -> BTreeSet<RevisionScope>;
}

impl<Id: Copy + Ord, D: Clone + PartialEq> RequiredScopes for ReconciliationPlan<Id, D> {
    fn required_scopes(&self) -> BTreeSet<RevisionScope> {
        self.required_pages()
            .iter()
            .map(|page| RevisionScope::Page(*page))
            .collect()
    }
}

/// Viñeta, región o nota archivada con su ID, consultable y restaurable.
#[derive(Debug, Clone, PartialEq)]
pub struct Archived<T> {
    pub value: T,
    /// Confirmación que la archivó.
    pub archived_in: ProjectRevision,
}

/// Conflictos de reconciliación pendientes de una página (§4.4).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageConflicts {
    pub regions: Vec<RegionConflictRecord>,
    pub panels: Vec<PanelConflictRecord>,
}

impl PageConflicts {
    pub fn is_empty(&self) -> bool {
        self.regions.is_empty() && self.panels.is_empty()
    }
}

/// Conflictos guardados de una página.
pub(crate) fn decode_page_conflicts(
    connection: &Connection,
    page_id: PageId,
) -> Result<PageConflicts, StoreError> {
    let mut conflicts = PageConflicts::default();
    if let Some(text) = read_conflicts(connection, page_id, ConflictElement::Region)? {
        conflicts.regions =
            read::decode_json("reconciliation", &text, codec::decode_region_conflicts)?;
    }
    if let Some(text) = read_conflicts(connection, page_id, ConflictElement::Panel)? {
        conflicts.panels =
            read::decode_json("reconciliation", &text, codec::decode_panel_conflicts)?;
    }
    Ok(conflicts)
}

/// Revisión confirmada con el comando que la produjo y sus cambios.
#[derive(Debug, Clone, PartialEq)]
pub struct RevisionRecord {
    pub revision: ProjectRevision,
    pub parent: Option<ProjectRevision>,
    pub command: CommandKind,
    pub created_at_ms: i64,
    pub changes: Vec<EntityChange>,
    /// Conflictos de reconciliación que cambió un comando editorial. Los que
    /// detecta el pipeline no se registran.
    pub conflicts: Vec<ConflictChange>,
    /// Unidades de trabajo que cambió un comando editorial. Las que confirma
    /// el pipeline no se registran.
    pub units: Vec<UnitChange>,
    /// Papel de la revisión en la pila de deshacer. `None` si no entra en
    /// ella, como las confirmaciones del pipeline.
    pub action: Option<EditorialAction>,
}

/// Estado persistido de una unidad de trabajo con lo que produjo: sus
/// recursos y su resultado propio.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredUnit {
    pub state: UnitState,
    pub outputs: Vec<AssetRef>,
    pub result: UnitResult,
    /// Revisión en la que se confirmó por última vez.
    pub revision: ProjectRevision,
}

impl StoredUnit {
    /// Conserva el resultado de una ejecución confirmada, vigente o no. Un
    /// intento pendiente, incierto o fallido lo conserva si ya había uno con
    /// contenido; el primer intento no tiene ninguno.
    pub fn has_result(&self) -> bool {
        match self.state.status {
            UnitStatus::Current | UnitStatus::Skipped | UnitStatus::Stale => true,
            UnitStatus::Pending | UnitStatus::Failed | UnitStatus::Uncertain => {
                self.result != UnitResult::None || !self.outputs.is_empty()
            }
        }
    }
}

/// Cambio de una unidad de trabajo por un comando editorial. `None` si la
/// unidad no existía antes o después.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitChange {
    pub stage: StageKind,
    pub scope: UnitScope,
    pub before: Option<StoredUnit>,
    pub after: Option<StoredUnit>,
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
    /// `true` si lo referencia el estado vigente: una página, una región
    /// activa, un parche o la salida de una unidad de trabajo. `false` si
    /// solo lo referencian el historial, el registro de recursos o una
    /// región archivada (por ejemplo, la máscara anterior a una corrección);
    /// no impide trabajar, pero impide restaurar ese estado.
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

/// Publica recursos de un proyecto desde cualquier hilo. Lo entrega
/// [`Project::publisher`].
///
/// Mantiene su propio bloqueo compartido: mientras vive,
/// [`Project::remove_orphans`] falla con [`StoreError::ProjectInUse`], también
/// desde el `Project` que lo creó. Debe vivir hasta que se confirmen o se
/// abandonen los recursos que publicó.
pub struct AssetPublisher {
    assets: AssetStore,
    _lock: ProjectLock,
}

impl fmt::Debug for AssetPublisher {
    /// No muestra la ruta del proyecto.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AssetPublisher").finish_non_exhaustive()
    }
}

impl AssetPublisher {
    /// Publica unos bytes como recurso inmutable de una página, exista ya o
    /// solo esté reservada ([`AssetStore::publish`]).
    pub fn publish(&self, page_id: PageId, bytes: &[u8]) -> Result<PublishedAsset, StoreError> {
        self.assets.publish(page_id, bytes)
    }
}

/// Lee recursos de un proyecto desde cualquier hilo. Lo entrega
/// [`Project::asset_reader`].
///
/// No consulta la base, así que no comprueba que la referencia esté confirmada
/// ni que siga vigente. Como [`AssetPublisher`], mantiene su propio bloqueo
/// compartido: mientras vive, [`Project::remove_orphans`] falla con
/// [`StoreError::ProjectInUse`].
pub struct AssetReader {
    assets: AssetStore,
    _lock: ProjectLock,
}

impl fmt::Debug for AssetReader {
    /// No muestra la ruta del proyecto.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AssetReader").finish_non_exhaustive()
    }
}

impl AssetReader {
    /// Lee un recurso de hasta `max_bytes` bytes, incluidos, y comprueba su
    /// ubicación, su tipo de archivo y su huella.
    ///
    /// El tamaño es el del archivo. Si supera el máximo, devuelve
    /// [`StoreError::AssetTooLarge`] sin abrirlo ni reservar memoria, aunque
    /// también esté dañado.
    pub fn read_within(&self, asset: &AssetRef, max_bytes: u64) -> Result<Vec<u8>, StoreError> {
        self.assets.read_within(asset, max_bytes)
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
    ///
    /// Si `project.sqlite` no es de Musubi, es de una versión posterior o no se
    /// puede leer, no crea ni modifica ningún archivo.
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
        let database = root.join(PROJECT_DATABASE);
        if !paths::regular_file_or_missing(&database)? {
            return Err(not_found);
        }
        // Los directorios y el bloqueo solo se crean en un proyecto de Musubi.
        schema::check_file(&database, DatabaseKind::Project)?;
        for subdirectory in [PAGES_DIRECTORY, CACHE_DIRECTORY, EXPORTS_DIRECTORY] {
            paths::ensure_directory(&root.join(subdirectory))?;
        }
        let lock = ProjectLock::acquire_shared(&root.join(LOCK_FILE))?;
        let connection = schema::open(&database, DatabaseKind::Project, OpenMode::Existing)?;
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
            import::check_slots(&transaction)?;
        }
        let report = project.check_assets(CheckDepth::Quick)?;
        Ok((project, report))
    }

    pub fn assets(&self) -> &AssetStore {
        &self.assets
    }

    /// Publicador que no toma prestado el proyecto: permite publicar recursos
    /// desde hilos de trabajo mientras otro confirma en este `Project`.
    pub fn publisher(&self) -> Result<AssetPublisher, StoreError> {
        let (assets, lock) = self.detached_assets()?;
        Ok(AssetPublisher {
            assets,
            _lock: lock,
        })
    }

    /// Lector que no toma prestado el proyecto: permite leer recursos desde
    /// hilos de trabajo mientras otro confirma en este `Project`.
    pub fn asset_reader(&self) -> Result<AssetReader, StoreError> {
        let (assets, lock) = self.detached_assets()?;
        Ok(AssetReader {
            assets,
            _lock: lock,
        })
    }

    /// Acceso a los recursos con su propio bloqueo compartido del proyecto.
    fn detached_assets(&self) -> Result<(AssetStore, ProjectLock), StoreError> {
        let lock = ProjectLock::acquire_shared(&self.root.join(LOCK_FILE))?;
        Ok((AssetStore::new(&self.root), lock))
    }

    /// Directorio de resultados intermedios reutilizables (`cache/`).
    pub fn cache_directory(&self) -> PathBuf {
        self.root.join(CACHE_DIRECTORY)
    }

    /// Directorio de exportaciones (`exports/`).
    pub fn exports_directory(&self) -> PathBuf {
        self.root.join(EXPORTS_DIRECTORY)
    }

    /// Reserva el proyecto para una ejecución remota (§6.5): un proyecto
    /// admite una sola a la vez. No espera: si ya hay otra, en esta apertura,
    /// en otra o en otro proceso, falla con
    /// [`StoreError::RemoteRunInProgress`]. La reserva dura lo que viva el
    /// guardián, aunque el proyecto se cierre antes, y no impide abrir el
    /// proyecto ni confirmar comandos.
    pub fn begin_remote_run(&self) -> Result<RemoteRunGuard, StoreError> {
        RemoteRunGuard::acquire(&self.root.join(REMOTE_LOCK_FILE))
    }

    /// Ejecuta lecturas en una transacción de lectura: todo lo que devuelve
    /// procede de la misma instantánea.
    fn read<T>(
        &self,
        read: impl FnOnce(&Connection, &ChapterRow) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let transaction = self.connection.unchecked_transaction()?;
        let row = read_chapter(&transaction)?;
        read(&transaction, &row)
    }

    /// Revisión del alcance de una página en la instantánea.
    fn page_revisions(
        connection: &Connection,
        row: &ChapterRow,
        page_id: PageId,
    ) -> Result<Revisions, StoreError> {
        let page =
            read_page_revision(connection, page_id, row.revision)?.ok_or(StoreError::NotFound {
                entity: "la página",
            })?;
        Ok(Revisions::new(
            row.revision,
            BTreeMap::from([(RevisionScope::Page(page_id), page)]),
        ))
    }

    /// Última confirmación del proyecto (contador global del historial).
    pub fn revision(&self) -> Result<ProjectRevision, StoreError> {
        self.read(|_, row| Ok(row.revision))
    }

    /// Revisiones del capítulo y de todas las páginas.
    pub fn revisions(&self) -> Result<Revisions, StoreError> {
        self.read(|connection, row| {
            Ok(Revisions::new(
                row.revision,
                read_all_revisions(connection, row)?,
            ))
        })
    }

    pub fn chapter(&self) -> Result<Chapter, StoreError> {
        self.read(|_, row| Ok(row.chapter.clone()))
    }

    /// Versión de la serie aplicada al capítulo y sus datos.
    pub fn applied_series(&self) -> Result<SeriesSnapshot, StoreError> {
        self.read(|connection, _| read_applied_series(connection))
    }

    /// Capítulo completo, validado con el dominio, y las revisiones del
    /// capítulo y de todas las páginas en la misma instantánea.
    pub fn load(&self) -> Result<(ChapterContent, Revisions), StoreError> {
        let (content, revisions) = self.read(|connection, row| {
            Ok((
                load_chapter_content(connection)?,
                Revisions::new(row.revision, read_all_revisions(connection, row)?),
            ))
        })?;
        content.validate().map_err(StoreError::CorruptReference)?;
        Ok((content, revisions))
    }

    /// Página activa con sus viñetas y regiones y la revisión de su alcance
    /// en la misma instantánea.
    pub fn page(&self, page_id: PageId) -> Result<(PageContent, Revisions), StoreError> {
        self.read(|connection, row| {
            let page = load_page_content(connection, page_id)?.ok_or(StoreError::NotFound {
                entity: "la página",
            })?;
            Ok((page, Self::page_revisions(connection, row, page_id)?))
        })
    }

    /// Página activa, notas activas que originan o anclan alguna de sus
    /// regiones, con las páginas de esas regiones, y las revisiones de la
    /// página y de esas otras páginas, en la misma instantánea. Es la entrada
    /// de una reconciliación editorial (§4.4). El pipeline usa en su lugar
    /// [`ChapterWriter::reconcile_regions`], que lee este mismo estado dentro
    /// de la transacción. El plan se calcula con esta lectura y con
    /// los conflictos persistidos ([`Self::conflicts`]) para conservar los
    /// IDs reservados de las propuestas, se confirma declarando
    /// [`RequiredScopes::required_scopes`] con estas revisiones
    /// ([`Revisions::expect`]) y se aplica con
    /// [`ChapterWriter::apply_region_plan`].
    pub fn page_with_notes(
        &self,
        page_id: PageId,
    ) -> Result<(PageContent, Vec<PageNote>, Revisions), StoreError> {
        self.read(|connection, row| {
            let page = load_page_content(connection, page_id)?.ok_or(StoreError::NotFound {
                entity: "la página",
            })?;
            let notes = page_notes(connection, page_id)?;
            let mut scopes = BTreeMap::new();
            let pages = notes
                .iter()
                .flat_map(|note| [note.origin_page, note.anchor_page])
                .chain([page_id]);
            for page in pages {
                let revision = read_page_revision(connection, page, row.revision)?.ok_or(
                    StoreError::NotFound {
                        entity: "la página",
                    },
                )?;
                scopes.insert(RevisionScope::Page(page), revision);
            }
            Ok((page, notes, Revisions::new(row.revision, scopes)))
        })
    }

    /// Regiones archivadas de una página y la revisión de su alcance.
    pub fn archived_regions(
        &self,
        page_id: PageId,
    ) -> Result<(Vec<Archived<TextRegion>>, Revisions), StoreError> {
        self.read(|connection, row| {
            let revisions = Self::page_revisions(connection, row, page_id)?;
            Ok((read_archived_regions(connection, page_id)?, revisions))
        })
    }

    /// Viñetas archivadas de una página y la revisión de su alcance.
    pub fn archived_panels(
        &self,
        page_id: PageId,
    ) -> Result<(Vec<Archived<Panel>>, Revisions), StoreError> {
        self.read(|connection, row| {
            let revisions = Self::page_revisions(connection, row, page_id)?;
            Ok((read_archived_panels(connection, page_id)?, revisions))
        })
    }

    /// Regiones de una página que descartó el editor y la revisión de su
    /// alcance, como [`Self::dismissed_panels`]. Hacen falta para calcular un
    /// plan con [`musubi_domain::reconcile_regions`] fuera de la transacción.
    pub fn dismissed_regions(
        &self,
        page_id: PageId,
    ) -> Result<(Vec<TextRegion>, Revisions), StoreError> {
        self.read(|connection, row| {
            let revisions = Self::page_revisions(connection, row, page_id)?;
            Ok((read_dismissed_regions(connection, page_id)?, revisions))
        })
    }

    /// Viñetas de una página que descartó el editor y la revisión de su
    /// alcance: están archivadas y absorben las detecciones que coinciden con
    /// ellas (§4.4). Hacen falta para calcular un plan con
    /// [`musubi_domain::reconcile_panels`] fuera de la transacción.
    pub fn dismissed_panels(&self, page_id: PageId) -> Result<(Vec<Panel>, Revisions), StoreError> {
        self.read(|connection, row| {
            let revisions = Self::page_revisions(connection, row, page_id)?;
            Ok((read_dismissed_panels(connection, page_id)?, revisions))
        })
    }

    /// Notas archivadas del capítulo.
    pub fn archived_notes(&self) -> Result<Vec<Archived<CulturalNote>>, StoreError> {
        self.read(|connection, _| read_archived_notes(connection))
    }

    /// Conflictos de reconciliación pendientes de una página y la revisión
    /// de su alcance.
    pub fn conflicts(&self, page_id: PageId) -> Result<(PageConflicts, Revisions), StoreError> {
        self.read(|connection, row| {
            let revisions = Self::page_revisions(connection, row, page_id)?;
            Ok((decode_page_conflicts(connection, page_id)?, revisions))
        })
    }

    /// Parches archivados del capítulo.
    pub fn archived_patches(&self) -> Result<Vec<Archived<CleanPatch>>, StoreError> {
        self.read(|connection, _| read_archived_patches(connection))
    }

    /// Siguiente comando que se puede deshacer y siguiente que se puede
    /// rehacer, y las revisiones de todos los alcances en la misma
    /// instantánea. Solo lee los cambios de esos dos comandos, así que su
    /// coste casi no depende de la longitud del historial.
    pub fn next_edits(&self) -> Result<(NextEdits, Revisions), StoreError> {
        self.read(|connection, row| {
            Ok((
                history::read_next_edits(connection)?,
                Revisions::new(row.revision, read_all_revisions(connection, row)?),
            ))
        })
    }

    /// Los `limit` comandos más próximos que se pueden deshacer y los `limit`
    /// que se pueden rehacer, con los alcances que tocó cada uno, y las
    /// revisiones de todos los alcances en la misma instantánea. Se deriva de
    /// lo persistido, así que no depende de la sesión. Lee los cambios de cada
    /// comando que devuelve; para deshacer o rehacer basta
    /// [`Self::next_edits`].
    pub fn editorial_history(
        &self,
        limit: usize,
    ) -> Result<(EditorialHistory, Revisions), StoreError> {
        self.read(|connection, row| {
            Ok((
                history::read_editorial_history(connection, limit)?,
                Revisions::new(row.revision, read_all_revisions(connection, row)?),
            ))
        })
    }

    /// Plazas de importación en el orden de la entrada, también las de páginas
    /// que todavía no existen (§6.3). Vacío si nunca se reservaron.
    pub fn import_slots(&self) -> Result<Vec<ImportSlot>, StoreError> {
        self.read(|connection, _| import::read_slots(connection))
    }

    /// Todas las unidades de trabajo. Las `Ingest` pueden ser de páginas que
    /// no existen, porque su importación falló.
    pub fn unit_states(&self) -> Result<Vec<StoredUnit>, StoreError> {
        self.read(|connection, _| read_units(connection, None))
    }

    /// Historial completo en orden de revisión.
    pub fn history(&self) -> Result<Vec<RevisionRecord>, StoreError> {
        self.read(|connection, _| read_history(connection))
    }

    /// Lee un recurso confirmado, acotado a su tamaño registrado y
    /// comprobando su huella.
    ///
    /// Ese tamaño sale de la base, que puede venir de otra persona: quien deba
    /// limitar la memoria usa [`Self::read_asset_within`].
    pub fn read_asset(&self, asset: &AssetRef) -> Result<Vec<u8>, StoreError> {
        self.read_asset_within(asset, u64::MAX)
    }

    /// Como [`Self::read_asset`], con un tamaño máximo, incluido. Si el
    /// registrado lo supera, devuelve [`StoreError::AssetTooLarge`] sin abrir
    /// el archivo ni reservar memoria. Uno que no tiene su tamaño registrado
    /// es [`StoreError::CorruptAsset`] y tampoco se lee.
    pub fn read_asset_within(
        &self,
        asset: &AssetRef,
        max_bytes: u64,
    ) -> Result<Vec<u8>, StoreError> {
        let length =
            self.read(|connection, _| registered_len(connection, AssetKey::from(*asset)))?;
        let length = length.ok_or(StoreError::NotFound {
            entity: "el recurso",
        })?;
        if length > max_bytes {
            return Err(StoreError::AssetTooLarge {
                byte_len: length,
                max_bytes,
            });
        }
        self.assets.read(asset, length)
    }

    /// Confirma un comando o una unidad del pipeline en una transacción
    /// corta. Comprueba antes las revisiones de partida de `precondition`:
    /// con [`Precondition::Expected`] y [`Precondition::Pipeline`], un alcance
    /// que cambió desde la lectura devuelve [`StoreError::ScopeConflict`] sin
    /// ejecutar `apply`; con [`Precondition::CheckedByCaller`] no se comparan
    /// revisiones. Si `apply` no cambia nada no se crea una revisión. Si
    /// cambia algo, la revisión nueva pasa a ser la de cada alcance cambiado.
    ///
    /// Si `apply` devuelve un error, la transacción se revierte y se devuelve
    /// ese error. Para abandonar a propósito, por ejemplo al comprobar una
    /// cancelación después de tomar el bloqueo de escritura, el cierre
    /// devuelve [`StoreError::Abandoned`]. [`StoreError::origin`] distingue un
    /// contenido rechazado de un fallo del almacén.
    ///
    /// Con `Expected` el cierre puede aplicar acciones editoriales en los
    /// alcances declarados y no puede escribir fuera de ellos. Con `Pipeline`
    /// o `CheckedByCaller` rige el modo pipeline del [`ChapterWriter`]: no
    /// admite sustituciones o borrados de entidades existentes, ni cambios
    /// humanos en `update_*`, ni creaciones con decisiones editoriales, pero
    /// sí propuestas, retiros, reconciliaciones (`reconcile_*`), unidades y
    /// recursos confirmados. Además,
    /// `Pipeline` declara los alcances que el cierre puede tocar: verifica sus
    /// revisiones antes de ejecutar el cierre y `touch` rechaza con
    /// [`StoreError::UnguardedWrite`] cualquier escritura en un alcance no
    /// declarado (salvo páginas nuevas creadas en la misma confirmación y las
    /// de las notas que archiva una reconciliación).
    /// `CheckedByCaller` no restringe los alcances escritos. En todos los
    /// modos el contador global y la revisión de cada alcance cambiado
    /// avanzan al confirmar.
    pub fn commit<T>(
        &mut self,
        precondition: Precondition,
        command: &CommandKind,
        apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
    ) -> Result<Committed<ProjectRevision, T>, StoreError> {
        self.transact(precondition, command, None, apply)
    }

    /// Confirma un comando editorial que se podrá deshacer (§6.2). El cambio
    /// y su registro en la pila se guardan en la misma transacción, y una
    /// edición nueva vacía lo rehacible.
    ///
    /// * Exige [`Precondition::Expected`]; con otra condición devuelve
    ///   [`StoreError::UnguardedWrite`].
    /// * Un comando que no cambia nada editorial no entra en la pila. Los
    ///   estados de unidad y los efectos derivados
    ///   ([`ChapterWriter::derive_region`]) no cuentan como edición.
    /// * No admite lo que no se podría deshacer: borrar una entidad (se
    ///   archiva), crear una página o cambiar sus metadatos, cambiar el
    ///   capítulo o la versión de serie y reconciliar detecciones. Devuelve
    ///   [`StoreError::NotUndoable`]; esas operaciones usan
    ///   [`Self::commit`].
    pub fn edit<T>(
        &mut self,
        expected: Precondition,
        command: &CommandKind,
        apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
    ) -> Result<Committed<ProjectRevision, T>, StoreError> {
        self.transact(expected, command, Some(EditorialAction::Edit), apply)
    }

    /// Deshace la edición `target` como un comando nuevo (§4.4, §6.2).
    ///
    /// `target` es la revisión que vio el editor en [`Self::next_edits`] o
    /// [`Self::editorial_history`]. Si ya no es la siguiente que se puede
    /// deshacer, devuelve [`StoreError::HistoryConflict`]. `expected` debe
    /// declarar los alcances de [`HistoryEntry::scopes`].
    ///
    /// Restaura solo los campos que cambió la edición (véase
    /// [`musubi_domain::history`]) y conserva los demás. Si otra decisión del
    /// editor cambió después uno de ellos, devuelve
    /// [`StoreError::LaterChange`] y no aplica nada. Una entidad creada se
    /// archiva y una archivada se restaura.
    ///
    /// Las unidades de trabajo que cambió el comando recuperan su estado
    /// anterior completo (clave, salidas, resultado y revisión), salvo las que
    /// cambiaron después, que no se tocan. Así, deshacer la reactivación de
    /// una traducción no obliga a repetir su envío (§5.1). `redo` las deja
    /// como estaban antes de deshacer, con la misma condición.
    ///
    /// Los ordinales y la incidencia `RegionConflict` se recalculan. Las
    /// revisiones se restauran tal cual: `derive` se ejecuta después, en la
    /// misma transacción, para retirar las que ya no valgan, marcar los campos
    /// obsoletos e invalidar unidades. Solo admite efectos derivados
    /// (`derive_*`), estados de unidad y recursos; cualquier otra escritura
    /// devuelve [`StoreError::UnguardedWrite`].
    ///
    /// El comando se registra aunque no quede nada que restaurar, por ejemplo
    /// si el pipeline ya había retirado la aprobación que se deshace. Si no,
    /// la pila no podría avanzar.
    pub fn undo<T>(
        &mut self,
        expected: Precondition,
        command: &CommandKind,
        target: ProjectRevision,
        derive: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
    ) -> Result<Committed<ProjectRevision, T>, StoreError> {
        let action = EditorialAction::Undo { target };
        self.transact(expected, command, Some(action), |writer| {
            writer.restore_edit(action, target)?;
            derive(writer)
        })
    }

    /// Rehace la edición `target`, que debe ser la última deshecha, con las
    /// mismas reglas que [`Self::undo`].
    pub fn redo<T>(
        &mut self,
        expected: Precondition,
        command: &CommandKind,
        target: ProjectRevision,
        derive: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
    ) -> Result<Committed<ProjectRevision, T>, StoreError> {
        let action = EditorialAction::Redo { target };
        self.transact(expected, command, Some(action), |writer| {
            writer.restore_edit(action, target)?;
            derive(writer)
        })
    }

    fn transact<T>(
        &mut self,
        precondition: Precondition,
        command: &CommandKind,
        action: Option<EditorialAction>,
        apply: impl FnOnce(&mut ChapterWriter<'_>) -> Result<T, StoreError>,
    ) -> Result<Committed<ProjectRevision, T>, StoreError> {
        if action.is_some() && !matches!(precondition, Precondition::Expected(_)) {
            return Err(StoreError::UnguardedWrite);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = read_chapter(&transaction)?;
        let (guarded, pipeline): (Option<BTreeSet<RevisionScope>>, bool) = match precondition {
            Precondition::Expected(expected) => {
                verify_expected_scopes(&transaction, &row, &expected)?;
                (Some(expected.into_keys().collect()), false)
            }
            Precondition::Pipeline(expected) => {
                verify_expected_scopes(&transaction, &row, &expected)?;
                (Some(expected.into_keys().collect()), true)
            }
            Precondition::CheckedByCaller => (None, true),
        };
        let current = row.revision;
        let next = current.next()?;
        insert_revision(&transaction, next, Some(current), command)?;
        let mut writer = ChapterWriter::new(
            &transaction,
            &self.assets,
            next,
            row.chapter,
            guarded,
            pipeline,
        );
        if let Some(action) = action {
            writer.begin_action(action);
        }
        let value = apply(&mut writer)?;
        writer.sync_conflict_issues()?;
        // Deshacer y rehacer se registran siempre, para que la pila avance.
        let recorded = action.filter(|action| *action != EditorialAction::Edit || writer.edits > 0);
        if writer.writes == 0 && recorded.is_none() {
            return Ok(Committed {
                version: current,
                changed: false,
                value,
            });
        }
        writer.validate()?;
        let touched = std::mem::take(&mut writer.touched);
        drop(writer);
        if let Some(action) = recorded {
            insert_action(&transaction, next, action)?;
        }
        let next_sql = next.to_sql()?;
        transaction.execute(
            "UPDATE chapter SET revision = ?1 WHERE singleton = 1",
            [next_sql],
        )?;
        for scope in touched {
            match scope {
                RevisionScope::Chapter => transaction.execute(
                    "UPDATE chapter SET settings_revision = ?1 WHERE singleton = 1",
                    [next_sql],
                )?,
                RevisionScope::Page(page) => transaction.execute(
                    "UPDATE pages SET revision = ?1 WHERE id = ?2",
                    params![next_sql, page.to_string()],
                )?,
            };
        }
        transaction.commit()?;
        Ok(Committed {
            version: next,
            changed: true,
            value,
        })
    }

    /// Comprueba los recursos registrados y busca huérfanos sin borrar nada.
    pub fn check_assets(&self, depth: CheckDepth) -> Result<AssetReport, StoreError> {
        let (registered, in_use, protected) = self.read(|connection, _| {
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

/// Comprueba las revisiones de partida de los alcances esperados.
fn verify_expected_scopes(
    connection: &Connection,
    row: &ChapterRow,
    expected: &BTreeMap<RevisionScope, ProjectRevision>,
) -> Result<(), StoreError> {
    for (scope, revision) in expected {
        let current = match scope {
            RevisionScope::Chapter => row.settings_revision,
            RevisionScope::Page(page) => read_page_revision(connection, *page, row.revision)?
                .ok_or(StoreError::NotFound {
                    entity: "la página",
                })?,
        };
        if current != *revision {
            return Err(StoreError::ScopeConflict {
                scope: *scope,
                expected: revision.get(),
                current: current.get(),
            });
        }
    }
    Ok(())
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
        "INSERT INTO chapter(singleton, id, series_id, data, revision, settings_revision,
                             series_version, series_snapshot, series_fingerprint)
         VALUES (1, ?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7)",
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
    ChapterWriter::new(&transaction, &assets, revision, chapter.clone(), None, true)
        .record_creation(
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
