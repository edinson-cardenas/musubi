//! Dominio de Musubi: tipos del modelo de datos, reglas puras de edición,
//! revisión, reconciliación y orden, y contratos de las etapas (§4, §6.1).
//!
//! El crate no hace E/S ni depende de otros crates de Musubi (§3.1). No lee
//! relojes ni fuentes de aleatoriedad: los ULID nuevos se obtienen de un
//! [`IdGenerator`] inyectado y las huellas llegan ya calculadas.
//!
//! Los campos editoriales de regiones, viñetas, notas y páginas son privados
//! y solo cambian mediante propuestas de etapa o acciones del editor (§4.4).
//!
//! **Reservado al almacén.** `into_parts`, los `from_persisted` y los tipos
//! `*Parts` y `Persisted*`, así como sustituir directamente los campos
//! públicos de [`PageContent`] y [`ChapterContent`], existen para que el
//! almacén reconstruya y guarde el estado. No son caminos de edición: ni las
//! etapas ni Desktop deben usarlos para cambiar valores, y el resto de crates
//! debe hacerlo con propuestas y acciones editoriales. El dominio no puede
//! impedirlo por tipos, así que S1.4 debe probar que la confirmación de una
//! unidad comprueba los permisos de escritura de §5 antes de persistir.
//!
//! **Pruebas de propiedades.** Usan `proptest`. Un fallo guarda su semilla y
//! esos casos se vuelven a ejecutar antes que los nuevos; los archivos se
//! versionan. Las pruebas unitarias de `src/<módulo>.rs` la guardan en
//! `proptest-regressions/<módulo>.txt` (ruta por defecto de `proptest`). Las
//! de `tests/<archivo>.rs` fijan la ruta
//! `proptest-regressions/tests/<archivo>.txt` con `common::proptest_config`:
//! sin ella `proptest` escribiría `tests/<archivo>.proptest-regressions`. Para
//! repetir una ejecución concreta se fija `PROPTEST_RNG_SEED=<semilla>` y se
//! ejecuta la prueba con `cargo test -p musubi-domain <nombre>`.
#![forbid(unsafe_code)]

pub mod asset;
pub mod fingerprint;
pub mod geometry;
pub mod history;
pub mod id;
pub mod image;
pub mod issue;
pub mod language;
pub mod note;
pub mod order;
pub mod page;
pub mod patch;
pub mod progress;
pub mod project;
pub mod reconcile;
pub mod region;
pub mod review;
pub mod stages;
pub mod style;
pub mod text;
pub mod tracked;
pub mod validation;

pub use asset::{AssetRef, AssetRole, MaskExtent, MaskQuality, MaskRef};
pub use fingerprint::{Fingerprint, FingerprintParseError};
pub use geometry::{
    GeometryError, PageDimensions, PhysicalPoint, PhysicalSize, PixelPoint, PixelRect, PixelSize,
    Point, Polygon, Rect, RegionGeometry, WorkSize,
};
pub use history::{EditorialField, FieldConflict};
#[cfg(any(test, feature = "test-util"))]
pub use id::SequentialIdGenerator;
pub use id::{
    ChapterId, CharacterId, IdGenerator, IdParseError, NoteId, PageId, PanelId, PatchId, RawUlid,
    RegionId, SeriesId,
};
pub use image::{BufferError, ImageView, MaskBitmap, OwnedImage, PixelFormat};
pub use issue::{Issue, LlmFlag};
pub use language::{SourceLanguage, TargetLanguage};
pub use note::{CulturalNote, CulturalNoteParts, NoteAnchor, NoteDestination, NoteDisposition};
pub use page::{
    NoteBandPosition, Page, PageContent, PageParts, Panel, PanelParts, ResolutionOrigin,
};
pub use patch::{CleanPatch, PatchAction, PatchApplicability};
pub use progress::{RegionUnits, Stage, StageKind, UnitResult, UnitScope, UnitState, UnitStatus};
pub use project::{Chapter, ChapterContent, Series};
pub use reconcile::{
    CONTAINMENT_THRESHOLD, ConflictReason, ConflictResolution, DetectionOutcome, ExistingOutcome,
    IOU_THRESHOLD, Intervention, PageNote, PanelChanges, PanelConflictRecord, PanelDetection,
    PanelPlan, PendingProposal, PlannedDetection, ReconcileError, ReconciliationConflict,
    ReconciliationPlan, RegionChanges, RegionConflictRecord, RegionDetection, RegionPlan,
    note_has_intervention, panel_absorbs, panel_intervention, reconcile_panels, reconcile_regions,
    region_absorbs, region_intervention, restore_conflicts,
};
pub use region::{BackgroundTreatment, RegionKind, Register, TextRegion, TextRegionParts};
pub use review::{Review, ReviewError, ReviewStatus};
pub use style::{
    ChapterStyle, LinguisticGuide, NOTE_PREFIX, NoteTextError, StyleGuide, StyleGuideError,
};
pub use text::EditorialText;
pub use tracked::{
    AutomaticProvenance, Confidence, EditError, FieldEditor, FieldState, Freshness,
    InvalidConfidence, OptionalField, PersistedField, PersistedTracked, Proposal, ProposalOutcome,
    Provenance, RequiredFieldEditor, StateError, Tracked,
};
pub use validation::{ElementRef, ReferenceError};
