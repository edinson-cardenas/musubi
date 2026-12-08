//! Contratos de los adaptadores de etapa (§5, §6.1).
//!
//! Cada trait recibe y devuelve tipos del dominio. Los crates de etapa los
//! implementan sin depender del almacén ni entre sí (§3.1), y el pipeline
//! decide qué unidad ejecutar, aplica las salidas como propuestas y registra
//! su estado. Las salidas son siempre propuestas automáticas: ningún contrato
//! devuelve valores `Human`.

pub mod ingest;
pub mod translation;
pub mod typeset;
pub mod vision;

/// Diagnóstico de adaptador que se puede registrar sin incluir datos de entrada.
/// Los adaptadores deben convertir sus errores externos a estos códigos y no
/// transmitir sus mensajes, que pueden contener rutas, credenciales o texto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum AdapterFailure {
    #[error("tiempo de espera agotado")]
    Timeout,
    #[error("fallo de entrada o salida")]
    Io,
    #[error("datos no válidos")]
    InvalidData,
    #[error("servicio o recurso no disponible")]
    Unavailable,
    #[error("fallo del protocolo")]
    Protocol,
    #[error("fallo del runtime")]
    Runtime,
    #[error("otro fallo del adaptador")]
    Other,
}

impl From<std::io::Error> for AdapterFailure {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::TimedOut => Self::Timeout,
            std::io::ErrorKind::InvalidData => Self::InvalidData,
            std::io::ErrorKind::NotFound => Self::Unavailable,
            _ => Self::Io,
        }
    }
}
