//! Orquestación compartida por la CLI y Desktop (§3.1–§3.2, §5, §6.7).
//!
//! La CLI usa [`Orchestrator::run_blocking`]; Desktop usa
//! [`Orchestrator::run_async`], que ejecuta exactamente la misma orquestación
//! dentro de `tokio::task::spawn_blocking` para que SQLite, los archivos y las
//! etapas de CPU nunca corran en un trabajador asíncrono. Ambas entradas
//! comparten configuración, planificación de unidades, huellas canónicas,
//! cancelación, reanudación, progreso y confirmación.
//!
//! **Proyectos.** [`Orchestrator::import_project`] crea un proyecto desde una
//! carpeta de imágenes o reanuda el que ya existe, [`resume_project`] reabre uno
//! con todas sus páginas y [`open_project`] abre cualquiera para consultarlo con
//! [`Orchestrator::summary`]. [`export_draft`] compone un borrador con las
//! páginas del proyecto. Todas estas funciones bloquean mientras leen SQLite y
//! los archivos: Desktop debe llamarlas en `spawn_blocking`.
//!
//! **Etapas sin despacho.** La importación escribe las unidades `Ingest`, una
//! por página, y [`compute_plan`] no las incluye. `Export` conserva huella y
//! plan, pero la ejecución difiere su despacho (`UnitOutcome::DeferredExport`)
//! hasta que S6.4 valide la instantánea aprobada y la confirmación de páginas
//! sin rotulación.
//!
//! **Edición y aprobación (S1.5).** [`editorial`] aplica los comandos del
//! editor, el historial y las aprobaciones.
#![forbid(unsafe_code)]

pub mod authorization;
mod bubble_seg;
pub mod cancel;
mod canonical;
mod classify;
mod clean;
pub mod config;
mod detect;
mod detections;
mod draft;
pub mod editorial;
mod effective_classification;
mod error;
pub mod fingerprint;
mod images;
mod import;
mod install;
mod interval;
mod issues;
mod location;
mod mask;
mod measure;
mod models;
mod ocr;
pub mod orchestrator;
mod page_image;
mod panels_order;
mod patches;
pub mod progress;
mod region_input;
mod region_mask;
pub mod report;
mod run;
pub mod stages;
mod summary;
pub mod unit;
mod view;

pub use authorization::AuthorizationHandle;
pub use bubble_seg::BubbleSegStage;
pub use cancel::CancellationToken;
pub use classify::ClassifyStage;
pub use clean::CleanStage;
pub use config::{
    ConcurrencyLimits, ConfigError, FontSpec, PipelineConfig, StageSettings, StageVersion,
    TypographyConfig,
};
pub use detect::DetectStage;
pub use detections::{DetectionsError, MAX_DETECTIONS, MAX_DETECTIONS_BYTES, PageDetections};
pub use draft::{check_draft_output, draft_output_path, export_draft};
pub use editorial::{
    EditOutcome, EditedMask, EditedPatch, EditorialCommand, EffectiveReview, FieldEdit, NoteEdit,
    NoteReply, OptionalFieldEdit, PageEdit, RegionEdit, ReviewAction, ReviewBlock, ReviewState,
    ReviewTarget, SceneFingerprints, SceneOutput, SceneReader, StaleField, TranslationContext,
    TranslationReply, decision_inputs, stale_fields,
};
pub use effective_classification::EffectiveClassificationStage;
pub use error::{
    ExportFailure, IngestFailure, OpenFailure, OptionsError, PageImageFailure, PatchFailure,
    PipelineError, ProjectMismatch,
};
pub use fingerprint::compute_plan;
pub use images::WorkImageFailure;
pub use import::{
    FailedPage, ImportOutcome, ImportProgress, ImportRequest, ImportedProject, InputPage,
    NoticedPage, default_series_path, open_project, project_languages, resume_project,
};
pub use install::{
    Download, InstallError, InstallEvent, InstallFailure, MissingModel, ModelState, https_source,
};
pub use interval::{MissingInputs, MissingStage};
pub use location::{Location, Locations, is_device_path};
pub use mask::{BalloonMask, MaskError, MaskStats, TextMask, validate_mask_png};
pub use measure::{AnnotatedBoxes, MeasuredPage, PageBackground, measured_pages, read_region_mask};
pub use models::{ModelFailure, ModelFailureKind, ModelFiles, ModelFolder, OcrFiles};
pub use musubi_typeset::DraftLabel;
pub use musubi_vision::detector::DetectionSettings;
pub use musubi_vision::{InpaintSettings, MangaOcrFiles, PaddleOcrFiles};
pub use ocr::OcrStage;
pub use orchestrator::{Orchestrator, RunOptions, plan_project};
pub use page_image::{locate_page_image, read_page_image};
pub use panels_order::PanelsOrderStage;
pub use patches::FillOutcome;
pub use progress::{CallbackProgress, ProgressEvent, ProgressSink, UnitProgress};
pub use report::{RunReport, UnitOutcome, UnitReport};
pub use stages::{
    DependencyResult, NoopOutcome, ProducedAsset, StageDriver, StageError, StageInput,
    StageOutcome, StageRegistry, stage_from_name, stage_name, stage_names,
};
pub use summary::{AssetIssue, Overview, PageSummary, ProjectSummary, QueueItem, QueueTarget};
pub use unit::{PlanState, PlannedUnit, UnitKey, UnitPlan, UnitStates};

/// Tipos del dominio, la ingesta y el almacén que forman parte de esta API: los
/// que reciben y devuelven los ejecutores de etapa, la importación, los comandos
/// y los resúmenes.
/// Así la CLI y Desktop no dependen del dominio (§3.1).
pub use musubi_domain::reconcile::{ConflictResolution, PanelDetection, RegionDetection};
pub use musubi_domain::stages::ingest::{
    IngestError, IngestRequest, IngestSource, IngestedPage, Ingestor, NormalizedImage,
    OpenedSource, PageFailure, PageNotices, PdfExtraction, PdfFailure, PdfPageInfo, ProfileOutcome,
    SourceLocator, SourcePage, UnsupportedVariant,
};
pub use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, DetectInput, DetectOutput, Detection, DetectionClass,
    Detector, InpaintInput, InpaintOutput, Inpainter, InvalidVisionInput, MaskProposal, OcrEngine,
    OcrInput, OcrOutput, PanelDetector, RegionClassifier, TextMaskInput, VisionError,
};
pub use musubi_domain::{
    AssetRole, AutomaticProvenance, BackgroundTreatment, ChapterId, Confidence, CulturalNote,
    EditorialText, ElementRef, FieldState, Fingerprint, Issue, LlmFlag, MaskBitmap, MaskExtent,
    MaskQuality, MaskRef, NoteAnchor, NoteDisposition, NoteId, PageContent, PageDimensions, PageId,
    PanelId, PatchId, PhysicalSize, PixelPoint, PixelRect, PixelSize, Point, Polygon, Proposal,
    Rect, RegionGeometry, RegionId, RegionKind, ResolutionOrigin, SourceLanguage, StageKind,
    TargetLanguage, TextRegion, Tracked, UnitResult, UnitScope, UnitState, UnitStatus,
};
pub use musubi_ingest::{LocalIngestor, PDFIUM_SHA256};
pub use musubi_store::{
    AssetKey, AssetProblemKind, ChapterWriter, CheckDepth, ImportSlot, ImportState, Project,
    PublishedAsset, StoreError, SystemIdGenerator, sha256,
};
