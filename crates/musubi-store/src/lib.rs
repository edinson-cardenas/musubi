//! Persistencia local de proyectos y series de Musubi (§4.5, §6.2).
//!
//! * [`Project`] abre la estructura `.musubi` de un capítulo: su base
//!   `project.sqlite` y sus recursos inmutables por huella.
//! * [`SeriesStore`] abre `series.sqlite`, compartido por los capítulos.
//!   Sus operaciones nunca comparten una transacción con las del capítulo.
//! * [`SystemIdGenerator`] genera ULID con reloj y aleatoriedad del sistema
//!   y [`sha256`] y [`FingerprintHasher`] calculan las huellas que el
//!   dominio solo compara.
//!
//! Las revisiones de partida son por página y del capítulo
//! ([`RevisionScope`]): un comando comprueba solo las de los alcances que
//! toca. El pipeline reconcilia las detecciones con
//! [`ChapterWriter::reconcile_regions`] y
//! [`ChapterWriter::reconcile_panels`], que calculan el plan del dominio y lo
//! aplican en la misma transacción. Un plan calculado fuera de ella solo se
//! aplica en un comando editorial, con [`ChapterWriter::apply_region_plan`] y
//! [`ChapterWriter::apply_panel_plan`]. En ambos casos las viñetas, regiones y
//! notas se archivan conservando su ID y su historial.
//!
//! La importación reserva una plaza por página de la entrada
//! ([`ChapterWriter::reserve_import`]) y confirma o da por fallida cada una por
//! separado ([`ChapterWriter::confirm_import`], [`ChapterWriter::fail_import`]).
//! [`Project::import_slots`] dice cómo va cada una.
//!
//! Los comandos del editor se confirman con [`Project::edit`] y se deshacen y
//! rehacen con [`Project::undo`] y [`Project::redo`], también tras reabrir. Se
//! restauran los campos que cambió el comando, no la entidad entera.
//!
//! El almacén reconstruye las entidades del dominio exclusivamente con sus
//! `from_persisted` y las guarda con `into_parts`, así que un estado
//! persistido incoherente se rechaza con [`StoreError::CorruptState`]. Las
//! referencias entre entidades se validan dos veces: con claves foráneas y
//! comprobaciones de SQLite y con la validación del dominio antes de
//! confirmar.
//!
//! Un `.musubi` se trata como entrada no confiable: las bases se abren con
//! protecciones de SQLite y comprobación de esquema, y las rutas del
//! proyecto deben ser directorios y archivos reales en su ubicación exacta.
//!
//! Todas las operaciones son bloqueantes (SQLite y archivos) y deben
//! ejecutarse fuera de los trabajadores asíncronos (§3.2).
#![forbid(unsafe_code)]

mod assets;
mod codec;
mod error;
mod fingerprint;
mod header;
mod ids;
mod lock;
mod paths;
mod project;
mod revision;
mod schema;
mod series;
mod time;

pub use assets::{AssetKey, AssetStore, CheckDepth, PAGES_DIRECTORY, PublishedAsset};
pub use error::{ConstraintKind, DatabaseFailure, DatabaseKind, ErrorOrigin, StoreError};
pub use fingerprint::{FingerprintHasher, sha256, sha256_reader};
pub use ids::SystemIdGenerator;
pub use lock::RemoteRunGuard;
pub use project::{
    Archived, AssetProblem, AssetProblemKind, AssetPublisher, AssetReader, AssetReport,
    CACHE_DIRECTORY, ChapterWriter, CleanupReport, ConflictChange, EXPORTS_DIRECTORY,
    EditorialAction, EditorialHistory, EntityChange, EntityKind, EntitySnapshot, HistoryEntry,
    ImportSlot, ImportState, LostDetections, NextEdits, PROJECT_DATABASE, PageConflicts, Project,
    RequiredScopes, ResolvedConflict, RevisionRecord, StoredUnit, UnitChange,
};
pub use revision::{
    CommandKind, Committed, Precondition, ProjectRevision, RevisionScope, Revisions, SeriesVersion,
};
pub use series::{LinguisticContent, SeriesDraft, SeriesSnapshot, SeriesStore, SeriesWriter};
