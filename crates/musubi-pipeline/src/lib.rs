//! Orquestación compartida por la CLI y Desktop (§3.1–§3.2, §5, §6.7).
//!
//! La CLI usa [`Orchestrator::run_blocking`]; Desktop usa
//! [`Orchestrator::run_async`], que ejecuta exactamente la misma orquestación
//! dentro de `tokio::task::spawn_blocking` para que SQLite, los archivos y las
//! etapas de CPU nunca corran en un trabajador asíncrono. Ambas entradas
//! comparten configuración, planificación de unidades, huellas canónicas,
//! cancelación, reanudación, progreso y confirmación.
//!
//! El recorrido sintético de S0.3 sigue disponible mediante [`run_draft`] y
//! [`DraftLabel`].
//!
//! **Alcance de S1.4.** `Ingest` no se planifica todavía: la ingesta real
//! llega en S2.1 y no hay unidades `Ingest` en [`compute_plan`]. `Export`
//! conserva huella y plan, pero la ejecución bloqueante difiere su despacho
//! (`UnitOutcome::DeferredExport`) hasta que S6.6 valide la instantánea
//! aprobada y la confirmación de páginas sin rotulación.
//!
//! **Edición y aprobación (S1.5).** [`editorial`] aplica los comandos del
//! editor, el historial y las aprobaciones.
#![forbid(unsafe_code)]

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use musubi_domain::ElementRef;
use musubi_ingest::{IngestError, read_png_folder};
use musubi_store::StoreError;
use musubi_typeset::{DraftError, DraftPage, write_draft};
use thiserror::Error;

pub mod authorization;
pub mod cancel;
mod canonical;
pub mod config;
pub mod editorial;
pub mod fingerprint;
pub mod orchestrator;
pub mod progress;
pub mod report;
mod run;
pub mod stages;
pub mod unit;
mod view;

pub use authorization::AuthorizationHandle;
pub use cancel::CancellationToken;
pub use config::{
    ConcurrencyLimits, ConfigError, FontSpec, PipelineConfig, StageSettings, StageVersion,
    TypographyConfig,
};
pub use editorial::{
    EditOutcome, EditedMask, EditorialCommand, EffectiveReview, FieldEdit, NoteEdit, NoteReply,
    OptionalFieldEdit, PageEdit, RegionEdit, ReviewAction, ReviewBlock, ReviewState, ReviewTarget,
    SceneFingerprints, SceneOutput, SceneReader, StaleField, TranslationContext, TranslationReply,
    decision_inputs, stale_fields,
};
pub use fingerprint::compute_plan;
pub use musubi_domain::reconcile::ConflictResolution;
pub use musubi_domain::{StageKind, UnitScope, UnitState, UnitStatus};
pub use musubi_typeset::DraftLabel;
pub use orchestrator::{Orchestrator, RunOptions, plan_project};
pub use progress::{CallbackProgress, ProgressEvent, ProgressSink, UnitProgress};
pub use report::{RunReport, UnitOutcome, UnitReport};
pub use stages::{
    DependencyResult, NoopOutcome, ProducedAsset, StageDriver, StageError, StageInput,
    StageOutcome, StageRegistry,
};
pub use unit::{PlanState, PlannedUnit, UnitKey, UnitPlan, UnitStates};

/// Categoría segura de un fallo de ingesta. No contiene rutas ni causas de
/// E/S crudas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum IngestFailure {
    #[error("no se pudo listar la carpeta de entrada")]
    ReadFolder,
    #[error("no se pudo leer una entrada de la carpeta")]
    ReadEntry,
    #[error("no se pudo comprobar el tipo de un archivo")]
    ReadFileType,
    #[error("la carpeta no contiene páginas PNG")]
    NoPngPages,
}

impl From<IngestError> for IngestFailure {
    fn from(error: IngestError) -> Self {
        match error {
            IngestError::ReadFolder { .. } => Self::ReadFolder,
            IngestError::ReadEntry { .. } => Self::ReadEntry,
            IngestError::ReadFileType { .. } => Self::ReadFileType,
            IngestError::NoPngPages { .. } => Self::NoPngPages,
        }
    }
}

/// Categoría segura de un fallo de exportación de borrador. No contiene
/// rutas, errores de E/S ni detalles de PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExportFailure {
    #[error("el borrador requiere al menos una página")]
    EmptyDraft,
    #[error("ruta de salida no válida")]
    InvalidOutput,
    #[error("no se pudo leer una imagen del borrador")]
    ReadImage,
    #[error("no se pudo decodificar una imagen del borrador")]
    DecodeImage,
    #[error("una imagen supera el tamaño admitido")]
    PageTooLarge,
    #[error("el tipo de color de una imagen no es compatible")]
    UnsupportedImage,
    #[error("el documento supera el tamaño admitido")]
    DocumentTooLarge,
    #[error("una etiqueta tiene coordenadas fuera de la imagen")]
    InvalidLabel,
    #[error("una etiqueta contiene caracteres no admitidos")]
    UnsupportedText,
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
            DraftError::ReadImage { .. } => Self::ReadImage,
            DraftError::DecodeImage { .. } => Self::DecodeImage,
            DraftError::PageTooLarge(_) => Self::PageTooLarge,
            DraftError::UnsupportedImage(_) => Self::UnsupportedImage,
            DraftError::DocumentTooLarge => Self::DocumentTooLarge,
            DraftError::InvalidLabelPosition { .. } => Self::InvalidLabel,
            DraftError::UnsupportedText { .. } => Self::UnsupportedText,
            DraftError::BuildPdf(_) => Self::BuildPdf,
            DraftError::SavePdf { .. } => Self::SavePdf,
        }
    }
}

/// Error de la orquestación y del recorrido sintético. Su `Debug` solo
/// muestra el nombre de la variante y su `Display`/`source()` usan
/// categorías seguras: nunca rutas, texto editorial ni secretos.
#[derive(Error)]
pub enum PipelineError {
    #[error("No se pudieron reunir las páginas PNG: {0}")]
    Ingest(IngestFailure),
    #[error("No se pudo preparar el directorio del proyecto ({kind:?})")]
    Project { kind: std::io::ErrorKind },
    #[error("No se pudo exportar el borrador: {0}")]
    Export(ExportFailure),
    #[error("falló el almacén del proyecto: {0}")]
    Store(#[from] StoreError),
    #[error("configuración del pipeline no válida: {0}")]
    Config(#[from] ConfigError),
    #[error("la tarea bloqueante del pipeline no pudo completarse")]
    BackgroundTask,
    #[error("opciones de ejecución no válidas: {0}")]
    InvalidOptions(&'static str),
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

impl From<IngestError> for PipelineError {
    fn from(error: IngestError) -> Self {
        Self::Ingest(IngestFailure::from(error))
    }
}

impl From<DraftError> for PipelineError {
    fn from(error: DraftError) -> Self {
        Self::Export(ExportFailure::from(error))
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
            Self::Export(_) => "PipelineError::Export",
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

/// Organiza el recorrido local de S0.3. El proyecto todavía solo contiene un
/// directorio. La persistencia y reanudación comienzan en S1.
pub fn run_draft(
    project: &Path,
    input: &Path,
    output: &Path,
    mut labels_for_page: impl FnMut(&Path) -> Vec<DraftLabel>,
) -> Result<PathBuf, PipelineError> {
    let images = read_png_folder(input)?;
    fs::create_dir_all(project).map_err(PipelineError::from)?;

    let pages: Vec<_> = images
        .into_iter()
        .map(|image_path| DraftPage {
            labels: labels_for_page(&image_path),
            image_path,
        })
        .collect();

    Ok(write_draft(&pages, output)?)
}
