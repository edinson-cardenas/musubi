//! Datos sintéticos y dobles de etapa compartidos por las pruebas de
//! integración del pipeline. Cada prueba crea un proyecto real en un
//! directorio temporal, sin red ni servicios externos.

// Cada binario de pruebas usa solo una parte de este módulo.
#![allow(dead_code, unused_imports)]

pub mod chain;
pub mod pdf;
pub mod scene;

pub use std::collections::{BTreeMap, BTreeSet};
pub use std::num::NonZeroU32;
pub use std::path::{Path, PathBuf};
pub use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
pub use std::sync::{Arc, Condvar, Mutex};
pub use std::time::{Duration, Instant};

pub use musubi_domain::stages::AdapterFailure;
pub use musubi_domain::stages::translation::{Modalities, ProviderTarget, RemoteAuthorization};
pub use musubi_domain::style::NotePolicy;
pub use musubi_domain::{
    AssetRef, AssetRole, AutomaticProvenance, BackgroundTreatment, Chapter, ChapterContent,
    ChapterId, ChapterStyle, CleanPatch, Confidence, CulturalNote, EditorialField, EditorialText,
    ElementRef, Fingerprint, MaskExtent, MaskQuality, MaskRef, NoteAnchor, NoteBandPosition,
    NoteDestination, NoteDisposition, NoteId, Page, PageContent, PageDimensions, PageId, Panel,
    PanelId, PatchAction, PatchId, PhysicalSize, PixelSize, Point, Proposal, Rect, RegionGeometry,
    RegionId, RegionKind, ResolutionOrigin, ReviewStatus, SequentialIdGenerator, Series, SeriesId,
    SourceLanguage, StageKind, StyleGuide, TargetLanguage, TextRegion, Tracked, UnitResult,
    UnitScope, UnitState, UnitStatus,
};
pub use musubi_pipeline::{
    AuthorizationHandle, CallbackProgress, CancellationToken, ConcurrencyLimits, ConfigError,
    ExportFailure, FontSpec, ImportOutcome, ImportRequest, IngestFailure, MissingInputs,
    MissingStage, NoopOutcome, OptionsError, Orchestrator, PipelineConfig, PipelineError,
    PlanState, ProducedAsset, ProgressEvent, ProgressSink, RunOptions, RunReport, StageDriver,
    StageError, StageInput, StageOutcome, StageSettings, StageVersion, TypographyConfig, UnitKey,
    UnitOutcome, UnitPlan, UnitProgress, decision_inputs, plan_project,
};
pub use musubi_pipeline::{MangaOcrFiles, ModelFiles, OcrFiles, PaddleOcrFiles};
pub use musubi_store::{
    AssetKey, AssetReport, ChapterWriter, CommandKind, Precondition, Project, ProjectRevision,
    PublishedAsset, RevisionScope, Revisions, SeriesStore, SeriesWriter, StoreError, StoredUnit,
};

/// Versión de la máscara de texto que no es la del programa.
pub const OTHER_TEXT_MASK: &str = "otra";

/// Unidades que no son de la importación. Cada página tiene además la suya.
pub fn stage_units(project: &Project) -> Vec<StoredUnit> {
    let mut units = project.unit_states().unwrap();
    units.retain(|unit| unit.state.stage != StageKind::Ingest);
    units
}

/// Píxeles en gris de la imagen de origen de una página.
pub fn pixels(project: &Project, page: &Page) -> Vec<u8> {
    let bytes = project.read_asset(page.source()).unwrap();
    let image = image::load_from_memory(&bytes).unwrap();
    assert_eq!(image.color(), image::ColorType::L8);
    image.into_bytes()
}

/// Importa con la configuración por defecto.
pub fn import_project(
    request: &ImportRequest,
    cancel: &CancellationToken,
) -> Result<musubi_pipeline::ImportedProject, PipelineError> {
    Orchestrator::new(PipelineConfig::default()).import_project(request, cancel, || {})
}

// ---------------------------------------------------------------------------
// Modelos

pub const LIBRARY: &str = "onnxruntime.dll";
/// Archivos de cada lector, con su nombre en el manifiesto.
pub const JAPANESE_FILES: [&str; 4] = [
    "manga-ocr-encoder",
    "manga-ocr-cross-kv",
    "manga-ocr-decoder-step",
    "manga-ocr-vocabulary",
];
pub const ENGLISH_FILES: [&str; 3] = [
    "paddle-ocr-line-detector",
    "paddle-ocr-recognizer",
    "paddle-ocr-recognizer-config",
];

/// Archivos de los modelos en una carpeta, estén o no.
pub fn model_files(folder: &Path) -> ModelFiles {
    let [encoder, cross_kv, decoder_step, vocabulary] =
        JAPANESE_FILES.map(|name| folder.join(name));
    let [line_detector, recognizer, characters] = ENGLISH_FILES.map(|name| folder.join(name));
    ModelFiles {
        library: folder.join(LIBRARY),
        detector: folder.join("comic-detector"),
        inpainter: folder.join("lama-manga"),
        ocr: OcrFiles {
            japanese: MangaOcrFiles {
                encoder,
                cross_kv,
                decoder_step,
                vocabulary,
            },
            english: PaddleOcrFiles {
                line_detector,
                recognizer,
                characters,
            },
        },
    }
}

/// Los modelos instalados en el repositorio. Falla si falta alguno.
pub fn installed_models() -> ModelFiles {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/downloads");
    for name in [LIBRARY, "comic-detector", "lama-manga"]
        .iter()
        .chain(&JAPANESE_FILES)
        .chain(&ENGLISH_FILES)
    {
        assert!(
            folder.join(name).is_file(),
            "falta {name}: ejecuta `musubi init-models` en la raíz del repositorio"
        );
    }
    model_files(&folder)
}

// ---------------------------------------------------------------------------
// Datos sintéticos

pub fn hash(byte: u8) -> Fingerprint {
    Fingerprint::from_bytes([byte; 32])
}

pub fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(x, y, width, height).unwrap()
}

pub fn dimensions() -> PageDimensions {
    PageDimensions::new(
        PixelSize::new(1000, 1500).unwrap(),
        PhysicalSize::new(515.9, 728.5).unwrap(),
    )
}

pub fn command(name: &str) -> CommandKind {
    CommandKind::new(name).unwrap()
}

pub fn mask_ref(asset: &PublishedAsset, role: AssetRole, quality: MaskQuality) -> MaskRef {
    MaskRef {
        asset: AssetRef {
            page_id: asset.page_id(),
            role,
            fingerprint: asset.fingerprint(),
        },
        extent: MaskExtent::FullPage,
        quality,
    }
}

pub fn asset_ref_path(root: &Path, asset: &AssetRef) -> PathBuf {
    root.join("pages")
        .join(asset.page_id.to_string())
        .join("assets")
        .join(asset.fingerprint.to_hex())
}

pub fn make_writable(path: &Path) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions).unwrap();
}

pub fn test_target() -> ProviderTarget {
    ProviderTarget::remote("prueba", "https://example.invalid").unwrap()
}

pub fn authorization_with(chapter_id: ChapterId, text: bool, images: bool) -> RemoteAuthorization {
    RemoteAuthorization {
        chapter_id,
        target: test_target(),
        modalities: Modalities { text, images },
    }
}

pub fn authorization(chapter_id: ChapterId) -> RemoteAuthorization {
    authorization_with(chapter_id, true, false)
}

pub fn remote_config(limits: ConcurrencyLimits) -> PipelineConfig {
    let mut config = PipelineConfig::new(limits);
    config.set_remote_target(Some(test_target()));
    config
}

/// Compuerta con tiempo límite para coordinar hilos sin esperas activas ni
/// barreras que puedan colgar una prueba.
pub struct Gate {
    pub released: Mutex<bool>,
    pub ready: Condvar,
}

impl Gate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            released: Mutex::new(false),
            ready: Condvar::new(),
        })
    }

    pub fn release(&self) {
        let mut released = self
            .released
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *released = true;
        self.ready.notify_all();
    }

    /// Espera hasta que la compuerta se abra. Devuelve `false` si vence el
    /// tiempo límite.
    pub fn wait(&self, timeout: Duration) -> bool {
        let mut released = self
            .released
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let deadline = Instant::now() + timeout;
        while !*released {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .ready
                .wait_timeout(released, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            released = guard;
        }
        true
    }
}

/// Punto de encuentro determinista para `parties` trabajadores. Si no llegan
/// todos antes del plazo, devuelve `false` para que la prueba falle de forma
/// explícita.
pub struct Rendezvous {
    pub state: Mutex<usize>,
    pub ready: Condvar,
    pub parties: usize,
}

impl Rendezvous {
    pub fn new(parties: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(0),
            ready: Condvar::new(),
            parties,
        })
    }

    pub fn arrive(&self, timeout: Duration) -> bool {
        let mut arrived = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *arrived += 1;
        self.ready.notify_all();
        let deadline = Instant::now() + timeout;
        while *arrived < self.parties {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .ready
                .wait_timeout(arrived, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            arrived = guard;
        }
        true
    }
}

/// Lo que `bible` exige vigente en el proyecto de prueba.
pub const BIBLE_INPUTS: [StageKind; 1] = [StageKind::Ocr];

/// Lo que `translate` exige vigente en el proyecto de prueba.
pub const TRANSLATE_INPUTS: [StageKind; 4] = [
    StageKind::Ocr,
    StageKind::Bible,
    StageKind::EffectiveClassification,
    StageKind::Budget,
];

/// Abre el proyecto por segunda vez y confirma un comando del editor, como
/// haría Desktop durante una ejecución.
pub fn edit_from_another_opening(
    root: &Path,
    edit: impl FnOnce(&mut ChapterWriter<'_>) -> Result<(), StoreError>,
) {
    let (mut other, _) = Project::open(root).unwrap();
    let precondition = other.revisions().unwrap().expect_all();
    other
        .commit(precondition, &command("test.concurrent-edit"), edit)
        .unwrap();
}

/// Cambia la serie y hace que el capítulo adopte la versión nueva.
pub fn adopt_series(
    project: &mut Project,
    series_path: &Path,
    edit: impl FnOnce(&mut SeriesWriter<'_>) -> Result<(), StoreError>,
) {
    let mut store = SeriesStore::open(series_path).unwrap();
    let version = store.version().unwrap();
    store
        .commit(version, &command("test.series"), edit)
        .unwrap();
    let snapshot = store.current().unwrap();
    let precondition = project.revisions().unwrap().expect_all();
    project
        .commit(precondition, &command("test.adopt-series"), |writer| {
            writer.adopt_series(&snapshot)
        })
        .unwrap();
}

/// Registro de los eventos de progreso de una ejecución.
#[derive(Clone, Default)]
pub struct EventLog(Arc<Mutex<Vec<ProgressEvent>>>);

impl EventLog {
    pub fn events(&self) -> Vec<ProgressEvent> {
        self.0.lock().unwrap().clone()
    }

    /// Estados por los que pasó una unidad, en orden.
    pub fn of(&self, key: &UnitKey) -> Vec<UnitProgress> {
        self.events()
            .into_iter()
            .filter(|event| event.unit == *key)
            .map(|event| event.state)
            .collect()
    }
}

impl ProgressSink for EventLog {
    fn emit(&self, event: ProgressEvent) {
        self.0.lock().unwrap().push(event);
    }
}

pub fn unit_key(stage: StageKind, scope: UnitScope) -> UnitKey {
    UnitKey::new(stage, scope)
}

pub fn plan_entry(plan: &[UnitPlan], stage: StageKind, scope: UnitScope) -> &UnitPlan {
    plan.iter()
        .find(|entry| entry.unit.key.stage == stage && entry.unit.key.scope == scope)
        .expect("la unidad debe estar en el plan")
}

pub fn fingerprint_of(plan: &[UnitPlan], stage: StageKind, scope: UnitScope) -> Fingerprint {
    plan_entry(plan, stage, scope).unit.input_key
}

pub fn key_map(plan: &[UnitPlan]) -> BTreeMap<UnitKey, Fingerprint> {
    plan.iter()
        .map(|entry| (entry.unit.key.clone(), entry.unit.input_key))
        .collect()
}

pub fn changed_keys(
    before: &BTreeMap<UnitKey, Fingerprint>,
    after: &BTreeMap<UnitKey, Fingerprint>,
) -> BTreeSet<UnitKey> {
    assert_eq!(before.len(), after.len());
    after
        .iter()
        .filter(|(key, value)| before.get(*key) != Some(*value))
        .map(|(key, _)| (*key).clone())
        .collect()
}

pub fn expected_keys(items: &[(StageKind, UnitScope)]) -> BTreeSet<UnitKey> {
    items
        .iter()
        .map(|(stage, scope)| UnitKey::new(*stage, scope.clone()))
        .collect()
}

pub fn scope_kind(scope: &UnitScope) -> &'static str {
    match scope {
        UnitScope::Page(_) => "page",
        UnitScope::Region(_) => "region",
        UnitScope::Batch(_) => "batch",
        UnitScope::Chapter(_) => "chapter",
    }
}

/// Normaliza los resultados comparables de dos proyectos con IDs distintos:
/// etapa, forma de alcance y resultado, sin comparar IDs ni huellas ligadas a
/// ellos.
pub fn normalized_outcomes(report: &RunReport) -> Vec<String> {
    let mut normalized: Vec<String> = report
        .units
        .iter()
        .map(|unit| {
            format!(
                "{:?}/{}:{:?}",
                unit.key.stage,
                scope_kind(&unit.key.scope),
                unit.outcome
            )
        })
        .collect();
    normalized.sort();
    normalized
}

pub struct Fixture {
    pub root: PathBuf,
    pub series_path: PathBuf,
    pub project: Option<Project>,
    pub chapter_id: ChapterId,
    pub page_ids: [PageId; 2],
    pub panel_ids: [PanelId; 2],
    pub region_ids: [RegionId; 2],
    pub patch_id: PatchId,
    /// Al final: el proyecto debe cerrarse antes de borrar la carpeta.
    pub directory: tempfile::TempDir,
}

impl Fixture {
    pub fn project(&self) -> &Project {
        self.project
            .as_ref()
            .expect("el proyecto debe estar abierto")
    }

    pub fn project_mut(&mut self) -> &mut Project {
        self.project
            .as_mut()
            .expect("el proyecto debe estar abierto")
    }

    pub fn take_project(&mut self) -> Project {
        self.project.take().expect("el proyecto debe estar abierto")
    }

    pub fn close(&mut self) {
        self.project = None;
    }

    pub fn reopen(&mut self) -> AssetReport {
        self.project = None;
        let (project, report) = Project::open(&self.root).expect("reabrir el proyecto");
        self.project = Some(project);
        report
    }

    pub fn edit_region(&mut self, region_id: RegionId, edit: impl FnOnce(&mut TextRegion)) {
        let command = command("test.edit-region");
        let precondition = self.project().revisions().unwrap().expect_all();
        self.project_mut()
            .commit(precondition, &command, |writer| {
                writer.update_region(region_id, |region| {
                    edit(region);
                    Ok(())
                })
            })
            .unwrap();
    }

    pub fn replace_region_mask(
        &mut self,
        region_id: RegionId,
        page_id: PageId,
        role: AssetRole,
        bytes: &[u8],
    ) {
        let published = self.project_mut().assets().publish(page_id, bytes).unwrap();
        let mask = mask_ref(&published, role, MaskQuality::Usable);
        let command = command("test.replace-region-mask");
        let precondition = self.project().revisions().unwrap().expect_all();
        self.project_mut()
            .commit(precondition, &command, |writer| {
                writer.confirm_asset(&published)?;
                writer.update_region(region_id, |region| {
                    match role {
                        AssetRole::BubbleMask => {
                            region.bubble_mask_mut().set_by_human(mask, Some(hash(11)));
                        }
                        AssetRole::TextMask => {
                            region.text_mask_mut().set_by_human(mask, Some(hash(12)));
                        }
                        _ => {}
                    }
                    Ok(())
                })
            })
            .unwrap();
    }

    pub fn replace_patch_mask(&mut self, patch_id: PatchId, page_id: PageId, bytes: &[u8]) {
        let published = self.project_mut().assets().publish(page_id, bytes).unwrap();
        let mask = mask_ref(&published, AssetRole::PatchMask, MaskQuality::Usable);
        let command = command("test.replace-patch-mask");
        let precondition = self.project().revisions().unwrap().expect_all();
        self.project_mut()
            .commit(precondition, &command, |writer| {
                writer.confirm_asset(&published)?;
                writer.update_patch(patch_id, |patch| {
                    patch.mask = mask;
                    Ok(())
                })
            })
            .unwrap();
    }

    pub fn add_region_to_page(&mut self, page_id: PageId, panel_id: PanelId) -> RegionId {
        let mut ids = SequentialIdGenerator::new(1_764_548_000_000);
        let region_id = RegionId::generate(&mut ids);
        let mut region = TextRegion::new(
            region_id,
            page_id,
            Tracked::from_proposal(Proposal::new(
                RegionGeometry::from_bbox(rect(300.0, 300.0, 120.0, 90.0)),
                AutomaticProvenance::Heuristic,
            )),
            Tracked::from_proposal(Proposal::new(
                RegionKind::DialogueBubble,
                AutomaticProvenance::Heuristic,
            )),
            1,
        )
        .unwrap();
        region.panel_id_mut().set_by_human(panel_id, Some(hash(20)));
        let command = command("test.add-region");
        let precondition = self.project().revisions().unwrap().expect_all();
        self.project_mut()
            .commit(precondition, &command, |writer| {
                writer.put_region(&region)?;
                writer.update_page(page_id, |page| {
                    let mut sequence = page.region_sequence().to_vec();
                    sequence.push(region_id);
                    page.set_region_sequence_by_human(sequence);
                    Ok(())
                })
            })
            .unwrap();
        region_id
    }

    /// Deja vigentes las unidades de `stages` con dobles que no hacen nada.
    /// Sirve para probar una etapa que exige sus dependencias.
    pub fn confirm_stages(&mut self, config: &PipelineConfig, stages: &[StageKind]) {
        let mut orchestrator = Orchestrator::new(config.clone());
        for stage in stages {
            orchestrator.register_shared(TestDriver::new(*stage, |_| noop()));
        }
        let mut options = RunOptions::default();
        if stages.iter().any(|stage| stage.is_remote()) {
            options = options.with_authorization(authorization(self.chapter_id));
        }
        let report = orchestrator
            .run_blocking(self.project_mut(), &options, None)
            .unwrap();
        assert_eq!(report.executed, report.units.len(), "{report:?}");
    }

    pub fn region(&self, page_id: PageId, region_id: RegionId) -> TextRegion {
        let (page, _) = self.project().page(page_id).unwrap();
        page.regions
            .into_iter()
            .find(|region| region.id() == region_id)
            .expect("la región debe existir")
    }

    pub fn page_revision(&self, page_id: PageId) -> ProjectRevision {
        self.project()
            .page(page_id)
            .unwrap()
            .1
            .page(page_id)
            .expect("la página debe tener revisión")
    }

    pub fn set_unit_state(&mut self, state: UnitState, outputs: &[AssetRef]) {
        let command = command("test.unit-state");
        self.project_mut()
            .commit(Precondition::CheckedByCaller, &command, |writer| {
                writer.put_unit_state(&state, outputs, UnitResult::None)
            })
            .unwrap();
    }

    pub fn unit_state(&self, stage: StageKind, scope: UnitScope) -> Option<StoredUnit> {
        self.project()
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| unit.state.stage == stage && unit.state.scope == scope)
    }

    pub fn unit_status(&self, stage: StageKind, scope: UnitScope) -> Option<UnitStatus> {
        self.unit_state(stage, scope).map(|unit| unit.state.status)
    }
}

pub fn fixture() -> Fixture {
    fixture_with_style(StyleGuide::default())
}

pub fn fixture_with_style(style: StyleGuide) -> Fixture {
    fixture_with_parts(
        style,
        [dimensions(), dimensions()],
        b"source-1",
        b"source-2",
    )
}

pub fn fixture_with_parts(
    style: StyleGuide,
    page_dimensions: [PageDimensions; 2],
    source_1_bytes: &[u8],
    source_2_bytes: &[u8],
) -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("Serie_cap01.musubi");
    let mut ids = SequentialIdGenerator::new(1_764_547_200_000);

    let series = Series {
        id: SeriesId::generate(&mut ids),
        name: "Serie de prueba".to_owned(),
        style,
    };
    let series_path = directory.path().join("serie.sqlite");
    let snapshot = {
        let store = SeriesStore::create(&series_path, &series).unwrap();
        store.current().unwrap()
    };
    let chapter = Chapter {
        id: ChapterId::generate(&mut ids),
        series_id: series.id,
        source_language: SourceLanguage::Japanese,
        style: ChapterStyle::default(),
    };
    let mut project = Project::create(&root, &chapter, &snapshot).unwrap();

    let page_ids = [PageId::generate(&mut ids), PageId::generate(&mut ids)];
    let source_1 = project
        .assets()
        .publish(page_ids[0], source_1_bytes)
        .unwrap();
    let source_2 = project
        .assets()
        .publish(page_ids[1], source_2_bytes)
        .unwrap();
    let text_mask_1 = project
        .assets()
        .publish(page_ids[0], b"text-mask-1")
        .unwrap();
    let bubble_mask_1 = project
        .assets()
        .publish(page_ids[0], b"bubble-mask-1")
        .unwrap();
    let text_mask_2 = project
        .assets()
        .publish(page_ids[1], b"text-mask-2")
        .unwrap();
    let bubble_mask_2 = project
        .assets()
        .publish(page_ids[1], b"bubble-mask-2")
        .unwrap();
    let patch_mask_1 = project
        .assets()
        .publish(page_ids[0], b"patch-mask-1")
        .unwrap();

    let mut page_1 = Page::new(
        page_ids[0],
        chapter.id,
        NonZeroU32::new(1).unwrap(),
        page_dimensions[0],
        ResolutionOrigin::Declared,
        AssetRef {
            page_id: source_1.page_id(),
            role: AssetRole::SourceImage,
            fingerprint: source_1.fingerprint(),
        },
    );
    let panel_1 = Panel::new(
        PanelId::generate(&mut ids),
        page_ids[0],
        Tracked::human(
            RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 700.0)),
            Some(hash(1)),
        ),
        0,
    );
    let mut region_1 = TextRegion::new(
        RegionId::generate(&mut ids),
        page_ids[0],
        Tracked::from_proposal(Proposal::new(
            RegionGeometry::from_bbox(rect(100.0, 100.0, 200.0, 150.0)),
            AutomaticProvenance::Heuristic,
        )),
        Tracked::from_proposal(Proposal::new(
            RegionKind::DialogueBubble,
            AutomaticProvenance::Heuristic,
        )),
        0,
    )
    .unwrap();
    region_1
        .panel_id_mut()
        .set_by_human(panel_1.id(), Some(hash(2)));
    region_1
        .source_text_mut()
        .set_by_human(EditorialText::new("texto humano 1"), Some(hash(3)));
    region_1
        .translation_mut()
        .set_by_human(EditorialText::new("traducción humana 1"), Some(hash(4)));
    let _ = region_1.text_mask_mut().propose(Proposal::new(
        mask_ref(&text_mask_1, AssetRole::TextMask, MaskQuality::Usable),
        AutomaticProvenance::Model,
    ));
    let _ = region_1.bubble_mask_mut().propose(Proposal::new(
        mask_ref(&bubble_mask_1, AssetRole::BubbleMask, MaskQuality::Usable),
        AutomaticProvenance::Model,
    ));
    region_1.approve(hash(5), hash(5)).unwrap();
    page_1.set_region_sequence_by_human(vec![region_1.id()]);

    let mut page_2 = Page::new(
        page_ids[1],
        chapter.id,
        NonZeroU32::new(2).unwrap(),
        page_dimensions[1],
        ResolutionOrigin::Declared,
        AssetRef {
            page_id: source_2.page_id(),
            role: AssetRole::SourceImage,
            fingerprint: source_2.fingerprint(),
        },
    );
    let panel_2 = Panel::new(
        PanelId::generate(&mut ids),
        page_ids[1],
        Tracked::from_proposal(Proposal::new(
            RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 800.0)),
            AutomaticProvenance::Heuristic,
        )),
        0,
    );
    let mut region_2 = TextRegion::new(
        RegionId::generate(&mut ids),
        page_ids[1],
        Tracked::from_proposal(Proposal::new(
            RegionGeometry::from_bbox(rect(120.0, 120.0, 220.0, 140.0)),
            AutomaticProvenance::Heuristic,
        )),
        Tracked::from_proposal(Proposal::new(
            RegionKind::DialogueBubble,
            AutomaticProvenance::Heuristic,
        )),
        0,
    )
    .unwrap();
    let _ = region_2.source_text_mut().propose(Proposal::new(
        EditorialText::new("texto fuente 2"),
        AutomaticProvenance::Model,
    ));
    let _ = region_2.translation_mut().propose(Proposal::new(
        EditorialText::new("traducción 2"),
        AutomaticProvenance::Model,
    ));
    let _ = region_2.text_mask_mut().propose(Proposal::new(
        mask_ref(&text_mask_2, AssetRole::TextMask, MaskQuality::Usable),
        AutomaticProvenance::Model,
    ));
    let _ = region_2.bubble_mask_mut().propose(Proposal::new(
        mask_ref(&bubble_mask_2, AssetRole::BubbleMask, MaskQuality::Usable),
        AutomaticProvenance::Model,
    ));
    page_2.set_region_sequence_by_human(vec![region_2.id()]);

    let patch_id = PatchId::generate(&mut ids);
    let patch = CleanPatch {
        id: patch_id,
        page_id: page_ids[0],
        source_hash: source_1.fingerprint(),
        mask: mask_ref(&patch_mask_1, AssetRole::PatchMask, MaskQuality::Usable),
        action: PatchAction::Restore,
    };

    let mut content = ChapterContent {
        chapter: chapter.clone(),
        pages: vec![
            PageContent {
                page: page_1,
                panels: vec![panel_1],
                regions: vec![region_1],
            },
            PageContent {
                page: page_2,
                panels: vec![panel_2],
                regions: vec![region_2],
            },
        ],
        notes: Vec::new(),
        patches: vec![patch],
    };
    // Las decisiones del editor llevan la huella de sus entradas vigentes.
    let element = ElementRef::Region(content.pages[0].regions[0].id());
    for field in [
        EditorialField::Panel,
        EditorialField::SourceText,
        EditorialField::Translation,
    ] {
        let inputs = decision_inputs(&content, &snapshot, element, field);
        let region = &mut content.pages[0].regions[0];
        match field {
            EditorialField::Panel => region.panel_id_mut().confirm_by_human(inputs),
            EditorialField::SourceText => region.source_text_mut().confirm_by_human(inputs),
            _ => region.translation_mut().confirm_by_human(inputs),
        }
        .unwrap();
    }
    content.validate().unwrap();

    let assets = [
        &source_1,
        &source_2,
        &text_mask_1,
        &bubble_mask_1,
        &text_mask_2,
        &bubble_mask_2,
        &patch_mask_1,
    ];
    project
        .commit(
            Precondition::expected([(RevisionScope::Chapter, ProjectRevision::FIRST)]),
            &command("chapter.import"),
            |writer| {
                for asset in assets {
                    writer.confirm_asset(asset)?;
                }
                for page in &content.pages {
                    writer.insert_page_content(page)?;
                }
                for patch in &content.patches {
                    writer.put_patch(patch)?;
                }
                Ok(())
            },
        )
        .unwrap();

    let region_ids = [
        content.pages[0].regions[0].id(),
        content.pages[1].regions[0].id(),
    ];
    let panel_ids = [
        content.pages[0].panels[0].id(),
        content.pages[1].panels[0].id(),
    ];

    Fixture {
        directory,
        root,
        series_path,
        project: Some(project),
        chapter_id: chapter.id,
        page_ids,
        panel_ids,
        region_ids,
        patch_id,
    }
}

// ---------------------------------------------------------------------------
// Dobles de etapa y resultados

#[allow(clippy::type_complexity)]
pub struct TestDriver {
    pub stage: StageKind,
    pub calls: Arc<AtomicUsize>,
    pub handler: Box<
        dyn for<'a> Fn(&StageInput<'a>) -> Result<Box<dyn StageOutcome>, StageError> + Send + Sync,
    >,
}

impl TestDriver {
    pub fn new<F>(stage: StageKind, handler: F) -> Arc<Self>
    where
        F: for<'a> Fn(&StageInput<'a>) -> Result<Box<dyn StageOutcome>, StageError>
            + Send
            + Sync
            + 'static,
    {
        Arc::new(Self {
            stage,
            calls: Arc::new(AtomicUsize::new(0)),
            handler: Box::new(handler),
        })
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl StageDriver for TestDriver {
    fn stage(&self) -> StageKind {
        self.stage
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        (self.handler)(input)
    }
}

pub fn noop() -> Result<Box<dyn StageOutcome>, StageError> {
    Ok(Box::new(NoopOutcome))
}

pub struct CleanArtOutcome {
    pub page_id: PageId,
    pub bytes: Vec<u8>,
}

impl StageOutcome for CleanArtOutcome {
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        vec![ProducedAsset {
            page_id: self.page_id,
            role: AssetRole::CleanArt,
            bytes: self.bytes.clone(),
        }]
    }

    fn apply(
        &self,
        _writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        Ok(())
    }
}

pub struct ProposeSourceTextOutcome {
    pub region_id: RegionId,
    pub text: String,
    pub provenance: AutomaticProvenance,
}

impl StageOutcome for ProposeSourceTextOutcome {
    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        writer.update_region(self.region_id, |region| {
            let _ = region.source_text_mut().propose(Proposal::new(
                EditorialText::new(self.text.clone()),
                self.provenance,
            ));
            Ok(())
        })
    }
}

pub struct ProposeKindOutcome {
    pub region_id: RegionId,
    pub kind: RegionKind,
}

impl StageOutcome for ProposeKindOutcome {
    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        writer.update_region(self.region_id, |region| {
            let _ = region
                .kind_mut()
                .propose(Proposal::new(self.kind, AutomaticProvenance::Model));
            Ok(())
        })
    }
}

pub struct ProposeWithConfidenceOutcome {
    pub region_id: RegionId,
    pub text: String,
    pub confidence: f32,
}

impl StageOutcome for ProposeWithConfidenceOutcome {
    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        let confidence = Confidence::new(self.confidence).unwrap();
        writer.update_region(self.region_id, |region| {
            let _ = region.source_text_mut().propose(
                Proposal::new(
                    EditorialText::new(self.text.clone()),
                    AutomaticProvenance::Model,
                )
                .with_confidence(confidence),
            );
            Ok(())
        })
    }
}

/// Propone un valor y luego devuelve error: la transacción debe revertir por
/// completo (estado, huella y confianza atómicos).
pub struct ProposeAndFailOutcome {
    pub region_id: RegionId,
    pub text: String,
}

impl StageOutcome for ProposeAndFailOutcome {
    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        writer.update_region(self.region_id, |region| {
            let _ = region.source_text_mut().propose(
                Proposal::new(
                    EditorialText::new(self.text.clone()),
                    AutomaticProvenance::Model,
                )
                .with_confidence(Confidence::new(0.5).unwrap()),
            );
            Ok(())
        })?;
        Err(StoreError::NotFound {
            entity: "fallo de prueba",
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ForbiddenEdit {
    SetByHumanProtected,
    SetByHumanAutomatic,
    ConfirmByHuman,
    Approve,
    MarkReviewed,
    PutRegion,
    RemoveRegion,
}

pub struct ForbiddenEditOutcome {
    pub region_id: RegionId,
    pub protected_region: RegionId,
    pub edit: ForbiddenEdit,
}

impl StageOutcome for ForbiddenEditOutcome {
    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        match self.edit {
            ForbiddenEdit::SetByHumanProtected => {
                writer.update_region(self.protected_region, |region| {
                    region
                        .source_text_mut()
                        .set_by_human(EditorialText::new("cambio humano no permitido"), None);
                    Ok(())
                })
            }
            ForbiddenEdit::SetByHumanAutomatic => writer.update_region(self.region_id, |region| {
                region
                    .source_text_mut()
                    .set_by_human(EditorialText::new("decisión humana no permitida"), None);
                Ok(())
            }),
            ForbiddenEdit::ConfirmByHuman => writer.update_region(self.region_id, |region| {
                region
                    .source_text_mut()
                    .confirm_by_human(Some(hash(90)))
                    .map_err(|_| StoreError::UnguardedWrite)
            }),
            ForbiddenEdit::Approve => writer.update_region(self.region_id, |region| {
                region
                    .approve(hash(91), hash(91))
                    .map_err(|_| StoreError::UnguardedWrite)
            }),
            ForbiddenEdit::MarkReviewed => writer.update_region(self.region_id, |region| {
                region
                    .mark_reviewed(hash(92), hash(92))
                    .map_err(|_| StoreError::UnguardedWrite)
            }),
            ForbiddenEdit::PutRegion => {
                let mut region = writer.region(self.region_id)?.ok_or(StoreError::NotFound {
                    entity: "la región",
                })?;
                region
                    .source_text_mut()
                    .set_by_human(EditorialText::new("put no permitido"), None);
                writer.put_region(&region)
            }
            ForbiddenEdit::RemoveRegion => writer.remove_region(self.region_id),
        }
    }
}

pub fn clean_art_driver() -> Arc<TestDriver> {
    TestDriver::new(
        StageKind::Clean,
        |input| -> Result<Box<dyn StageOutcome>, StageError> {
            let page_id = match &input.unit.scope {
                UnitScope::Page(page_id) => *page_id,
                _ => panic!("Clean debe planificarse por página"),
            };
            Ok(Box::new(CleanArtOutcome {
                page_id,
                bytes: format!("clean-{page_id}").into_bytes(),
            }))
        },
    )
}

// ---------------------------------------------------------------------------
// Imágenes

pub fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    let crc = kind.iter().chain(data).fold(!0_u32, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xedb8_8320 * (crc & 1))
        })
    });
    png.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
    png.extend(kind);
    png.extend(data);
    png.extend((!crc).to_be_bytes());
}

/// PNG mínimo: grises de 8 bits con bloques `deflate` sin comprimir.
pub fn png(width: u32, height: u32, gray: u8) -> Vec<u8> {
    let mut row = vec![gray; width as usize + 1];
    row[0] = 0;
    let pixels = row.repeat(height as usize);
    let mut data = vec![0x78, 0x01];
    let mut blocks = pixels.chunks(0xffff).peekable();
    while let Some(block) = blocks.next() {
        let len = u16::try_from(block.len()).unwrap();
        data.push(u8::from(blocks.peek().is_none()));
        data.extend(len.to_le_bytes());
        data.extend((!len).to_le_bytes());
        data.extend(block);
    }
    let (a, b) = pixels.iter().fold((1_u32, 0_u32), |(a, b), byte| {
        let a = (a + u32::from(*byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    data.extend(((b << 16) | a).to_be_bytes());

    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 0, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &data);
    chunk(&mut png, b"IEND", &[]);
    png
}
