//! Revisión vigente de regiones, notas y páginas sin rotulación (§4.4).
//!
//! La revisión es la huella de lo que el editor comprueba. La calcula siempre
//! el pipeline:
//!
//! * **Región:** sus valores, qué campos están obsoletos, su parte visible de
//!   la escena y la base de arte de la página.
//! * **Nota:** término, explicación, anclaje, selección, destino efectivo, el
//!   texto de origen y la traducción a la que se ancla, qué campos están
//!   obsoletos y su llamada y posición en la escena. Si se publica al final
//!   del capítulo, también su sitio en esa sección.
//! * **Página sin rotulación:** imagen de origen y base de arte. No existe si
//!   la página tiene regiones publicables.
//!
//! No incluye la procedencia de un valor ni el estado de revisión de otro
//! elemento: adoptar un valor o aprobar una nota no retira otra aprobación.
//!
//! Un cambio del glosario, la biblia, la guía o el idioma de destino deja
//! obsoletos las traducciones y los textos de nota automáticos, y con ellos la
//! revisión de su región o de su nota. Corregir el texto de otra región no:
//! solo deja obsoleto el lote. Aprobar después una traducción marcada
//! `StaleTranslation` es aceptarla: conserva la marca y su procedencia, y la
//! aprobación vale hasta otro cambio de ese contexto. Lo mismo vale para una
//! nota con textos obsoletos.
//!
//! Por eso **quien exporta debe preguntar por [`EffectiveReview::Approved`] y
//! no por el estado de `translate` ni por la marca `StaleTranslation`**: una
//! región aprobada se publica con esa marca y aunque su lote espere un
//! relanzamiento (§4.4).
//!
//! La escena la lee un [`SceneReader`] de la salida de `typeset`. Solo cuenta
//! si su unidad está vigente con la huella calculada en ese momento y sus
//! recursos existen.

use std::collections::BTreeMap;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::{
    AssetRef, BackgroundTreatment, ChapterContent, CulturalNote, ElementRef, Fingerprint,
    NoteDestination, NoteDisposition, NoteId, PageContent, PageId, Panel, RegionId, RegionKind,
    ReviewStatus, StageKind, TextRegion, UnitResult, UnitScope,
};
use musubi_store::{ChapterWriter, FingerprintHasher, Project, StoreError, StoredUnit};

use super::inputs::{
    NoteSite, RegionSite, Settings, StaleField, field_tag, hash_visible, stale_note_fields,
    stale_region_fields,
};
use super::settle::has_other_marks;
use crate::canonical::{
    hash_geometry, hash_mask_ref, hash_note_anchor, hash_page_source, hash_point, hash_text_value,
    note_destination_tag, note_disposition_tag,
};
use crate::fingerprint::Planner;
use crate::unit::UnitKey;

/// Recurso de una escena con su contenido.
#[derive(Clone, PartialEq, Eq)]
pub struct SceneOutput {
    pub asset: AssetRef,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for SceneOutput {
    /// No muestra los bytes del recurso.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SceneOutput")
            .field("asset", &self.asset)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// Huellas de lo que se ve en una escena.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SceneFingerprints {
    /// Base de arte de la página, limpia u original. `None` en la sección de
    /// notas del capítulo.
    pub art_base: Option<Fingerprint>,
    /// Parte visible de cada región rotulada.
    pub regions: BTreeMap<RegionId, Fingerprint>,
    /// Llamada, posición y presentación de cada nota visible.
    pub notes: BTreeMap<NoteId, Fingerprint>,
}

/// Lee la salida de una unidad `typeset`, de página o de capítulo.
///
/// Debe ser puro y rápido: la misma salida da siempre las mismas huellas. Dos
/// escenas con la misma presentación de un elemento dan la misma huella para
/// él aunque cambien los demás. S6.4 aporta el lector definitivo.
pub trait SceneReader: Send + Sync {
    fn read(
        &self,
        unit: &UnitKey,
        outputs: &[SceneOutput],
        result: UnitResult,
    ) -> Result<SceneFingerprints, AdapterFailure>;
}

/// Elemento que el editor revisa.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReviewTarget {
    Region(RegionId),
    Note(NoteId),
    /// Página sin regiones publicables.
    Page(PageId),
}

impl From<ReviewTarget> for ElementRef {
    fn from(target: ReviewTarget) -> Self {
        match target {
            ReviewTarget::Region(id) => Self::Region(id),
            ReviewTarget::Note(id) => Self::Note(id),
            ReviewTarget::Page(id) => Self::Page(id),
        }
    }
}

/// Motivo por el que no hay una revisión vigente que aprobar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReviewBlock {
    #[error("no hay ningún lector de escenas registrado")]
    NoSceneReader,
    #[error("la escena no está vigente o falta alguno de sus recursos")]
    SceneOutdated,
    #[error("no se pudo leer la escena: {0}")]
    SceneUnreadable(AdapterFailure),
    #[error("la página tiene regiones publicables")]
    PublishableRegions,
    #[error("el elemento no está activo")]
    NotActive,
}

/// Estado de revisión que vale ahora mismo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EffectiveReview {
    Pending,
    Reviewed,
    /// Aprobado para la revisión vigente. Es lo que exige la exportación
    /// final, también si el lote de la traducción quedó obsoleto o la región
    /// tiene la marca `StaleTranslation`.
    Approved,
    /// Conserva su aprobación, pero no vale para exportar hasta que haya una
    /// escena vigente que la confirme.
    AwaitingScene,
}

/// Revisión vigente y estado de un elemento.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewState {
    pub target: ReviewTarget,
    /// Revisión que hay que indicar al aprobar.
    pub revision: Result<Fingerprint, ReviewBlock>,
    pub status: EffectiveReview,
}

/// Escenas leídas antes de abrir una transacción.
pub(crate) struct Scenes {
    has_reader: bool,
    read: BTreeMap<UnitKey, ReadScene>,
}

struct ReadScene {
    outputs: Vec<AssetRef>,
    result: UnitResult,
    scene: Result<SceneFingerprints, AdapterFailure>,
}

impl Scenes {
    pub(crate) fn new(reader: Option<&dyn SceneReader>) -> Self {
        Self {
            has_reader: reader.is_some(),
            read: BTreeMap::new(),
        }
    }

    /// Lee la escena de una unidad guardada. Si falta un recurso no la
    /// incorpora: la escena no cuenta como vigente.
    pub(crate) fn read_stored(
        &mut self,
        reader: &dyn SceneReader,
        project: &Project,
        key: &UnitKey,
        unit: &StoredUnit,
    ) {
        let outputs: Result<Vec<SceneOutput>, StoreError> = unit
            .outputs
            .iter()
            .map(|asset| {
                Ok(SceneOutput {
                    asset: *asset,
                    bytes: project.read_asset(asset)?,
                })
            })
            .collect();
        if let Ok(outputs) = outputs {
            self.read_outputs(reader, key, &outputs, unit.result);
        }
    }

    pub(crate) fn read_outputs(
        &mut self,
        reader: &dyn SceneReader,
        key: &UnitKey,
        outputs: &[SceneOutput],
        result: UnitResult,
    ) {
        let scene = reader.read(key, outputs, result);
        self.read.insert(
            key.clone(),
            ReadScene {
                outputs: outputs.iter().map(|output| output.asset).collect(),
                result,
                scene,
            },
        );
    }

    /// Escena de una unidad, si está vigente y es la que se leyó.
    fn current(
        &self,
        planner: &Planner<'_>,
        key: &UnitKey,
    ) -> Result<&SceneFingerprints, ReviewBlock> {
        if !self.has_reader {
            return Err(ReviewBlock::NoSceneReader);
        }
        self.output_of(key, planner.current(key))
    }

    /// Última escena guardada de una unidad, aunque esté obsoleta.
    fn last(
        &self,
        planner: &Planner<'_>,
        key: &UnitKey,
    ) -> Result<&SceneFingerprints, ReviewBlock> {
        self.output_of(key, planner.stored(key))
    }

    fn output_of(
        &self,
        key: &UnitKey,
        unit: Option<&StoredUnit>,
    ) -> Result<&SceneFingerprints, ReviewBlock> {
        let unit = unit.ok_or(ReviewBlock::SceneOutdated)?;
        let read = self
            .read
            .get(key)
            .filter(|read| read.outputs == unit.outputs && read.result == unit.result)
            .ok_or(ReviewBlock::SceneOutdated)?;
        read.scene.as_ref().map_err(|error| {
            tracing::warn!(scope = ?key.scope, cause = %error, "no se pudo leer una escena");
            ReviewBlock::SceneUnreadable(*error)
        })
    }
}

/// Escena de una página.
pub(crate) fn page_scene(page: PageId) -> UnitKey {
    UnitKey::new(StageKind::Typeset, UnitScope::Page(page))
}

pub(crate) fn chapter_scene(content: &ChapterContent) -> UnitKey {
    UnitKey::new(StageKind::Typeset, UnitScope::Chapter(content.chapter.id))
}

/// Cálculo de revisiones sobre una lectura del capítulo.
pub(crate) struct Reviewer<'a> {
    settings: Settings,
    planner: &'a Planner<'a>,
    scenes: &'a Scenes,
    notes: BTreeMap<NoteId, &'a CulturalNote>,
}

impl<'a> Reviewer<'a> {
    pub(crate) fn new(planner: &'a Planner<'a>, scenes: &'a Scenes) -> Self {
        let notes = &planner.content().notes;
        Self {
            settings: planner.settings(),
            planner,
            scenes,
            notes: notes.iter().map(|note| (note.id(), note)).collect(),
        }
    }

    fn note(&self, id: NoteId) -> Option<&'a CulturalNote> {
        self.notes.get(&id).copied()
    }

    /// Revisión vigente de un elemento.
    pub(crate) fn revision(&self, target: ReviewTarget) -> Result<Fingerprint, ReviewBlock> {
        match target {
            ReviewTarget::Region(id) => {
                let (page, region) = self.planner.region(id).ok_or(ReviewBlock::NotActive)?;
                let scene = self
                    .scenes
                    .current(self.planner, &page_scene(page.page.id()))?;
                let panels: Vec<&Panel> = page.panels.iter().collect();
                let site = RegionSite {
                    page: &page.page,
                    panels: &panels,
                    region,
                };
                let mut h = FingerprintHasher::new("musubi.pipeline.review.region");
                h.text(&id.to_string());
                h.fingerprint(region_entries(self.settings, site));
                h.optional_fingerprint(scene.regions.get(&id).copied());
                h.optional_fingerprint(scene.art_base);
                Ok(h.finish())
            }
            ReviewTarget::Note(id) => {
                let site = self.note_site(id).ok_or(ReviewBlock::NotActive)?;
                let entries = note_entries(self.settings, site);
                self.note_revision(site, entries, |key| self.scenes.current(self.planner, key))
            }
            ReviewTarget::Page(id) => {
                let page = self.planner.page(id).ok_or(ReviewBlock::NotActive)?;
                if has_publishable_regions(page) {
                    return Err(ReviewBlock::PublishableRegions);
                }
                let scene = self.scenes.current(self.planner, &page_scene(id))?;
                let mut h = FingerprintHasher::new("musubi.pipeline.review.page");
                h.text(&id.to_string());
                hash_page_source(&mut h, &page.page);
                h.optional_fingerprint(scene.art_base);
                Ok(h.finish())
            }
        }
    }

    fn note_site(&self, id: NoteId) -> Option<NoteSite<'a>> {
        let note = self.note(id)?;
        let region = |id| self.planner.region(id).map(|(_, region)| region);
        Some(NoteSite {
            note,
            origin: region(note.origin_region_id()),
            anchor: region(note.anchor().value().region_id()),
        })
    }

    fn note_revision(
        &self,
        site: NoteSite<'_>,
        entries: Fingerprint,
        scene_of: impl Fn(&UnitKey) -> Result<&'a SceneFingerprints, ReviewBlock>,
    ) -> Result<Fingerprint, ReviewBlock> {
        let id = site.note.id();
        let page = site.anchor.ok_or(ReviewBlock::NotActive)?.page_id();
        let scene = scene_of(&page_scene(page))?;
        let mut h = FingerprintHasher::new("musubi.pipeline.review.note");
        h.text(&id.to_string());
        h.fingerprint(entries);
        h.optional_fingerprint(scene.notes.get(&id).copied());
        if ends_chapter(self.settings, site.note) {
            let section = scene_of(&chapter_scene(self.planner.content()))?;
            h.optional_fingerprint(section.notes.get(&id).copied());
        }
        Ok(h.finish())
    }

    pub(crate) fn state(&self, target: ReviewTarget) -> ReviewState {
        let revision = self.revision(target);
        let status = match (self.stored(target), revision) {
            (ReviewStatus::Pending, _) | (_, Err(ReviewBlock::PublishableRegions)) => {
                EffectiveReview::Pending
            }
            // El contexto del capítulo cambió después de guardar la revisión,
            // aunque todavía no se haya ejecutado nada.
            _ if self.has_outdated_marks(target) || self.predates_context(target) => {
                EffectiveReview::Pending
            }
            (
                ReviewStatus::Reviewed { revision: seen }
                | ReviewStatus::Approved { revision: seen },
                Ok(current),
            ) if seen != current => EffectiveReview::Pending,
            (ReviewStatus::Reviewed { .. }, _) => EffectiveReview::Reviewed,
            (ReviewStatus::Approved { .. }, Ok(_)) => EffectiveReview::Approved,
            (ReviewStatus::Approved { .. }, Err(_)) => EffectiveReview::AwaitingScene,
        };
        ReviewState {
            target,
            revision,
            status,
        }
    }

    fn stored(&self, target: ReviewTarget) -> ReviewStatus {
        match target {
            ReviewTarget::Region(id) => self
                .planner
                .region(id)
                .map(|(_, region)| region.review().status()),
            ReviewTarget::Note(id) => self.note(id).map(|note| note.review().status()),
            ReviewTarget::Page(id) => self
                .planner
                .page(id)
                .and_then(|page| page.page.no_lettering())
                .map(|revision| ReviewStatus::Approved { revision }),
        }
        .unwrap_or_default()
    }

    /// Una revisión se guarda con las marcas de obsolescencia al día. Si ya
    /// no lo están, cambió la vigencia de sus entradas.
    fn has_outdated_marks(&self, target: ReviewTarget) -> bool {
        let ReviewTarget::Region(id) = target else {
            return false;
        };
        self.planner.region(id).is_some_and(|(page, region)| {
            let panels: Vec<&Panel> = page.panels.iter().collect();
            let site = RegionSite {
                page: &page.page,
                panels: &panels,
                region,
            };
            has_other_marks(region, &stale_region_fields(self.settings, site))
        })
    }

    /// Una nota no guarda marcas, pero se reconoce si se revisó antes de que
    /// sus textos automáticos quedaran obsoletos: su revisión es la que daba
    /// la última escena sin contarlos. Hace falta cuando la escena también
    /// está obsoleta y no hay una revisión vigente con la que comparar.
    fn predates_context(&self, target: ReviewTarget) -> bool {
        let ReviewTarget::Note(id) = target else {
            return false;
        };
        let (ReviewStatus::Approved { revision } | ReviewStatus::Reviewed { revision }) =
            self.stored(target)
        else {
            return false;
        };
        let Some(site) = self.note_site(id) else {
            return false;
        };
        let mut stale = stale_note_fields(self.settings, site);
        if !has_stale_proposal(&stale) {
            return false;
        }
        stale.retain(|field| field.human);
        let entries = note_entries_with(self.settings, site, &stale);
        self.note_revision(site, entries, |key| self.scenes.last(self.planner, key)) == Ok(revision)
    }

    /// De `targets`, los que tienen una revisión guardada que ya no es la
    /// vigente. Los que esperan una escena no cuentan: todavía no se sabe.
    pub(crate) fn outdated(
        &self,
        targets: impl IntoIterator<Item = ReviewTarget>,
    ) -> Vec<ReviewTarget> {
        targets
            .into_iter()
            .filter(|target| {
                self.state(*target).status == EffectiveReview::Pending
                    && self.stored(*target) != ReviewStatus::Pending
            })
            .collect()
    }
}

/// Escenas que hacen falta para calcular la revisión de un elemento.
pub(crate) fn scene_units(
    planner: &Planner<'_>,
    targets: &[ReviewTarget],
) -> Vec<(ReviewTarget, Vec<UnitKey>)> {
    let settings = planner.settings();
    let content = planner.content();
    let notes: BTreeMap<NoteId, &CulturalNote> =
        content.notes.iter().map(|note| (note.id(), note)).collect();
    let page_of = |region: RegionId| {
        planner
            .region(region)
            .map(|(page, _)| page_scene(page.page.id()))
    };
    let units = |target: ReviewTarget| match target {
        ReviewTarget::Region(id) => page_of(id).into_iter().collect(),
        ReviewTarget::Page(id) => vec![page_scene(id)],
        ReviewTarget::Note(id) => notes.get(&id).map_or_else(Vec::new, |note| {
            page_of(note.anchor().value().region_id())
                .into_iter()
                .chain(ends_chapter(settings, note).then(|| chapter_scene(content)))
                .collect()
        }),
    };
    targets
        .iter()
        .map(|target| (*target, units(*target)))
        .collect()
}

/// Elementos con una revisión o aprobación guardada.
pub(crate) fn reviewed_targets(content: &ChapterContent) -> Vec<ReviewTarget> {
    let pages = content.pages.iter().flat_map(|page| {
        let regions = page
            .regions
            .iter()
            .filter(|region| region.review().status() != ReviewStatus::Pending)
            .map(|region| ReviewTarget::Region(region.id()));
        let confirmed = page
            .page
            .no_lettering()
            .map(|_| ReviewTarget::Page(page.page.id()));
        regions.chain(confirmed)
    });
    let notes = content
        .notes
        .iter()
        .filter(|note| note.review().status() != ReviewStatus::Pending)
        .map(|note| ReviewTarget::Note(note.id()));
    pages.chain(notes).collect()
}

/// Devuelve un elemento a `Pending`.
pub(crate) fn withdraw(
    writer: &mut ChapterWriter<'_>,
    target: ReviewTarget,
) -> Result<(), StoreError> {
    match target {
        ReviewTarget::Region(id) => writer.derive_region(id, |region| {
            region.withdraw_review();
            Ok(())
        }),
        ReviewTarget::Note(id) => writer.derive_note(id, |note| {
            note.withdraw_review();
            Ok(())
        }),
        ReviewTarget::Page(id) => writer.derive_page(id, |page| {
            page.withdraw_no_lettering();
            Ok(())
        }),
    }
}

/// Destino con el que se publica una nota: el suyo o el del capítulo.
fn destination(settings: Settings, note: &CulturalNote) -> NoteDestination {
    note.destination_override()
        .value()
        .copied()
        .unwrap_or(settings.destination)
}

/// La nota aparece en la sección final del capítulo.
fn ends_chapter(settings: Settings, note: &CulturalNote) -> bool {
    *note.disposition().value() == NoteDisposition::Included
        && destination(settings, note) == NoteDestination::ChapterEnd
}

/// Alguna región debe revisarse para publicar la página. Solo un descarte la
/// excluye (§2.4): `Ignore`, o un texto de fondo que se ignora.
pub(crate) fn has_publishable_regions(page: &PageContent) -> bool {
    page.regions.iter().any(is_publishable)
}

pub(crate) fn is_publishable(region: &TextRegion) -> bool {
    match region.kind().value() {
        RegionKind::Ignore => false,
        // Una propuesta de ignorarlo todavía la tiene que confirmar el editor.
        RegionKind::BackgroundText => {
            !(region.background().is_human_decision()
                && region.background().value() == Some(&BackgroundTreatment::Ignore))
        }
        _ => true,
    }
}

/// Campos obsoletos de un elemento. Aprobar un texto automático obsoleto lo
/// acepta para este contexto, no para el siguiente (§4.4).
fn hash_stale(h: &mut FingerprintHasher, settings: Settings, stale: &[StaleField]) {
    h.u64(stale.len() as u64);
    for field in stale {
        h.text(field_tag(field.field));
        h.text(if field.human { "human" } else { "automatic" });
    }
    if has_stale_proposal(stale) {
        h.fingerprint(settings.context);
    }
}

/// Algún texto automático del elemento está obsoleto.
pub(crate) fn has_stale_proposal(stale: &[StaleField]) -> bool {
    stale.iter().any(|field| !field.human)
}

/// Entradas editoriales de una región: sus valores visibles y qué campos
/// están obsoletos. El ordinal es derivado y no cuenta: insertar otra región
/// no retira la aprobación de esta.
pub(crate) fn region_entries(settings: Settings, site: RegionSite<'_>) -> Fingerprint {
    let region = site.region;
    let mut h = FingerprintHasher::new("musubi.pipeline.review.region_entries");
    hash_geometry(&mut h, region.geometry().value());
    h.text(region.kind().value().wire_name());
    hash_visible(&mut h, region.background(), |h, background| {
        h.text(background.wire_name());
    });
    hash_visible(&mut h, region.panel_id(), |h, panel| {
        h.text(&panel.to_string());
    });
    hash_visible(&mut h, region.text_mask(), hash_mask_ref);
    hash_visible(&mut h, region.bubble_mask(), hash_mask_ref);
    hash_visible(&mut h, region.source_text(), hash_text_value);
    hash_visible(&mut h, region.translation(), hash_text_value);
    hash_visible(&mut h, region.speaker(), |h, speaker| {
        h.text(&speaker.to_string());
    });
    hash_visible(&mut h, region.register(), |h, register| {
        h.text(register.wire_name());
    });
    hash_visible(&mut h, region.sfx_anchor(), |h, anchor| {
        hash_point(h, *anchor);
    });
    hash_stale(&mut h, settings, &stale_region_fields(settings, site));
    h.finish()
}

/// Entradas editoriales de una nota. Incluye el texto de origen que explica y
/// la traducción que lleva su llamada: si cambian, el editor la revisa otra
/// vez aunque su anclaje automático todavía no se haya vuelto a resolver.
pub(crate) fn note_entries(settings: Settings, site: NoteSite<'_>) -> Fingerprint {
    note_entries_with(settings, site, &stale_note_fields(settings, site))
}

fn note_entries_with(settings: Settings, site: NoteSite<'_>, stale: &[StaleField]) -> Fingerprint {
    let note = site.note;
    let mut h = FingerprintHasher::new("musubi.pipeline.review.note_entries");
    hash_text_value(&mut h, note.term().value());
    hash_text_value(&mut h, note.explanation().value());
    hash_note_anchor(&mut h, note.anchor().value());
    h.text(note_disposition_tag(*note.disposition().value()));
    h.text(note_destination_tag(destination(settings, note)));
    for text in [
        site.origin.map(TextRegion::source_text),
        site.anchor.map(TextRegion::translation),
    ] {
        match text {
            Some(text) => hash_visible(&mut h, text, hash_text_value),
            None => {
                h.text("no-region");
            }
        }
    }
    hash_stale(&mut h, settings, stale);
    h.finish()
}
