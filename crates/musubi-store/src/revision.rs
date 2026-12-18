//! Revisiones de partida, nombres de comando y resultado de una confirmación.

use std::fmt;

use crate::error::StoreError;

/// Revisión confirmada de un proyecto. Empieza en 1 al crearlo y cada
/// confirmación con cambios crea la siguiente. Es la «revisión de partida»
/// que validan los comandos (§6.2); no es la huella de contenido que liga
/// una aprobación (`Review::Approved`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectRevision(u64);

/// Versión confirmada de una serie. Empieza en 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeriesVersion(u64);

macro_rules! counter {
    ($name:ident) => {
        impl $name {
            pub const FIRST: Self = Self(1);

            /// Reconstruye un valor recibido de la interfaz. Rechaza el 0 y
            /// los valores que no caben en un entero de SQLite.
            pub const fn new(value: u64) -> Option<Self> {
                if value >= 1 && value <= i64::MAX as u64 {
                    Some(Self(value))
                } else {
                    None
                }
            }

            pub const fn get(self) -> u64 {
                self.0
            }

            pub(crate) fn from_sql(value: i64) -> Result<Self, StoreError> {
                u64::try_from(value)
                    .ok()
                    .filter(|value| *value >= 1)
                    .map(Self)
                    .ok_or(StoreError::CorruptRecord {
                        record: stringify!($name),
                    })
            }

            pub(crate) fn to_sql(self) -> Result<i64, StoreError> {
                i64::try_from(self.0).map_err(|_| StoreError::CounterOverflow)
            }

            pub(crate) fn next(self) -> Result<Self, StoreError> {
                let next = self.0.checked_add(1).ok_or(StoreError::CounterOverflow)?;
                i64::try_from(next).map_err(|_| StoreError::CounterOverflow)?;
                Ok(Self(next))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }
    };
}

counter!(ProjectRevision);
counter!(SeriesVersion);

/// Condición que comprueba una confirmación antes de escribir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precondition {
    /// Comando editorial: se rechaza con
    /// [`StoreError::RevisionConflict`] si el proyecto ya no está en la
    /// revisión que vio quien lo emitió.
    Revision(ProjectRevision),
    /// Confirmación del pipeline (§5 «Reanudación»). No compara la revisión:
    /// quien llama comprueba dentro de la transacción, con las lecturas de
    /// [`crate::ChapterWriter`], que sus entradas siguen vigentes. Para que
    /// una copia leída antes no pise una edición humana o una aprobación
    /// confirmada entretanto, con esta condición solo se crean entidades
    /// nuevas o se modifican las existentes con los `update_*`, que aplican
    /// el cambio sobre la entidad leída en la misma transacción. Los `put_*`
    /// sobre entidades existentes y los `remove_*` devuelven
    /// [`StoreError::UnguardedWrite`].
    CheckedByCaller,
}

/// Nombre del comando que origina una revisión, guardado en el historial.
/// Solo admite identificadores técnicos, nunca texto editorial.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommandKind(String);

impl CommandKind {
    pub fn new(name: &str) -> Result<Self, StoreError> {
        let valid = (1..=64).contains(&name.len())
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
        if valid {
            Ok(Self(name.to_owned()))
        } else {
            Err(StoreError::InvalidCommandKind)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommandKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Resultado de una confirmación.
#[derive(Debug, Clone, PartialEq)]
pub struct Committed<V, T> {
    /// Revisión o versión vigente tras la operación.
    pub version: V,
    /// `false` si el comando no cambió nada y no se creó una revisión nueva.
    pub changed: bool,
    pub value: T,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_names_are_technical_identifiers() {
        assert!(CommandKind::new("region.set-translation").is_ok());
        assert!(CommandKind::new("pipeline.ocr_v2").is_ok());
        for invalid in ["", "Region", "1region", "región", "a b", &"a".repeat(65)] {
            assert_eq!(
                CommandKind::new(invalid),
                Err(StoreError::InvalidCommandKind)
            );
        }
    }

    #[test]
    fn counters_reject_values_outside_sqlite_integers() {
        assert!(ProjectRevision::from_sql(0).is_err());
        assert_eq!(ProjectRevision::from_sql(3).unwrap().get(), 3);
        let last = ProjectRevision(i64::MAX as u64);
        assert_eq!(last.next(), Err(StoreError::CounterOverflow));
    }
}
