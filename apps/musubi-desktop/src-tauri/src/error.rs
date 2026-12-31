//! Errores que recibe la interfaz. Ninguno contiene rutas, nombres de archivo,
//! texto editorial ni detalles internos (§3.2).

use musubi_pipeline::{OpenFailure, PageImageFailure, PipelineError, StoreError};
use serde::Serialize;
use ts_rs::TS;

/// Qué puede hacer la interfaz con un error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// No hay ningún proyecto abierto.
    NoProject,
    /// El proyecto elegido no se puede abrir.
    Open,
    /// La página cambió después de leerla. Hay que recargarla y repetir la
    /// edición.
    Stale,
    /// La página o el elemento ya no están en el proyecto.
    Missing,
    /// La edición no es válida. Repetirla vuelve a fallar.
    Rejected,
    /// Otro programa ocupa el proyecto o el portapapeles. Puede funcionar más
    /// tarde.
    Busy,
    /// Falló el disco o el proyecto está dañado.
    Storage,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS, thiserror::Error)]
#[serde(rename_all = "camelCase")]
#[error("{message}")]
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,
    /// Qué puede hacer el usuario, si se sabe.
    pub hint: Option<String>,
}

impl CommandError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn no_project() -> Self {
        Self::new(ErrorCode::NoProject, "No hay ningún proyecto abierto.")
    }

    pub fn network() -> Self {
        Self::new(
            ErrorCode::Open,
            "El proyecto está en una ruta de red o de dispositivo.",
        )
        .with_hint("Cópialo a un disco de este equipo: en una red, su base puede dañarse.")
    }

    /// Concreta por qué no se abrió un proyecto de la lista de recientes: el
    /// usuario no eligió su carpeta, así que no hay que pedirle otra.
    pub fn recent(self) -> Self {
        if self != open_failure(OpenFailure::Missing) {
            return self;
        }
        Self::new(ErrorCode::Open, "El proyecto ya no está donde estaba.").with_hint(
            "Comprueba que el disco esté conectado. Si lo moviste, ábrelo desde su carpeta nueva.",
        )
    }

    pub fn forgotten() -> Self {
        Self::new(ErrorCode::Open, "Ese proyecto ya no está en la lista.")
            .with_hint("Ábrelo desde su carpeta.")
    }

    pub fn recents() -> Self {
        Self::new(
            ErrorCode::Storage,
            "La lista de proyectos recientes no está disponible.",
        )
        .with_hint("Inténtalo de nuevo. Tus proyectos no han cambiado.")
    }

    pub fn stale() -> Self {
        Self::new(
            ErrorCode::Stale,
            "Otro programa cambió esta página después de abrirla.",
        )
    }

    pub fn missing_page() -> Self {
        Self::new(
            ErrorCode::Missing,
            "Esa página no está disponible en el proyecto.",
        )
    }

    pub fn missing_element() -> Self {
        Self::new(ErrorCode::Missing, "Ese elemento ya no está en la página.")
    }

    pub fn rejected(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Rejected, message)
    }

    pub fn internal() -> Self {
        Self::new(
            ErrorCode::Internal,
            "Musubi no pudo completar la operación.",
        )
        .with_hint("Inténtalo de nuevo. Lo que ya estaba guardado no se pierde.")
    }

    pub fn busy() -> Self {
        Self::new(ErrorCode::Busy, "Otro programa está usando el proyecto.")
            .with_hint("Espera a que termine e inténtalo de nuevo.")
    }

    pub fn clipboard_busy() -> Self {
        Self::new(
            ErrorCode::Busy,
            "No se copió: otro programa está usando el portapapeles.",
        )
        .with_hint("Inténtalo de nuevo.")
    }

    pub fn clipboard() -> Self {
        Self::new(ErrorCode::Internal, "No se pudo copiar en el portapapeles.")
            .with_hint("Inténtalo de nuevo.")
    }
}

impl From<PipelineError> for CommandError {
    fn from(error: PipelineError) -> Self {
        match error {
            PipelineError::OpenProject(failure) => open_failure(failure),
            PipelineError::Store(error) | PipelineError::Element { error, .. } => error.into(),
            PipelineError::PageImage(failure) => page_image(failure),
            PipelineError::UnstableSnapshot => Self::busy(),
            PipelineError::Project { .. } => storage(),
            _ => Self::internal(),
        }
    }
}

impl From<StoreError> for CommandError {
    fn from(error: StoreError) -> Self {
        if let StoreError::Database { code } = error {
            tracing::warn!(sqlite = code, "falló la base del proyecto");
        }
        match error {
            StoreError::ScopeConflict { .. } | StoreError::HistoryConflict { .. } => Self::stale(),
            StoreError::LaterChange { .. } => {
                Self::rejected("No se puede deshacer ni rehacer: ese elemento cambió después.")
            }
            StoreError::Archived { .. } | StoreError::NotFound { .. } => Self::missing_element(),
            StoreError::InvalidReference(_)
            | StoreError::InvalidState(_)
            | StoreError::Constraint { .. }
            | StoreError::Edit(_) => Self::rejected("El proyecto no admite ese cambio."),
            StoreError::ProjectInUse => Self::busy(),
            // SQLITE_BUSY y SQLITE_LOCKED: el código primario es el byte bajo.
            StoreError::Database { code } if matches!(code & 0xff, 5 | 6) => Self::busy(),
            StoreError::Io { .. } | StoreError::Database { .. } => storage(),
            StoreError::MissingAsset | StoreError::CorruptAsset | StoreError::InvalidAsset => {
                Self::new(
                    ErrorCode::Storage,
                    "Falta o está dañada la imagen original de la página.",
                )
                .with_hint("Recupera una copia de la carpeta del proyecto.")
            }
            StoreError::AssetTooLarge { .. } => page_image(PageImageFailure::TooLarge),
            StoreError::Migration
            | StoreError::SchemaMismatch { .. }
            | StoreError::IntegrityCheckFailed
            | StoreError::CorruptRecord { .. }
            | StoreError::CorruptState(_)
            | StoreError::CorruptReference(_)
            | StoreError::UnsafePath => Self::new(ErrorCode::Storage, "El proyecto está dañado.")
                .with_hint("Recupera una copia de su carpeta."),
            _ => Self::internal(),
        }
    }
}

fn page_image(failure: PageImageFailure) -> CommandError {
    let (message, hint) = match failure {
        PageImageFailure::TooLarge => (
            "La imagen de la página es demasiado grande para mostrarla.",
            "No está dañada, pero supera el tamaño que admite Musubi.",
        ),
        PageImageFailure::NotPng | PageImageFailure::WrongSize => (
            "La imagen guardada no corresponde a la página.",
            "Recupera una copia de la carpeta del proyecto.",
        ),
    };
    CommandError::new(ErrorCode::Storage, message).with_hint(hint)
}

fn storage() -> CommandError {
    CommandError::new(
        ErrorCode::Storage,
        "No se pudo leer o escribir en la carpeta del proyecto.",
    )
    .with_hint(
        "Comprueba que el disco esté conectado, que tenga espacio y que puedas escribir en él.",
    )
}

fn open_failure(failure: OpenFailure) -> CommandError {
    let (message, hint) = match failure {
        OpenFailure::Missing => (
            "En esa carpeta no hay un proyecto de Musubi.",
            "Elige la carpeta que termina en .musubi, no la que la contiene.",
        ),
        OpenFailure::NotMusubi => (
            "Esa carpeta no es un proyecto de Musubi.",
            "Elige la carpeta que termina en .musubi, no la que la contiene.",
        ),
        OpenFailure::NewerVersion => (
            "El proyecto lo guardó una versión posterior de Musubi.",
            "Actualiza Musubi para abrirlo.",
        ),
        OpenFailure::Damaged => (
            "La base de datos del proyecto está dañada.",
            "Recupera una copia de su carpeta.",
        ),
        OpenFailure::InUse => (
            "Otro programa está usando el proyecto.",
            "Espera a que termine e inténtalo de nuevo.",
        ),
        OpenFailure::Unreadable { .. } => (
            "No se pudo leer el proyecto.",
            "Comprueba que puedas leer y escribir en su carpeta.",
        ),
        OpenFailure::OrphanedFiles => (
            "Falta la base de datos del proyecto, pero quedan sus archivos auxiliares.",
            "Recupera project.sqlite en la misma carpeta.",
        ),
    };
    CommandError::new(ErrorCode::Open, message).with_hint(hint)
}
