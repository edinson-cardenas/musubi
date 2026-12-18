//! Pruebas de integración de S1.4: orquestación, caché, reanudación,
//! cancelación, edición concurrente, intento remoto incierto, tabla de
//! invalidación, concurrencia y entrada asíncrona.
//!
//! Cada prueba crea un proyecto real en un directorio temporal con dos
//! páginas, una región por página y un parche de limpieza, sin red ni
//! servicios externos. Usan la API pública de `musubi-pipeline` desde
//! `tests/s1_4.rs`.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error as StdError;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::translation::{Modalities, ProviderTarget, RemoteAuthorization};
use musubi_domain::style::NotePolicy;
use musubi_domain::{
    AssetRef, AssetRole, AutomaticProvenance, Chapter, ChapterContent, ChapterId, ChapterStyle,
    CleanPatch, Confidence, EditorialText, Fingerprint, MaskExtent, MaskQuality, MaskRef,
    NoteDestination, Page, PageContent, PageDimensions, PageId, Panel, PanelId, PatchAction,
    PatchId, PhysicalSize, PixelSize, Proposal, Rect, RegionGeometry, RegionId, RegionKind,
    ResolutionOrigin, ReviewStatus, SequentialIdGenerator, Series, SeriesId, SourceLanguage,
    StageKind, StyleGuide, TargetLanguage, TextRegion, Tracked, UnitScope, UnitState, UnitStatus,
};
use musubi_store::{
    AssetKey, AssetReport, ChapterWriter, CommandKind, Precondition, Project, ProjectRevision,
    PublishedAsset, RevisionScope, SeriesStore, StoreError, StoredUnit,
};

use musubi_pipeline::{
    CallbackProgress, CancellationToken, ConcurrencyLimits, ConfigError, FontSpec, NoopOutcome,
    Orchestrator, PipelineConfig, PipelineError, PlanState, ProducedAsset, ProgressEvent,
    ProgressSink, RunOptions, RunReport, StageDriver, StageError, StageInput, StageOutcome,
    StageSettings, StageVersion, TypographyConfig, UnitKey, UnitOutcome, UnitPlan, UnitProgress,
    plan_project,
};

// ---------------------------------------------------------------------------
// Datos sintéticos

fn hash(byte: u8) -> Fingerprint {
    Fingerprint::from_bytes([byte; 32])
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(x, y, width, height).unwrap()
}

fn dimensions() -> PageDimensions {
    PageDimensions::new(
        PixelSize::new(1000, 1500).unwrap(),
        PhysicalSize::new(515.9, 728.5).unwrap(),
    )
}

fn command(name: &str) -> CommandKind {
    CommandKind::new(name).unwrap()
}

fn mask_ref(asset: &PublishedAsset, role: AssetRole, quality: MaskQuality) -> MaskRef {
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

fn asset_ref_path(root: &Path, asset: &AssetRef) -> PathBuf {
    root.join("pages")
        .join(asset.page_id.to_string())
        .join("assets")
        .join(asset.fingerprint.to_hex())
}

fn make_writable(path: &Path) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions).unwrap();
}

fn test_target() -> ProviderTarget {
    ProviderTarget::remote("prueba", "https://example.invalid").unwrap()
}

fn authorization_with(chapter_id: ChapterId, text: bool, images: bool) -> RemoteAuthorization {
    RemoteAuthorization {
        chapter_id,
        target: test_target(),
        modalities: Modalities { text, images },
    }
}

fn authorization(chapter_id: ChapterId) -> RemoteAuthorization {
    authorization_with(chapter_id, true, false)
}

fn remote_config(limits: ConcurrencyLimits) -> PipelineConfig {
    let mut config = PipelineConfig::new(limits);
    config.set_remote_target(Some(test_target()));
    config
}

/// Compuerta con tiempo límite para coordinar hilos sin esperas activas ni
/// barreras que puedan colgar una prueba.
struct Gate {
    released: Mutex<bool>,
    ready: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            released: Mutex::new(false),
            ready: Condvar::new(),
        })
    }

    fn release(&self) {
        let mut released = self
            .released
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *released = true;
        self.ready.notify_all();
    }

    /// Espera hasta que la compuerta se abra. Devuelve `false` si vence el
    /// tiempo límite.
    fn wait(&self, timeout: Duration) -> bool {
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
struct Rendezvous {
    state: Mutex<usize>,
    ready: Condvar,
    parties: usize,
}

impl Rendezvous {
    fn new(parties: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(0),
            ready: Condvar::new(),
            parties,
        })
    }

    fn arrive(&self, timeout: Duration) -> bool {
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

fn unit_key(stage: StageKind, scope: UnitScope) -> UnitKey {
    UnitKey::new(stage, scope)
}

fn plan_entry(plan: &[UnitPlan], stage: StageKind, scope: UnitScope) -> &UnitPlan {
    plan.iter()
        .find(|entry| entry.unit.key.stage == stage && entry.unit.key.scope == scope)
        .expect("la unidad debe estar en el plan")
}

fn fingerprint_of(plan: &[UnitPlan], stage: StageKind, scope: UnitScope) -> Fingerprint {
    plan_entry(plan, stage, scope).unit.input_key
}

fn scope_kind(scope: &UnitScope) -> &'static str {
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
fn normalized_outcomes(report: &RunReport) -> Vec<String> {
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

struct Fixture {
    directory: tempfile::TempDir,
    root: PathBuf,
    project: Option<Project>,
    chapter_id: ChapterId,
    page_ids: [PageId; 2],
    panel_ids: [PanelId; 2],
    region_ids: [RegionId; 2],
    patch_id: PatchId,
}

impl Fixture {
    fn project(&self) -> &Project {
        self.project
            .as_ref()
            .expect("el proyecto debe estar abierto")
    }

    fn project_mut(&mut self) -> &mut Project {
        self.project
            .as_mut()
            .expect("el proyecto debe estar abierto")
    }

    fn take_project(&mut self) -> Project {
        self.project.take().expect("el proyecto debe estar abierto")
    }

    fn close(&mut self) {
        self.project = None;
    }

    fn reopen(&mut self) -> AssetReport {
        self.project = None;
        let (project, report) = Project::open(&self.root).expect("reabrir el proyecto");
        self.project = Some(project);
        report
    }

    fn edit_region(&mut self, region_id: RegionId, edit: impl FnOnce(&mut TextRegion)) {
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

    fn replace_region_mask(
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

    fn replace_patch_mask(&mut self, patch_id: PatchId, page_id: PageId, bytes: &[u8]) {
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

    fn add_region_to_page(&mut self, page_id: PageId, panel_id: PanelId) -> RegionId {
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

    fn region(&self, page_id: PageId, region_id: RegionId) -> TextRegion {
        let (page, _) = self.project().page(page_id).unwrap();
        page.regions
            .into_iter()
            .find(|region| region.id() == region_id)
            .expect("la región debe existir")
    }

    fn page_revision(&self, page_id: PageId) -> ProjectRevision {
        self.project()
            .page(page_id)
            .unwrap()
            .1
            .page(page_id)
            .expect("la página debe tener revisión")
    }

    fn set_unit_state(&mut self, state: UnitState, outputs: &[AssetRef]) {
        let command = command("test.unit-state");
        self.project_mut()
            .commit(Precondition::CheckedByCaller, &command, |writer| {
                writer.put_unit_state(&state, outputs)
            })
            .unwrap();
    }

    fn unit_state(&self, stage: StageKind, scope: UnitScope) -> Option<StoredUnit> {
        self.project()
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| unit.state.stage == stage && unit.state.scope == scope)
    }

    fn unit_status(&self, stage: StageKind, scope: UnitScope) -> Option<UnitStatus> {
        self.unit_state(stage, scope).map(|unit| unit.state.status)
    }
}

fn fixture() -> Fixture {
    fixture_with_style(StyleGuide::default())
}

fn fixture_with_style(style: StyleGuide) -> Fixture {
    fixture_with_parts(
        style,
        [dimensions(), dimensions()],
        b"source-1",
        b"source-2",
    )
}

fn fixture_with_parts(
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

    let content = ChapterContent {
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
struct TestDriver {
    stage: StageKind,
    calls: Arc<AtomicUsize>,
    handler: Box<
        dyn for<'a> Fn(&StageInput<'a>) -> Result<Box<dyn StageOutcome>, StageError> + Send + Sync,
    >,
}

impl TestDriver {
    fn new<F>(stage: StageKind, handler: F) -> Arc<Self>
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

    fn calls(&self) -> usize {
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

fn noop() -> Result<Box<dyn StageOutcome>, StageError> {
    Ok(Box::new(NoopOutcome))
}

struct CleanArtOutcome {
    page_id: PageId,
    bytes: Vec<u8>,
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

struct ProposeSourceTextOutcome {
    region_id: RegionId,
    text: String,
    provenance: AutomaticProvenance,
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

struct ProposeKindOutcome {
    region_id: RegionId,
    kind: RegionKind,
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

struct ProposeWithConfidenceOutcome {
    region_id: RegionId,
    text: String,
    confidence: f32,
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
struct ProposeAndFailOutcome {
    region_id: RegionId,
    text: String,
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
enum ForbiddenEdit {
    SetByHumanProtected,
    SetByHumanAutomatic,
    ConfirmByHuman,
    Approve,
    MarkReviewed,
    PutRegion,
    RemoveRegion,
}

struct ForbiddenEditOutcome {
    region_id: RegionId,
    protected_region: RegionId,
    edit: ForbiddenEdit,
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

fn clean_art_driver() -> Arc<TestDriver> {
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
// 1. Interrupción controlada y reanudación tras reabrir

#[test]
fn interrupted_run_reuses_confirmed_unit_after_reopen() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());

    let first_driver = TestDriver::new(
        StageKind::Clean,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            let page_id = match &input.unit.scope {
                UnitScope::Page(page_id) => *page_id,
                _ => panic!("Clean debe planificarse por página"),
            };
            if page_id == p1 {
                Ok(Box::new(CleanArtOutcome {
                    page_id,
                    bytes: format!("clean-{page_id}").into_bytes(),
                }))
            } else {
                Err(StageError::Interrupted)
            }
        },
    );
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(first_driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert!(report.interrupted);
    assert_eq!(report.executed, 1);
    assert_eq!(first_driver.calls(), 2);
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Interrupted)
    );

    let outputs_1 = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p1))
        .expect("la primera unidad quedó confirmada")
        .outputs;
    assert_eq!(outputs_1.len(), 1);
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p2)),
        None,
        "la unidad interrumpida no se confirma"
    );
    assert!(
        fx.project()
            .assets()
            .verify(AssetKey::from(outputs_1[0]), None)
            .is_ok()
    );

    // Corte controlado: cerrar y reabrir el proyecto.
    fx.close();
    let reopened = fx.reopen();
    assert!(reopened.problems.is_empty());
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );

    let second_driver = clean_art_driver();
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(second_driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        second_driver.calls(),
        1,
        "solo se recalcula la unidad interrumpida"
    );
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Reused)
    );
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Executed)
    );
    let outputs_1_after = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p1))
        .unwrap()
        .outputs;
    assert_eq!(outputs_1_after, outputs_1);
    assert_eq!(
        fx.project().read_asset(&outputs_1_after[0]).unwrap(),
        format!("clean-{p1}").into_bytes()
    );
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p2)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 2. Cancelación

#[test]
fn cancel_between_units_keeps_confirmed_and_stops_admission() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = clean_art_driver();
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());

    let token = CancellationToken::new();
    let cancel_from_progress = token.clone();
    let events = Arc::new(Mutex::new(Vec::<ProgressEvent>::new()));
    let events_sink = Arc::clone(&events);
    let callback = CallbackProgress(move |event: ProgressEvent| {
        events_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event.clone());
        if event.state == UnitProgress::Confirmed && event.unit.scope == UnitScope::Page(p1) {
            cancel_from_progress.cancel();
        }
    });
    let options = RunOptions {
        cancel: token,
        ..RunOptions::default()
    };
    let sink: &dyn crate::ProgressSink = &callback;
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, Some(sink))
        .unwrap();
    assert!(report.cancelled);
    assert_eq!(report.executed, 1);
    assert_eq!(driver.calls(), 1, "no se admite la unidad siguiente");
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );
    assert_eq!(fx.unit_status(StageKind::Clean, UnitScope::Page(p2)), None);
    let recorded = events.lock().unwrap();
    assert!(
        recorded
            .iter()
            .any(|event| event.state == UnitProgress::Confirmed
                && event.unit.scope == UnitScope::Page(p1))
    );
    assert!(
        !recorded
            .iter()
            .any(|event| event.state == UnitProgress::Confirmed
                && event.unit.scope == UnitScope::Page(p2))
    );
    for event in recorded.iter() {
        let debug = format!("{event:?}");
        assert!(!debug.contains("traducción"));
        assert!(!debug.contains("humano"));
        assert!(!debug.contains("texto"));
    }
}

#[test]
fn cancel_during_unit_discards_late_result() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let started = Gate::new();
    let release = Gate::new();
    let handler_started = Arc::clone(&started);
    let handler_release = Arc::clone(&release);
    let driver = TestDriver::new(
        StageKind::Clean,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            let page_id = match &input.unit.scope {
                UnitScope::Page(page_id) => *page_id,
                _ => panic!("Clean debe planificarse por página"),
            };
            if page_id == p1 {
                handler_started.release();
                assert!(
                    handler_release.wait(Duration::from_secs(5)),
                    "la prueba debe liberar la compuerta de la etapa"
                );
            }
            Ok(Box::new(CleanArtOutcome {
                page_id,
                bytes: format!("clean-{page_id}").into_bytes(),
            }))
        },
    );

    let events = Arc::new(Mutex::new(Vec::<ProgressEvent>::new()));
    let event_sink = Arc::clone(&events);
    let callback = CallbackProgress(move |event: ProgressEvent| {
        event_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event);
    });

    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());
    let token = CancellationToken::new();
    let options = RunOptions {
        cancel: token.clone(),
        ..RunOptions::default()
    };
    let project = fx.take_project();
    let run_thread = std::thread::spawn(move || {
        let mut project = project;
        let report = orchestrator
            .run_blocking(&mut project, &options, Some(&callback))
            .unwrap();
        (project, report, driver)
    });
    assert!(
        started.wait(Duration::from_secs(5)),
        "la unidad debe comenzar antes de cancelar"
    );
    token.cancel();
    release.release();
    let (project, report, driver) = run_thread.join().unwrap();
    assert!(report.cancelled);
    assert_eq!(driver.calls(), 1);
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Cancelled)
    );
    let units = project.unit_states().unwrap();
    assert!(
        units
            .iter()
            .all(|unit| unit.state.stage != StageKind::Clean),
        "el resultado tardío no se confirma ni cambia su estado"
    );
    let recorded = events.lock().unwrap();
    assert!(
        recorded.iter().any(|event| {
            event.unit.scope == UnitScope::Page(p1) && event.state == UnitProgress::Cancelled
        }),
        "la cancelación debe emitir UnitProgress::Cancelled"
    );
}

// ---------------------------------------------------------------------------
// 3. Edición posterior al inicio de la etapa

#[test]
fn edit_after_start_discards_stale_result_and_keeps_human_edit() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let r1 = fx.region_ids[0];
    let root = fx.root.clone();
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let edited_revision = Arc::new(Mutex::new(None::<ProjectRevision>));
    let handler_revision = Arc::clone(&edited_revision);

    let driver = TestDriver::new(
        StageKind::Ocr,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            if input.unit.scope != UnitScope::Region(r1) {
                return noop();
            }
            let (mut other, _) = Project::open(&root).unwrap();
            let command = CommandKind::new("test.concurrent-edit").unwrap();
            let precondition = other.revisions().unwrap().expect_all();
            other
                .commit(precondition, &command, |writer| {
                    writer.update_region(r1, |region| {
                        region
                            .source_text_mut()
                            .set_by_human(EditorialText::new("edición humana concurrente"), None);
                        Ok(())
                    })
                })
                .unwrap();
            *handler_revision
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                other.page(p1).unwrap().1.page(p1);
            Ok(Box::new(ProposeSourceTextOutcome {
                region_id: r1,
                text: "propuesta atrasada".to_owned(),
                provenance: AutomaticProvenance::Model,
            }))
        },
    );
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Ocr, UnitScope::Region(r1))),
        Some(UnitOutcome::Discarded)
    );
    assert_eq!(report.discarded, 1);
    assert_eq!(
        fx.unit_status(StageKind::Ocr, UnitScope::Region(r1)),
        None,
        "la unidad descartada no queda vigente ni cambia su estado"
    );
    assert_eq!(
        fx.unit_state(StageKind::Ocr, UnitScope::Region(r1)),
        None,
        "no se guardan salidas de una confirmación descartada"
    );
    let expected_revision = edited_revision
        .lock()
        .unwrap()
        .expect("el doble capturó la revisión posterior a la edición");
    assert_eq!(
        fx.page_revision(p1),
        expected_revision,
        "el resultado atrasado no crea revisión"
    );

    let region = fx.region(p1, r1);
    assert_eq!(
        region.source_text().value().unwrap().as_str(),
        "edición humana concurrente"
    );
    assert!(region.source_text().tracked().unwrap().is_protected());
}

// ---------------------------------------------------------------------------
// 4. Reanudación:Current, Skipped, MissingOutputs, Stale, Failed, Pending

#[test]
fn resume_reuses_current_and_recomputes_missing_or_stale_outputs() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = clean_art_driver();
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());

    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Clean, UnitScope::Page(p1)).state,
        PlanState::Pending
    );

    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.executed, 2);
    assert_eq!(driver.calls(), 2);
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p2)),
        Some(UnitStatus::Current)
    );

    // Segunda ejecución: todo vigente y con salidas presentes.
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.reused, 2);
    assert_eq!(driver.calls(), 2);

    // Omisión intencional vigente: se reutiliza sin ejecutar.
    let plan = plan_project(fx.project(), &config).unwrap();
    let p1_key = fingerprint_of(&plan, StageKind::Clean, UnitScope::Page(p1));
    let p1_outputs = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p1))
        .unwrap()
        .outputs;
    fx.set_unit_state(
        UnitState {
            stage: StageKind::Clean,
            scope: UnitScope::Page(p1),
            status: UnitStatus::Skipped,
            input_key: Some(p1_key),
        },
        &p1_outputs,
    );
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Skipped)
    );
    assert_eq!(report.skipped, 1);
    assert_eq!(report.reused, 1);
    assert_eq!(driver.calls(), 2);

    // Salida perdida: se recalcula la unidad afectada.
    let p2_outputs = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p2))
        .unwrap()
        .outputs;
    let output_path = asset_ref_path(&fx.root, &p2_outputs[0]);
    make_writable(&output_path);
    std::fs::remove_file(&output_path).unwrap();
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Clean, UnitScope::Page(p2)).state,
        PlanState::MissingOutputs
    );
    let before = driver.calls();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Skipped)
    );
    assert_eq!(driver.calls(), before + 1);
    let restored = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p2))
        .unwrap()
        .outputs;
    assert!(
        fx.project()
            .assets()
            .verify(AssetKey::from(restored[0]), None)
            .is_ok()
    );

    // Salida dañada con el mismo tamaño: la verificación de huella la detecta.
    let corrupt_path = asset_ref_path(&fx.root, &restored[0]);
    make_writable(&corrupt_path);
    let length = std::fs::metadata(&corrupt_path).unwrap().len() as usize;
    std::fs::write(&corrupt_path, vec![b'x'; length]).unwrap();
    let before = driver.calls();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(driver.calls(), before + 1);

    // Huella distinta: cambiar la máscara de globo de la página 2 mantiene
    // intacta la unidad omitida de la página 1.
    fx.replace_region_mask(r2, p2, AssetRole::BubbleMask, b"bubble-mask-2-v2");
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Clean, UnitScope::Page(p2)).state,
        PlanState::Stale
    );
    assert_eq!(
        plan_entry(&plan, StageKind::Clean, UnitScope::Page(p1)).state,
        PlanState::Skipped
    );
    let before = driver.calls();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(driver.calls(), before + 1);

    // Fallida: se reintenta automáticamente.
    let plan = plan_project(fx.project(), &config).unwrap();
    let p1_key = fingerprint_of(&plan, StageKind::Clean, UnitScope::Page(p1));
    fx.set_unit_state(
        UnitState {
            stage: StageKind::Clean,
            scope: UnitScope::Page(p1),
            status: UnitStatus::Failed,
            input_key: Some(p1_key),
        },
        &[],
    );
    assert_eq!(
        plan_entry(
            &plan_project(fx.project(), &config).unwrap(),
            StageKind::Clean,
            UnitScope::Page(p1)
        )
        .state,
        PlanState::Failed
    );
    let before = driver.calls();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(driver.calls(), before + 1);
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 5. Intento remoto incierto

#[test]
fn uncertain_remote_attempt_is_not_retried_without_explicit_relaunch() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let root = fx.root.clone();
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let attempts = Arc::new(AtomicUsize::new(0));
    let uncertain_before_send = Arc::new(AtomicBool::new(false));
    let driver_attempts = Arc::clone(&attempts);
    let driver_observed = Arc::clone(&uncertain_before_send);
    let expected_key = unit_key(StageKind::Bible, UnitScope::Chapter(chapter));
    let expected_driver_key = expected_key.clone();
    let driver = TestDriver::new(StageKind::Bible, move |input| {
        assert_eq!(input.unit, &expected_driver_key);
        assert!(
            input.authorization.is_some(),
            "una etapa remota autorizada recibe la autorización"
        );
        let (other, _) = Project::open(&root).unwrap();
        let persisted = other
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| {
                unit.state.stage == StageKind::Bible
                    && unit.state.scope == UnitScope::Chapter(chapter)
            })
            .map(|unit| unit.state.status);
        if persisted == Some(UnitStatus::Uncertain) {
            driver_observed.store(true, Ordering::SeqCst);
        }
        assert_eq!(
            persisted,
            Some(UnitStatus::Uncertain),
            "el intento incierto debe persistirse antes de enviar"
        );
        let attempt = driver_attempts.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            Err(StageError::Adapter(AdapterFailure::Unavailable))
        } else {
            noop()
        }
    });
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());

    // Sin destino/autorización, la unidad remota queda pendiente y no se
    // llama ni se registra el intento.
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::PendingConsent)
    );
    assert_eq!(report.pending_consent, 1);
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        None
    );

    // Con consentimiento: se registra el intento incierto antes de invocar el envío.
    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::Uncertain)
    );
    assert_eq!(report.uncertain, 1);
    assert_eq!(driver.calls(), 1);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert!(uncertain_before_send.load(Ordering::SeqCst));
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Uncertain)
    );
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Bible, UnitScope::Chapter(chapter)).state,
        PlanState::Uncertain
    );

    // Reabrir el proyecto conserva el intento incierto.
    fx.close();
    let reopened = fx.reopen();
    assert!(reopened.problems.is_empty());
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Uncertain)
    );
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::Uncertain)
    );
    assert_eq!(driver.calls(), 1);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);

    // Relanzamiento explícito por clave: sí se llama y se confirma.
    let relaunch = options.clone().relaunch(expected_key.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &relaunch, None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(report.executed, 1);
    assert_eq!(driver.calls(), 2);
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Current)
    );

    // Relanzamiento explícito global de inciertas.
    let plan = plan_project(fx.project(), &config).unwrap();
    let bible_key = fingerprint_of(&plan, StageKind::Bible, UnitScope::Chapter(chapter));
    fx.set_unit_state(
        UnitState {
            stage: StageKind::Bible,
            scope: UnitScope::Chapter(chapter),
            status: UnitStatus::Uncertain,
            input_key: Some(bible_key),
        },
        &[],
    );
    let relaunch_uncertain = RunOptions::default()
        .with_authorization(authorization(chapter))
        .relaunch_uncertain();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &relaunch_uncertain, None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(driver.calls(), 3);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Current)
    );

    // Una edición posterior invalida la unidad remota sin llamar al doble.
    let r1 = fx.region_ids[0];
    fx.edit_region(r1, |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("texto editado"), None);
    });
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Bible, UnitScope::Chapter(chapter)).state,
        PlanState::Stale
    );
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::local_only(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::DeferredRemote)
    );
    assert_eq!(report.deferred_remote, 1);
    assert_eq!(
        driver.calls(),
        3,
        "la invalidación no inicia llamadas remotas"
    );
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Stale)
    );

    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::PendingConsent)
    );
    assert_eq!(driver.calls(), 3);
}

// ---------------------------------------------------------------------------
// 6. Tabla de invalidación

fn key_map(plan: &[UnitPlan]) -> BTreeMap<UnitKey, Fingerprint> {
    plan.iter()
        .map(|entry| (entry.unit.key.clone(), entry.unit.input_key))
        .collect()
}

fn changed_keys(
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

fn expected_keys(items: &[(StageKind, UnitScope)]) -> BTreeSet<UnitKey> {
    items
        .iter()
        .map(|(stage, scope)| UnitKey::new(*stage, scope.clone()))
        .collect()
}

#[test]
fn invalidation_table_is_local_and_prefix_aware() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r1 = fx.region_ids[0];
    let r2 = fx.region_ids[1];
    let ch = fx.chapter_id;
    let config = PipelineConfig::default();

    let plan_base = plan_project(fx.project(), &config).unwrap();
    let base = key_map(&plan_base);

    // (a) Caja/geometría de una región.
    fx.edit_region(r1, |region| {
        region.geometry_mut().set_by_human(
            RegionGeometry::from_bbox(rect(110.0, 110.0, 210.0, 160.0)),
            Some(hash(10)),
        );
    });
    let after = key_map(&plan_project(fx.project(), &config).unwrap());
    assert_eq!(
        changed_keys(&base, &after),
        expected_keys(&[
            (StageKind::Detect, UnitScope::Region(r1)),
            (StageKind::BubbleSeg, UnitScope::Region(r1)),
            (StageKind::PanelsOrder, UnitScope::Page(p1)),
            (StageKind::Classify, UnitScope::Region(r1)),
            (StageKind::Ocr, UnitScope::Region(r1)),
            (StageKind::Budget, UnitScope::Region(r1)),
            (StageKind::Translate, UnitScope::Batch(vec![p1])),
            (StageKind::SfxAnchor, UnitScope::Page(p1)),
            (StageKind::Typeset, UnitScope::Page(p1)),
            (StageKind::Export, UnitScope::Chapter(ch)),
        ])
    );

    // (b) Máscara de globo de una región.
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.replace_region_mask(r1, p1, AssetRole::BubbleMask, b"bubble-mask-1-v2");
    let after = key_map(&plan_project(fx.project(), &config).unwrap());
    assert_eq!(
        changed_keys(&before, &after),
        expected_keys(&[
            (StageKind::Classify, UnitScope::Region(r1)),
            (StageKind::EffectiveClassification, UnitScope::Region(r1)),
            (StageKind::Clean, UnitScope::Page(p1)),
            (StageKind::Budget, UnitScope::Region(r1)),
            (StageKind::Translate, UnitScope::Batch(vec![p1])),
            (StageKind::SfxAnchor, UnitScope::Page(p1)),
            (StageKind::Typeset, UnitScope::Page(p1)),
            (StageKind::Export, UnitScope::Chapter(ch)),
        ])
    );

    // (b') Máscara de texto: además de la máscara de globo, afecta a la
    // segmentación de globos.
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.replace_region_mask(r1, p1, AssetRole::TextMask, b"text-mask-1-v2");
    let after = key_map(&plan_project(fx.project(), &config).unwrap());
    assert_eq!(
        changed_keys(&before, &after),
        expected_keys(&[
            (StageKind::BubbleSeg, UnitScope::Region(r1)),
            (StageKind::Classify, UnitScope::Region(r1)),
            (StageKind::EffectiveClassification, UnitScope::Region(r1)),
            (StageKind::Clean, UnitScope::Page(p1)),
            (StageKind::Budget, UnitScope::Region(r1)),
            (StageKind::Translate, UnitScope::Batch(vec![p1])),
            (StageKind::SfxAnchor, UnitScope::Page(p1)),
            (StageKind::Typeset, UnitScope::Page(p1)),
            (StageKind::Export, UnitScope::Chapter(ch)),
        ])
    );

    // (c) Orden/secuencia de lectura: prefijo del capítulo. La limpieza y la
    // composición dependen de la clasificación efectiva y de la biblia.
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.edit_region(r1, |region| {
        region.set_reading_order(5);
    });
    let after = key_map(&plan_project(fx.project(), &config).unwrap());
    assert_eq!(
        changed_keys(&before, &after),
        expected_keys(&[
            (StageKind::PanelsOrder, UnitScope::Page(p1)),
            (StageKind::Bible, UnitScope::Chapter(ch)),
            (StageKind::EffectiveClassification, UnitScope::Region(r1)),
            (StageKind::EffectiveClassification, UnitScope::Region(r2)),
            (StageKind::Clean, UnitScope::Page(p1)),
            (StageKind::Clean, UnitScope::Page(p2)),
            (StageKind::Budget, UnitScope::Region(r1)),
            (StageKind::Budget, UnitScope::Region(r2)),
            (StageKind::Translate, UnitScope::Batch(vec![p1])),
            (StageKind::Translate, UnitScope::Batch(vec![p2])),
            (StageKind::ResolveNotes, UnitScope::Chapter(ch)),
            (StageKind::SfxAnchor, UnitScope::Page(p1)),
            (StageKind::SfxAnchor, UnitScope::Page(p2)),
            (StageKind::Typeset, UnitScope::Page(p1)),
            (StageKind::Typeset, UnitScope::Page(p2)),
            (StageKind::Export, UnitScope::Chapter(ch)),
        ])
    );

    // (d) Fuente/tipografía en la configuración.
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    let mut typography_config = config.clone();
    typography_config.set_typography(TypographyConfig {
        font: Some(FontSpec {
            family: "Prueba".to_owned(),
            fingerprint: hash(77),
            face_index: 0,
        }),
        ..TypographyConfig::default()
    });
    let after = key_map(&plan_project(fx.project(), &typography_config).unwrap());
    assert_eq!(
        changed_keys(&before, &after),
        expected_keys(&[
            (StageKind::Budget, UnitScope::Region(r1)),
            (StageKind::Budget, UnitScope::Region(r2)),
            (StageKind::Translate, UnitScope::Batch(vec![p1])),
            (StageKind::Translate, UnitScope::Batch(vec![p2])),
            (StageKind::SfxAnchor, UnitScope::Page(p1)),
            (StageKind::SfxAnchor, UnitScope::Page(p2)),
            (StageKind::Typeset, UnitScope::Page(p1)),
            (StageKind::Typeset, UnitScope::Page(p2)),
            (StageKind::Export, UnitScope::Chapter(ch)),
        ])
    );

    // (e) Texto fuente.
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.edit_region(r1, |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("texto actualizado 1"), Some(hash(13)));
    });
    let after = key_map(&plan_project(fx.project(), &config).unwrap());
    assert_eq!(
        changed_keys(&before, &after),
        expected_keys(&[
            (StageKind::Bible, UnitScope::Chapter(ch)),
            (StageKind::EffectiveClassification, UnitScope::Region(r1)),
            (StageKind::EffectiveClassification, UnitScope::Region(r2)),
            (StageKind::Clean, UnitScope::Page(p1)),
            (StageKind::Clean, UnitScope::Page(p2)),
            (StageKind::Budget, UnitScope::Region(r1)),
            (StageKind::Budget, UnitScope::Region(r2)),
            (StageKind::Translate, UnitScope::Batch(vec![p1])),
            (StageKind::Translate, UnitScope::Batch(vec![p2])),
            (StageKind::SfxAnchor, UnitScope::Page(p1)),
            (StageKind::SfxAnchor, UnitScope::Page(p2)),
            (StageKind::Typeset, UnitScope::Page(p1)),
            (StageKind::Typeset, UnitScope::Page(p2)),
            (StageKind::Export, UnitScope::Chapter(ch)),
        ])
    );

    // (f) Parche de limpieza.
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    let patch_id = fx.patch_id;
    fx.replace_patch_mask(patch_id, p1, b"patch-mask-1-v2");
    let after = key_map(&plan_project(fx.project(), &config).unwrap());
    assert_eq!(
        changed_keys(&before, &after),
        expected_keys(&[
            (StageKind::Clean, UnitScope::Page(p1)),
            (StageKind::Typeset, UnitScope::Page(p1)),
            (StageKind::Export, UnitScope::Chapter(ch)),
        ])
    );
}

#[test]
fn edit_marks_remote_units_stale_without_calling_drivers() {
    let mut fx = fixture();
    let ch = fx.chapter_id;
    let config = PipelineConfig::default();
    let plan = plan_project(fx.project(), &config).unwrap();
    let mut remote_units: Vec<(StageKind, UnitScope)> = Vec::new();
    remote_units.push((StageKind::Bible, UnitScope::Chapter(ch)));
    for entry in &plan {
        if entry.unit.key.stage == StageKind::Translate {
            remote_units.push((StageKind::Translate, entry.unit.key.scope.clone()));
        }
    }
    assert_eq!(remote_units.len(), 3);
    for (stage, scope) in &remote_units {
        let key = fingerprint_of(&plan, *stage, scope.clone());
        fx.set_unit_state(
            UnitState {
                stage: *stage,
                scope: scope.clone(),
                status: UnitStatus::Current,
                input_key: Some(key),
            },
            &[],
        );
    }
    let plan_current = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan_current, StageKind::Bible, UnitScope::Chapter(ch)).state,
        PlanState::Current
    );

    // Una edición de texto fuente cambia el prefijo y marca obsoletas las
    // unidades remotas sin ejecutarlas.
    let r1 = fx.region_ids[0];
    fx.edit_region(r1, |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("nuevo guion"), None);
    });
    let plan_after = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan_after, StageKind::Bible, UnitScope::Chapter(ch)).state,
        PlanState::Stale
    );

    let bible_driver = TestDriver::new(StageKind::Bible, |_input| noop());
    let translate_driver = TestDriver::new(StageKind::Translate, |_input| noop());
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(bible_driver.clone());
    orchestrator.register_shared(translate_driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::local_only(), None)
        .unwrap();
    assert_eq!(bible_driver.calls(), 0);
    assert_eq!(translate_driver.calls(), 0);
    assert_eq!(report.deferred_remote, 3);
    for (stage, scope) in &remote_units {
        assert_eq!(
            fx.unit_status(*stage, scope.clone()),
            Some(UnitStatus::Stale)
        );
        assert_eq!(
            report.outcome_for(&unit_key(*stage, scope.clone())),
            Some(UnitOutcome::DeferredRemote)
        );
    }

    // Sin `local_only` pero sin consentimiento: tampoco se llama.
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(bible_driver.calls(), 0);
    assert_eq!(translate_driver.calls(), 0);
    assert_eq!(report.pending_consent, 3);
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Bible, UnitScope::Chapter(ch))),
        Some(UnitOutcome::PendingConsent)
    );
}

// ---------------------------------------------------------------------------
// 7. Concurrencia y entrada asíncrona

#[test]
fn concurrency_limits_bound_pages_in_flight_and_cpu_tasks() {
    // Límites (1,2) y (2,1): las dos unidades no deben solaparse.
    for (pages_limit, cpu_limit) in [(1usize, 2usize), (2, 1)] {
        let mut fx = fixture();
        let active = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(AtomicUsize::new(0));
        let started = Gate::new();
        let release = Gate::new();
        let second = Gate::new();
        let handler_active = Arc::clone(&active);
        let handler_max = Arc::clone(&max_seen);
        let handler_entered = Arc::clone(&entered);
        let handler_started = Arc::clone(&started);
        let handler_release = Arc::clone(&release);
        let handler_second = Arc::clone(&second);
        let driver = TestDriver::new(
            StageKind::Classify,
            move |input| -> Result<Box<dyn StageOutcome>, StageError> {
                match &input.unit.scope {
                    UnitScope::Region(_) => {}
                    _ => panic!("Classify debe planificarse por región"),
                }
                let call = handler_entered.fetch_add(1, Ordering::SeqCst);
                let now = handler_active.fetch_add(1, Ordering::SeqCst) + 1;
                handler_max.fetch_max(now, Ordering::SeqCst);
                if call == 0 {
                    handler_started.release();
                    assert!(
                        handler_release.wait(Duration::from_secs(5)),
                        "la prueba debe liberar la compuerta"
                    );
                } else {
                    handler_second.release();
                }
                handler_active.fetch_sub(1, Ordering::SeqCst);
                Ok(Box::new(NoopOutcome))
            },
        );
        let mut orchestrator = Orchestrator::new(PipelineConfig::new(
            ConcurrencyLimits::new(pages_limit, cpu_limit).unwrap(),
        ));
        orchestrator.register_shared(driver.clone());
        let project = fx.take_project();
        let run_thread = std::thread::spawn(move || {
            let mut project = project;
            let report = orchestrator
                .run_blocking(&mut project, &RunOptions::default(), None)
                .unwrap();
            (project, report, driver)
        });
        assert!(
            started.wait(Duration::from_secs(5)),
            "la primera unidad debe comenzar"
        );
        let overlapped = second.wait(Duration::from_millis(150));
        release.release();
        let (project, report, driver) = run_thread.join().unwrap();
        assert!(
            !overlapped,
            "los límites ({pages_limit},{cpu_limit}) no deben admitir dos unidades en paralelo"
        );
        assert_eq!(driver.calls(), 2);
        assert_eq!(report.executed, 2);
        assert_eq!(max_seen.load(Ordering::SeqCst), 1);
        drop(project);
    }

    // Con ambos límites en 2, las dos páginas avanzan en paralelo de forma
    // determinista: ambas deben encontrarse en el punto de rendezvous.
    let mut fx = fixture();
    let active = Arc::new(AtomicUsize::new(0));
    let max_seen = Arc::new(AtomicUsize::new(0));
    let rendezvous = Rendezvous::new(2);
    let handler_active = Arc::clone(&active);
    let handler_max = Arc::clone(&max_seen);
    let driver = TestDriver::new(
        StageKind::Classify,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            match &input.unit.scope {
                UnitScope::Region(_) => {}
                _ => panic!("Classify debe planificarse por región"),
            }
            let now = handler_active.fetch_add(1, Ordering::SeqCst) + 1;
            handler_max.fetch_max(now, Ordering::SeqCst);
            assert!(
                rendezvous.arrive(Duration::from_secs(5)),
                "ambas unidades deben ejecutarse en paralelo"
            );
            handler_active.fetch_sub(1, Ordering::SeqCst);
            Ok(Box::new(NoopOutcome))
        },
    );
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap()));
    orchestrator.register_shared(driver);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.failed, 0);
    assert_eq!(report.executed, 2);
    assert_eq!(max_seen.load(Ordering::SeqCst), 2);
}

#[test]
fn serializes_units_sharing_page_and_bounds_real_pages() {
    // (2,2): dos páginas en paralelo, pero las dos unidades de p1 se
    // serializan. Las dos primeras unidades (p1 y p2) se encuentran en un
    // rendezvous determinista.
    {
        let mut fx = fixture();
        let p1 = fx.page_ids[0];
        let p2 = fx.page_ids[1];
        let panel = fx.panel_ids[0];
        let region_1 = fx.region_ids[0];
        let region_2 = fx.region_ids[1];
        let extra = fx.add_region_to_page(p1, panel);
        assert_ne!(extra, region_1);

        let calls = Arc::new(AtomicUsize::new(0));
        let active_tasks = Arc::new(AtomicUsize::new(0));
        let max_tasks = Arc::new(AtomicUsize::new(0));
        let active_pages = Arc::new(Mutex::new(BTreeSet::<PageId>::new()));
        let max_pages = Arc::new(AtomicUsize::new(0));
        let rendezvous = Rendezvous::new(2);
        let handler_calls = Arc::clone(&calls);
        let handler_tasks = Arc::clone(&active_tasks);
        let handler_max_tasks = Arc::clone(&max_tasks);
        let handler_pages = Arc::clone(&active_pages);
        let handler_max_pages = Arc::clone(&max_pages);
        let driver = TestDriver::new(
            StageKind::Classify,
            move |input| -> Result<Box<dyn StageOutcome>, StageError> {
                let region_id = match &input.unit.scope {
                    UnitScope::Region(region_id) => *region_id,
                    _ => panic!("Classify debe planificarse por región"),
                };
                let page_id = input
                    .chapter
                    .pages
                    .iter()
                    .find(|page| page.regions.iter().any(|region| region.id() == region_id))
                    .map(|page| page.page.id())
                    .expect("la región debe estar en el capítulo");
                let call = handler_calls.fetch_add(1, Ordering::SeqCst);
                let now = handler_tasks.fetch_add(1, Ordering::SeqCst) + 1;
                handler_max_tasks.fetch_max(now, Ordering::SeqCst);
                {
                    let mut pages = handler_pages
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    assert!(
                        pages.insert(page_id),
                        "la misma página no debe estar dos veces en vuelo"
                    );
                    handler_max_pages.fetch_max(pages.len(), Ordering::SeqCst);
                }
                if call < 2 {
                    assert!(
                        rendezvous.arrive(Duration::from_secs(5)),
                        "las dos primeras unidades deben coincidir en el rendezvous"
                    );
                }
                {
                    let mut pages = handler_pages
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    pages.remove(&page_id);
                }
                handler_tasks.fetch_sub(1, Ordering::SeqCst);
                Ok(Box::new(ProposeKindOutcome {
                    region_id,
                    kind: RegionKind::NarrationBox,
                }))
            },
        );
        let mut orchestrator =
            Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap()));
        orchestrator.register_shared(driver);
        let report = orchestrator
            .run_blocking(fx.project_mut(), &RunOptions::default(), None)
            .unwrap();
        assert_eq!(report.executed, 3);
        assert_eq!(report.discarded, 0);
        assert_eq!(report.failed, 0);
        assert_eq!(max_tasks.load(Ordering::SeqCst), 2);
        assert_eq!(max_pages.load(Ordering::SeqCst), 2);
        for (page_id, region_id) in [(p1, region_1), (p1, extra), (p2, region_2)] {
            assert_eq!(
                fx.unit_status(StageKind::Classify, UnitScope::Region(region_id)),
                Some(UnitStatus::Current),
                "todas las unidades deben confirmarse con la instantánea refrescada"
            );
            assert_eq!(
                fx.region(page_id, region_id).kind().value(),
                &RegionKind::NarrationBox
            );
        }
    }

    // (1,2): una sola página en vuelo aunque haya dos tareas CPU. La primera
    // unidad se bloquea en una compuerta y se comprueba que no entra otra.
    {
        let mut fx = fixture();
        let p1 = fx.page_ids[0];
        let p2 = fx.page_ids[1];
        let panel = fx.panel_ids[0];
        let region_1 = fx.region_ids[0];
        let region_2 = fx.region_ids[1];
        let extra = fx.add_region_to_page(p1, panel);
        assert_ne!(extra, region_1);

        let entered = Arc::new(AtomicUsize::new(0));
        let started = Gate::new();
        let release = Gate::new();
        let second = Gate::new();
        let active_tasks = Arc::new(AtomicUsize::new(0));
        let max_tasks = Arc::new(AtomicUsize::new(0));
        let active_pages = Arc::new(Mutex::new(BTreeSet::<PageId>::new()));
        let max_pages = Arc::new(AtomicUsize::new(0));
        let handler_entered = Arc::clone(&entered);
        let handler_started = Arc::clone(&started);
        let handler_release = Arc::clone(&release);
        let handler_second = Arc::clone(&second);
        let handler_tasks = Arc::clone(&active_tasks);
        let handler_max_tasks = Arc::clone(&max_tasks);
        let handler_pages = Arc::clone(&active_pages);
        let handler_max_pages = Arc::clone(&max_pages);
        let driver = TestDriver::new(
            StageKind::Classify,
            move |input| -> Result<Box<dyn StageOutcome>, StageError> {
                let region_id = match &input.unit.scope {
                    UnitScope::Region(region_id) => *region_id,
                    _ => panic!("Classify debe planificarse por región"),
                };
                let page_id = input
                    .chapter
                    .pages
                    .iter()
                    .find(|page| page.regions.iter().any(|region| region.id() == region_id))
                    .map(|page| page.page.id())
                    .expect("la región debe estar en el capítulo");
                let call = handler_entered.fetch_add(1, Ordering::SeqCst);
                let now = handler_tasks.fetch_add(1, Ordering::SeqCst) + 1;
                handler_max_tasks.fetch_max(now, Ordering::SeqCst);
                {
                    let mut pages = handler_pages
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    assert!(
                        pages.insert(page_id),
                        "la misma página no debe estar dos veces en vuelo"
                    );
                    handler_max_pages.fetch_max(pages.len(), Ordering::SeqCst);
                }
                if call == 0 {
                    handler_started.release();
                    assert!(
                        handler_release.wait(Duration::from_secs(5)),
                        "la prueba debe liberar la compuerta"
                    );
                } else {
                    handler_second.release();
                }
                {
                    let mut pages = handler_pages
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    pages.remove(&page_id);
                }
                handler_tasks.fetch_sub(1, Ordering::SeqCst);
                Ok(Box::new(ProposeKindOutcome {
                    region_id,
                    kind: RegionKind::NarrationBox,
                }))
            },
        );
        let mut orchestrator =
            Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 2).unwrap()));
        orchestrator.register_shared(driver.clone());
        let project = fx.take_project();
        let run_thread = std::thread::spawn(move || {
            let mut project = project;
            let report = orchestrator
                .run_blocking(&mut project, &RunOptions::default(), None)
                .unwrap();
            (project, report, driver)
        });
        assert!(
            started.wait(Duration::from_secs(5)),
            "la primera unidad debe comenzar"
        );
        let overlapped = second.wait(Duration::from_millis(150));
        release.release();
        let (project, report, driver) = run_thread.join().unwrap();
        assert!(
            !overlapped,
            "pages_in_flight=1 no debe admitir otra página en paralelo"
        );
        assert_eq!(driver.calls(), 3);
        assert_eq!(report.executed, 3);
        assert_eq!(report.discarded, 0);
        assert_eq!(report.failed, 0);
        assert_eq!(max_tasks.load(Ordering::SeqCst), 1);
        assert_eq!(max_pages.load(Ordering::SeqCst), 1);
        for (page_id, region_id) in [(p1, region_1), (p1, extra), (p2, region_2)] {
            assert_eq!(
                project
                    .unit_states()
                    .unwrap()
                    .into_iter()
                    .find(|unit| {
                        unit.state.stage == StageKind::Classify
                            && unit.state.scope == UnitScope::Region(region_id)
                    })
                    .map(|unit| unit.state.status),
                Some(UnitStatus::Current),
                "todas las unidades deben confirmarse con la instantánea refrescada"
            );
            let (page, _) = project.page(page_id).unwrap();
            let region = page
                .regions
                .into_iter()
                .find(|region| region.id() == region_id)
                .expect("la región debe existir");
            assert_eq!(region.kind().value(), &RegionKind::NarrationBox);
        }
        drop(project);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn async_entry_does_not_block_worker_and_matches_blocking_result() {
    let config = PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap());

    // Ruta bloqueante.
    let mut fx_blocking = fixture();
    let blocking_driver = TestDriver::new(StageKind::Classify, |_input| noop());
    let mut blocking_orchestrator = Orchestrator::new(config.clone());
    blocking_orchestrator.register_shared(blocking_driver);
    let blocking_report = blocking_orchestrator
        .run_blocking(fx_blocking.project_mut(), &RunOptions::default(), None)
        .unwrap();

    // Ruta asíncrona: el trabajador bloqueante espera una compuerta que libera
    // un temporizador de Tokio. Si `run_async` bloqueara el trabajador async
    // del runtime `current_thread`, el temporizador no avanzaría.
    let mut fx_async = fixture();
    let gate = Gate::new();
    let timer_fired = Arc::new(AtomicBool::new(false));
    let observed_timer = Arc::new(AtomicBool::new(false));
    let handler_gate = Arc::clone(&gate);
    let handler_timer = Arc::clone(&timer_fired);
    let handler_observed = Arc::clone(&observed_timer);
    let async_driver = TestDriver::new(
        StageKind::Classify,
        move |_input| -> Result<Box<dyn StageOutcome>, StageError> {
            assert!(
                handler_gate.wait(Duration::from_secs(5)),
                "la prueba debe liberar la compuerta"
            );
            handler_observed.store(handler_timer.load(Ordering::SeqCst), Ordering::SeqCst);
            noop()
        },
    );
    let async_orchestrator = {
        let mut orchestrator = Orchestrator::new(config);
        orchestrator.register_shared(async_driver);
        orchestrator
    };
    let project = fx_async.take_project();
    let run_future = async_orchestrator.run_async(project, RunOptions::default(), None);
    let checker_gate = Arc::clone(&gate);
    let checker_timer = Arc::clone(&timer_fired);
    let checker = async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        checker_timer.store(true, Ordering::SeqCst);
        checker_gate.release();
    };
    let (async_result, _) = tokio::join!(run_future, checker);
    let (project_async, async_report) = async_result.unwrap();
    assert!(
        observed_timer.load(Ordering::SeqCst),
        "el temporizador async debe avanzar mientras la etapa bloqueante corre"
    );
    // Los dos proyectos temporales tienen IDs distintos: se comparan los
    // resultados normalizados (etapa, forma de alcance y resultado) y los
    // contadores, no los IDs ni las huellas.
    assert_eq!(
        normalized_outcomes(&async_report),
        normalized_outcomes(&blocking_report)
    );
    assert_eq!(async_report.executed, blocking_report.executed);
    assert_eq!(async_report.reused, blocking_report.reused);
    assert_eq!(async_report.failed, blocking_report.failed);
    assert_eq!(async_report.discarded, blocking_report.discarded);
    assert_eq!(async_report.uncertain, blocking_report.uncertain);
    assert_eq!(
        async_report.pending_consent,
        blocking_report.pending_consent
    );
    assert_eq!(async_report.executed, 2);
    assert_eq!(async_report.failed, 0);
    drop(project_async);
}

// ---------------------------------------------------------------------------
// 8. Protección de campos humanos y aprobaciones en la confirmación

#[test]
fn confirmation_preserves_human_fields_and_approvals() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r1 = fx.region_ids[0];
    let r2 = fx.region_ids[1];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());

    let (_, revisions_before) = fx.project().page(p1).unwrap();
    let page_revision_before = revisions_before.page(p1).unwrap();

    let driver = TestDriver::new(
        StageKind::Ocr,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            let region_id = match &input.unit.scope {
                UnitScope::Region(region_id) => *region_id,
                _ => panic!("Ocr debe planificarse por región"),
            };
            let text = if region_id == r1 {
                "propuesta máquina 1"
            } else {
                "propuesta máquina 2"
            };
            Ok(Box::new(ProposeSourceTextOutcome {
                region_id,
                text: text.to_owned(),
                provenance: AutomaticProvenance::Model,
            }))
        },
    );
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.executed, 2);
    assert_eq!(driver.calls(), 2);

    let (page_1, revisions_after_1) = fx.project().page(p1).unwrap();
    let region_1 = page_1
        .regions
        .iter()
        .find(|region| region.id() == r1)
        .unwrap();
    assert_eq!(
        region_1.source_text().value().unwrap().as_str(),
        "texto humano 1"
    );
    assert!(region_1.source_text().tracked().unwrap().is_protected());
    assert_eq!(
        region_1.translation().value().unwrap().as_str(),
        "traducción humana 1"
    );
    assert_eq!(
        region_1.review().status(),
        ReviewStatus::Approved { revision: hash(5) }
    );
    assert_eq!(
        revisions_after_1.page(p1).unwrap(),
        page_revision_before,
        "una propuesta rechazada no cambia la página ni sus revisiones"
    );

    // La región de la página 2 no tenía decisión humana: la propuesta se aplica.
    let (page_2, revisions_after_2) = fx.project().page(p2).unwrap();
    let region_2 = page_2
        .regions
        .iter()
        .find(|region| region.id() == r2)
        .unwrap();
    assert_eq!(
        region_2.source_text().value().unwrap().as_str(),
        "propuesta máquina 2"
    );
    assert!(
        revisions_after_2.page(p2).unwrap() > page_revision_before,
        "una propuesta aplicada avanza la revisión de su página"
    );
    assert_eq!(
        fx.unit_status(StageKind::Ocr, UnitScope::Region(r1)),
        Some(UnitStatus::Current)
    );
    assert_eq!(
        fx.unit_status(StageKind::Ocr, UnitScope::Region(r2)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 9. Confirmación del pipeline: escrituras no permitidas

#[test]
fn pipeline_confirmation_rejects_forbidden_edits() {
    let edits = [
        ForbiddenEdit::SetByHumanProtected,
        ForbiddenEdit::SetByHumanAutomatic,
        ForbiddenEdit::ConfirmByHuman,
        ForbiddenEdit::Approve,
        ForbiddenEdit::MarkReviewed,
        ForbiddenEdit::PutRegion,
        ForbiddenEdit::RemoveRegion,
    ];
    for edit in edits {
        let mut fx = fixture();
        let p1 = fx.page_ids[0];
        let p2 = fx.page_ids[1];
        let r1 = fx.region_ids[0];
        let r2 = fx.region_ids[1];
        let chapter = fx.chapter_id;
        let rev_p1 = fx.page_revision(p1);
        let rev_p2 = fx.page_revision(p2);
        let region_p1_before = fx.region(p1, r1);
        let region_p2_before = fx.region(p2, r2);
        let commit_before = fx.project().revisions().unwrap().commit();
        let driver = TestDriver::new(StageKind::ResolveNotes, move |_input| {
            Ok(Box::new(ForbiddenEditOutcome {
                region_id: r2,
                protected_region: r1,
                edit,
            }))
        });
        let mut orchestrator =
            Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
        orchestrator.register_shared(driver);
        let result = orchestrator.run_blocking(fx.project_mut(), &RunOptions::default(), None);
        assert!(
            matches!(
                &result,
                Err(PipelineError::Store(StoreError::UnguardedWrite))
            ),
            "la edición prohibida {edit:?} debe fallar con UnguardedWrite: {result:?}"
        );
        assert_eq!(
            fx.unit_status(StageKind::ResolveNotes, UnitScope::Chapter(chapter)),
            None,
            "una confirmación rechazada no guarda estado"
        );
        assert_eq!(fx.page_revision(p1), rev_p1);
        assert_eq!(fx.page_revision(p2), rev_p2);
        assert_eq!(
            fx.project().revisions().unwrap().commit(),
            commit_before,
            "la transacción fallida no crea revisión"
        );
        assert_eq!(fx.region(p1, r1), region_p1_before);
        assert_eq!(fx.region(p2, r2), region_p2_before);
    }
}

// ---------------------------------------------------------------------------
// 10. Vigencia coherente de entradas y alcances

#[test]
fn edit_triggered_on_planned_event_prevents_confirmation_with_old_inputs() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let r1 = fx.region_ids[0];
    let root = fx.root.clone();
    let edited_revision = Arc::new(Mutex::new(None::<ProjectRevision>));
    let callback_revision = Arc::clone(&edited_revision);
    let edited = Arc::new(AtomicBool::new(false));
    let callback_edited = Arc::clone(&edited);
    let driver = TestDriver::new(StageKind::Ocr, |_input| noop());
    let callback = CallbackProgress(move |event: ProgressEvent| {
        if event.state == UnitProgress::Planned
            && event.unit == unit_key(StageKind::Ocr, UnitScope::Region(r1))
            && !callback_edited.swap(true, Ordering::SeqCst)
        {
            let (mut other, _) = Project::open(&root).unwrap();
            let command = CommandKind::new("test.planned-edit").unwrap();
            let precondition = other.revisions().unwrap().expect_all();
            other
                .commit(precondition, &command, |writer| {
                    writer.update_region(r1, |region| {
                        region
                            .source_text_mut()
                            .set_by_human(EditorialText::new("edición antes del despacho"), None);
                        Ok(())
                    })
                })
                .unwrap();
            *callback_revision
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                other.page(p1).unwrap().1.page(p1);
        }
    });
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register_shared(driver);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), Some(&callback))
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Ocr, UnitScope::Region(r1))),
        Some(UnitOutcome::Discarded)
    );
    assert_eq!(report.discarded, 1);
    assert_eq!(fx.unit_status(StageKind::Ocr, UnitScope::Region(r1)), None);
    assert_eq!(
        fx.region(p1, r1).source_text().value().unwrap().as_str(),
        "edición antes del despacho"
    );
    assert_eq!(
        fx.page_revision(p1),
        edited_revision
            .lock()
            .unwrap()
            .expect("el callback capturó la revisión")
    );
    assert!(edited.load(Ordering::SeqCst));
}

#[test]
fn edit_outside_translate_batch_discards_late_result() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let chapter = fx.chapter_id;
    let root = fx.root.clone();
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = TestDriver::new(
        StageKind::Translate,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            if matches!(&input.unit.scope, UnitScope::Batch(pages) if pages.as_slice() == [p1].as_slice())
            {
                let (mut other, _) = Project::open(&root).unwrap();
                let command = CommandKind::new("test.outside-batch-edit").unwrap();
                let precondition = other.revisions().unwrap().expect_all();
                other
                    .commit(precondition, &command, |writer| {
                        writer.update_region(r2, |region| {
                            region
                                .source_text_mut()
                                .set_by_human(EditorialText::new("edición fuera del lote"), None);
                            Ok(())
                        })
                    })
                    .unwrap();
            }
            noop()
        },
    );
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver);
    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Translate, UnitScope::Batch(vec![p1]))),
        Some(UnitOutcome::Discarded)
    );
    assert_eq!(
        fx.unit_status(StageKind::Translate, UnitScope::Batch(vec![p1])),
        Some(UnitStatus::Uncertain),
        "el intento remoto enviado sigue siendo incierto tras descartar su resultado"
    );
    let (page_2, _) = fx.project().page(p2).unwrap();
    let region_2 = page_2
        .regions
        .iter()
        .find(|region| region.id() == r2)
        .unwrap();
    assert_eq!(
        region_2.source_text().value().unwrap().as_str(),
        "edición fuera del lote"
    );
}

#[test]
fn chapter_guide_change_during_typeset_or_budget_discards_late_result() {
    for stage in [StageKind::Typeset, StageKind::Budget] {
        let mut fx = fixture();
        let root = fx.root.clone();
        let edited = Arc::new(AtomicBool::new(false));
        let handler_edited = Arc::clone(&edited);
        let first_key = {
            let plan = plan_project(
                fx.project(),
                &PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()),
            )
            .unwrap();
            plan.into_iter()
                .find(|entry| entry.unit.key.stage == stage)
                .expect("la etapa debe planificarse")
                .unit
                .key
        };
        let driver = TestDriver::new(stage, move |_input| {
            if !handler_edited.swap(true, Ordering::SeqCst) {
                let (mut other, _) = Project::open(&root).unwrap();
                let (content, _) = other.load().unwrap();
                let mut updated = content.chapter.clone();
                updated.style = ChapterStyle {
                    target: Some(TargetLanguage::EuropeanSpanish),
                };
                let command = CommandKind::new("test.chapter-style-edit").unwrap();
                let precondition = other.revisions().unwrap().expect_all();
                other
                    .commit(precondition, &command, |writer| {
                        writer.put_chapter(&updated)
                    })
                    .unwrap();
            }
            noop()
        });
        let mut orchestrator =
            Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
        orchestrator.register_shared(driver);
        let report = orchestrator
            .run_blocking(fx.project_mut(), &RunOptions::default(), None)
            .unwrap();
        assert_eq!(
            report.outcome_for(&first_key),
            Some(UnitOutcome::Discarded),
            "un cambio de guía de capítulo invalida {stage:?}"
        );
        assert_eq!(fx.unit_status(stage, first_key.scope.clone()), None);
        let (content, _) = fx.project().load().unwrap();
        assert_eq!(
            content.chapter.style.target,
            Some(TargetLanguage::EuropeanSpanish)
        );
    }
}

#[test]
fn typeset_page_discards_result_after_edit_on_other_page() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r1 = fx.region_ids[0];
    let r2 = fx.region_ids[1];
    let root = fx.root.clone();
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let started = Gate::new();
    let release = Gate::new();
    let handler_started = Arc::clone(&started);
    let handler_release = Arc::clone(&release);
    let driver = TestDriver::new(
        StageKind::Typeset,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            if input.unit.scope == UnitScope::Page(p1) {
                handler_started.release();
                assert!(
                    handler_release.wait(Duration::from_secs(5)),
                    "la prueba debe liberar la compuerta de Typeset"
                );
                Ok(Box::new(ProposeKindOutcome {
                    region_id: r1,
                    kind: RegionKind::NarrationBox,
                }))
            } else {
                noop()
            }
        },
    );
    let p1_revision_before = fx.page_revision(p1);
    let kind_before = *fx.region(p1, r1).kind().value();
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());
    let project = fx.take_project();
    let run_thread = std::thread::spawn(move || {
        let mut project = project;
        let report = orchestrator
            .run_blocking(&mut project, &RunOptions::default(), None)
            .unwrap();
        (project, report, driver)
    });
    assert!(
        started.wait(Duration::from_secs(5)),
        "Typeset de p1 debe comenzar"
    );

    let (mut other, _) = Project::open(&root).unwrap();
    let command = CommandKind::new("test.edit-p2-during-typeset").unwrap();
    let precondition = other.revisions().unwrap().expect_all();
    other
        .commit(precondition, &command, |writer| {
            writer.update_region(r2, |region| {
                region
                    .source_text_mut()
                    .set_by_human(EditorialText::new("edición en p2"), None);
                Ok(())
            })
        })
        .unwrap();
    let commit_after_edit = other.revisions().unwrap().commit();
    drop(other);
    release.release();

    let (project, report, _) = run_thread.join().unwrap();
    let key = unit_key(StageKind::Typeset, UnitScope::Page(p1));
    assert_eq!(
        report.outcome_for(&key),
        Some(UnitOutcome::Discarded),
        "Typeset p1 debe descartarse si cambia una página de su huella"
    );
    assert_eq!(
        project.revisions().unwrap().commit(),
        commit_after_edit,
        "el resultado descartado no crea revisión"
    );
    let plan = plan_project(&project, &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Typeset, UnitScope::Page(p1)).state,
        PlanState::Pending,
        "la unidad descartada no queda vigente"
    );
    let states = project.unit_states().unwrap();
    assert!(
        states.iter().all(|unit| {
            !(unit.state.stage == StageKind::Typeset && unit.state.scope == UnitScope::Page(p1))
        }),
        "la unidad descartada no guarda estado ni salida"
    );
    let (page_1, _) = project.page(p1).unwrap();
    assert_eq!(page_1.page.id(), p1);
    let region_1 = page_1
        .regions
        .iter()
        .find(|region| region.id() == r1)
        .expect("r1 debe existir");
    assert_eq!(
        region_1.kind().value(),
        &kind_before,
        "el resultado atrasado no aplica propuestas"
    );
    let (page_2, _) = project.page(p2).unwrap();
    let region_2 = page_2
        .regions
        .iter()
        .find(|region| region.id() == r2)
        .expect("r2 debe existir");
    assert_eq!(
        region_2.source_text().value().unwrap().as_str(),
        "edición en p2"
    );
    assert_eq!(
        project.page(p1).unwrap().1.page(p1),
        Some(p1_revision_before),
        "Typeset no avanza la revisión de p1"
    );
}

#[test]
fn ocr_discards_result_after_chapter_source_language_change() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let r1 = fx.region_ids[0];
    let root = fx.root.clone();
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let started = Gate::new();
    let release = Gate::new();
    let handler_started = Arc::clone(&started);
    let handler_release = Arc::clone(&release);
    let driver = TestDriver::new(
        StageKind::Ocr,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            if input.unit.scope == UnitScope::Region(r1) {
                handler_started.release();
                assert!(
                    handler_release.wait(Duration::from_secs(5)),
                    "la prueba debe liberar la compuerta de Ocr"
                );
                Ok(Box::new(ProposeKindOutcome {
                    region_id: r1,
                    kind: RegionKind::NarrationBox,
                }))
            } else {
                noop()
            }
        },
    );
    let p1_revision_before = fx.page_revision(p1);
    let kind_before = *fx.region(p1, r1).kind().value();
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());
    let project = fx.take_project();
    let run_thread = std::thread::spawn(move || {
        let mut project = project;
        let report = orchestrator
            .run_blocking(&mut project, &RunOptions::default(), None)
            .unwrap();
        (project, report, driver)
    });
    assert!(
        started.wait(Duration::from_secs(5)),
        "Ocr de r1 debe comenzar"
    );

    let (mut other, _) = Project::open(&root).unwrap();
    let (content, _) = other.load().unwrap();
    let mut updated = content.chapter.clone();
    updated.source_language = SourceLanguage::English;
    let command = CommandKind::new("test.change-source-language").unwrap();
    let precondition = other.revisions().unwrap().expect_all();
    other
        .commit(precondition, &command, |writer| {
            writer.put_chapter(&updated)
        })
        .unwrap();
    let commit_after_edit = other.revisions().unwrap().commit();
    drop(other);
    release.release();

    let (project, report, _) = run_thread.join().unwrap();
    let key = unit_key(StageKind::Ocr, UnitScope::Region(r1));
    assert_eq!(
        report.outcome_for(&key),
        Some(UnitOutcome::Discarded),
        "Ocr debe descartarse si cambia el idioma de origen del capítulo"
    );
    assert_eq!(
        project.revisions().unwrap().commit(),
        commit_after_edit,
        "el resultado descartado no crea revisión"
    );
    let plan = plan_project(&project, &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Ocr, UnitScope::Region(r1)).state,
        PlanState::Pending,
        "la unidad descartada no queda vigente"
    );
    let states = project.unit_states().unwrap();
    assert!(
        states.iter().all(|unit| {
            !(unit.state.stage == StageKind::Ocr && unit.state.scope == UnitScope::Region(r1))
        }),
        "la unidad descartada no guarda estado ni salida"
    );
    let (page_1, _) = project.page(p1).unwrap();
    let region_1 = page_1
        .regions
        .iter()
        .find(|region| region.id() == r1)
        .expect("r1 debe existir");
    assert_eq!(
        region_1.kind().value(),
        &kind_before,
        "el resultado atrasado no aplica propuestas"
    );
    let (content, _) = project.load().unwrap();
    assert_eq!(content.chapter.source_language, SourceLanguage::English);
    assert_eq!(
        project.page(p1).unwrap().1.page(p1),
        Some(p1_revision_before),
        "Ocr no avanza la revisión de p1"
    );
}

#[test]
fn remote_interruption_leaves_uncertain_without_automatic_retry() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let key = unit_key(StageKind::Bible, UnitScope::Chapter(chapter));
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = TestDriver::new(
        StageKind::Bible,
        |_input| -> Result<Box<dyn StageOutcome>, StageError> { Err(StageError::Interrupted) },
    );
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());
    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert!(report.interrupted);
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Uncertain));
    assert_eq!(report.uncertain, 1);
    assert_eq!(driver.calls(), 1);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Uncertain)
    );

    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Uncertain));
    assert_eq!(driver.calls(), 1, "no se reintenta sin relanzamiento");
}

// ---------------------------------------------------------------------------
// 11. Consentimiento, destino y modalidad remotas

#[test]
fn remote_consent_checks_target_and_image_modality_before_uncertain() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let key = unit_key(StageKind::Bible, UnitScope::Chapter(chapter));
    let driver = TestDriver::new(StageKind::Bible, |_input| noop());

    // Sin destino configurado no se despacha aunque haya autorización.
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register_shared(driver.clone());
    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingConsent));
    assert_eq!(report.pending_consent, 1);
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        None
    );

    // Destino distinto: tampoco se registra el intento incierto.
    let wrong_target = RemoteAuthorization {
        chapter_id: chapter,
        target: ProviderTarget::remote("otro", "https://otro.invalid").unwrap(),
        modalities: Modalities {
            text: true,
            images: true,
        },
    };
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());
    let options = RunOptions::default().with_authorization(wrong_target);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingConsent));
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        None
    );

    // Imágenes activas sin permiso de imágenes: pendiente, no incierto.
    let mut config_images = config.clone();
    config_images.set_remote_images(true);
    let mut orchestrator = Orchestrator::new(config_images.clone());
    orchestrator.register_shared(driver.clone());
    let text_only = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &text_only, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingConsent));
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        None
    );

    // Con texto e imágenes autorizados sí se ejecuta.
    let with_images =
        RunOptions::default().with_authorization(authorization_with(chapter, true, true));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &with_images, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Executed));
    assert_eq!(driver.calls(), 1);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 12. Entrada de etapa y alcance de --local-only

#[test]
fn local_only_rejects_authorization_and_local_stage_receives_none() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let series_fingerprint = fx.project().applied_series().unwrap().fingerprint();
    let series_id = fx.project().applied_series().unwrap().series().id;
    let expected_target = test_target();
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = TestDriver::new(StageKind::Ocr, move |input| {
        assert_eq!(input.chapter.chapter.id, chapter);
        assert_eq!(input.series.series().id, series_id);
        assert_eq!(input.series.fingerprint(), series_fingerprint);
        assert_eq!(input.conflicts.len(), input.chapter.pages.len());
        assert!(input.conflicts.contains_key(&p1));
        assert!(input.conflicts.contains_key(&p2));
        assert_eq!(input.config.remote_target(), Some(&expected_target));
        assert!(input.config.version(StageKind::Ocr).is_some());
        assert!(!input.cancel.is_cancelled());
        assert!(
            input.authorization.is_none(),
            "una etapa local nunca recibe autorización remota"
        );
        noop()
    });
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());

    let invalid = RunOptions {
        local_only: true,
        authorization: Some(authorization(chapter)),
        ..RunOptions::default()
    };
    let result = orchestrator.run_blocking(fx.project_mut(), &invalid, None);
    assert!(matches!(result, Err(PipelineError::InvalidOptions(_))));
    assert_eq!(driver.calls(), 0);

    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(report.executed, 2);
    assert_eq!(driver.calls(), 2);
}

// ---------------------------------------------------------------------------
// 13. Export diferido y ausencia de Ingest

#[test]
fn export_driver_is_not_dispatched_without_snapshot_validation() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let key = unit_key(StageKind::Export, UnitScope::Chapter(chapter));
    let driver = TestDriver::new(StageKind::Export, |_input| noop());
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register_shared(driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::DeferredExport));
    assert_eq!(report.deferred_export, 1);
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Export, UnitScope::Chapter(chapter)),
        None
    );
    let plan = plan_project(fx.project(), &PipelineConfig::default()).unwrap();
    assert!(
        plan.iter()
            .all(|entry| entry.unit.key.stage != StageKind::Ingest),
        "Ingest no se planifica en S1.4"
    );
}

// ---------------------------------------------------------------------------
// 14. Pánico en un trabajador

#[test]
fn worker_panic_marks_failed_without_deadlock() {
    let mut fx = fixture();
    let driver = TestDriver::new(
        StageKind::Classify,
        |_input| -> Result<Box<dyn StageOutcome>, StageError> {
            panic!("pánico de prueba");
        },
    );
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap()));
    orchestrator.register_shared(driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(driver.calls(), 2);
    assert_eq!(report.failed, 2);
    for region in fx.region_ids {
        assert_eq!(
            fx.unit_status(StageKind::Classify, UnitScope::Region(region)),
            Some(UnitStatus::Failed)
        );
    }
}

// ---------------------------------------------------------------------------
// 15. Fallos atómicos al publicar/confirmar

#[test]
fn publish_and_apply_failures_do_not_confirm_units() {
    // Fallo en `outcome.apply`: rollback completo de dominio y estado.
    let mut fx = fixture();
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let chapter = fx.chapter_id;
    let before_region = fx.region(p2, r2);
    let before_revision = fx.page_revision(p2);
    let before_commit = fx.project().revisions().unwrap().commit();
    let driver = TestDriver::new(StageKind::ResolveNotes, move |_input| {
        Ok(Box::new(ProposeAndFailOutcome {
            region_id: r2,
            text: "propuesta que debe revertirse".to_owned(),
        }))
    });
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register_shared(driver);
    let result = orchestrator.run_blocking(fx.project_mut(), &RunOptions::default(), None);
    assert!(matches!(
        result,
        Err(PipelineError::Store(StoreError::NotFound {
            entity: "fallo de prueba"
        }))
    ));
    assert_eq!(
        fx.unit_status(StageKind::ResolveNotes, UnitScope::Chapter(chapter)),
        None
    );
    assert_eq!(fx.region(p2, r2), before_region);
    assert_eq!(fx.page_revision(p2), before_revision);
    assert_eq!(fx.project().revisions().unwrap().commit(), before_commit);

    // Fallo de publicación: la unidad local queda Failed sin salida.
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let mut ids = SequentialIdGenerator::new(1_764_549_000_000);
    let blocked_page = PageId::generate(&mut ids);
    let pages_dir = fx.root.join("pages");
    std::fs::create_dir_all(&pages_dir).unwrap();
    std::fs::write(pages_dir.join(blocked_page.to_string()), b"bloqueo").unwrap();
    let driver = TestDriver::new(
        StageKind::Clean,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            let page_id = match &input.unit.scope {
                UnitScope::Page(page_id) => *page_id,
                _ => panic!("Clean debe planificarse por página"),
            };
            let target = if page_id == p1 { blocked_page } else { page_id };
            Ok(Box::new(CleanArtOutcome {
                page_id: target,
                bytes: format!("clean-{page_id}").into_bytes(),
            }))
        },
    );
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register_shared(driver);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.failed, 1);
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Failed)
    );
    assert_eq!(
        fx.unit_state(StageKind::Clean, UnitScope::Page(p1))
            .unwrap()
            .outputs
            .len(),
        0
    );
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p2)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 16. Huellas: biblia/clasificación efectiva, budget, Tracked y remote_images

#[test]
fn bible_change_invalidates_effective_clean_typeset_and_export() {
    let fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r1 = fx.region_ids[0];
    let r2 = fx.region_ids[1];
    let chapter = fx.chapter_id;
    let config = PipelineConfig::default();
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    let mut changed_config = config.clone();
    changed_config.set_version(StageVersion::new(
        StageKind::Bible,
        "2",
        "modelo",
        "prompt",
        "esquema",
    ));
    let after = key_map(&plan_project(fx.project(), &changed_config).unwrap());
    let changed = changed_keys(&before, &after);
    for key in expected_keys(&[
        (StageKind::Bible, UnitScope::Chapter(chapter)),
        (StageKind::EffectiveClassification, UnitScope::Region(r1)),
        (StageKind::EffectiveClassification, UnitScope::Region(r2)),
        (StageKind::Clean, UnitScope::Page(p1)),
        (StageKind::Clean, UnitScope::Page(p2)),
        (StageKind::Budget, UnitScope::Region(r1)),
        (StageKind::Budget, UnitScope::Region(r2)),
        (StageKind::Translate, UnitScope::Batch(vec![p1])),
        (StageKind::Translate, UnitScope::Batch(vec![p2])),
        (StageKind::SfxAnchor, UnitScope::Page(p1)),
        (StageKind::SfxAnchor, UnitScope::Page(p2)),
        (StageKind::Typeset, UnitScope::Page(p1)),
        (StageKind::Typeset, UnitScope::Page(p2)),
        (StageKind::Export, UnitScope::Chapter(chapter)),
    ]) {
        assert!(changed.contains(&key), "debe cambiar {key:?}");
    }
}

#[test]
fn effective_classification_config_invalidates_all_derived_units() {
    let fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r1 = fx.region_ids[0];
    let r2 = fx.region_ids[1];
    let chapter = fx.chapter_id;
    let config = PipelineConfig::default();
    let base = key_map(&plan_project(fx.project(), &config).unwrap());

    let mut versioned = config.clone();
    versioned.set_version(StageVersion::new(
        StageKind::EffectiveClassification,
        "2",
        "modelo",
        "prompt",
        "esquema",
    ));
    let mut configured = config.clone();
    configured.set_stage_setting(StageKind::EffectiveClassification, "umbral", "0.6");

    for (label, changed_config) in [("versión", versioned), ("ajustes", configured)] {
        let changed = changed_keys(
            &base,
            &key_map(&plan_project(fx.project(), &changed_config).unwrap()),
        );
        assert_eq!(
            changed,
            expected_keys(&[
                (StageKind::EffectiveClassification, UnitScope::Region(r1)),
                (StageKind::EffectiveClassification, UnitScope::Region(r2)),
                (StageKind::Clean, UnitScope::Page(p1)),
                (StageKind::Clean, UnitScope::Page(p2)),
                (StageKind::Budget, UnitScope::Region(r1)),
                (StageKind::Budget, UnitScope::Region(r2)),
                (StageKind::SfxAnchor, UnitScope::Page(p1)),
                (StageKind::SfxAnchor, UnitScope::Page(p2)),
                (StageKind::Translate, UnitScope::Batch(vec![p1])),
                (StageKind::Translate, UnitScope::Batch(vec![p2])),
                (StageKind::Typeset, UnitScope::Page(p1)),
                (StageKind::Typeset, UnitScope::Page(p2)),
                (StageKind::Export, UnitScope::Chapter(chapter)),
            ]),
            "un cambio de {label} de EffectiveClassification debe invalidar sus derivados"
        );
    }
}

#[test]
fn effective_kind_change_invalidates_clean_typeset_and_export() {
    let mut fx = fixture();
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let chapter = fx.chapter_id;
    let config = PipelineConfig::default();
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    // En S1.4 la sugerencia de biblia no se persiste en la región; el tipo
    // efectivo se modela con el tipo vigente y la huella de la biblia. Un
    // cambio de tipo o de biblia que cambie el tipo efectivo invalida la
    // limpieza y, a través del arte limpio, la composición y la exportación.
    fx.edit_region(r2, |region| {
        region
            .kind_mut()
            .set_by_human(RegionKind::NarrationBox, None);
    });
    let changed = changed_keys(
        &before,
        &key_map(&plan_project(fx.project(), &config).unwrap()),
    );
    for key in expected_keys(&[
        (StageKind::EffectiveClassification, UnitScope::Region(r2)),
        (StageKind::Clean, UnitScope::Page(p2)),
        (StageKind::Budget, UnitScope::Region(r2)),
        (StageKind::Translate, UnitScope::Batch(vec![p2])),
        (StageKind::SfxAnchor, UnitScope::Page(p2)),
        (StageKind::Typeset, UnitScope::Page(p2)),
        (StageKind::Export, UnitScope::Chapter(chapter)),
    ]) {
        assert!(changed.contains(&key), "debe cambiar {key:?}");
    }
}

#[test]
fn budget_uses_source_dimensions_and_text_mask() {
    let base_fx = fixture();
    let config = PipelineConfig::default();
    let base = key_map(&plan_project(base_fx.project(), &config).unwrap());

    // Cambiar solo la imagen de origen con `remote_images = false` no
    // invalida los lotes remotos.
    let source_fx = fixture_with_parts(
        StyleGuide::default(),
        [dimensions(), dimensions()],
        b"source-1-distinta",
        b"source-2-distinta",
    );
    let source_plan = key_map(&plan_project(source_fx.project(), &config).unwrap());
    let source_changed = changed_keys(&base, &source_plan);
    for region in base_fx.region_ids {
        assert!(source_changed.contains(&unit_key(StageKind::Budget, UnitScope::Region(region))));
    }
    assert!(!source_changed.contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(base_fx.chapter_id)
    )));
    for batch in [
        UnitScope::Batch(vec![base_fx.page_ids[0]]),
        UnitScope::Batch(vec![base_fx.page_ids[1]]),
    ] {
        assert!(!source_changed.contains(&unit_key(StageKind::Translate, batch)));
    }

    // Cambiar solo las dimensiones de p1 invalida su presupuesto y su lote,
    // pero no los de p2.
    let other_dimensions = PageDimensions::new(
        PixelSize::new(1200, 1800).unwrap(),
        PhysicalSize::new(600.0, 900.0).unwrap(),
    );
    let dimensions_fx = fixture_with_parts(
        StyleGuide::default(),
        [other_dimensions, dimensions()],
        b"source-1",
        b"source-2",
    );
    let dimensions_plan = key_map(&plan_project(dimensions_fx.project(), &config).unwrap());
    let dimensions_changed = changed_keys(&base, &dimensions_plan);
    assert!(dimensions_changed.contains(&unit_key(
        StageKind::Budget,
        UnitScope::Region(base_fx.region_ids[0])
    )));
    assert!(!dimensions_changed.contains(&unit_key(
        StageKind::Budget,
        UnitScope::Region(base_fx.region_ids[1])
    )));
    assert!(dimensions_changed.contains(&unit_key(
        StageKind::Translate,
        UnitScope::Batch(vec![base_fx.page_ids[0]])
    )));
    assert!(!dimensions_changed.contains(&unit_key(
        StageKind::Translate,
        UnitScope::Batch(vec![base_fx.page_ids[1]])
    )));

    let mut fx = fixture();
    let r1 = fx.region_ids[0];
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.replace_region_mask(
        r1,
        fx.page_ids[0],
        AssetRole::TextMask,
        b"text-mask-1-budget",
    );
    let after = key_map(&plan_project(fx.project(), &config).unwrap());
    assert!(
        changed_keys(&before, &after).contains(&unit_key(StageKind::Budget, UnitScope::Region(r1)))
    );
}

#[test]
fn tracked_confidence_and_provenance_enter_fingerprints() {
    let mut fx = fixture();
    let r2 = fx.region_ids[1];
    let config = PipelineConfig::default();
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.edit_region(r2, |region| {
        let confidence = Confidence::new(0.25).unwrap();
        let _ = region.source_text_mut().propose(
            Proposal::new(
                EditorialText::new("texto automático"),
                AutomaticProvenance::Model,
            )
            .with_confidence(confidence),
        );
    });
    let after_low = key_map(&plan_project(fx.project(), &config).unwrap());
    assert!(changed_keys(&before, &after_low).contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(fx.chapter_id)
    )));
    fx.edit_region(r2, |region| {
        let confidence = Confidence::new(0.9).unwrap();
        let _ = region.source_text_mut().propose(
            Proposal::new(
                EditorialText::new("texto automático"),
                AutomaticProvenance::Model,
            )
            .with_confidence(confidence),
        );
    });
    let after_high = key_map(&plan_project(fx.project(), &config).unwrap());
    assert!(changed_keys(&after_low, &after_high).contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(fx.chapter_id)
    )));

    // Un valor humano liberado difiere de una decisión protegida.
    fx.edit_region(r2, |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("humano"), None);
    });
    let protected = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.edit_region(r2, |region| {
        let _previous = region.source_text_mut().reenable_proposals();
    });
    let released = key_map(&plan_project(fx.project(), &config).unwrap());
    assert!(changed_keys(&protected, &released).contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(fx.chapter_id)
    )));
}

#[test]
fn remote_images_are_hashed_only_when_enabled() {
    let mut config = PipelineConfig::default();
    config.set_remote_images(true);
    let base = fixture();
    let base_default = key_map(&plan_project(base.project(), &PipelineConfig::default()).unwrap());
    let base_images = key_map(&plan_project(base.project(), &config).unwrap());
    let images_changed = changed_keys(&base_default, &base_images);
    for key in expected_keys(&[
        (StageKind::Bible, UnitScope::Chapter(base.chapter_id)),
        (
            StageKind::Translate,
            UnitScope::Batch(vec![base.page_ids[0]]),
        ),
        (
            StageKind::Translate,
            UnitScope::Batch(vec![base.page_ids[1]]),
        ),
    ]) {
        assert!(images_changed.contains(&key), "debe cambiar {key:?}");
    }

    let other_source = fixture_with_parts(
        StyleGuide::default(),
        [dimensions(), dimensions()],
        b"source-1-remota",
        b"source-2-remota",
    );
    let default_changed = changed_keys(
        &base_default,
        &key_map(&plan_project(other_source.project(), &PipelineConfig::default()).unwrap()),
    );
    assert!(!default_changed.contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(base.chapter_id)
    )));
    for batch in [
        UnitScope::Batch(vec![base.page_ids[0]]),
        UnitScope::Batch(vec![base.page_ids[1]]),
    ] {
        assert!(!default_changed.contains(&unit_key(StageKind::Translate, batch)));
    }
    let images_source = key_map(&plan_project(other_source.project(), &config).unwrap());
    let source_changed = changed_keys(&base_images, &images_source);
    assert!(source_changed.contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(base.chapter_id)
    )));
    for batch in [
        UnitScope::Batch(vec![base.page_ids[0]]),
        UnitScope::Batch(vec![base.page_ids[1]]),
    ] {
        assert!(source_changed.contains(&unit_key(StageKind::Translate, batch)));
    }
}

// ---------------------------------------------------------------------------
// 17. Versiones/ajustes de etapa y notas al final del capítulo

#[test]
fn stage_version_and_settings_invalidate_only_their_units() {
    let fx = fixture();
    let r1 = fx.region_ids[0];
    let r2 = fx.region_ids[1];
    let config = PipelineConfig::default();
    let base = key_map(&plan_project(fx.project(), &config).unwrap());

    let version_variants = [
        StageVersion::new(StageKind::Ocr, "2", "", "", ""),
        StageVersion::new(StageKind::Ocr, "1", "modelo-ocr", "", ""),
        StageVersion::new(StageKind::Ocr, "1", "", "prompt-ocr", ""),
        StageVersion::new(StageKind::Ocr, "1", "", "", "esquema-ocr"),
    ];
    for variant in version_variants {
        let mut versioned = config.clone();
        versioned.set_version(variant);
        let after_version = key_map(&plan_project(fx.project(), &versioned).unwrap());
        assert_eq!(
            changed_keys(&base, &after_version),
            expected_keys(&[
                (StageKind::Ocr, UnitScope::Region(r1)),
                (StageKind::Ocr, UnitScope::Region(r2)),
            ])
        );
    }

    let mut settings = config.clone();
    settings.set_stage_setting(StageKind::Ocr, "umbral", "0.7");
    let after_settings = key_map(&plan_project(fx.project(), &settings).unwrap());
    assert_eq!(
        changed_keys(&base, &after_settings),
        expected_keys(&[
            (StageKind::Ocr, UnitScope::Region(r1)),
            (StageKind::Ocr, UnitScope::Region(r2)),
        ])
    );
}

#[test]
fn chapter_end_notes_plan_and_confirm_chapter_typeset() {
    let style = StyleGuide {
        notes: NotePolicy {
            destination: NoteDestination::ChapterEnd,
            ..NotePolicy::default()
        },
        ..StyleGuide::default()
    };
    let mut fx = fixture_with_style(style);
    let chapter = fx.chapter_id;
    let config = PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap());
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Typeset, UnitScope::Chapter(chapter)).state,
        PlanState::Pending
    );
    let default_fx = fixture();
    let default_plan = plan_project(default_fx.project(), &PipelineConfig::default()).unwrap();
    assert!(
        default_plan
            .iter()
            .all(|entry| !(entry.unit.key.stage == StageKind::Typeset
                && matches!(entry.unit.key.scope, UnitScope::Chapter(_))))
    );

    let driver = TestDriver::new(StageKind::Typeset, |_input| noop());
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.executed, 3);
    assert_eq!(
        fx.unit_status(StageKind::Typeset, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 18. Redacción de Debug y errores seguros

#[test]
fn stage_settings_and_version_debug_redact_values() {
    let mut settings = crate::StageSettings::new();
    settings.set("endpoint", "https://secreto.example/ruta-privada");
    let version = StageVersion::new(
        StageKind::Bible,
        "1",
        "modelo-secreto",
        "prompt-secreto",
        "esquema-secreto",
    );
    let mut config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    config.set_stage_setting(
        StageKind::Bible,
        "endpoint",
        "https://secreto.example/ruta-privada",
    );
    config.set_version(version.clone());
    for rendered in [
        format!("{settings:?}"),
        format!("{version:?}"),
        format!("{config:?}"),
    ] {
        assert!(
            !rendered.contains("secreto"),
            "Debug expone un valor: {rendered}"
        );
        assert!(
            !rendered.contains("example.invalid"),
            "Debug expone el destino: {rendered}"
        );
    }
}

fn rendered_error_chain(error: &PipelineError) -> String {
    let mut rendered = format!("{error} | {error:?} | {error:#}");
    let mut source: Option<&(dyn StdError + 'static)> = StdError::source(error);
    while let Some(cause) = source {
        rendered.push_str(&format!(" | {cause} | {cause:?} | {cause:#}"));
        source = StdError::source(cause);
    }
    rendered
}

#[test]
fn pipeline_error_formatting_and_source_do_not_expose_paths() {
    let secret = "ruta-privada-musubi";
    let missing = PathBuf::from(format!("/{secret}/inexistente"));
    let ingest = musubi_ingest::read_png_folder(&missing).unwrap_err();
    let ingest_error = PipelineError::from(ingest);
    assert!(!rendered_error_chain(&ingest_error).contains(secret));

    let draft_error = PipelineError::from(musubi_typeset::DraftError::InvalidOutput(
        PathBuf::from(format!("/{secret}/salida.pdf")),
    ));
    assert!(!rendered_error_chain(&draft_error).contains(secret));

    let io = std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("/{secret}/archivo"),
    );
    let project_error = PipelineError::from(io);
    assert!(!rendered_error_chain(&project_error).contains(secret));

    let store_error = PipelineError::Store(StoreError::Io {
        kind: std::io::ErrorKind::PermissionDenied,
    });
    assert!(!rendered_error_chain(&store_error).contains(secret));

    let variants = [
        PipelineError::Config(crate::ConfigError::ZeroLimit { field: "cpu_tasks" }),
        PipelineError::BackgroundTask,
        PipelineError::InvalidOptions("opción inválida"),
        PipelineError::UnstableSnapshot,
    ];
    for error in variants {
        let rendered = rendered_error_chain(&error);
        assert!(!rendered.contains(secret));
    }
}
