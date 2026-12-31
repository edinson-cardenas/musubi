//! Por qué no se instaló un modelo. Ningún mensaje lleva rutas ni direcciones.

use std::error::Error;
use std::{fmt, io};

/// Qué se puede hacer con el fallo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallFailure {
    /// Se pidió parar. Lo que ya estaba instalado se conserva.
    Cancelled,
    /// No se pudo descargar.
    Connection,
    /// No queda espacio en el disco.
    Space,
    /// Lo descargado no es lo que dice el manifiesto.
    Mismatch,
    /// Un programa abierto, que puede ser Musubi, usa la biblioteca que hay que
    /// sustituir.
    InUse,
    /// La carpeta de los modelos, su manifiesto o un archivo no se pueden usar.
    Folder,
}

/// Con `{:#}` se escribe también la causa.
#[derive(Debug)]
pub struct InstallError {
    failure: InstallFailure,
    message: String,
    source: Option<Box<dyn Error + Send + Sync>>,
}

impl InstallError {
    pub fn new(failure: InstallFailure, message: impl Into<String>) -> Self {
        Self {
            failure,
            message: message.into(),
            source: None,
        }
    }

    pub fn failure(&self) -> InstallFailure {
        self.failure
    }

    pub(super) fn with(mut self, failure: InstallFailure) -> Self {
        self.failure = failure;
        self
    }
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        if f.alternate() {
            let mut cause = self.source();
            while let Some(error) = cause {
                write!(f, ": {error}")?;
                cause = error.source();
            }
        }
        Ok(())
    }
}

impl Error for InstallError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.as_deref().map(|source| source as _)
    }
}

/// Error que se puede explicar con lo que se intentaba hacer.
pub(super) trait Cause: Error + Send + Sync + 'static {
    fn failure(&self) -> InstallFailure;
}

impl Cause for InstallError {
    fn failure(&self) -> InstallFailure {
        self.failure
    }
}

impl Cause for io::Error {
    fn failure(&self) -> InstallFailure {
        match self.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => InstallFailure::Space,
            _ => InstallFailure::Folder,
        }
    }
}

pub(super) trait Context<T> {
    fn context(self, message: impl Into<String>) -> Result<T, InstallError>;
}

impl<T, E: Cause> Context<T> for Result<T, E> {
    fn context(self, message: impl Into<String>) -> Result<T, InstallError> {
        self.map_err(|error| InstallError {
            failure: error.failure(),
            message: message.into(),
            source: Some(Box::new(error)),
        })
    }
}

/// Devuelve el error si no se cumple la condición.
macro_rules! ensure {
    ($condition:expr, $failure:ident, $($message:tt)+) => {
        if !$condition {
            return Err(InstallError::new(InstallFailure::$failure, format!($($message)+)));
        }
    };
}
pub(super) use ensure;
