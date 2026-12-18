//! Reloj del sistema para los ULID y la auditoría de revisiones.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milisegundos desde la época Unix; 0 si el reloj es anterior a ella.
pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// [`unix_ms`] como entero de SQLite.
pub(crate) fn now_ms() -> i64 {
    i64::try_from(unix_ms()).unwrap_or(i64::MAX)
}
