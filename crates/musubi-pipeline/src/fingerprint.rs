//! Planificación pura de unidades y huella canónica de sus entradas (§4.4,
//! §5, §5.1).
//!
//! [`compute_plan`] recibe el capítulo, la instantánea de serie aplicada, la
//! configuración y los estados persistidos, y devuelve todas las unidades
//! modelables con su `input_key` y su estado. Es pura: no lee el almacén ni
//! ejecuta etapas.
//!
//! # Qué entra en una huella
//!
//! * Los valores que la etapa lee, incluidos los humanos y los descartes, las
//!   huellas de los recursos, y su configuración y versiones.
//! * El **resultado** de cada dependencia directa cuyo valor no está en un
//!   campo de una entidad: `vigente` con la huella de sus salidas y de su
//!   [`musubi_domain::UnitResult`], o `ausente`. Nunca la huella de entradas
//!   de la dependencia: si al recalcularla el resultado es igual, el
//!   consumidor sigue vigente. Las etapas se evalúan en orden topológico: una
//!   dependencia está vigente si lo está con la clave calculada ahora.
//! * Nunca una salida de la propia etapa ni de una posterior. De los campos
//!   que escribe la propia etapa solo entra la decisión humana, cuando la
//!   condiciona.
//!
//! # Dependencias entre resultados
//!
//! ```text
//! classify ─► clasificación efectiva
//! bible ─► clasificación efectiva ─► clean ─► typeset (página) ─► export
//!   │            ├─► budget ─► translate ─► resolver notas ─► typeset
//!   └────────────┴─────────────► translate
//!                ├─► sfx_anchor
//!                └─► typeset (página)
//! ```
//!
//! * `detect` tiene dos unidades independientes. La de la página lleva la versión
//!   y los ajustes del detector. La de una región, su caja y la versión de la
//!   máscara de texto; si la máscara es del editor o la región es `Ignore`, solo
//!   que se omite.
//! * `bubble_seg` y `classify` dependen de la detección entera de su página: leen los
//!   globos y la clase de los textos. Otras confianzas los repiten, pero con las mismas
//!   máscaras y tipos nadie más se repite. `bubble_seg` se omite como la máscara de
//!   texto, salvo si el editor descartó la suya: aún dice si el texto está fuera de un
//!   globo. `classify` se omite con un tipo del editor.
//! * `ocr` no lee el tipo ni las máscaras. Se omite si el texto lo decidió el editor o
//!   si descartó la región.
//! * La clasificación efectiva no escribe `region.kind`: su resultado es
//!   `UnitResult::CleaningDoubt`, que confirma el tipo guardado en la región y dice
//!   si hay duda sobre su limpieza. Así `bible`, que lee `region.kind`, nunca
//!   recibe una sugerencia de la propia biblia (§5). Mientras no está vigente, sus
//!   consumidores leen el tipo guardado en la región. Un `UnitResult::Digest`, para
//!   un tipo que no esté en la región, queda reservado a S5.3.
//! * La clasificación efectiva distingue la biblia vigente, la obsoleta y la
//!   ausente: una sugerencia obsoleta que señalaba arte protegido conserva los
//!   píxeles (§5). Para las demás etapas, una dependencia no vigente está
//!   ausente.
//! * `clean` lleva lo que decide de cada región (`Planner::cleaning`), que es lo mismo
//!   que recibe su ejecutor, y los ajustes y la identidad del relleno.
//! * `translate` lee el `max_chars` guardado de cada región de su lote,
//!   aunque el presupuesto esté obsoleto: un cambio de geometría, máscaras o
//!   tipografía no lo invalida hasta que el valor recalculado es otro
//!   (decisión del 2026-12-22). El envío exige igualmente el presupuesto
//!   vigente (`Planner::requirements`).
//! * El guion no incluye las regiones que descartó el editor (`Ignore`). La
//!   petición de S5 debe omitirlas también.
//!
//! **Etapas sin despacho.** `Ingest` no se planifica: sus unidades las escribe
//! la importación, con la huella del archivo original como clave, y no cambian
//! después. Las demás etapas leen el recurso de origen de la página. `Export`
//! conserva su huella y su plan, pero la ejecución no lo despacha hasta que
//! S6.4 valide la instantánea aprobada.

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;

use musubi_domain::{
    ChapterContent, CulturalNote, EditorialField, Fingerprint, MaskRef, NoteAnchor,
    NoteDestination, NoteDisposition, OptionalField, PageContent, PageId, Panel, Rect, RegionId,
    RegionKind, StageKind, StyleGuide, TextRegion, Tracked, UnitResult, UnitScope,
};
use musubi_store::{FingerprintHasher, SeriesSnapshot, StoredUnit};

use crate::canonical::{
    hash_asset_ref, hash_bool, hash_geometry, hash_human, hash_human_tracked, hash_mask_ref,
    hash_note_anchor, hash_note_full, hash_optional, hash_page_dims, hash_page_source, hash_patch,
    hash_point, hash_rect, hash_region_full, hash_remote_target, hash_stage_config,
    hash_style_typographic, hash_text_value, hash_tracked, hash_typography_config,
    hash_unit_result, hash_value, note_band_tag, note_destination_tag, note_disposition_tag,
};
use crate::clean::Cleaning;
use crate::config::PipelineConfig;
use crate::detections::OUTSIDE_BUBBLE_VERSION;
use crate::editorial::inputs::{RegionSite, Settings, has_stale_decision, unit_content};
use crate::issues::{MIN_SFX_CONFIDENCE, is_unconfirmed_sfx};
use crate::unit::{PlanState, PlannedUnit, UnitKey, UnitPlan, UnitStates};

/// Etapas planificables, en el orden de §5.
pub(crate) const STAGE_ORDER: [StageKind; 14] = [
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
    StageKind::Export,
];

/// Contexto de huella por etapa.
fn stage_context(stage: StageKind) -> &'static str {
    match stage {
        StageKind::Ingest => "musubi.pipeline.ingest",
        StageKind::Detect => "musubi.pipeline.detect",
        StageKind::BubbleSeg => "musubi.pipeline.bubble_seg",
        StageKind::PanelsOrder => "musubi.pipeline.panels_order",
        StageKind::Classify => "musubi.pipeline.classify",
        StageKind::Ocr => "musubi.pipeline.ocr",
        StageKind::Bible => "musubi.pipeline.bible",
        StageKind::EffectiveClassification => "musubi.pipeline.effective_classification",
        StageKind::Clean => "musubi.pipeline.clean",
        StageKind::Budget => "musubi.pipeline.budget",
        StageKind::Translate => "musubi.pipeline.translate",
        StageKind::ResolveNotes => "musubi.pipeline.resolve_notes",
        StageKind::SfxAnchor => "musubi.pipeline.sfx_anchor",
        StageKind::Typeset => "musubi.pipeline.typeset",
        StageKind::Export => "musubi.pipeline.export",
    }
}

/// Unidad que debe estar vigente para despachar otra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Requirement {
    pub(crate) key: UnitKey,
    /// `true`: se exige siempre. `false`: solo si la ejecución tiene su
    /// ejecutor; si no, entra como ausente o con el valor que tenga la
    /// entidad.
    pub(crate) strict: bool,
}

/// Nota incluida en la presentación, con su sitio en el guion.
struct PlacedNote<'a> {
    note: &'a CulturalNote,
    page: &'a PageContent,
    region: &'a TextRegion,
    destination: NoteDestination,
    /// Número en la secuencia de notas del final del capítulo. `None` si la
    /// nota va en su página o no lleva llamada.
    chapter_number: Option<u64>,
}

/// La unidad de `detect` de una región calcula su máscara de texto.
fn is_text_mask(key: &UnitKey) -> bool {
    key.stage == StageKind::Detect && matches!(key.scope, UnitScope::Region(_))
}

/// El editor descartó la región. Si después libera el tipo, `classify` le propondrá
/// otro, y para eso necesita sus máscaras.
fn is_ignored(region: &TextRegion) -> bool {
    *region.kind().value() == RegionKind::Ignore && region.kind().is_protected()
}

/// La máscara de texto de una región no se calcula: el editor la fijó o la
/// descartó, o descartó la región. Lo usan la huella y el ejecutor, para que
/// decidan lo mismo.
pub(crate) fn skips_text_mask(region: &TextRegion) -> bool {
    is_ignored(region) || region.text_mask().is_human_decision()
}

/// Como [`skips_text_mask`], para la máscara de globo.
pub(crate) fn skips_bubble_mask(region: &TextRegion) -> bool {
    is_ignored(region) || region.bubble_mask().is_human_decision()
}

/// La unidad de `bubble_seg` no hace nada. Si el editor descartó la máscara, no se busca
/// otra, pero sí si el texto está fuera de un globo.
pub(crate) fn skips_bubble_seg(region: &TextRegion) -> bool {
    is_ignored(region) || skips_bubble_mask(region) && !region.bubble_mask().is_cleared_by_human()
}

/// El tipo lo decidió el editor: no se propone ninguno.
pub(crate) fn skips_classify(region: &TextRegion) -> bool {
    region.kind().is_protected()
}

/// El texto lo decidió el editor, o descartó la región: no se lee. El descarte es
/// siempre suyo, nunca una sugerencia del LLM. A diferencia de las máscaras, que
/// `classify` necesita para proponer otro tipo, sigue mientras el tipo visible sea
/// `Ignore`, aunque se haya liberado (§4.4).
pub(crate) fn skips_ocr(region: &TextRegion) -> bool {
    *region.kind().value() == RegionKind::Ignore || region.source_text().is_human_decision()
}

/// La etapa lee las detecciones de la página para esta región.
fn reads_detections(stage: StageKind, region: &TextRegion) -> bool {
    match stage {
        StageKind::BubbleSeg => !skips_bubble_seg(region),
        StageKind::Classify => !skips_classify(region),
        _ => false,
    }
}

/// Cajas de las regiones de la página, en un orden fijo.
pub(crate) fn text_boxes(page: &PageContent) -> impl Iterator<Item = (RegionId, Rect)> {
    by_id(page)
        .into_iter()
        .map(|region| (region.id(), region.geometry().value().bbox()))
}

/// Cálculo del plan sobre una lectura del capítulo. Cada huella se calcula
/// una vez, cuando se pide.
pub(crate) struct Planner<'a> {
    content: &'a ChapterContent,
    series: &'a SeriesSnapshot,
    config: &'a PipelineConfig,
    states: &'a UnitStates,
    style: StyleGuide,
    /// Páginas ordenadas por número de página (y luego por ID).
    pages: Vec<&'a PageContent>,
    page_index: BTreeMap<PageId, &'a PageContent>,
    region_index: BTreeMap<RegionId, (&'a PageContent, &'a TextRegion)>,
    script: OnceCell<Fingerprint>,
    linguistic: OnceCell<Fingerprint>,
    notes: OnceCell<Vec<PlacedNote<'a>>>,
    /// Ajustes sin el contexto de la traducción: las decisiones sobre la limpieza no lo leen.
    cleaning_settings: OnceCell<Settings>,
    /// Resumen de las cajas de cada página.
    text_boxes: RefCell<BTreeMap<PageId, Fingerprint>>,
    keys: RefCell<BTreeMap<UnitKey, Option<Fingerprint>>>,
}

impl<'a> Planner<'a> {
    pub(crate) fn new(
        content: &'a ChapterContent,
        series: &'a SeriesSnapshot,
        config: &'a PipelineConfig,
        states: &'a UnitStates,
    ) -> Self {
        let mut pages: Vec<&PageContent> = content.pages.iter().collect();
        pages.sort_by_key(|page| (page.page.number(), page.page.id()));
        let page_index = pages.iter().map(|page| (page.page.id(), *page)).collect();
        let region_index = pages
            .iter()
            .flat_map(|page| {
                page.regions
                    .iter()
                    .map(|region| (region.id(), (*page, region)))
            })
            .collect();
        Self {
            content,
            series,
            config,
            states,
            style: series.series().style.for_chapter(&content.chapter.style),
            pages,
            page_index,
            region_index,
            script: OnceCell::new(),
            linguistic: OnceCell::new(),
            notes: OnceCell::new(),
            cleaning_settings: OnceCell::new(),
            text_boxes: RefCell::new(BTreeMap::new()),
            keys: RefCell::new(BTreeMap::new()),
        }
    }

    /// Ajustes y contexto de los que dependen los campos y las revisiones.
    pub(crate) fn settings(&self) -> Settings {
        Settings::new(
            &self.content.chapter,
            self.series,
            self.states.get(&self.bible_key()).map(unit_content),
        )
    }

    pub(crate) fn content(&self) -> &'a ChapterContent {
        self.content
    }

    pub(crate) fn page(&self, id: PageId) -> Option<&'a PageContent> {
        self.page_index.get(&id).copied()
    }

    /// Región activa y su página.
    pub(crate) fn region(&self, id: RegionId) -> Option<(&'a PageContent, &'a TextRegion)> {
        self.region_index.get(&id).copied()
    }

    // -- Unidades ----------------------------------------------------------

    /// Unidades de una etapa en orden estable.
    pub(crate) fn units(&self, stage: StageKind) -> Vec<UnitKey> {
        self.units_in_pages(stage, |_| true)
    }

    /// Como [`Self::units`], sin las unidades de otras páginas. Las de capítulo
    /// salen siempre.
    pub(crate) fn units_in_pages(
        &self,
        stage: StageKind,
        includes: impl Fn(PageId) -> bool,
    ) -> Vec<UnitKey> {
        let included: Vec<&PageContent> = self
            .pages
            .iter()
            .filter(|page| includes(page.page.id()))
            .copied()
            .collect();
        let chapter = || vec![UnitScope::Chapter(self.content.chapter.id)];
        let pages = || included.iter().map(|page| UnitScope::Page(page.page.id()));
        let regions = || {
            included
                .iter()
                .flat_map(|page| ordered(page))
                .map(|region| UnitScope::Region(region.id()))
        };
        let scopes: Vec<UnitScope> = match stage {
            // Sus unidades las escribe la importación.
            StageKind::Ingest => Vec::new(),
            // Página (cajas) y región (máscara de texto). Las páginas van
            // primero: pueden crear regiones.
            StageKind::Detect => pages().chain(regions()).collect(),
            StageKind::BubbleSeg
            | StageKind::Classify
            | StageKind::Ocr
            | StageKind::EffectiveClassification
            | StageKind::Budget => regions().collect(),
            StageKind::PanelsOrder | StageKind::Clean | StageKind::SfxAnchor => pages().collect(),
            StageKind::Bible | StageKind::ResolveNotes | StageKind::Export => chapter(),
            StageKind::Translate => included
                .iter()
                .filter(|page| script_regions(page).next().is_some())
                .map(|page| UnitScope::Batch(vec![page.page.id()]))
                .collect(),
            StageKind::Typeset => {
                let mut scopes: Vec<UnitScope> = pages().collect();
                if self.has_chapter_notes() {
                    scopes.extend(chapter());
                }
                scopes
            }
        };
        scopes
            .into_iter()
            .map(|scope| UnitKey::new(stage, scope))
            .collect()
    }

    /// Entrada del plan de una unidad, o `None` si su alcance ya no existe.
    pub(crate) fn plan(&self, key: &UnitKey) -> Option<UnitPlan> {
        let input_key = self.input_key(key)?;
        Some(UnitPlan {
            unit: PlannedUnit {
                key: key.clone(),
                input_key,
            },
            state: self.states.classify(key, input_key),
            stored: self.states.get(key).cloned(),
        })
    }

    /// La unidad se omitirá sin usar el modelo de su etapa, así que no lo espera. En
    /// `detect`, las que se omiten son de región y tampoco lo usan.
    pub(crate) fn skips_model(&self, key: &UnitKey) -> bool {
        match (key.stage, &key.scope) {
            (StageKind::Ocr, UnitScope::Region(id)) => self
                .region(*id)
                .is_some_and(|(_, region)| skips_ocr(region)),
            _ => false,
        }
    }

    pub(crate) fn state(&self, key: &UnitKey) -> PlanState {
        self.input_key(key).map_or(PlanState::Pending, |input_key| {
            self.states.classify(key, input_key)
        })
    }

    /// Huella vigente de las entradas de una unidad.
    pub(crate) fn input_key(&self, key: &UnitKey) -> Option<Fingerprint> {
        if let Some(known) = self.keys.borrow().get(key) {
            return *known;
        }
        let computed = self.compute_key(key);
        self.keys.borrow_mut().insert(key.clone(), computed);
        computed
    }

    fn compute_key(&self, key: &UnitKey) -> Option<Fingerprint> {
        let mut h = FingerprintHasher::new(stage_context(key.stage));
        if is_text_mask(key) {
            h.text("text-mask-version");
            h.text(self.config.text_mask_version());
        } else {
            hash_stage_config(&mut h, self.config, key.stage);
        }
        match &key.scope {
            UnitScope::Region(id) => {
                let (page, region) = *self.region_index.get(id)?;
                h.text("region");
                h.text(&id.to_string());
                match key.stage {
                    StageKind::Detect => self.hash_text_mask(&mut h, page, region),
                    StageKind::BubbleSeg => self.hash_bubble_seg(&mut h, page, region),
                    StageKind::Classify => self.hash_classify(&mut h, page, region),
                    StageKind::Ocr => self.hash_ocr(&mut h, page, region),
                    StageKind::EffectiveClassification => {
                        self.hash_effective_classification(&mut h, region);
                    }
                    StageKind::Budget => self.hash_budget(&mut h, page, region),
                    _ => return None,
                }
            }
            UnitScope::Page(id) => {
                let page = *self.page_index.get(id)?;
                h.text("page");
                h.text(&id.to_string());
                match key.stage {
                    StageKind::Detect => hash_page_image(&mut h, page),
                    StageKind::PanelsOrder => self.hash_panels_order(&mut h, page),
                    StageKind::Clean => self.hash_clean(&mut h, page),
                    StageKind::SfxAnchor => self.hash_sfx_anchor(&mut h, page),
                    StageKind::Typeset => self.hash_typeset(&mut h, page),
                    _ => return None,
                }
            }
            UnitScope::Batch(pages) if key.stage == StageKind::Translate => {
                h.text("batch");
                self.hash_translate(&mut h, pages)?;
            }
            UnitScope::Chapter(id) if *id == self.content.chapter.id => {
                h.text("chapter");
                h.text(&id.to_string());
                match key.stage {
                    StageKind::Bible => self.hash_bible(&mut h),
                    StageKind::ResolveNotes => self.hash_resolve_notes(&mut h),
                    StageKind::Typeset => self.hash_typeset_chapter(&mut h),
                    StageKind::Export => self.hash_export(&mut h),
                    _ => return None,
                }
            }
            UnitScope::Batch(_) | UnitScope::Chapter(_) => return None,
        }
        Some(h.finish())
    }

    // -- Dependencias ------------------------------------------------------

    /// Dependencias directas cuyo resultado entra en la huella de la unidad.
    pub(crate) fn dependencies(&self, key: &UnitKey) -> Vec<UnitKey> {
        let regions = |page: &PageContent| -> Vec<UnitKey> {
            ordered(page)
                .into_iter()
                .map(|region| effective_key(region.id()))
                .collect()
        };
        let page = |id: &PageId| self.page_index.get(id).copied();
        match (key.stage, &key.scope) {
            (StageKind::BubbleSeg | StageKind::Classify, UnitScope::Region(id)) => self
                .region(*id)
                .filter(|(_, region)| reads_detections(key.stage, region))
                .map(|(page, _)| page_detection_key(page))
                .into_iter()
                .collect(),
            (StageKind::EffectiveClassification, UnitScope::Region(id)) => {
                let classified = self
                    .region(*id)
                    .filter(|(_, region)| !region.kind().is_protected())
                    .map(|_| classify_key(*id));
                classified.into_iter().chain([self.bible_key()]).collect()
            }
            (StageKind::Budget, UnitScope::Region(id)) => vec![effective_key(*id)],
            (StageKind::Clean | StageKind::SfxAnchor, UnitScope::Page(id)) => {
                page(id).map(regions).unwrap_or_default()
            }
            (StageKind::Translate, UnitScope::Batch(pages)) => {
                let mut keys = vec![self.bible_key()];
                for region in pages.iter().filter_map(page).flat_map(script_regions) {
                    keys.push(effective_key(region.id()));
                    keys.push(budget_key(region.id()));
                }
                keys
            }
            (StageKind::ResolveNotes, _) => self.units(StageKind::Translate),
            (StageKind::Typeset, UnitScope::Page(id)) => {
                let mut keys = vec![
                    UnitKey::new(StageKind::Clean, UnitScope::Page(*id)),
                    self.resolve_notes_key(),
                ];
                keys.extend(page(id).map(regions).unwrap_or_default());
                keys
            }
            (StageKind::Typeset, UnitScope::Chapter(_)) => vec![self.resolve_notes_key()],
            (StageKind::Export, _) => self.units(StageKind::Typeset),
            _ => Vec::new(),
        }
    }

    /// Unidades que deben estar vigentes para despachar `key`: sus
    /// dependencias directas y las que producen un campo que lee, salvo que
    /// el editor ya haya decidido ese campo.
    ///
    /// Las etapas remotas exigen siempre lo que paga la petición: `bible`, el
    /// texto de cada región del guion; `translate`, la biblia y el texto, la
    /// clasificación efectiva y el presupuesto de cada región de su lote. El
    /// orden (`PanelsOrder`) y el tipo heurístico (`Classify`) solo las
    /// bloquean si su ejecutor está registrado; el OCR se exige siempre.
    ///
    /// Una etapa local nunca espera a una remota: un envío incierto, fallido o
    /// sin relanzar puede no resolverse, y lo confirmado debe poder componerse
    /// (§5 «modo local», §6.5). Entra como ausente y se recalcula al
    /// recuperarse.
    pub(crate) fn requirements(&self, key: &UnitKey) -> Vec<Requirement> {
        let remote = key.stage.is_remote();
        let mut required: Vec<Requirement> = self
            .dependencies(key)
            .into_iter()
            .filter(|dependency| remote || !dependency.stage.is_remote())
            // Se añade abajo, con la geometría.
            .filter(|dependency| dependency.stage != StageKind::Detect)
            .map(|key| Requirement {
                key,
                strict: remote,
            })
            .collect();
        let geometry = |page: &PageContent, region: &TextRegion| {
            // La caja del editor no espera a la detección. Su globo y su tipo solo
            // si la página ya tuvo una: sin ella, se calculan sin su ayuda.
            let reads_detections =
                reads_detections(key.stage, region) && self.was_detected(page.page.id());
            (!region.geometry().is_protected() || reads_detections)
                .then(|| (StageKind::Detect, UnitScope::Page(page.page.id())))
        };
        let mut producer = |stage: StageKind, scope: UnitScope, strict: bool| {
            required.push(Requirement {
                key: UnitKey::new(stage, scope),
                strict,
            });
        };
        let region = |id: &RegionId| self.region_index.get(id).copied();
        let text_mask = |region: &TextRegion| {
            (!region.text_mask().is_human_decision())
                .then(|| (StageKind::Detect, UnitScope::Region(region.id())))
        };
        let bubble_mask = |region: &TextRegion| {
            (!region.bubble_mask().is_human_decision())
                .then(|| (StageKind::BubbleSeg, UnitScope::Region(region.id())))
        };
        match (key.stage, &key.scope) {
            (StageKind::PanelsOrder, UnitScope::Page(id)) => {
                // Como el globo de una región del editor: sin ninguna detección se
                // ordena lo que haya, y se repite cuando aparezcan otras regiones.
                if self.was_detected(*id) {
                    producer(StageKind::Detect, UnitScope::Page(*id), false);
                }
            }
            (
                StageKind::Detect | StageKind::BubbleSeg | StageKind::Classify | StageKind::Ocr,
                UnitScope::Region(id),
            ) => {
                if let Some((page, region)) = region(id) {
                    let masks = match key.stage {
                        StageKind::BubbleSeg if skips_bubble_mask(region) => [None, None],
                        StageKind::BubbleSeg => [text_mask(region), None],
                        StageKind::Classify if skips_classify(region) => [None, None],
                        StageKind::Classify => [text_mask(region), bubble_mask(region)],
                        _ => [None, None],
                    };
                    for (stage, scope) in geometry(page, region)
                        .into_iter()
                        .chain(masks.into_iter().flatten())
                    {
                        producer(stage, scope, false);
                    }
                }
            }
            (StageKind::Bible | StageKind::Translate, _) => {
                // Un lote solo exige el OCR de sus propias páginas. Su guion
                // lleva también el texto de las demás, que la biblia exigió
                // vigente al enviarse; si después su OCR quedó obsoleto sin
                // cambiar el texto, el lote se envía con ese texto.
                let read = |page: &PageContent| match &key.scope {
                    UnitScope::Batch(batch) => batch.contains(&page.page.id()),
                    _ => true,
                };
                for page in self.pages.iter().filter(|page| read(page)) {
                    producer(
                        StageKind::PanelsOrder,
                        UnitScope::Page(page.page.id()),
                        false,
                    );
                    for region in script_regions(page) {
                        if !region.source_text().is_human_decision() {
                            producer(StageKind::Ocr, UnitScope::Region(region.id()), true);
                        }
                        if !region.kind().is_protected() {
                            producer(StageKind::Classify, UnitScope::Region(region.id()), false);
                        }
                    }
                }
            }
            (StageKind::Clean, UnitScope::Page(id)) => {
                for region in self.page_index.get(id).into_iter().flat_map(|p| &p.regions) {
                    for (stage, scope) in text_mask(region).into_iter().chain(bubble_mask(region)) {
                        producer(stage, scope, false);
                    }
                }
            }
            (StageKind::Budget, UnitScope::Region(id)) => {
                if let Some((stage, scope)) = region(id).and_then(|(_, region)| bubble_mask(region))
                {
                    producer(stage, scope, false);
                }
            }
            (StageKind::SfxAnchor, UnitScope::Page(id)) => {
                producer(StageKind::PanelsOrder, UnitScope::Page(*id), false);
                // Los globos son obstáculos de las etiquetas (§6.4).
                for region in self.page_index.get(id).into_iter().flat_map(|p| &p.regions) {
                    if let Some((stage, scope)) = bubble_mask(region) {
                        producer(stage, scope, false);
                    }
                }
            }
            (StageKind::Typeset, UnitScope::Page(id)) => {
                producer(StageKind::SfxAnchor, UnitScope::Page(*id), false);
            }
            _ => {}
        }
        required
    }

    fn bible_key(&self) -> UnitKey {
        UnitKey::new(
            StageKind::Bible,
            UnitScope::Chapter(self.content.chapter.id),
        )
    }

    fn resolve_notes_key(&self) -> UnitKey {
        UnitKey::new(
            StageKind::ResolveNotes,
            UnitScope::Chapter(self.content.chapter.id),
        )
    }

    /// Lo persistido de una unidad, esté vigente o no.
    pub(crate) fn stored(&self, key: &UnitKey) -> Option<&'a StoredUnit> {
        self.states.get(key)
    }

    /// Lo persistido de una unidad si su resultado está vigente.
    pub(crate) fn current(&self, key: &UnitKey) -> Option<&'a StoredUnit> {
        self.state(key)
            .is_reusable()
            .then(|| self.states.get(key))
            .flatten()
    }

    /// Lo que una etapa puede leer de una dependencia y si está vigente. Solo
    /// la clasificación efectiva lee una biblia que ya no lo está, porque una
    /// sugerencia obsoleta que señalaba arte protegido aún impide limpiar (§5).
    pub(crate) fn dependency_result(
        &self,
        consumer: StageKind,
        key: &UnitKey,
    ) -> Option<(&'a StoredUnit, bool)> {
        if let Some(unit) = self.current(key) {
            return Some((unit, true));
        }
        if consumer != StageKind::EffectiveClassification || key.stage != StageKind::Bible {
            return None;
        }
        self.states.with_result(key).map(|unit| (unit, false))
    }

    fn hash_dependency(&self, h: &mut FingerprintHasher, key: &UnitKey) {
        match self.current(key) {
            Some(unit) => {
                h.text("current");
                hash_unit_result(h, unit);
            }
            None => {
                h.text("absent");
            }
        }
    }

    /// Tipo utilizable de una región: el que dejó la clasificación efectiva vigente
    /// o, si no hay ninguno propio, el guardado en la región (§5 «modo local»). La
    /// duda sobre la limpieza no entra: solo la lee `clean`.
    fn hash_effective_kind(&self, h: &mut FingerprintHasher, region: &TextRegion) {
        let own = self
            .current(&effective_key(region.id()))
            .filter(|unit| has_own_kind(unit));
        match own {
            Some(unit) => {
                h.text("own-kind");
                hash_unit_result(h, unit);
            }
            None => {
                h.text("region-kind");
                h.text(region.kind().value().wire_name());
            }
        }
    }

    /// `max_chars` guardado de una región, también si el presupuesto está
    /// obsoleto o falló al recalcularse (decisión del 2026-12-22).
    fn hash_max_chars(&self, h: &mut FingerprintHasher, region: &TextRegion) {
        match self
            .states
            .get(&budget_key(region.id()))
            .map(|unit| unit.result)
        {
            Some(UnitResult::MaxChars(value)) => {
                h.text("max-chars");
                h.u64(value.map_or(0, |value| u64::from(value.get())));
            }
            _ => {
                h.text("no-max-chars");
            }
        }
    }

    /// La región puede rotularse como etiqueta. Si la clasificación efectiva
    /// deja un valor propio, aquí no se puede leer y se admite cualquier tipo
    /// que el editor no haya fijado.
    fn may_be_label(&self, region: &TextRegion) -> bool {
        let label = matches!(
            region.kind().value(),
            RegionKind::SfxFloating | RegionKind::BackgroundText
        );
        let opaque = !region.kind().is_protected()
            && self
                .current(&effective_key(region.id()))
                .is_some_and(has_own_kind);
        label || opaque
    }

    /// La página tuvo alguna vez una detección, vigente o no.
    fn was_detected(&self, page: PageId) -> bool {
        let key = UnitKey::new(StageKind::Detect, UnitScope::Page(page));
        self.states.with_result(&key).is_some()
    }

    // -- Limpieza ----------------------------------------------------------

    /// Hay duda entre limpiar la región y proteger su arte (§5). La decisión del
    /// editor la resuelve. Si no la hay, vale la clasificación efectiva vigente y, sin
    /// ella, lo último que dijo `classify`. `None` si nadie lo ha mirado.
    pub(crate) fn has_cleaning_doubt(&self, region: &TextRegion) -> Option<bool> {
        if region.kind().is_protected() {
            return Some(false);
        }
        let doubt = |unit: &StoredUnit| match unit.result {
            UnitResult::CleaningDoubt(doubt) => Some(doubt),
            _ => None,
        };
        self.current(&effective_key(region.id()))
            .and_then(doubt)
            .or_else(|| self.stored(&classify_key(region.id())).and_then(doubt))
    }

    /// La región se puede limpiar (§5, §6.4): su tipo efectivo lo permite y no es
    /// dudoso, y sus dos máscaras son aptas. Todo tiene que estar vigente, también lo
    /// que decidió el editor. Es la única comprobación: `clean` usa esta.
    pub(crate) fn can_clean(&self, id: RegionId) -> bool {
        let Some((page, region)) = self.region(id) else {
            return false;
        };
        let is_current = |stage| {
            self.current(&UnitKey::new(stage, UnitScope::Region(id)))
                .is_some()
        };
        // Lo automático debe salir de la detección vigente. Si es del editor, su caja
        // no depende de ninguna.
        let has_current_box =
            region.geometry().is_protected() || self.current(&page_detection_key(page)).is_some();
        // El tipo efectivo es el de la región. Uno propio, que nadie sabe leer hasta
        // S5.3, puede proteger el arte.
        let confirms_kind = self
            .current(&effective_key(id))
            .is_some_and(|unit| !has_own_kind(unit));
        region.kind().value().is_cleanable()
            && confirms_kind
            && self.has_cleaning_doubt(region) == Some(false)
            && !self.has_stale_decision(
                page,
                region,
                &[
                    EditorialField::Kind,
                    EditorialField::TextMask,
                    EditorialField::BubbleMask,
                ],
            )
            && has_current_box
            && [
                (region.text_mask(), StageKind::Detect),
                (region.bubble_mask(), StageKind::BubbleSeg),
            ]
            .into_iter()
            .all(|(mask, stage)| {
                allows_cleaning(mask) && (mask.is_human_decision() || is_current(stage))
            })
    }

    /// Qué hace `clean` con cada región de la página, en un orden fijo. Es lo que entra
    /// en su huella y lo que recibe su ejecutor.
    pub(crate) fn cleaning<'p>(&self, page: &'p PageContent) -> Vec<(&'p TextRegion, Cleaning)> {
        by_id(page)
            .into_iter()
            .map(|region| {
                let cleaning = if self.can_clean(region.id()) {
                    Cleaning::Clean
                } else {
                    Cleaning::Protect {
                        by_mask: self.has_reliable_text_mask(page, region),
                        from_patches: self.is_protected_from_patches(page, region),
                    }
                };
                (region, cleaning)
            })
            .collect()
    }

    /// Los parches del editor tampoco pueden tocar la región (§6.4): es una onomatopeya, un
    /// texto suelto, texto de fondo o `Ignore`, o podría serlo. Lo que no se sabe protege:
    /// el tipo que nadie ha propuesto, y si hay un globo cuando no tiene su máscara ni se
    /// han buscado los de la página.
    fn is_protected_from_patches(&self, page: &PageContent, region: &TextRegion) -> bool {
        let has_own_kind = || {
            !region.kind().is_protected()
                && self
                    .current(&effective_key(region.id()))
                    .is_some_and(has_own_kind)
        };
        let is_in_bubble = || {
            let bubble = UnitKey::new(StageKind::BubbleSeg, UnitScope::Region(region.id()));
            let detect = UnitKey::new(StageKind::Detect, UnitScope::Page(page.page.id()));
            region.bubble_mask().value().is_some()
                || self.current(&detect).is_some()
                    && self
                        .current(&bubble)
                        .is_some_and(|unit| unit.result == UnitResult::OutsideBubble(false))
        };
        !region.kind().value().is_cleanable()
            || self.has_cleaning_doubt(region) != Some(false)
            || has_own_kind()
            || !is_in_bubble()
    }

    /// La máscara de texto sirve para proteger la región en lugar de su caja (§6.4): es
    /// apta o la fijó el editor, y corresponde a la caja actual.
    fn has_reliable_text_mask(&self, page: &PageContent, region: &TextRegion) -> bool {
        let mask = region.text_mask();
        allows_cleaning(mask)
            && if mask.is_human_decision() {
                !self.has_stale_decision(page, region, &[EditorialField::TextMask])
            } else {
                // La de una descartada no se recalcula: puede ser de otra caja.
                !is_ignored(region) && self.current(&text_mask_key(region.id())).is_some()
            }
    }

    fn has_stale_decision(
        &self,
        page: &PageContent,
        region: &TextRegion,
        fields: &[EditorialField],
    ) -> bool {
        let settings = *self
            .cleaning_settings
            .get_or_init(|| Settings::new(&self.content.chapter, self.series, None));
        let site = RegionSite {
            page: &page.page,
            panels: &[],
            region,
        };
        has_stale_decision(settings, site, fields)
    }

    // -- Huellas compartidas -----------------------------------------------

    /// Guion ordenado de `bible` y del prefijo de `translate`. Se serializa
    /// una sola vez por plan. No depende de la geometría, las máscaras, la
    /// traducción ni la clasificación efectiva.
    fn script(&self) -> Fingerprint {
        *self.script.get_or_init(|| {
            let mut h = FingerprintHasher::new("musubi.pipeline.script");
            for page in &self.pages {
                for region in script_regions(page) {
                    h.text("line");
                    h.text(&region.id().to_string());
                    h.u64(u64::from(page.page.number().get()));
                    h.u64(u64::from(region.reading_order()));
                    // La petición lleva el ordinal de la viñeta, no su ID.
                    let panel = region
                        .panel_id()
                        .value()
                        .and_then(|id| page.panels.iter().find(|panel| panel.id() == *id));
                    match panel {
                        Some(panel) => {
                            h.text("panel");
                            h.u64(u64::from(panel.reading_order()));
                        }
                        None => {
                            h.text("no-panel");
                        }
                    }
                    hash_script_fields(&mut h, region, MIN_SFX_CONFIDENCE);
                }
            }
            h.finish()
        })
    }

    /// Glosario, personajes y guía lingüística: lo que lee el prompt de la
    /// serie, sin su versión, su nombre, la tipografía ni el destino de las
    /// notas.
    fn linguistic(&self) -> Fingerprint {
        *self.linguistic.get_or_init(|| {
            self.series
                .linguistic(&self.content.chapter.style)
                .fingerprint()
        })
    }

    /// Notas incluidas, en el orden de su llamada en el guion (§2.5).
    fn placed_notes(&self) -> &[PlacedNote<'a>] {
        self.notes.get_or_init(|| {
            let mut notes: Vec<PlacedNote<'a>> = self
                .content
                .notes
                .iter()
                .filter(|note| *note.disposition().value() == NoteDisposition::Included)
                .filter_map(|note| {
                    let (page, region) =
                        *self.region_index.get(&note.anchor().value().region_id())?;
                    Some(PlacedNote {
                        note,
                        page,
                        region,
                        destination: note
                            .destination_override()
                            .value()
                            .copied()
                            .unwrap_or(self.style.notes.destination),
                        chapter_number: None,
                    })
                })
                .collect();
            notes.sort_by_key(|placed| {
                let start = match placed.note.anchor().value() {
                    NoteAnchor::Text { byte_range, .. } => byte_range.start,
                    NoteAnchor::Background { .. } => 0,
                };
                (
                    placed.page.page.number(),
                    placed.region.reading_order(),
                    placed.region.id(),
                    start,
                    placed.note.id(),
                )
            });
            let mut next = 1;
            for placed in &mut notes {
                let has_call = matches!(placed.note.anchor().value(), NoteAnchor::Text { .. });
                if placed.destination == NoteDestination::ChapterEnd && has_call {
                    placed.chapter_number = Some(next);
                    next += 1;
                }
            }
            notes
        })
    }

    /// Alguna nota incluida se presenta al final del capítulo, por la guía o
    /// por su propio ajuste (D5).
    fn has_chapter_notes(&self) -> bool {
        self.placed_notes()
            .iter()
            .any(|placed| placed.destination == NoteDestination::ChapterEnd)
    }

    /// Tipografía y estilo con los que se compone una escena o una etiqueta.
    fn hash_scene_style(&self, h: &mut FingerprintHasher) {
        self.hash_measure_style(h);
        // El texto editable no marca los honoríficos: su cursiva se decide al
        // componer (§2.2).
        hash_bool(h, self.style.honorifics.italic);
    }

    fn hash_measure_style(&self, h: &mut FingerprintHasher) {
        hash_style_typographic(h, &self.style);
        hash_typography_config(h, self.config.typography());
    }

    /// Cajas de todas las regiones de una página. Se resumen una vez por plan: una
    /// página puede tener miles y cada una depende de las demás.
    fn text_boxes(&self, page: &PageContent) -> Fingerprint {
        let id = page.page.id();
        if let Some(known) = self.text_boxes.borrow().get(&id) {
            return *known;
        }
        let _span = tracing::trace_span!("pipeline.text_boxes", page = %id).entered();
        let mut h = FingerprintHasher::new("musubi.pipeline.text_boxes");
        for (_, bbox) in text_boxes(page) {
            hash_rect(&mut h, bbox);
        }
        let boxes = h.finish();
        self.text_boxes.borrow_mut().insert(id, boxes);
        boxes
    }

    // -- Huellas de cada etapa ---------------------------------------------

    /// De la máscara, que esta unidad escribe, y del tipo solo entra si se
    /// omite. Al reactivar las propuestas o al dejar de ser `Ignore` cambia la
    /// huella y se calcula; mientras se omite, mover la caja no la cambia.
    fn hash_text_mask(&self, h: &mut FingerprintHasher, page: &PageContent, region: &TextRegion) {
        if skips_text_mask(region) {
            h.text("skipped");
            return;
        }
        hash_page_image(h, page);
        // El cálculo no lee el contorno.
        hash_rect(h, region.geometry().value().bbox());
    }

    /// La viñeta no entra: la asigna una etapa posterior.
    fn hash_bubble_seg(&self, h: &mut FingerprintHasher, page: &PageContent, region: &TextRegion) {
        if skips_bubble_seg(region) {
            h.text("skipped");
            return;
        }
        // El cálculo no lee el contorno.
        hash_rect(h, region.geometry().value().bbox());
        h.text("outside-bubble");
        h.text(OUTSIDE_BUBBLE_VERSION);
        // Los globos y la clase del texto.
        h.text("page-detection");
        self.hash_dependency(h, &page_detection_key(page));
        if skips_bubble_mask(region) {
            h.text("no-mask");
            return;
        }
        hash_page_image(h, page);
        hash_value(h, region.text_mask(), hash_mask_ref);
        // Las cajas de los otros textos separan globos unidos (§6.4).
        h.text("text-boxes");
        h.fingerprint(self.text_boxes(page));
    }

    /// De las viñetas y del orden, que esta etapa escribe, solo entran las
    /// decisiones del editor.
    fn hash_panels_order(&self, h: &mut FingerprintHasher, page: &PageContent) {
        // La versión de la etapa es la del segmentador. Las reglas que asocian y numeran
        // tienen la suya.
        h.text("reading-order");
        h.text(self.config.reading_order_version());
        hash_page_image(h, page);
        for region_id in page.page.region_sequence() {
            h.text("region-sequence");
            h.text(&region_id.to_string());
        }
        for panel_id in page.page.panel_sequence() {
            h.text("panel-sequence");
            h.text(&panel_id.to_string());
        }
        let mut panels: Vec<&Panel> = page
            .panels
            .iter()
            .filter(|panel| panel.geometry().is_protected())
            .collect();
        panels.sort_by_key(|panel| panel.id());
        for panel in panels {
            h.text("panel");
            h.text(&panel.id().to_string());
            hash_geometry(h, panel.geometry().value());
        }
        for region in by_id(page) {
            h.text("region");
            h.text(&region.id().to_string());
            hash_geometry(h, region.geometry().value());
            hash_human(h, region.panel_id(), |h, panel_id| {
                h.text(&panel_id.to_string());
            });
        }
    }

    /// El tipo, que esta etapa escribe, solo entra si se omite por ser del editor.
    fn hash_classify(&self, h: &mut FingerprintHasher, page: &PageContent, region: &TextRegion) {
        if skips_classify(region) {
            h.text("skipped");
            return;
        }
        hash_page_image(h, page);
        // El cálculo no lee el contorno.
        hash_rect(h, region.geometry().value().bbox());
        hash_value(h, region.text_mask(), hash_mask_ref);
        // Una máscara de globo provisional vale menos, salvo que el editor la confirme.
        hash_mask(h, region.bubble_mask());
        // La clase del texto, si es dudosa y los globos.
        h.text("page-detection");
        self.hash_dependency(h, &page_detection_key(page));
    }

    /// El texto, que esta etapa escribe, solo entra si se omite por ser del editor.
    fn hash_ocr(&self, h: &mut FingerprintHasher, page: &PageContent, region: &TextRegion) {
        if skips_ocr(region) {
            h.text("skipped");
            return;
        }
        hash_page_image(h, page);
        hash_geometry(h, region.geometry().value());
        let language = self.content.chapter.source_language;
        h.text(language.tag());
        // Solo el lector de este idioma: el de otro no cambia la lectura.
        h.text(self.config.ocr_reader(language).unwrap_or("no-reader"));
    }

    /// Prefijo común de las pasadas remotas: destino, idioma, serie y guion.
    fn hash_remote_prefix(&self, h: &mut FingerprintHasher) {
        hash_remote_target(h, self.config);
        h.text(&self.content.chapter.id.to_string());
        h.text(self.content.chapter.source_language.tag());
        h.fingerprint(self.linguistic());
        h.fingerprint(self.script());
    }

    fn hash_remote_images(&self, h: &mut FingerprintHasher, pages: &[&PageContent]) {
        if self.config.remote_images() {
            for page in pages {
                h.text("remote-image");
                hash_asset_ref(h, page.page.source());
            }
        }
    }

    fn hash_bible(&self, h: &mut FingerprintHasher) {
        self.hash_remote_prefix(h);
        self.hash_remote_images(h, &self.pages);
    }

    fn hash_effective_classification(&self, h: &mut FingerprintHasher, region: &TextRegion) {
        hash_tracked(h, region.kind(), |h, kind| {
            h.text(kind.wire_name());
        });
        // Una duda entre dos tipos que permiten limpiar solo continúa si las
        // máscaras son aptas (§5): importa la aptitud, no sus píxeles.
        for mask in [region.text_mask(), region.bubble_mask()] {
            hash_bool(h, allows_cleaning(mask));
        }
        if !region.kind().is_protected() {
            h.text("classify");
            self.hash_dependency(h, &classify_key(region.id()));
        }
        h.text("bible");
        match self.dependency_result(StageKind::EffectiveClassification, &self.bible_key()) {
            Some((unit, current)) => {
                h.text(if current { "current" } else { "outdated" });
                hash_unit_result(h, unit);
            }
            None => {
                h.text("absent");
            }
        }
    }

    fn hash_clean(&self, h: &mut FingerprintHasher, page: &PageContent) {
        h.text("inpainter");
        h.text(self.config.inpainter());
        h.text(&self.config.inpaint().uniform_percent().to_string());
        hash_page_image(h, page);
        // El orden de aplicación es el de los comandos persistidos (§4.4).
        let mut has_patches = false;
        for patch in &self.content.patches {
            if patch.page_id == page.page.id() {
                h.text("patch");
                hash_patch(h, patch);
                has_patches = true;
            }
        }
        for (region, cleaning) in self.cleaning(page) {
            h.text("region");
            h.text(&region.id().to_string());
            // Depende de qué unidades están vigentes y de qué decisiones del editor están
            // obsoletas, que no están en nada de lo que sigue.
            h.text(cleaning.tag());
            if let Cleaning::Protect { from_patches, .. } = cleaning
                && has_patches
            {
                h.text("from-patches");
                hash_bool(h, from_patches);
            }
            hash_geometry(h, region.geometry().value());
            hash_mask(h, region.text_mask());
            hash_mask(h, region.bubble_mask());
            self.hash_effective_kind(h, region);
            // Y si hay duda sobre limpiarla.
            h.text("effective-classification");
            self.hash_dependency(h, &effective_key(region.id()));
        }
    }

    fn hash_budget(&self, h: &mut FingerprintHasher, page: &PageContent, region: &TextRegion) {
        hash_page_image(h, page);
        hash_geometry(h, region.geometry().value());
        hash_value(h, region.text_mask(), hash_mask_ref);
        // El presupuesto solo mide una máscara apta. Las etiquetas y la escena
        // usan sus píxeles aunque sea provisional (§6.4 «vista previa»), así
        // que confirmarla solo les llega por el arte limpio.
        hash_mask(h, region.bubble_mask());
        self.hash_effective_kind(h, region);
        self.hash_measure_style(h);
    }

    fn hash_translate(&self, h: &mut FingerprintHasher, pages: &[PageId]) -> Option<()> {
        self.hash_remote_prefix(h);
        h.text("bible");
        self.hash_dependency(h, &self.bible_key());
        let mut batch = pages
            .iter()
            .map(|id| self.page_index.get(id).copied())
            .collect::<Option<Vec<&PageContent>>>()?;
        batch.sort_by_key(|page| (page.page.number(), page.page.id()));
        self.hash_remote_images(h, &batch);
        for page in batch {
            h.text("batch-page");
            h.text(&page.page.id().to_string());
            // El texto, el orden y la viñeta ya están en el guion.
            for region in script_regions(page) {
                h.text("batch-region");
                h.text(&region.id().to_string());
                self.hash_effective_kind(h, region);
                self.hash_max_chars(h, region);
            }
        }
        Some(())
    }

    /// Lee el guion traducido y las propuestas de notas. El anclaje y la
    /// inclusión automáticos son su propia salida. El destino solo cambia la
    /// presentación.
    fn hash_resolve_notes(&self, h: &mut FingerprintHasher) {
        for key in self.units(StageKind::Translate) {
            h.text("batch");
            self.hash_dependency(h, &key);
        }
        for page in &self.pages {
            for region in script_regions(page) {
                h.text("region");
                h.text(&region.id().to_string());
                h.u64(u64::from(page.page.number().get()));
                h.u64(u64::from(region.reading_order()));
                // El fondo tratado como nota se ancla a la región.
                if *region.kind().value() == RegionKind::BackgroundText {
                    hash_value(h, region.background(), |h, background| {
                        h.text(background.wire_name());
                    });
                }
                hash_value(h, region.translation(), hash_text_value);
            }
        }
        let mut notes: Vec<&CulturalNote> = self.content.notes.iter().collect();
        notes.sort_by_key(|note| note.id());
        for note in notes {
            h.text("note");
            h.text(&note.id().to_string());
            h.text(&note.origin_region_id().to_string());
            for field in [note.term(), note.explanation()] {
                hash_bool(h, field.is_protected());
                hash_text_value(h, field.value());
            }
            hash_human_tracked(h, note.anchor(), hash_note_anchor);
            hash_human_tracked(h, note.disposition(), |h, disposition| {
                h.text(note_disposition_tag(*disposition));
            });
        }
    }

    fn hash_sfx_anchor(&self, h: &mut FingerprintHasher, page: &PageContent) {
        hash_page_image(h, page);
        self.hash_scene_style(h);
        for region in by_id(page) {
            h.text("region");
            h.text(&region.id().to_string());
            h.u64(u64::from(region.reading_order()));
            hash_geometry(h, region.geometry().value());
            hash_value(h, region.bubble_mask(), hash_mask_ref);
            let panel = region
                .panel_id()
                .value()
                .and_then(|id| page.panels.iter().find(|panel| panel.id() == *id));
            match panel {
                Some(panel) => {
                    h.text("panel");
                    hash_geometry(h, panel.geometry().value());
                }
                None => {
                    h.text("no-panel");
                }
            }
            self.hash_effective_kind(h, region);
            // Solo miden las etiquetas: el texto de un globo no cambia los
            // obstáculos de la página.
            if self.may_be_label(region) {
                h.text("label");
                hash_value(h, region.background(), |h, background| {
                    h.text(background.wire_name());
                });
                hash_value(h, region.translation(), hash_text_value);
            }
            // Las anclas manuales se reservan primero (§6.4). Las automáticas
            // son la salida de esta etapa.
            hash_human(h, region.sfx_anchor(), |h, anchor| hash_point(h, *anchor));
        }
    }

    fn hash_typeset(&self, h: &mut FingerprintHasher, page: &PageContent) {
        h.u64(u64::from(page.page.number().get()));
        hash_page_dims(h, &page.page);
        hash_value(h, page.page.note_band(), |h, position| {
            h.text(note_band_tag(*position));
        });
        h.text("clean-art");
        let clean = UnitKey::new(StageKind::Clean, UnitScope::Page(page.page.id()));
        self.hash_dependency(h, &clean);
        let clean = self.current(&clean);
        if clean.is_none_or(|unit| unit.outputs.is_empty()) {
            // Sin arte limpio, o sin nada que limpiar, la base de la escena es el
            // original (§6.6).
            hash_page_source(h, &page.page);
        }
        self.hash_scene_style(h);
        for region in by_id(page) {
            if *region.kind().value() == RegionKind::Ignore {
                continue;
            }
            h.text("region");
            h.text(&region.id().to_string());
            hash_geometry(h, region.geometry().value());
            hash_value(h, region.bubble_mask(), hash_mask_ref);
            self.hash_effective_kind(h, region);
            hash_value(h, region.background(), |h, background| {
                h.text(background.wire_name());
            });
            hash_value(h, region.translation(), hash_text_value);
            hash_value(h, region.sfx_anchor(), |h, anchor| hash_point(h, *anchor));
        }
        h.text("resolve-notes");
        self.hash_dependency(h, &self.resolve_notes_key());
        for placed in self.placed_notes() {
            if placed.page.page.id() != page.page.id() {
                continue;
            }
            h.text("note");
            h.text(&placed.note.id().to_string());
            hash_note_anchor(h, placed.note.anchor().value());
            h.text(note_destination_tag(placed.destination));
            h.text(note_destination_tag(self.style.notes.destination));
            match placed.destination {
                NoteDestination::Page => {
                    if matches!(placed.note.anchor().value(), NoteAnchor::Background { .. }) {
                        // Sin llamada, la banda identifica su origen por página
                        // y región (§2.5).
                        h.u64(u64::from(placed.region.reading_order()));
                    }
                    hash_text_value(h, placed.note.explanation().value());
                }
                // En la página solo aparece la llamada, con el número que le
                // toca en todo el capítulo.
                NoteDestination::ChapterEnd => {
                    h.u64(placed.chapter_number.unwrap_or(0));
                }
            }
        }
    }

    /// Sección de notas al final del capítulo (D5).
    fn hash_typeset_chapter(&self, h: &mut FingerprintHasher) {
        self.hash_scene_style(h);
        // Dimensiones de referencia de las páginas de notas.
        for page in &self.pages {
            hash_page_dims(h, &page.page);
        }
        h.text("resolve-notes");
        self.hash_dependency(h, &self.resolve_notes_key());
        h.text(note_destination_tag(self.style.notes.destination));
        for placed in self.placed_notes() {
            if placed.destination != NoteDestination::ChapterEnd {
                continue;
            }
            h.text("note");
            h.text(&placed.note.id().to_string());
            h.u64(placed.chapter_number.unwrap_or(0));
            if placed.chapter_number.is_none() {
                // Sin llamada, la nota identifica su origen por página y
                // región (§2.5).
                h.u64(u64::from(placed.page.page.number().get()));
                h.u64(u64::from(placed.region.reading_order()));
            }
            hash_text_value(h, placed.note.explanation().value());
        }
    }

    fn hash_export(&self, h: &mut FingerprintHasher) {
        h.text(self.content.chapter.source_language.tag());
        h.fingerprint(self.linguistic());
        // El título puede llevar el nombre de la serie (§6.6).
        h.fingerprint(self.series.fingerprint());
        hash_typography_config(h, self.config.typography());
        for page in &self.pages {
            h.text("page");
            h.text(&page.page.id().to_string());
            h.u64(u64::from(page.page.number().get()));
            hash_page_image(h, page);
            for region_id in page.page.region_sequence() {
                h.text("region-sequence");
                h.text(&region_id.to_string());
            }
            for panel_id in page.page.panel_sequence() {
                h.text("panel-sequence");
                h.text(&panel_id.to_string());
            }
            hash_optional(h, page.page.note_band(), |h, position| {
                h.text(note_band_tag(*position));
            });
            h.optional_fingerprint(page.page.no_lettering());
            let mut panels: Vec<&Panel> = page.panels.iter().collect();
            panels.sort_by_key(|panel| panel.id());
            for panel in panels {
                h.text("panel");
                h.text(&panel.id().to_string());
                h.u64(u64::from(panel.reading_order()));
                hash_tracked(h, panel.geometry(), hash_geometry);
            }
            for region in by_id(page) {
                h.text("region");
                hash_region_full(h, region);
            }
            for patch in &self.content.patches {
                if patch.page_id == page.page.id() {
                    h.text("patch");
                    hash_patch(h, patch);
                }
            }
        }
        let mut notes: Vec<&CulturalNote> = self.content.notes.iter().collect();
        notes.sort_by_key(|note| note.id());
        for note in notes {
            h.text("note");
            hash_note_full(h, note);
        }
        for key in self.units(StageKind::Typeset) {
            h.text("scene");
            self.hash_dependency(h, &key);
        }
    }
}

/// Campos de una región que lleva el guion. El umbral de las lecturas dudosas es un
/// parámetro para comprobar que cuenta.
fn hash_script_fields(h: &mut FingerprintHasher, region: &TextRegion, min_sfx_confidence: f32) {
    // La petición lleva la confianza del tipo y del texto, y la procedencia decide qué
    // tipos se pueden sugerir.
    hash_tracked(h, region.kind(), |h, kind| {
        h.text(kind.wire_name());
    });
    hash_value(h, region.background(), |h, background| {
        h.text(background.wire_name());
    });
    hash_optional(h, region.source_text(), hash_text_value);
    // Una lectura dudosa de SFX va marcada como pendiente, sin su texto (§6.5). Entra la
    // marca, que depende también del umbral, y no la incidencia `LowOcrConfidence`:
    // `translate` también la escribe (A.2) y dejaría obsoleto lo que acaba de producir.
    hash_bool(h, is_unconfirmed_sfx(region, min_sfx_confidence));
}

/// Imagen de origen y sistema de coordenadas de una página.
fn hash_page_image(h: &mut FingerprintHasher, page: &PageContent) {
    hash_page_source(h, &page.page);
    hash_page_dims(h, &page.page);
}

/// Máscara y su aptitud, que también cambia si el editor confirma una
/// provisional.
fn hash_mask(h: &mut FingerprintHasher, mask: &OptionalField<MaskRef>) {
    hash_value(h, mask, hash_mask_ref);
    hash_bool(h, allows_cleaning(mask));
}

fn allows_cleaning(mask: &OptionalField<MaskRef>) -> bool {
    mask.tracked().is_some_and(Tracked::allows_cleaning)
}

fn page_detection_key(page: &PageContent) -> UnitKey {
    UnitKey::new(StageKind::Detect, UnitScope::Page(page.page.id()))
}

fn text_mask_key(region: RegionId) -> UnitKey {
    UnitKey::new(StageKind::Detect, UnitScope::Region(region))
}

fn classify_key(region: RegionId) -> UnitKey {
    UnitKey::new(StageKind::Classify, UnitScope::Region(region))
}

/// La clasificación efectiva dejó un tipo que no es el de la región.
fn has_own_kind(unit: &StoredUnit) -> bool {
    matches!(unit.result, UnitResult::Digest(_))
}

fn effective_key(region: RegionId) -> UnitKey {
    UnitKey::new(
        StageKind::EffectiveClassification,
        UnitScope::Region(region),
    )
}

fn budget_key(region: RegionId) -> UnitKey {
    UnitKey::new(StageKind::Budget, UnitScope::Region(region))
}

/// Regiones de una página en orden de lectura.
fn ordered(page: &PageContent) -> Vec<&TextRegion> {
    let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
    regions.sort_by_key(|region| (region.reading_order(), region.id()));
    regions
}

/// Regiones de una página en un orden que no depende de la lectura.
fn by_id(page: &PageContent) -> Vec<&TextRegion> {
    let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
    regions.sort_by_key(|region| region.id());
    regions
}

/// Regiones del guion: todas salvo las que descartó el editor.
fn script_regions(page: &PageContent) -> impl Iterator<Item = &TextRegion> {
    ordered(page)
        .into_iter()
        .filter(|region| *region.kind().value() != RegionKind::Ignore)
}

/// Calcula todas las unidades modelables del capítulo con su huella canónica
/// y su estado frente a lo persistido. Orden determinista por etapa (orden de
/// §5) y alcance.
pub fn compute_plan(
    content: &ChapterContent,
    series: &SeriesSnapshot,
    config: &PipelineConfig,
    states: &UnitStates,
) -> Vec<UnitPlan> {
    let planner = Planner::new(content, series, config, states);
    STAGE_ORDER
        .into_iter()
        .flat_map(|stage| planner.units(stage))
        .filter_map(|key| planner.plan(&key))
        .collect()
}

#[cfg(test)]
mod tests {
    use musubi_domain::{
        AutomaticProvenance, Confidence, EditorialText, Proposal, RawUlid, Rect, RegionGeometry,
        Tracked,
    };

    use super::*;

    /// Subir el umbral deja obsoleto el guion solo si alguna lectura pasa a ser dudosa.
    #[test]
    fn the_script_reads_the_threshold_of_a_doubtful_reading() {
        let automatic = AutomaticProvenance::Model;
        let bbox = Rect::new(0.0, 0.0, 10.0, 10.0).unwrap();
        let region = |kind| {
            let mut region = TextRegion::new(
                RegionId::from_raw(RawUlid::from_u128(1)),
                PageId::from_raw(RawUlid::from_u128(2)),
                Tracked::from_proposal(Proposal::new(RegionGeometry::from_bbox(bbox), automatic)),
                Tracked::from_proposal(Proposal::new(kind, automatic)),
                0,
            )
            .unwrap();
            let reading = Proposal::new(EditorialText::new("ドン"), automatic)
                .with_confidence(Confidence::new(0.8).unwrap());
            let _ = region.source_text_mut().propose(reading);
            region
        };
        let hash = |region: &TextRegion, threshold| {
            let mut h = FingerprintHasher::new("prueba");
            hash_script_fields(&mut h, region, threshold);
            h.finish()
        };
        let sound = region(RegionKind::SfxFloating);
        assert_ne!(hash(&sound, 0.7), hash(&sound, 0.9));
        assert_eq!(hash(&sound, 0.7), hash(&sound, 0.8));
        let speech = region(RegionKind::DialogueBubble);
        assert_eq!(hash(&speech, 0.7), hash(&speech, 0.9));
    }
}
