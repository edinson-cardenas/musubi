//! Errores que recibe la interfaz. Ninguno contiene rutas, nombres de archivo,
//! texto editorial ni detalles internos (§3.2). El único motivo ajeno es el de un
//! modelo que no se abre, que llega del pipeline sin rutas.

use musubi_pipeline::{
    IngestFailure, InstallFailure, ModelFailure, ModelFailureKind, OpenFailure, OptionsError,
    PageImageFailure, PipelineError, ProjectMismatch, StageKind, StoreError,
};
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
    /// La carpeta de imágenes elegida no sirve para esa importación.
    Import,
    /// El proyecto se creó, pero no se pudo abrir.
    Unopened,
    /// Un modelo no se puede usar, y volver a instalarlo no lo arregla.
    Model,
    /// Falta un modelo, está dañado o no se pudo instalar. Se puede intentar
    /// instalarlo.
    Install,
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

    /// Este error impidió abrir un proyecto recién creado. Lo que había que
    /// contar de su importación solo se puede decir aquí. `incomplete`: le
    /// faltan páginas.
    pub fn unopened(self, incomplete: bool, reused_series: bool) -> Self {
        let mut hint = format!("{} Ábrelo después con «Abrir un proyecto».", self.message);
        if incomplete {
            hint.push_str(" Le faltan páginas: complétalas en Páginas.");
        }
        if reused_series {
            hint.push_str(" Usa la serie que ya había junto a él con su mismo nombre.");
        }
        Self::new(
            ErrorCode::Unopened,
            "El proyecto está guardado, pero no se pudo abrir.",
        )
        .with_hint(hint)
    }

    pub fn taken() -> Self {
        Self::rejected("Ya hay un proyecto o una carpeta con ese nombre.")
            .with_hint("Usa otro nombre o guárdalo en otra carpeta.")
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

    pub fn storage() -> Self {
        Self::new(
            ErrorCode::Storage,
            "No se pudo leer o escribir en la carpeta del proyecto.",
        )
        .with_hint(
            "Comprueba que el disco esté conectado, que tenga espacio y que puedas escribir en él.",
        )
    }

    /// Otro programa cambió el proyecto mientras se detectaba.
    pub fn overtaken() -> Self {
        Self::new(
            ErrorCode::Stale,
            "Otro programa cambió el proyecto mientras se detectaba, y falta una parte.",
        )
        .with_hint("Vuelve a detectar.")
    }

    /// Lo detectado se guardó, pero no se puede enseñar.
    pub fn detected_but_unread(error: Self) -> Self {
        Self::new(
            error.code,
            "Lo detectado está guardado, pero no se pudo volver a leer el proyecto.",
        )
        .with_hint("Vuelve al Inicio y abre el proyecto otra vez.")
    }

    /// Por qué no se ejecutó una etapa que necesita su modelo.
    pub fn model(stage: StageKind, failure: Option<&ModelFailure>) -> Self {
        let undone = if stage == StageKind::Ocr {
            "No se leyó el texto de los globos."
        } else {
            "No se buscaron los globos."
        };
        let (cause, hint) = match failure.map(ModelFailure::kind) {
            Some(ModelFailureKind::NotInstalled) => (
                "Faltan los modelos.",
                "Instálalos y vuelve a detectar.".to_owned(),
            ),
            Some(ModelFailureKind::Damaged) => (
                "Un archivo de los modelos está dañado.",
                "Vuelve a instalarlos: solo se descarga lo que haga falta.".to_owned(),
            ),
            Some(ModelFailureKind::UnsupportedPlatform) => (
                "Los modelos no funcionan en este sistema.",
                "Puedes marcarlo a mano en Globos.".to_owned(),
            ),
            Some(ModelFailureKind::NotLocal) => (
                "Los modelos están en una red.",
                "Copia Musubi, con su carpeta models, a un disco de este equipo.".to_owned(),
            ),
            Some(ModelFailureKind::UnsupportedLanguage) => (
                "Musubi todavía no lee este idioma.",
                "Escríbelo en Globos.".to_owned(),
            ),
            // La causa no lleva rutas.
            Some(ModelFailureKind::Other) => (
                "No se pudieron abrir los modelos.",
                failure.map_or_else(String::new, |failure| format!("Motivo: {failure}.")),
            ),
            None => (
                "No se pudieron abrir los modelos.",
                "Reinicia Musubi y vuelve a detectar.".to_owned(),
            ),
        };
        let code = match failure.map(ModelFailure::kind) {
            Some(ModelFailureKind::NotInstalled | ModelFailureKind::Damaged) => ErrorCode::Install,
            _ => ErrorCode::Model,
        };
        Self::new(code, format!("{undone} {cause}")).with_hint(hint)
    }

    /// Por qué no se instalaron los modelos.
    pub fn install(failure: InstallFailure) -> Self {
        let (message, hint) = match failure {
            InstallFailure::Connection => (
                "No se pudieron descargar los modelos.",
                "Comprueba la conexión a internet y vuelve a instalarlos. Lo que ya se descargó \
                 entero se conserva.",
            ),
            InstallFailure::Space => (
                "No queda espacio para los modelos.",
                "Libera espacio en el disco donde está Musubi y vuelve a instalarlos.",
            ),
            InstallFailure::Mismatch => (
                "Lo descargado no es lo que Musubi esperaba, y no se instaló.",
                "Vuelve a instalarlos. Si se repite, puede que la red o un antivirus cambien las \
                 descargas.",
            ),
            InstallFailure::InUse => (
                "No se pudo sustituir una biblioteca que está en uso.",
                "Cierra Musubi, ábrelo otra vez e instala los modelos antes de detectar.",
            ),
            InstallFailure::Folder => (
                "No se pudo usar la carpeta de los modelos.",
                "Comprueba que la carpeta models de Musubi esté completa y que puedas escribir en \
                 ella.",
            ),
            InstallFailure::Cancelled => (
                "Se canceló la instalación de los modelos.",
                "Vuelve a instalarlos cuando quieras.",
            ),
        };
        Self::new(ErrorCode::Install, message).with_hint(hint)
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
            PipelineError::ProjectExists => Self::taken(),
            PipelineError::Store(error) | PipelineError::Element { error, .. } => error.into(),
            PipelineError::PageImage(failure) => page_image(failure),
            PipelineError::UnstableSnapshot => Self::busy(),
            PipelineError::Project { .. } => Self::storage(),
            PipelineError::Ingest(failure) => ingest_failure(&failure),
            PipelineError::Mismatch(mismatch) => project_mismatch(&mismatch),
            PipelineError::OpenSeries(failure) => series_failure(failure),
            PipelineError::NoPages | PipelineError::IncompleteImport { .. } => {
                Self::new(ErrorCode::Import, "Faltan páginas por importar.")
                    .with_hint("Completa la importación en Páginas.")
            }
            PipelineError::InvalidOptions(OptionsError::ProjectName) => {
                Self::rejected("Escribe un nombre para el proyecto.")
            }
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
            StoreError::Io { .. } | StoreError::Database { .. } => Self::storage(),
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

/// Por qué no sirve la carpeta de imágenes.
fn ingest_failure(failure: &IngestFailure) -> CommandError {
    let (message, hint) = match failure {
        IngestFailure::NoPages => (
            "En esa carpeta no hay páginas.".to_owned(),
            "Elige la carpeta que tiene dentro las imágenes PNG, JPG o WEBP del capítulo.",
        ),
        IngestFailure::UnsupportedImages { .. } => (
            format!("No se cambió nada: {failure}."),
            "Convierte esas imágenes a PNG, JPG o WEBP, sustituye los enlaces por copias o saca de \
             la carpeta lo que no sea una página.",
        ),
        IngestFailure::Page { page, .. } => (
            format!(
                "No se pudo comprobar la página {}, que ya está importada.",
                page.number
            ),
            "No se cambió nada. Comprueba que ningún programa tenga abierto su archivo y que \
             puedas leerlo.",
        ),
        // Desktop no importa PDF.
        IngestFailure::ReadInput | IngestFailure::Pdf(_) => (
            "No se pudo leer la carpeta de las páginas.".to_owned(),
            "Comprueba que exista, que su disco esté conectado y que puedas abrirla.",
        ),
    };
    CommandError::new(ErrorCode::Import, message).with_hint(hint)
}

/// Por qué una carpeta no puede completar el proyecto.
fn project_mismatch(mismatch: &ProjectMismatch) -> CommandError {
    let message = match mismatch {
        ProjectMismatch::PageCount { project, input } => {
            let pages = if *input == 1 { "página" } else { "páginas" };
            format!("La carpeta tiene {input} {pages} y el proyecto, {project}.")
        }
        ProjectMismatch::Page { page } => format!(
            "La página {} de la carpeta no es la que ya estaba importada.",
            page.number
        ),
        ProjectMismatch::SourceLanguage
        | ProjectMismatch::TargetLanguage
        | ProjectMismatch::Series => "El proyecto cambió mientras se importaba.".to_owned(),
    };
    CommandError::new(ErrorCode::Import, message).with_hint(
        "No se cambió nada. Elige la carpeta con la que se creó el proyecto. Puedes sustituir los \
         archivos de las páginas que faltan, pero no los demás.",
    )
}

/// La serie es un archivo que está junto al proyecto y se llama como él.
fn series_failure(failure: OpenFailure) -> CommandError {
    let (message, hint) = match failure {
        OpenFailure::InUse => (
            "Otro programa está usando la serie que hay con ese nombre.",
            "Espera a que termine e inténtalo de nuevo.",
        ),
        OpenFailure::NewerVersion => (
            "La serie que hay con ese nombre la guardó una versión posterior de Musubi.",
            "Actualiza Musubi o usa otro nombre.",
        ),
        OpenFailure::OrphanedFiles => (
            "Junto al proyecto quedan restos de otra serie con ese nombre.",
            "Usa otro nombre o guárdalo en otra carpeta.",
        ),
        OpenFailure::Missing
        | OpenFailure::NotMusubi
        | OpenFailure::Damaged
        | OpenFailure::Unreadable { .. } => (
            "La serie que hay con ese nombre no se puede usar.",
            "Usa otro nombre o guárdalo en otra carpeta.",
        ),
    };
    CommandError::new(ErrorCode::Open, message).with_hint(hint)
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
