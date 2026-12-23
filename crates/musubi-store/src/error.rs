//! Errores del almacén.
//!
//! Ningún mensaje contiene rutas, SQL, texto editorial ni bytes de recursos
//! (§3.2, §6.5). Los errores de SQLite y de E/S se reducen a su código o su
//! categoría: sus mensajes originales pueden incluir rutas o valores.

use musubi_domain::{
    EditError, EditorialField, ElementRef, ReconcileError, ReferenceError, ReviewError, StateError,
};
use rusqlite::ffi;

use crate::revision::RevisionScope;

/// Base de datos que se esperaba abrir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatabaseKind {
    /// `project.sqlite` de un capítulo.
    Project,
    /// `series.sqlite` compartido por los capítulos de una serie.
    Series,
}

/// Restricción de SQLite que rechazó una escritura.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConstraintKind {
    /// Vínculo con una fila inexistente o de otra página.
    ForeignKey,
    /// Comprobación de un valor o de la pertenencia a la página.
    Check,
    /// Identificador, número de página o posición repetidos.
    Unique,
    NotNull,
    /// Tipo de columna incompatible con una tabla `STRICT`.
    DataType,
    /// Intento de modificar un registro inmutable (historial, revisiones,
    /// registro de recursos o identidad del capítulo o de la serie).
    Immutable,
    Other,
}

/// A qué se debe un [`StoreError`]. Quien confirma una unidad lo usa para
/// distinguir un resultado rechazado, que solo afecta a esa unidad, de un
/// fallo del almacén, que debe detener la ejecución.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorOrigin {
    /// Lo que se pidió o propuso no es válido: validación del dominio,
    /// vínculo inexistente, escritura no permitida, entidad ausente o
    /// archivada. Repetir la misma petición vuelve a fallar.
    Content,
    /// Otra operación cambió la revisión de partida u ocupa el proyecto. La
    /// petición puede funcionar tras releer o esperar.
    Conflict,
    /// El propio cierre pidió abandonar la confirmación.
    Abandoned,
    /// Fallo del almacén: archivos, SQLite, esquema, datos o recursos
    /// dañados, contadores agotados o falta de entropía.
    Store,
}

/// Error de persistencia.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("falló una operación de archivos ({kind:?})")]
    Io { kind: std::io::ErrorKind },
    #[error("falló una operación de SQLite (código {code})")]
    Database { code: i32 },
    #[error("la base rechazó la escritura por una restricción ({constraint:?})")]
    Constraint { constraint: ConstraintKind },
    #[error("falló la migración del esquema")]
    Migration,
    #[error("el esquema de la base (versión {found}) es posterior al admitido ({supported})")]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("el archivo no es una base {expected:?} de Musubi")]
    WrongDatabase { expected: DatabaseKind },
    #[error("las tablas o disparadores de la base {expected:?} no coinciden con su versión")]
    SchemaMismatch { expected: DatabaseKind },
    #[error("la comprobación de integridad de la base falló")]
    IntegrityCheckFailed,
    #[error("la base no pudo activar el modo WAL")]
    WalUnavailable,
    #[error("la conexión no pudo activar las claves foráneas")]
    ForeignKeysUnavailable,
    /// Versión de partida obsoleta de una serie.
    #[error("la revisión de partida {expected} ya no es la vigente ({current})")]
    RevisionConflict { expected: u64, current: u64 },
    /// Revisión de partida obsoleta de un alcance del proyecto.
    #[error("la revisión de partida de {scope} ({expected}) ya no es la vigente ({current})")]
    ScopeConflict {
        scope: RevisionScope,
        expected: u64,
        current: u64,
    },
    #[error("se agotó un contador de revisiones o posiciones")]
    CounterOverflow,
    #[error("un registro persistido de {record} no es válido")]
    CorruptRecord { record: &'static str },
    /// Estado que se intentaba guardar, rechazado por el dominio.
    #[error("estado inválido: {0}")]
    InvalidState(#[from] StateError),
    /// Estado leído de la base que el dominio rechaza.
    #[error("estado persistido incoherente: {0}")]
    CorruptState(StateError),
    /// Referencia rechazada al validar una confirmación.
    #[error("referencia inválida: {0}")]
    InvalidReference(#[from] ReferenceError),
    /// Referencia inválida en un capítulo leído de la base.
    #[error("referencia persistida incoherente: {0}")]
    CorruptReference(ReferenceError),
    #[error("reconciliación inválida: {0}")]
    Reconcile(#[from] ReconcileError),
    /// Acción editorial que el dominio rechaza.
    #[error("acción editorial inválida: {0}")]
    Edit(#[from] EditError),
    /// El editor actuó sobre una revisión que ya no es la vigente.
    #[error(transparent)]
    Review(#[from] ReviewError),
    /// El comando que se quiere deshacer o rehacer ya no es el siguiente:
    /// otra edición cambió el historial. `next` es el siguiente, si lo hay.
    #[error("el comando {target} ya no es el siguiente del historial")]
    HistoryConflict { target: u64, next: Option<u64> },
    /// Otra decisión del editor, o el archivado del elemento, impide deshacer
    /// o rehacer el comando. No se aplicó nada.
    #[error("no se puede restaurar el campo «{field}» de {element}: cambió después del comando")]
    LaterChange {
        element: ElementRef,
        field: EditorialField,
    },
    /// Operación que no se puede deshacer dentro de
    /// [`crate::Project::edit`].
    #[error("la operación no se puede deshacer y no se admite en una edición")]
    NotUndoable,
    #[error("{entity} está en el archivo; hay que restaurar el elemento antes de modificarlo")]
    Archived { entity: &'static str },
    #[error("{entity} no está en el archivo")]
    NotArchived { entity: &'static str },
    #[error("no existe {entity}")]
    NotFound { entity: &'static str },
    #[error("el destino ya existe y no está vacío")]
    AlreadyExists,
    #[error("el capítulo o la serie no coinciden con los del proyecto")]
    IdentityMismatch,
    #[error(
        "el nombre del comando debe tener de 1 a 64 caracteres [a-z0-9._-] y empezar por una letra"
    )]
    InvalidCommandKind,
    #[error(
        "una confirmación sin revisión de partida solo modifica entidades leídas en su propia transacción"
    )]
    UnguardedWrite,
    /// Lo devuelve el cierre de [`crate::Project::commit`] para abandonar la
    /// confirmación, por ejemplo al cancelarse la ejecución. La transacción se
    /// revierte y no queda nada escrito.
    #[error("la confirmación se abandonó sin escribir nada")]
    Abandoned,
    #[error("otra conexión usa el proyecto")]
    ProjectInUse,
    #[error("ya hay una ejecución remota en curso en el proyecto")]
    RemoteRunInProgress,
    #[error("una ruta del proyecto no es un directorio o archivo real en su ubicación esperada")]
    UnsafePath,
    #[error("el sistema no proporcionó entropía")]
    EntropyUnavailable,
    #[error("el recurso referenciado no existe")]
    MissingAsset,
    #[error("el recurso no coincide con su huella o su tamaño")]
    CorruptAsset,
    #[error("la ruta del recurso no es un archivo regular")]
    InvalidAsset,
}

impl StoreError {
    /// Origen del error (véase [`ErrorOrigin`]).
    ///
    /// Al confirmar se validan también los elementos de las páginas afectadas
    /// que la confirmación no cambió. Un vínculo roto que ya estuviera en la
    /// base aparecería entonces como contenido inválido.
    pub const fn origin(&self) -> ErrorOrigin {
        match self {
            Self::Constraint {
                constraint:
                    ConstraintKind::ForeignKey
                    | ConstraintKind::Check
                    | ConstraintKind::Unique
                    | ConstraintKind::NotNull
                    | ConstraintKind::DataType,
            }
            | Self::InvalidState(_)
            | Self::InvalidReference(_)
            | Self::Reconcile(_)
            | Self::Edit(_)
            | Self::NotUndoable
            | Self::Archived { .. }
            | Self::NotArchived { .. }
            | Self::NotFound { .. }
            | Self::AlreadyExists
            | Self::IdentityMismatch
            | Self::InvalidCommandKind
            | Self::UnguardedWrite => ErrorOrigin::Content,
            Self::RevisionConflict { .. }
            | Self::ScopeConflict { .. }
            | Self::Review(_)
            | Self::HistoryConflict { .. }
            | Self::LaterChange { .. }
            | Self::ProjectInUse
            | Self::RemoteRunInProgress => ErrorOrigin::Conflict,
            Self::Abandoned => ErrorOrigin::Abandoned,
            // Ningún método de escritura toca un registro inmutable, así que
            // ese rechazo no se puede atribuir al contenido.
            Self::Constraint {
                constraint: ConstraintKind::Immutable | ConstraintKind::Other,
            }
            | Self::Io { .. }
            | Self::Database { .. }
            | Self::Migration
            | Self::SchemaTooNew { .. }
            | Self::WrongDatabase { .. }
            | Self::SchemaMismatch { .. }
            | Self::IntegrityCheckFailed
            | Self::WalUnavailable
            | Self::ForeignKeysUnavailable
            | Self::CounterOverflow
            | Self::CorruptRecord { .. }
            | Self::CorruptState(_)
            | Self::CorruptReference(_)
            | Self::UnsafePath
            | Self::EntropyUnavailable
            | Self::MissingAsset
            | Self::CorruptAsset
            | Self::InvalidAsset => ErrorOrigin::Store,
        }
    }
}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io { kind: error.kind() }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::SqliteFailure(failure, _) => from_sqlite_failure(failure),
            rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::Utf8Error(..)
            | rusqlite::Error::InvalidColumnType(..) => Self::CorruptRecord { record: "sqlite" },
            _ => Self::Database { code: -1 },
        }
    }
}

fn from_sqlite_failure(failure: ffi::Error) -> StoreError {
    match failure.code {
        rusqlite::ErrorCode::ConstraintViolation => {}
        rusqlite::ErrorCode::NotADatabase => {
            return StoreError::Database {
                code: ffi::SQLITE_NOTADB,
            };
        }
        _ => {
            return StoreError::Database {
                code: failure.extended_code,
            };
        }
    }
    let constraint = match failure.extended_code {
        ffi::SQLITE_CONSTRAINT_FOREIGNKEY => ConstraintKind::ForeignKey,
        ffi::SQLITE_CONSTRAINT_CHECK => ConstraintKind::Check,
        ffi::SQLITE_CONSTRAINT_UNIQUE | ffi::SQLITE_CONSTRAINT_PRIMARYKEY => ConstraintKind::Unique,
        ffi::SQLITE_CONSTRAINT_NOTNULL => ConstraintKind::NotNull,
        ffi::SQLITE_CONSTRAINT_DATATYPE => ConstraintKind::DataType,
        ffi::SQLITE_CONSTRAINT_TRIGGER => ConstraintKind::Immutable,
        _ => ConstraintKind::Other,
    };
    StoreError::Constraint { constraint }
}

impl From<rusqlite_migration::Error> for StoreError {
    fn from(error: rusqlite_migration::Error) -> Self {
        match error {
            rusqlite_migration::Error::RusqliteError { err, .. } => match Self::from(err) {
                constraint @ Self::Constraint { .. } => constraint,
                _ => Self::Migration,
            },
            _ => Self::Migration,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use musubi_domain::{Fingerprint, PageId, RawUlid};

    #[test]
    fn io_errors_keep_only_their_category() {
        let error = std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "C:\\Usuarios\\editor\\secreto.musubi\\pages",
        );
        let message = StoreError::from(error).to_string();
        assert!(!message.contains("secreto"));
        assert!(!message.contains("Usuarios"));
        assert!(message.contains("PermissionDenied"));
    }

    #[test]
    fn the_origin_separates_content_conflicts_and_store_failures() {
        use ErrorOrigin::{Abandoned, Conflict, Content, Store};
        let constraint = |constraint| StoreError::Constraint { constraint };
        for (error, origin) in [
            (StoreError::UnguardedWrite, Content),
            (StateError::EditorOnlyValue.into(), Content),
            (ReconcileError::StalePlan.into(), Content),
            (StoreError::NotFound { entity: "la nota" }, Content),
            (constraint(ConstraintKind::ForeignKey), Content),
            (constraint(ConstraintKind::Unique), Content),
            (constraint(ConstraintKind::Immutable), Store),
            (
                StoreError::ScopeConflict {
                    scope: RevisionScope::Chapter,
                    expected: 1,
                    current: 2,
                },
                Conflict,
            ),
            (StoreError::RemoteRunInProgress, Conflict),
            (StoreError::NotUndoable, Content),
            (EditError::NothingToConfirm.into(), Content),
            (
                ReviewError::StaleRevision {
                    seen: Fingerprint::from_bytes([1; 32]),
                    current: Fingerprint::from_bytes([2; 32]),
                }
                .into(),
                Conflict,
            ),
            (
                StoreError::HistoryConflict {
                    target: 3,
                    next: None,
                },
                Conflict,
            ),
            (
                StoreError::LaterChange {
                    element: ElementRef::Page(PageId::from_raw(RawUlid::from_parts(1, 1))),
                    field: EditorialField::NoteBand,
                },
                Conflict,
            ),
            (StoreError::Abandoned, Abandoned),
            (
                StoreError::Io {
                    kind: std::io::ErrorKind::StorageFull,
                },
                Store,
            ),
            (
                StoreError::Database {
                    code: ffi::SQLITE_FULL,
                },
                Store,
            ),
            (StoreError::CorruptRecord { record: "notes" }, Store),
            (StoreError::CorruptState(StateError::EditorOnlyValue), Store),
            (StoreError::MissingAsset, Store),
        ] {
            assert_eq!(error.origin(), origin, "{error:?}");
        }
    }

    #[test]
    fn sqlite_messages_are_not_forwarded() {
        let error = rusqlite::Error::SqliteFailure(
            ffi::Error::new(ffi::SQLITE_CONSTRAINT_FOREIGNKEY),
            Some("FOREIGN KEY constraint failed: texto del guion".to_owned()),
        );
        let store = StoreError::from(error);
        assert_eq!(
            store,
            StoreError::Constraint {
                constraint: ConstraintKind::ForeignKey
            }
        );
        assert!(!format!("{store} {store:?}").contains("guion"));
    }
}
