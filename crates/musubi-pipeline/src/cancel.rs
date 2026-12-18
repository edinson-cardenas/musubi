//! Cancelación cooperativa compartida por la API bloqueante y la asíncrona
//! (§5 «Progreso y cancelación»).
//!
//! El token es clonable: todas las copias observan la misma señal. Cancelarlo
//! impide admitir unidades nuevas y hace que los resultados que terminen
//! después se descarten sin confirmarse.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Señal de cancelación compartida entre quien controla la ejecución, la
/// orquestación y los ejecutores de etapa.
#[derive(Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marca la ejecución como cancelada. Es idempotente y seguro desde
    /// cualquier hilo.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl fmt::Debug for CancellationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CancellationToken")
            .field(&if self.is_cancelled() {
                "cancelled"
            } else {
                "active"
            })
            .finish()
    }
}
