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
//! toca. Los planes de reconciliación del dominio se aplican con
//! [`ChapterWriter::apply_region_plan`] y [`ChapterWriter::apply_panel_plan`],
//! que archivan viñetas, regiones y notas conservando su ID y su historial.
//!
//! El almacén reconstruye las entidades del dominio exclusivamente con sus
//! `from_persisted` y las guarda con `into_parts`, así que un estado
//! persistido incoherente se rechaza con [`StoreError::InvalidState`]. Las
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
mod ids;
mod lock;
mod paths;
mod project;
mod revision;
mod schema;
mod series;
mod time;

pub use assets::{AssetKey, AssetStore, CheckDepth, PAGES_DIRECTORY, PublishedAsset};
pub use error::{ConstraintKind, DatabaseKind, StoreError};
pub use fingerprint::{FingerprintHasher, sha256, sha256_reader};
pub use ids::SystemIdGenerator;
pub use project::{
    Archived, AssetProblem, AssetProblemKind, AssetReport, CACHE_DIRECTORY, ChapterWriter,
    CleanupReport, EXPORTS_DIRECTORY, EntityChange, EntityKind, EntitySnapshot, PROJECT_DATABASE,
    PageConflicts, Project, RequiredScopes, RevisionRecord, StoredUnit,
};
pub use revision::{
    CommandKind, Committed, Precondition, ProjectRevision, RevisionScope, Revisions, SeriesVersion,
};
pub use series::{SeriesDraft, SeriesSnapshot, SeriesStore, SeriesWriter};
