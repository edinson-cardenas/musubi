//! Cierre de la ventana sin perder un cambio en curso.
//!
//! Al pedir el cierre se avisa a la interfaz, que contesta que lo ha recibido,
//! guarda lo pendiente y cierra la ventana. Solo si no contesta, volver a
//! pedirlo pasado un momento cierra sin esperarla: lo que tarde en guardar una
//! interfaz que responde no cuenta.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Evento con el que se avisa a la interfaz.
pub const CLOSE_REQUESTED: &str = "close-requested";

/// Lo que se espera a la interfaz antes de aceptar otro intento.
const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Closing(Mutex<Option<Instant>>);

impl Closing {
    /// Registra un intento de cierre. `true` si hay que cerrar sin esperar a
    /// la interfaz.
    pub fn request(&self, now: Instant) -> bool {
        let mut asked = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let first = *asked.get_or_insert(now);
        now.duration_since(first) >= PATIENCE
    }

    /// La interfaz respondió. El siguiente intento empieza a contar de nuevo.
    pub fn cancel(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_late_second_request_closes_without_the_interface() {
        let closing = Closing::default();
        let start = Instant::now();
        assert!(!closing.request(start));
        assert!(!closing.request(start + Duration::from_secs(1)));
        assert!(closing.request(start + PATIENCE));
        closing.cancel();
        assert!(!closing.request(start + PATIENCE));
    }
}
