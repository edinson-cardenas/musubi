//! Errores del almacén.
//!
//! Ningún mensaje contiene rutas, SQL, texto editorial ni bytes de recursos
//! (§3.2, §6.5). Los errores de SQLite y de E/S se reducen a su código o su
//! categoría: sus mensajes originales pueden incluir rutas o valores.

use musubi_domain::{ReconcileError, ReferenceError, StateError};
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
    #[error("estado persistido incoherente: {0}")]
    InvalidState(#[from] StateError),
    #[error("referencia inválida: {0}")]
    InvalidReference(#[from] ReferenceError),
    #[error("reconciliación inválida: {0}")]
    Reconcile(#[from] ReconcileError),
    #[error("{entity} está archivada; hay que restaurarla antes de modificarla")]
    Archived { entity: &'static str },
    #[error("{entity} no está archivada")]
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
    #[error("otra conexión usa el proyecto")]
    ProjectInUse,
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
