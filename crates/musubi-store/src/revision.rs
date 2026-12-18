//! Revisiones de partida, nombres de comando y resultado de una confirmación.
//!
//! **Revisión por alcance (§6.2, decisión del 2026-12-18).** Cada
//! confirmación con cambios recibe el siguiente número del contador global
//! [`ProjectRevision`], que ordena el historial. Además, cada alcance guarda
//! el número de la última confirmación que lo cambió:
//!
//! * [`RevisionScope::Page`]: la página, sus viñetas, regiones, secuencias,
//!   parches y conflictos de reconciliación, incluidos los archivados, y las
//!   notas cuyo origen o anclaje está en ella.
//! * [`RevisionScope::Chapter`]: los ajustes globales del capítulo y la
//!   versión de serie aplicada.
//!
//! Un comando comprueba solo las revisiones de los alcances que toca, de modo
//! que una confirmación sobre la página B no invalida un comando sobre la
//! página A. Las unidades de trabajo y la confirmación de recursos no cambian
//! ningún alcance: no son contenido editorial.

use std::collections::BTreeMap;
use std::fmt;

use musubi_domain::PageId;

use crate::error::StoreError;

/// Número de una confirmación del proyecto. Empieza en 1 al crearlo y cada
/// confirmación con cambios crea la siguiente. También es el valor de la
/// revisión de cada alcance, que es la última confirmación que lo cambió. No
/// es la huella de contenido que liga una aprobación (`Review::Approved`).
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

/// Alcance con revisión de partida propia.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RevisionScope {
    /// Ajustes globales del capítulo y versión de serie aplicada.
    Chapter,
    Page(PageId),
}

impl fmt::Display for RevisionScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Chapter => f.write_str("el capítulo"),
            Self::Page(page) => write!(f, "la página {page}"),
        }
    }
}

/// Revisiones leídas en una misma instantánea: el contador global y la
/// revisión de cada alcance leído.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revisions {
    commit: ProjectRevision,
    scopes: BTreeMap<RevisionScope, ProjectRevision>,
}

impl Revisions {
    pub(crate) fn new(
        commit: ProjectRevision,
        scopes: BTreeMap<RevisionScope, ProjectRevision>,
    ) -> Self {
        Self { commit, scopes }
    }

    /// Última confirmación del proyecto en la instantánea.
    pub const fn commit(&self) -> ProjectRevision {
        self.commit
    }

    pub fn get(&self, scope: RevisionScope) -> Option<ProjectRevision> {
        self.scopes.get(&scope).copied()
    }

    pub fn chapter(&self) -> Option<ProjectRevision> {
        self.get(RevisionScope::Chapter)
    }

    pub fn page(&self, page: PageId) -> Option<ProjectRevision> {
        self.get(RevisionScope::Page(page))
    }

    /// Alcances leídos y sus revisiones.
    pub fn scopes(&self) -> &BTreeMap<RevisionScope, ProjectRevision> {
        &self.scopes
    }

    /// Condición que comprueba todos los alcances leídos.
    pub fn expect_all(&self) -> Precondition {
        Precondition::Expected(self.scopes.clone())
    }

    /// Condición que comprueba solo `scopes`. Falla con
    /// [`StoreError::NotFound`] si alguno no se leyó en esta instantánea.
    pub fn expect(
        &self,
        scopes: impl IntoIterator<Item = RevisionScope>,
    ) -> Result<Precondition, StoreError> {
        let expected = scopes
            .into_iter()
            .map(|scope| {
                self.get(scope)
                    .map(|revision| (scope, revision))
                    .ok_or(StoreError::NotFound {
                        entity: "la revisión del alcance",
                    })
            })
            .collect::<Result<_, _>>()?;
        Ok(Precondition::Expected(expected))
    }
}

/// Condición que comprueba una confirmación antes de escribir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Precondition {
    /// Comando editorial: se rechaza con [`StoreError::ScopeConflict`] si
    /// alguno de esos alcances ya no está en la revisión que vio quien lo
    /// emitió. Solo esos alcances admiten sustituciones (`put_*` sobre
    /// entidades existentes), borrados, archivados y restauraciones; en los
    /// demás rige lo mismo que con [`Precondition::CheckedByCaller`].
    Expected(BTreeMap<RevisionScope, ProjectRevision>),
    /// Confirmación del pipeline (§5 «Reanudación»). No compara revisiones:
    /// quien llama comprueba dentro de la transacción, con las lecturas de
    /// [`crate::ChapterWriter`], que sus entradas siguen vigentes. Para que
    /// una copia leída antes no pise una edición humana o una aprobación
    /// confirmada entretanto, con esta condición solo se crean entidades
    /// nuevas o se modifican las existentes con los `update_*`, que aplican
    /// el cambio sobre la entidad leída en la misma transacción. Los `put_*`
    /// sobre entidades existentes, los `remove_*`, los `archive_*`, los
    /// `restore_*` y la aplicación de un plan de reconciliación devuelven
    /// [`StoreError::UnguardedWrite`].
    CheckedByCaller,
}

impl Precondition {
    /// Condición con las revisiones esperadas de cada alcance.
    pub fn expected(scopes: impl IntoIterator<Item = (RevisionScope, ProjectRevision)>) -> Self {
        Self::Expected(scopes.into_iter().collect())
    }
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
