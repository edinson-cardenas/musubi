//! Errores de la orquestación. Ninguno contiene rutas, texto editorial,
//! causas de E/S sin clasificar ni secretos (§3.2, §6.5).

use std::fmt;
use std::io::ErrorKind;

use musubi_domain::stages::ingest::{IngestError, PageFailure, PdfFailure};
use musubi_domain::{ElementRef, StageKind};
use musubi_store::StoreError;
use musubi_typeset::DraftError;

use crate::config::ConfigError;
use crate::editorial::ReviewBlock;
use crate::import::InputPage;
use crate::interval::MissingInputs;
use crate::stages::{StageError, stage_name};

/// Fallo de la entrada que detiene la importación. Los que afectan a una sola
/// página al importarla están en [`crate::ImportedProject::failed`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IngestFailure {
    /// No existe o no se puede leer.
    #[error("no se pudo leer la entrada")]
    ReadInput,
    #[error("la entrada no contiene páginas")]
    NoPages,
    #[error(transparent)]
    Pdf(PdfFailure),
    /// `formats` cuenta los archivos de formatos de imagen que no se admiten;
    /// `links`, los enlaces con nombre de imagen.
    #[error("la carpeta contiene imágenes que no se pueden importar: {}", unsupported_images(*formats, *links))]
    UnsupportedImages { formats: usize, links: usize },
    /// No se pudo comprobar si una página ya importada sigue siendo la misma.
    #[error("no se pudo comprobar la página {} de la entrada: {}", page.number, page.reason(*failure))]
    Page {
        page: InputPage,
        failure: PageFailure,
    },
}

/// Un error del origen completo.
impl From<IngestError> for PipelineError {
    fn from(error: IngestError) -> Self {
        Self::Ingest(match error {
            IngestError::Cancelled => return Self::Cancelled,
            IngestError::NoPages => IngestFailure::NoPages,
            // El fallo de una sola página se trata al cargarla.
            IngestError::UnreadableSource(_) | IngestError::Page { .. } => IngestFailure::ReadInput,
            IngestError::UnsupportedImages { formats, links } => {
                IngestFailure::UnsupportedImages { formats, links }
            }
            IngestError::Pdf(failure) => IngestFailure::Pdf(failure),
        })
    }
}

fn unsupported_images(formats: usize, links: usize) -> String {
    let count = |amount: usize, one: &str, many: &str| {
        (amount > 0).then(|| format!("{amount} {}", if amount == 1 { one } else { many }))
    };
    [
        count(
            formats,
            "archivo de un formato no admitido",
            "archivos de formatos no admitidos",
        ),
        count(links, "enlace", "enlaces"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" y ")
}

/// Categoría segura de un fallo al componer un borrador. `page` cuenta desde
/// 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExportFailure {
    #[error("el proyecto no tiene ninguna página")]
    EmptyDraft,
    #[error("la ruta de salida debe ser un archivo .pdf")]
    InvalidOutput,
    #[error("la carpeta de salida no existe")]
    MissingFolder,
    #[error("falta o está dañada la imagen original de la página {page}")]
    SourceUnavailable { page: usize },
    #[error("no se pudo decodificar la imagen de la página {page}")]
    DecodeImage { page: usize },
    #[error(
        "la página {page} es demasiado grande para el borrador; el proyecto la conserva sin cambios"
    )]
    PageTooLarge { page: usize },
    #[error("el tipo de color de la página {page} no es compatible con el borrador")]
    UnsupportedImage { page: usize },
    #[error("las imágenes del capítulo superan el tamaño admitido para un borrador")]
    DocumentTooLarge,
    #[error("una etiqueta de la página {page} tiene coordenadas fuera de la imagen")]
    InvalidLabel { page: usize },
    #[error("una etiqueta de la página {page} contiene caracteres no admitidos")]
    UnsupportedText { page: usize },
    #[error("no se pudo componer el PDF borrador")]
    BuildPdf,
    #[error("no se pudo guardar el PDF borrador")]
    SavePdf,
}

impl From<DraftError> for ExportFailure {
    fn from(error: DraftError) -> Self {
        match error {
            DraftError::EmptyDraft => Self::EmptyDraft,
            DraftError::InvalidOutput(_) => Self::InvalidOutput,
            DraftError::DecodeImage { page, .. } => Self::DecodeImage { page },
            DraftError::PageTooLarge { page } => Self::PageTooLarge { page },
            DraftError::UnsupportedImage { page } => Self::UnsupportedImage { page },
            DraftError::DocumentTooLarge => Self::DocumentTooLarge,
            DraftError::InvalidLabelPosition { page, .. } => Self::InvalidLabel { page },
            DraftError::UnsupportedText { page, .. } => Self::UnsupportedText { page },
            DraftError::BuildPdf(_) => Self::BuildPdf,
            DraftError::SavePdf { .. } => Self::SavePdf,
        }
    }
}

/// Motivo por el que no se puede mostrar la imagen original de una página.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PageImageFailure {
    #[error("supera el tamaño admitido")]
    TooLarge,
    #[error("no es un PNG o su cabecera está dañada")]
    NotPng,
    #[error("sus dimensiones no son las de la página")]
    WrongSize,
}

/// Motivo por el que no se puede guardar un parche del editor o rellenar una zona.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PatchFailure {
    #[error("no marca ningún píxel de la página")]
    EmptyZone,
    /// Una onomatopeya, un texto suelto, texto de fondo, una región `Ignore` o una que
    /// podría serlo (§6.4).
    #[error("toda la zona está protegida")]
    ProtectedZone,
    #[error("la zona es demasiado grande para rellenarla de una vez")]
    ZoneTooLarge,
    /// No es un PNG de 1 bit del tamaño que cubre, o se sale de la página.
    #[error("la máscara no corresponde a la página")]
    InvalidMask,
    /// No es un PNG de 8 bits del tamaño de la máscara y en gris o RGB, como la página.
    #[error("la pintura no corresponde a la página")]
    InvalidPaint,
    #[error("no se pudo rellenar la zona: {0}")]
    Stage(#[from] StageError),
}

/// Motivo por el que no se puede abrir un proyecto o una serie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OpenFailure {
    #[error("no existe")]
    Missing,
    #[error("no es de Musubi")]
    NotMusubi,
    #[error("lo guardó una versión posterior de Musubi")]
    NewerVersion,
    #[error("la base de datos está dañada")]
    Damaged,
    #[error("otro proceso lo está usando")]
    InUse,
    #[error("no se pudo leer ({kind:?})")]
    Unreadable { kind: ErrorKind },
    /// No existe, pero queda un `-wal`, `-shm` o `-journal` con su nombre.
    /// SQLite lo aplicaría a una base nueva, así que no se crea.
    #[error("no existe, pero quedan archivos auxiliares de otra base con el mismo nombre")]
    OrphanedFiles,
}

/// Diferencia entre un proyecto existente y lo que se pide importar en él.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectMismatch {
    #[error("el idioma de origen es otro")]
    SourceLanguage,
    #[error("la variante de destino es otra")]
    TargetLanguage,
    #[error("pertenece a otra serie")]
    Series,
    #[error("tiene {project} {} y la entrada, {input}", if *project == 1 { "página" } else { "páginas" })]
    PageCount { project: usize, input: usize },
    #[error("la página {} no es la misma", page.number)]
    Page { page: InputPage },
}

/// Opciones que no se pueden cumplir. Se rechazan antes de escribir nada.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OptionsError {
    #[error("el modo local no admite autorización remota")]
    AuthorizedLocalRun,
    #[error("la primera etapa ({}) va después de la última ({})", stage_name(*from), stage_name(*until))]
    InvertedInterval { from: StageKind, until: StageKind },
    #[error("la etapa {} no está disponible en esta versión", stage_name(*stage))]
    UnavailableStage { stage: StageKind },
    #[error("la exportación final todavía no está disponible como etapa")]
    ExportStage,
    #[error("la etapa {} es remota y la ejecución es local", stage_name(*stage))]
    RemoteStageInLocalRun { stage: StageKind },
    #[error("la etapa {} es remota y no hay autorización para enviarla", stage_name(*stage))]
    UnauthorizedStage { stage: StageKind },
    #[error("la ruta del proyecto debe terminar en el nombre de una carpeta")]
    ProjectName,
    #[error("la serie no puede estar dentro del proyecto")]
    SeriesInsideProject,
    /// Quedan páginas por importar, todas si el proyecto es nuevo, y no pueden
    /// tener detección.
    #[error(
        "no se puede empezar en {}: quedan páginas por importar y les falta el resultado de {}",
        stage_name(*from),
        stage_name(StageKind::Detect)
    )]
    DetectionRequired { from: StageKind },
}

/// Error de la orquestación. Su `Debug` solo muestra el nombre de la variante.
#[derive(thiserror::Error)]
pub enum PipelineError {
    #[error("no se pudieron importar las páginas: {0}")]
    Ingest(#[from] IngestFailure),
    #[error("no se pudo preparar una carpeta del proyecto o de la serie ({kind:?})")]
    Project { kind: ErrorKind },
    #[error("no se pudo abrir el proyecto: {0}")]
    OpenProject(OpenFailure),
    #[error("no se pudo abrir la serie: {0}")]
    OpenSeries(OpenFailure),
    /// Se pidió uno nuevo con [`crate::Orchestrator::create_project`].
    #[error("ya existe un proyecto en esa carpeta")]
    ProjectExists,
    #[error("el proyecto ya existe y no coincide con lo que se quiere importar: {0}")]
    Mismatch(#[from] ProjectMismatch),
    #[error("el proyecto no tiene páginas: su importación no terminó")]
    NoPages,
    /// El capítulo no se procesa ni se exporta hasta tener todas sus páginas
    /// (§6.3).
    #[error("la importación no terminó: {}", missing_pages(*missing, *pages))]
    IncompleteImport { missing: usize, pages: usize },
    #[error("no existe la página {page}: {}", page_range(*pages))]
    UnknownPage { page: u32, pages: usize },
    #[error("{0}")]
    MissingInputs(MissingInputs),
    #[error("la operación se canceló")]
    Cancelled,
    #[error("no se pudo exportar el borrador: {0}")]
    Export(ExportFailure),
    #[error("no se puede mostrar la imagen de la página: {0}")]
    PageImage(#[from] PageImageFailure),
    #[error("no se puede aplicar el parche: {0}")]
    Patch(PatchFailure),
    #[error("falló el almacén del proyecto: {0}")]
    Store(#[from] StoreError),
    #[error("configuración del pipeline no válida: {0}")]
    Config(#[from] ConfigError),
    #[error("la tarea bloqueante del pipeline no pudo completarse")]
    BackgroundTask,
    #[error("opciones de ejecución no válidas: {0}")]
    InvalidOptions(#[from] OptionsError),
    #[error("no se pudo leer una instantánea coherente del capítulo")]
    UnstableSnapshot,
    /// No hay una revisión vigente que aprobar.
    #[error("no se puede revisar {element}: {block}")]
    Review {
        element: ElementRef,
        block: ReviewBlock,
    },
    /// El almacén rechazó un comando por el estado de `element`.
    #[error("no se puede editar {element}: {error}")]
    Element {
        element: ElementRef,
        error: StoreError,
    },
}

fn missing_pages(missing: usize, pages: usize) -> String {
    format!(
        "{} {missing} de {pages} {}",
        if missing == 1 { "falta" } else { "faltan" },
        if pages == 1 { "página" } else { "páginas" }
    )
}

fn page_range(pages: usize) -> String {
    match pages {
        0 => "el proyecto no tiene páginas".to_owned(),
        1 => "el proyecto solo tiene la página 1".to_owned(),
        _ => format!("el proyecto tiene las páginas 1 a {pages}"),
    }
}

impl From<DraftError> for PipelineError {
    fn from(error: DraftError) -> Self {
        Self::Export(ExportFailure::from(error))
    }
}

impl From<PatchFailure> for PipelineError {
    fn from(failure: PatchFailure) -> Self {
        match failure {
            PatchFailure::Stage(StageError::Interrupted) => Self::Cancelled,
            failure => Self::Patch(failure),
        }
    }
}

impl From<std::io::Error> for PipelineError {
    fn from(error: std::io::Error) -> Self {
        Self::Project { kind: error.kind() }
    }
}

impl fmt::Debug for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ingest(_) => "PipelineError::Ingest",
            Self::Project { .. } => "PipelineError::Project",
            Self::OpenProject(_) => "PipelineError::OpenProject",
            Self::OpenSeries(_) => "PipelineError::OpenSeries",
            Self::ProjectExists => "PipelineError::ProjectExists",
            Self::Mismatch(_) => "PipelineError::Mismatch",
            Self::NoPages => "PipelineError::NoPages",
            Self::IncompleteImport { .. } => "PipelineError::IncompleteImport",
            Self::UnknownPage { .. } => "PipelineError::UnknownPage",
            Self::MissingInputs(_) => "PipelineError::MissingInputs",
            Self::Cancelled => "PipelineError::Cancelled",
            Self::Export(_) => "PipelineError::Export",
            Self::PageImage(_) => "PipelineError::PageImage",
            Self::Patch(_) => "PipelineError::Patch",
            Self::Store(_) => "PipelineError::Store",
            Self::Config(_) => "PipelineError::Config",
            Self::BackgroundTask => "PipelineError::BackgroundTask",
            Self::InvalidOptions(_) => "PipelineError::InvalidOptions",
            Self::UnstableSnapshot => "PipelineError::UnstableSnapshot",
            Self::Review { .. } => "PipelineError::Review",
            Self::Element { .. } => "PipelineError::Element",
        })
    }
}
