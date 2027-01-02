//! Cadena completa de etapas con dobles que escriben.
//!
//! Cada doble calcula su salida solo a partir de lo que su etapa puede leer,
//! como hará la real, y la guarda donde le corresponde: campos de las
//! entidades, recursos o `UnitResult`. Así una prueba puede comprobar qué se
//! vuelve a calcular tras una edición y hasta dónde llega el cambio.
//!
//! El proyecto empieza con dos páginas sin regiones. La detección crea dos
//! por página: un globo arriba y, abajo, un SFX en la página 1 y un texto de
//! fondo en la página 2. La traducción propone una nota en cada globo.

use musubi_domain::reconcile::{PanelDetection, RegionDetection};
use musubi_domain::{CharacterId, Register};
use musubi_pipeline::{NoteReply, TranslationReply};
use musubi_store::{FingerprintHasher, SystemIdGenerator};

use super::*;

type Apply =
    Box<dyn Fn(&mut ChapterWriter<'_>, &[PublishedAsset]) -> Result<(), StoreError> + Send>;

/// Resultado de un doble: recursos, valor propio y escrituras.
struct ChainOutcome {
    assets: Vec<ProducedAsset>,
    result: UnitResult,
    apply: Apply,
}

impl StageOutcome for ChainOutcome {
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        self.assets.clone()
    }

    fn result(&self) -> UnitResult {
        self.result
    }

    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        (self.apply)(writer, published)
    }
}

fn result(result: UnitResult) -> ChainOutcome {
    ChainOutcome {
        assets: Vec::new(),
        result,
        apply: Box::new(|_, _| Ok(())),
    }
}

fn writes(
    apply: impl Fn(&mut ChapterWriter<'_>, &[PublishedAsset]) -> Result<(), StoreError> + Send + 'static,
) -> ChainOutcome {
    ChainOutcome {
        assets: Vec::new(),
        result: UnitResult::None,
        apply: Box::new(apply),
    }
}

/// Huella de un resultado de prueba.
pub fn digest(parts: &[String]) -> Fingerprint {
    let mut hasher = FingerprintHasher::new("test.chain");
    for part in parts {
        hasher.text(part);
    }
    hasher.finish()
}

fn proposal<T>(value: T) -> Proposal<T> {
    Proposal::new(value, AutomaticProvenance::Model)
}

fn text(value: String) -> EditorialText {
    EditorialText::new(value)
}

const BUBBLE_BOX: [f32; 4] = [100.0, 100.0, 200.0, 150.0];
const LOWER_BOX: [f32; 4] = [600.0, 1000.0, 120.0, 200.0];

fn is_upper(region: &TextRegion) -> bool {
    region.geometry().value().bbox().y() < 700.0
}

fn mask_of(field: &musubi_domain::OptionalField<MaskRef>) -> String {
    field.value().map_or_else(
        || "sin máscara".to_owned(),
        |mask| mask.asset.fingerprint.to_hex(),
    )
}

pub fn page_of<'a>(input: &StageInput<'a>, id: PageId) -> &'a PageContent {
    input
        .chapter
        .pages
        .iter()
        .find(|page| page.page.id() == id)
        .unwrap()
}

fn region_of<'a>(input: &StageInput<'a>, id: RegionId) -> (&'a PageContent, &'a TextRegion) {
    input
        .chapter
        .pages
        .iter()
        .find_map(|page| {
            let region = page.regions.iter().find(|region| region.id() == id)?;
            Some((page, region))
        })
        .unwrap()
}

pub fn sorted(page: &PageContent) -> Vec<&TextRegion> {
    let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
    regions.sort_by_key(|region| region.reading_order());
    regions
}

fn dependency(input: &StageInput<'_>, stage: StageKind) -> String {
    let results: Vec<String> = input
        .dependencies
        .iter()
        .filter(|dependency| dependency.key.stage == stage)
        .map(|dependency| format!("{:?}{:?}", dependency.outputs, dependency.result))
        .collect();
    results.join("|")
}

pub fn setting<'a>(input: &StageInput<'a>, stage: StageKind, key: &str) -> Option<&'a str> {
    input
        .config
        .stage_settings(stage)
        .and_then(|settings| settings.get(key))
}

/// Doble de una etapa. Anota las unidades que ejecuta.
struct ChainDriver {
    stage: StageKind,
    log: ChainLog,
}

/// Unidades ejecutadas, en orden.
#[derive(Clone, Default)]
pub struct ChainLog(Arc<Mutex<Vec<UnitKey>>>);

impl ChainLog {
    pub fn push(&self, key: &UnitKey) {
        self.0.lock().unwrap().push(key.clone());
    }

    pub fn take(&self) -> Vec<UnitKey> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl StageDriver for ChainDriver {
    fn stage(&self) -> StageKind {
        self.stage
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        self.log.push(input.unit);
        simulate(input)
    }
}

/// Orquestador con todas las etapas que se despachan en S1.4.
pub fn chain(config: &PipelineConfig, log: &ChainLog) -> Orchestrator {
    let mut orchestrator = Orchestrator::new(config.clone());
    for stage in CHAIN_STAGES {
        orchestrator.register(ChainDriver {
            stage,
            log: log.clone(),
        });
    }
    orchestrator
}

pub const CHAIN_STAGES: [StageKind; 13] = [
    StageKind::Detect,
    StageKind::BubbleSeg,
    StageKind::PanelsOrder,
    StageKind::Classify,
    StageKind::Ocr,
    StageKind::Bible,
    StageKind::EffectiveClassification,
    StageKind::Clean,
    StageKind::Budget,
    StageKind::Translate,
    StageKind::ResolveNotes,
    StageKind::SfxAnchor,
    StageKind::Typeset,
];

/// Resultado del doble de una etapa, para usarlo desde otro ejecutor.
pub fn simulate(input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
    Ok(Box::new(execute(input)))
}

fn execute(input: &StageInput<'_>) -> ChainOutcome {
    match (&input.unit.scope, input.unit.stage) {
        (UnitScope::Page(id), StageKind::Detect) => detect_page(input, *id),
        (UnitScope::Region(id), StageKind::Detect) => text_mask(input, *id),
        (UnitScope::Region(id), StageKind::BubbleSeg) => bubble_mask(input, *id),
        (UnitScope::Page(id), StageKind::PanelsOrder) => panels_order(input, *id),
        (UnitScope::Region(id), StageKind::Classify) => classify(input, *id),
        (UnitScope::Region(id), StageKind::Ocr) => ocr(input, *id),
        (UnitScope::Chapter(_), StageKind::Bible) => {
            let mut parts = vec!["biblia".to_owned()];
            for region in input.chapter.pages.iter().flat_map(sorted) {
                parts.push(format!("{:?}", region.source_text().value()));
            }
            // Otra respuesta del modelo para el mismo guion.
            parts.extend(setting(input, StageKind::Bible, "respuesta").map(str::to_owned));
            result(UnitResult::Digest(digest(&parts)))
        }
        (UnitScope::Region(id), StageKind::EffectiveClassification) => {
            // Confirma el tipo guardado, salvo que el ajuste simule una
            // sugerencia de la biblia.
            let doubt = || {
                let classified = input
                    .dependencies
                    .iter()
                    .find(|dependency| dependency.key.stage == StageKind::Classify);
                !region_of(input, *id).1.kind().is_protected()
                    && classified.is_none_or(|classified| {
                        classified.result != UnitResult::CleaningDoubt(false)
                    })
            };
            result(
                match setting(input, StageKind::EffectiveClassification, "sugerencia") {
                    Some(kind) => UnitResult::Digest(digest(&[kind.to_owned()])),
                    None => UnitResult::CleaningDoubt(doubt()),
                },
            )
        }
        (UnitScope::Page(id), StageKind::Clean) => clean(input, *id),
        (UnitScope::Region(id), StageKind::Budget) => budget(input, *id),
        (UnitScope::Batch(pages), StageKind::Translate) => translate(input, pages),
        (UnitScope::Chapter(_), StageKind::ResolveNotes) => resolve_notes(input),
        (UnitScope::Page(id), StageKind::SfxAnchor) => sfx_anchor(input, *id),
        (UnitScope::Page(id), StageKind::Typeset) => {
            let page = page_of(input, *id);
            let mut parts = vec![dependency(input, StageKind::Clean)];
            for region in sorted(page) {
                parts.push(format!(
                    "{:?}{:?}",
                    region.translation().value(),
                    region.sfx_anchor().value()
                ));
            }
            result(UnitResult::Digest(digest(&parts)))
        }
        (UnitScope::Chapter(_), StageKind::Typeset) => {
            let parts: Vec<String> = input
                .chapter
                .notes
                .iter()
                .map(|note| format!("{:?}", note.explanation().value()))
                .collect();
            result(UnitResult::Digest(digest(&parts)))
        }
        (scope, stage) => panic!("unidad inesperada: {stage:?} {scope:?}"),
    }
}

/// Con este valor del ajuste `viñetas`, una viñeta pequeña que contiene el
/// globo queda dentro de la que ocupa la página.
pub const NESTED: &str = "anidadas";

/// Cajas de las viñetas: la página entera o, con el ajuste `viñetas`, su mitad
/// superior y la inferior.
fn panel_boxes(input: &StageInput<'_>) -> Vec<Rect> {
    let page = rect(0.0, 0.0, 1000.0, 1500.0);
    match setting(input, StageKind::PanelsOrder, "viñetas") {
        None => vec![page],
        Some(NESTED) => vec![page, rect(50.0, 50.0, 400.0, 400.0)],
        Some(_) => vec![
            rect(0.0, 0.0, 1000.0, 750.0),
            rect(0.0, 750.0, 1000.0, 750.0),
        ],
    }
}

fn detect_page(input: &StageInput<'_>, page: PageId) -> ChainOutcome {
    let mut boxes = vec![BUBBLE_BOX, LOWER_BOX];
    // Globos adicionales para medir un capítulo grande.
    let extra = setting(input, StageKind::Detect, "globos").map_or(0, |n| n.parse().unwrap());
    boxes.extend((0..extra).map(|index: u8| [400.0, 20.0 + 75.0 * f32::from(index), 90.0, 60.0]));
    writes(move |writer, _| {
        let detections = boxes
            .iter()
            .map(|&[x, y, width, height]| RegionDetection {
                geometry: proposal(RegionGeometry::from_bbox(rect(x, y, width, height))),
                kind: proposal(RegionKind::DialogueBubble),
            })
            .collect();
        writer.reconcile_regions(page, detections, &mut SystemIdGenerator::new()?)?;
        Ok(())
    })
}

/// Recurso de máscara y su propuesta en la región.
fn mask(page: PageId, region: RegionId, role: AssetRole, content: String) -> ChainOutcome {
    ChainOutcome {
        assets: vec![ProducedAsset {
            page_id: page,
            role,
            bytes: content.into_bytes(),
        }],
        result: UnitResult::None,
        apply: Box::new(move |writer, published| {
            let mask = mask_ref(&published[0], role, MaskQuality::Usable);
            writer.update_region(region, |region| {
                let _ = if role == AssetRole::TextMask {
                    region.text_mask_mut().propose(proposal(mask))
                } else {
                    region.bubble_mask_mut().propose(proposal(mask))
                };
                Ok(())
            })
        }),
    }
}

fn text_mask(input: &StageInput<'_>, id: RegionId) -> ChainOutcome {
    let (page, region) = region_of(input, id);
    let content = format!(
        "texto {:?} {}",
        region.geometry().value(),
        page.page.source().fingerprint.to_hex()
    );
    mask(page.page.id(), id, AssetRole::TextMask, content)
}

fn bubble_mask(input: &StageInput<'_>, id: RegionId) -> ChainOutcome {
    let (page, region) = region_of(input, id);
    let content = format!("globo {}", mask_of(region.text_mask()));
    mask(page.page.id(), id, AssetRole::BubbleMask, content)
}

fn panels_order(input: &StageInput<'_>, page: PageId) -> ChainOutcome {
    let boxes = panel_boxes(input);
    writes(move |writer, _| {
        let panels = boxes
            .iter()
            .map(|bbox| PanelDetection {
                geometry: proposal(RegionGeometry::from_bbox(*bbox)),
            })
            .collect();
        writer.reconcile_panels(page, panels, &mut SystemIdGenerator::new()?)?;
        let content = writer.page_content(page)?.unwrap();
        // La viñeta más pequeña que contiene el centro de la región.
        let panel_of = |region: &TextRegion| {
            let bbox = region.geometry().value().bbox();
            let (x, y) = (
                bbox.x() + bbox.width() / 2.0,
                bbox.y() + bbox.height() / 2.0,
            );
            let area = |panel: &Panel| {
                let bbox = panel.geometry().value().bbox();
                bbox.width() * bbox.height()
            };
            let panel = content
                .panels
                .iter()
                .filter(|panel| {
                    let bbox = panel.geometry().value().bbox();
                    (bbox.x()..bbox.x() + bbox.width()).contains(&x)
                        && (bbox.y()..bbox.y() + bbox.height()).contains(&y)
                })
                .min_by(|a, b| area(a).total_cmp(&area(b)));
            panel.map(|panel| (panel.reading_order(), panel.id()))
        };
        let sequence = content.page.region_sequence();
        let mut regions: Vec<&TextRegion> = content.regions.iter().collect();
        regions.sort_by_key(|region| {
            let fixed = sequence.iter().position(|id| *id == region.id());
            (fixed, panel_of(region), !is_upper(region))
        });
        for (order, region) in (0_u32..).zip(regions) {
            // El editor puede haber descartado todas las viñetas.
            let panel = panel_of(region).map(|(_, panel)| panel);
            writer.update_region(region.id(), |region| {
                region.set_reading_order(order);
                if let Some(panel) = panel {
                    let _ = region.panel_id_mut().propose(proposal(panel));
                }
                Ok(())
            })?;
        }
        Ok(())
    })
}

/// Los ajustes `tipo` y `duda` cambian lo que se propone para el globo de la página 1.
fn classify(input: &StageInput<'_>, id: RegionId) -> ChainOutcome {
    let (page, region) = region_of(input, id);
    let position = (is_upper(region), page.page.number().get());
    let has = |name| position == (true, 1) && setting(input, StageKind::Classify, name).is_some();
    let doubt = has("duda");
    let kind = match position {
        (true, 1) if has("tipo") => RegionKind::NarrationBox,
        (true, _) => RegionKind::DialogueBubble,
        (false, 1) => RegionKind::SfxFloating,
        (false, _) => RegionKind::BackgroundText,
    };
    let mut outcome = writes(move |writer, _| {
        writer.update_region(id, |region| {
            let _ = region.kind_mut().propose(proposal(kind));
            if kind == RegionKind::BackgroundText {
                let _ = region
                    .background_mut()
                    .propose(proposal(BackgroundTreatment::Label));
            }
            Ok(())
        })
    });
    outcome.result = UnitResult::CleaningDoubt(doubt);
    outcome
}

fn ocr(input: &StageInput<'_>, id: RegionId) -> ChainOutcome {
    let (page, region) = region_of(input, id);
    let source = format!(
        "fuente {} {} {}",
        input.chapter.chapter.source_language.tag(),
        page.page.number(),
        if is_upper(region) { "arriba" } else { "abajo" }
    );
    writes(move |writer, _| {
        writer.update_region(id, |region| {
            let _ = region
                .source_text_mut()
                .propose(proposal(text(source.clone())));
            Ok(())
        })
    })
}

/// Con este ajuste el arte limpio no depende de la página ni de sus tipos.
pub const FIXED_ART: &str = "arte-fijo";

/// Bytes que se añaden al arte limpio, para medir con recursos grandes.
pub const ART_BYTES: &str = "bytes";

fn clean(input: &StageInput<'_>, id: PageId) -> ChainOutcome {
    let page = page_of(input, id);
    let mut content = match setting(input, StageKind::Clean, FIXED_ART) {
        Some(_) => "arte fijo".to_owned(),
        None => format!("arte {}", page.page.source().fingerprint.to_hex()),
    };
    let source = page.page.source().fingerprint;
    for patch in &input.chapter.patches {
        // Uno de otra imagen no se aplica (§4.4).
        if patch.page_id == id && patch.source_hash == source {
            content.push_str(&format!(
                "{:?}{}",
                patch.action,
                patch.mask.asset.fingerprint.to_hex()
            ));
        }
    }
    for region in &page.regions {
        let apt = |mask: &musubi_domain::OptionalField<MaskRef>| {
            mask.tracked().is_some_and(Tracked::allows_cleaning)
        };
        // El área autorizada es la intersección de las dos máscaras (§6.4).
        if setting(input, StageKind::Clean, FIXED_ART).is_some() {
            continue;
        }
        if region.kind().value().is_cleanable()
            && apt(region.text_mask())
            && apt(region.bubble_mask())
        {
            content.push_str(&mask_of(region.text_mask()));
            content.push_str(&mask_of(region.bubble_mask()));
        } else {
            content.push_str(&format!("{:?}", region.geometry().value()));
        }
    }
    if setting(input, StageKind::Clean, FIXED_ART).is_none() {
        content.push_str(&dependency(input, StageKind::EffectiveClassification));
    }
    if let Some(bytes) = setting(input, StageKind::Clean, ART_BYTES) {
        content.push_str(&" ".repeat(bytes.parse().unwrap()));
    }
    ChainOutcome {
        assets: vec![ProducedAsset {
            page_id: id,
            role: AssetRole::CleanArt,
            bytes: content.into_bytes(),
        }],
        result: UnitResult::None,
        apply: Box::new(|_, _| Ok(())),
    }
}

/// `max_chars` depende del tamaño de la caja y del cuerpo máximo. Un tipo sin
/// presupuesto da `None`.
fn budget(input: &StageInput<'_>, id: RegionId) -> ChainOutcome {
    let (_, region) = region_of(input, id);
    let bbox = region.geometry().value().bbox();
    let size = input
        .config
        .typography()
        .max_size_milli_pt
        .unwrap_or(10_000);
    let max_chars = region.kind().value().is_cleanable().then(|| {
        let area = bbox.width() * bbox.height() / size as f32;
        NonZeroU32::new(area as u32 + 1).unwrap()
    });
    result(UnitResult::MaxChars(max_chars))
}

/// Traduce el lote, propone una nota en cada globo y marca la lectura de las
/// demás regiones como dudosa, como haría la bandera `ocr_dudoso` (A.2).
fn translate(input: &StageInput<'_>, pages: &[PageId]) -> ChainOutcome {
    let chapter = input.chapter.chapter.id;
    let mut lines = Vec::new();
    for page in pages.iter().map(|id| page_of(input, *id)) {
        for region in sorted(page) {
            if let Some(source) = region.source_text().value() {
                let translation = proposal(text(format!("traducción de {}", source.as_str())));
                lines.push((page.page.id(), region.id(), translation, is_upper(region)));
            }
        }
    }
    let context = input.translation_context();
    writes(move |writer, _| {
        for (page, id, translation, with_note) in &lines {
            writer.update_region(*id, |region| {
                // La respuesta trae también el personaje y el registro (A.2).
                let reply = TranslationReply {
                    translation: translation.clone(),
                    speaker: Some(proposal(speaker())),
                    register: Some(proposal(Register::Ustedes)),
                };
                context.propose(region, reply);
                if !with_note {
                    region
                        .issues_mut()
                        .insert(musubi_domain::Issue::LowOcrConfidence);
                }
                Ok(())
            })?;
            if !with_note {
                continue;
            }
            let region = writer.region(*id)?.unwrap();
            let reply = NoteReply {
                term: proposal(text(TERM.to_owned())),
                explanation: proposal(text("N. del T.: explicación".to_owned())),
            };
            let existing = writer
                .notes_on_page(*page)?
                .iter()
                .find(|note| note.origin_region_id() == *id)
                .map(CulturalNote::id);
            if let Some(note) = existing {
                writer.update_note(note, |note| {
                    context.propose_note(note, &region, reply);
                    Ok(())
                })?;
            } else {
                let mut note = CulturalNote::new(
                    NoteId::generate(&mut SystemIdGenerator::new()?),
                    chapter,
                    *id,
                    Tracked::from_proposal(reply.term.clone()),
                    Tracked::from_proposal(reply.explanation.clone()),
                    Tracked::from_proposal(proposal(anchor(&region).unwrap())),
                    Tracked::from_proposal(proposal(NoteDisposition::Included)),
                )?;
                context.propose_note(&mut note, &region, reply);
                writer.put_note(&note)?;
            }
        }
        Ok(())
    })
}

/// Personaje que asigna el doble de `translate`.
pub fn speaker() -> CharacterId {
    CharacterId::generate(&mut SequentialIdGenerator::new(1_764_547_250_000))
}

const TERM: &str = "traducción";

/// Anclaje a la primera aparición del término en la traducción.
pub fn anchor(region: &TextRegion) -> Option<NoteAnchor> {
    let translation = region.translation().value()?.as_str();
    let start = translation.find(TERM)?;
    Some(NoteAnchor::Text {
        region_id: region.id(),
        text_hash: digest(&[translation.to_owned()]),
        byte_range: start..start + TERM.len(),
    })
}

fn resolve_notes(input: &StageInput<'_>) -> ChainOutcome {
    let mut anchors = Vec::new();
    for note in &input.chapter.notes {
        let (_, region) = region_of(input, note.origin_region_id());
        if let Some(anchor) = anchor(region) {
            anchors.push((note.id(), anchor));
        }
    }
    writes(move |writer, _| {
        for (id, anchor) in &anchors {
            writer.update_note(*id, |note| {
                let _ = note.anchor_mut().propose(proposal(anchor.clone()));
                Ok(())
            })?;
        }
        Ok(())
    })
}

/// Coloca cada etiqueta junto a su caja.
fn sfx_anchor(input: &StageInput<'_>, id: PageId) -> ChainOutcome {
    let page = page_of(input, id);
    let anchors: Vec<(RegionId, Point)> = page
        .regions
        .iter()
        .filter(|region| !region.kind().value().is_cleanable())
        .map(|region| {
            let bbox = region.geometry().value().bbox();
            (
                region.id(),
                Point::new(bbox.x() + bbox.width(), bbox.y()).unwrap(),
            )
        })
        .collect();
    writes(move |writer, _| {
        for (id, point) in &anchors {
            writer.update_region(*id, |region| {
                let _ = region.sfx_anchor_mut().propose(proposal(*point));
                Ok(())
            })?;
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// Proyecto

/// Proyecto de la cadena.
pub struct ChainProject {
    pub root: PathBuf,
    pub series_path: PathBuf,
    pub project: Project,
    pub chapter: ChapterId,
    pub pages: [PageId; 2],
    pub config: PipelineConfig,
    pub log: ChainLog,
    /// Al final: el proyecto debe cerrarse antes de borrar la carpeta.
    pub directory: tempfile::TempDir,
}

impl ChainProject {
    /// Dos páginas recién importadas, sin regiones.
    pub fn imported() -> Self {
        Self::with_pages(2, remote_config(ConcurrencyLimits::new(2, 2).unwrap()))
    }

    pub fn with_pages(count: u32, config: PipelineConfig) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("Serie_cap01.musubi");
        let series_path = directory.path().join("serie.sqlite");
        let mut ids = SequentialIdGenerator::new(1_764_547_200_000);
        let series = Series {
            id: SeriesId::generate(&mut ids),
            name: "Serie de prueba".to_owned(),
            style: StyleGuide::default(),
        };
        let snapshot = SeriesStore::create(&series_path, &series)
            .unwrap()
            .current()
            .unwrap();
        let chapter = Chapter {
            id: ChapterId::generate(&mut ids),
            series_id: series.id,
            source_language: SourceLanguage::Japanese,
            style: ChapterStyle::default(),
        };
        let mut project = Project::create(&root, &chapter, &snapshot).unwrap();
        let mut sources = Vec::new();
        for number in 1..=count {
            let id = PageId::generate(&mut ids);
            let source = project
                .assets()
                .publish(id, format!("página {number}").as_bytes())
                .unwrap();
            let page = Page::new(
                id,
                chapter.id,
                NonZeroU32::new(number).unwrap(),
                dimensions(),
                ResolutionOrigin::Declared,
                AssetRef {
                    page_id: id,
                    role: AssetRole::SourceImage,
                    fingerprint: source.fingerprint(),
                },
            );
            sources.push((page, source));
        }
        let precondition = project.revisions().unwrap().expect_all();
        project
            .commit(precondition, &command("chapter.import"), |writer| {
                for (page, source) in &sources {
                    writer.confirm_asset(source)?;
                    writer.insert_page_content(&PageContent {
                        page: page.clone(),
                        panels: Vec::new(),
                        regions: Vec::new(),
                    })?;
                }
                Ok(())
            })
            .unwrap();
        Self {
            directory,
            root,
            series_path,
            project,
            chapter: chapter.id,
            pages: [sources[0].0.id(), sources[1].0.id()],
            config,
            log: ChainLog::default(),
        }
    }

    /// Proyecto con todas las etapas vigentes.
    pub fn completed() -> Self {
        let mut chain = Self::imported();
        chain.run(&chain.authorized());
        chain
    }

    pub fn authorized(&self) -> RunOptions {
        RunOptions::default().with_authorization(authorization_with(self.chapter, true, true))
    }

    pub fn run(&mut self, options: &RunOptions) -> RunReport {
        chain(&self.config, &self.log)
            .run_blocking(&mut self.project, options, None)
            .unwrap()
    }

    pub fn plan(&self) -> Vec<UnitPlan> {
        plan_project(&self.project, &self.config).unwrap()
    }

    /// Confirma un comando del editor.
    pub fn edit(&mut self, edit: impl FnOnce(&mut ChapterWriter<'_>) -> Result<(), StoreError>) {
        let precondition = self.project.revisions().unwrap().expect_all();
        self.project
            .commit(precondition, &command("test.edit"), edit)
            .unwrap();
    }

    pub fn edit_region(&mut self, id: RegionId, edit: impl FnOnce(&mut TextRegion)) {
        self.edit(|writer| {
            writer.update_region(id, |region| {
                edit(region);
                Ok(())
            })
        });
    }

    pub fn page(&self, index: usize) -> PageContent {
        self.project.page(self.pages[index]).unwrap().0
    }

    /// Globo de la página, arriba.
    pub fn bubble(&self, index: usize) -> RegionId {
        self.find(index, true)
    }

    /// SFX de la página 1 o texto de fondo de la página 2, abajo.
    pub fn label(&self, index: usize) -> RegionId {
        self.find(index, false)
    }

    fn find(&self, index: usize, upper: bool) -> RegionId {
        self.page(index)
            .regions
            .iter()
            .find(|region| is_upper(region) == upper)
            .unwrap()
            .id()
    }

    /// Nota que propuso la traducción del globo de la página.
    pub fn note(&self, index: usize) -> NoteId {
        let bubble = self.bubble(index);
        self.project
            .load()
            .unwrap()
            .0
            .notes
            .iter()
            .find(|note| note.origin_region_id() == bubble)
            .unwrap()
            .id()
    }

    pub fn status(&self, key: &UnitKey) -> Option<UnitStatus> {
        self.project
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| unit.state.stage == key.stage && unit.state.scope == key.scope)
            .map(|unit| unit.state.status)
    }
}
