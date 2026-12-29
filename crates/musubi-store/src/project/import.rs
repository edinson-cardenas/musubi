//! Plazas de importación: qué páginas tiene la entrada y cómo va cada una
//! (§6.3).
//!
//! La importación reserva una plaza por página de la entrada, con su número y
//! su [`PageId`], y después confirma o da por fallida cada una por separado.
//! Una plaza confirmada no cambia nunca: ni su página se puede volver a
//! importar ni su huella original se puede sustituir. Lo comprueba también la
//! base (véase `schema`).
//!
//! La plaza es la fuente del estado. La unidad `(Ingest, Page(id))` lo refleja
//! para que la importación aparezca junto a las demás etapas, y las dos se
//! escriben siempre en la misma transacción.

use std::num::NonZeroU32;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{PageFailure, PageNotices, UnsupportedVariant};
use musubi_domain::{Fingerprint, PageId};
use rusqlite::{Connection, OptionalExtension};

use super::read::corrupt;
use crate::codec::wire_names;
use crate::error::StoreError;

/// Plaza de una página de la entrada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportSlot {
    pub page_id: PageId,
    /// Posición en la entrada, empezando en 1. Es el número de la página.
    pub number: NonZeroU32,
    pub state: ImportState,
}

/// Situación de una plaza de importación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportState {
    /// Reservada: todavía no se ha intentado o el intento se interrumpió.
    Pending,
    /// El último intento falló. La página no existe y se puede reintentar.
    Failed(PageFailure),
    /// La página existe. `original` es la huella del archivo del que salió, no
    /// la del recurso normalizado. Dos plazas pueden tener la misma, y las de
    /// un PDF la comparten. `notices` son los avisos de esa importación (§6.3).
    Confirmed {
        original: Fingerprint,
        notices: PageNotices,
    },
}

impl ImportState {
    pub const fn is_confirmed(self) -> bool {
        matches!(self, Self::Confirmed { .. })
    }
}

wire_names!(AdapterFailure, cause_name, cause_from_name, {
    AdapterFailure::Timeout => "timeout",
    AdapterFailure::Io => "io",
    AdapterFailure::InvalidData => "invalid_data",
    AdapterFailure::Unavailable => "unavailable",
    AdapterFailure::Protocol => "protocol",
    AdapterFailure::Runtime => "runtime",
    AdapterFailure::Other => "other",
});

/// Columnas `failure` y `failure_cause` de una plaza.
pub(super) const fn failure_columns(failure: PageFailure) -> (&'static str, Option<&'static str>) {
    match failure {
        PageFailure::Unreadable(cause) => ("unreadable", Some(cause_name(cause))),
        PageFailure::Damaged(cause) => ("damaged", Some(cause_name(cause))),
        PageFailure::TooLarge => ("too_large", None),
        PageFailure::Unsupported(UnsupportedVariant::Animated) => ("animated", None),
        PageFailure::Unsupported(UnsupportedVariant::Cmyk) => ("cmyk", None),
        PageFailure::Unsupported(UnsupportedVariant::Format) => ("format", None),
    }
}

fn decode_failure(failure: &str, cause: Option<&str>) -> Option<PageFailure> {
    let unsupported = |variant| Some(PageFailure::Unsupported(variant));
    match (failure, cause) {
        ("unreadable", Some(cause)) => cause_from_name(cause).map(PageFailure::Unreadable),
        ("damaged", Some(cause)) => cause_from_name(cause).map(PageFailure::Damaged),
        ("too_large", None) => Some(PageFailure::TooLarge),
        ("animated", None) => unsupported(UnsupportedVariant::Animated),
        ("cmyk", None) => unsupported(UnsupportedVariant::Cmyk),
        ("format", None) => unsupported(UnsupportedVariant::Format),
        _ => None,
    }
}

const SLOT_COLUMNS: &str = "page_id, number, original_fp, failure, failure_cause, \
                            damaged_profile, reduced_dpi, annotations";

type SlotRow = (
    String,
    i64,
    Option<Vec<u8>>,
    Option<String>,
    Option<String>,
    bool,
    Option<i64>,
    bool,
);

fn slot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SlotRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
    ))
}

fn decode_slot(
    (page, number, original, failure, cause, damaged_profile, reduced_dpi, annotations): SlotRow,
) -> Option<ImportSlot> {
    let positive = |value: i64| u32::try_from(value).ok().and_then(NonZeroU32::new);
    let state = match (original, failure) {
        (None, None) => ImportState::Pending,
        (None, Some(failure)) => ImportState::Failed(decode_failure(&failure, cause.as_deref())?),
        (Some(original), None) => ImportState::Confirmed {
            original: Fingerprint::from_bytes(original.try_into().ok()?),
            notices: PageNotices {
                damaged_profile,
                reduced_dpi: match reduced_dpi {
                    Some(dpi) => Some(positive(dpi)?),
                    None => None,
                },
                annotations,
            },
        },
        (Some(_), Some(_)) => return None,
    };
    Some(ImportSlot {
        page_id: page.parse().ok()?,
        number: positive(number)?,
        state,
    })
}

/// Exige que cada página tenga su plaza confirmada y cada plaza confirmada su
/// página, con el mismo ID y el mismo número.
///
/// El almacén siempre las escribe juntas, así que una diferencia significa que
/// la base está dañada: al capítulo le falta o le sobra una página. Hace falta
/// mirarlo aquí porque `quick_check` no revisa las claves foráneas.
pub(super) fn check_slots(connection: &Connection) -> Result<(), StoreError> {
    let mismatch: bool = connection
        .prepare_cached(
            "SELECT EXISTS (
                 SELECT 1 FROM pages WHERE NOT EXISTS (
                     SELECT 1 FROM import_slots
                     WHERE confirmed_page = pages.id AND number = pages.number))
             OR EXISTS (
                 SELECT 1 FROM import_slots WHERE confirmed_page IS NOT NULL
                     AND NOT EXISTS (SELECT 1 FROM pages WHERE id = confirmed_page))",
        )?
        .query_row([], |row| row.get(0))?;
    if mismatch {
        Err(corrupt("import_slot"))
    } else {
        Ok(())
    }
}

/// Todas las plazas, en el orden de la entrada. Antes comprueba que se
/// corresponden con las páginas ([`check_slots`]).
pub(super) fn read_slots(connection: &Connection) -> Result<Vec<ImportSlot>, StoreError> {
    check_slots(connection)?;
    let mut statement = connection.prepare(&format!(
        "SELECT {SLOT_COLUMNS} FROM import_slots ORDER BY number"
    ))?;
    statement
        .query_map([], slot_row)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|row| decode_slot(row).ok_or(corrupt("import_slot")))
        .collect()
}

pub(super) fn read_slot(
    connection: &Connection,
    page_id: PageId,
) -> Result<Option<ImportSlot>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {SLOT_COLUMNS} FROM import_slots WHERE page_id = ?1"),
            [page_id.to_string()],
            slot_row,
        )
        .optional()?
        .map(|row| decode_slot(row).ok_or(corrupt("import_slot")))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_failure_round_trips() {
        let causes = [
            AdapterFailure::Timeout,
            AdapterFailure::Io,
            AdapterFailure::InvalidData,
            AdapterFailure::Unavailable,
            AdapterFailure::Protocol,
            AdapterFailure::Runtime,
            AdapterFailure::Other,
        ];
        let failures = causes
            .iter()
            .flat_map(|cause| {
                [
                    PageFailure::Unreadable(*cause),
                    PageFailure::Damaged(*cause),
                ]
            })
            .chain([
                PageFailure::TooLarge,
                PageFailure::Unsupported(UnsupportedVariant::Animated),
                PageFailure::Unsupported(UnsupportedVariant::Cmyk),
                PageFailure::Unsupported(UnsupportedVariant::Format),
            ]);
        for failure in failures {
            let (name, cause) = failure_columns(failure);
            assert_eq!(decode_failure(name, cause), Some(failure));
        }
        assert_eq!(decode_failure("damaged", None), None);
        assert_eq!(decode_failure("too_large", Some("io")), None);
        assert_eq!(decode_failure("other", None), None);
    }
}
