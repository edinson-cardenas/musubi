//! Planificación pura de unidades y huella canónica de sus entradas (§4.4,
//! §5, §5.1).
//!
//! [`compute_plan`] recibe el capítulo, la instantánea de serie aplicada y la
//! configuración, y devuelve todas las unidades modelables con su
//! `input_key`. La función es pura: no lee el almacén ni ejecuta etapas.
//!
//! La huella incluye las entradas efectivas de cada etapa, las huellas de
//! recursos, las decisiones humanas (valores protegidos, valores liberados y
//! descartes), la configuración y las versiones aplicables. La clasificación
//! efectiva no alimenta la pasada A: `bible` usa el tipo heurístico o humano
//! guardado en la región, nunca la sugerencia de una biblia.
//!
//! Dependencias notables de §5.1:
//!
//! * La geometría de una región afecta a su máscara de texto (`detect`
//!   región), segmentación, clasificación, OCR y presupuesto, pero no a
//!   `bible` ni a los lotes de `translate` por sí sola.
//! * Una máscara afecta a la segmentación, la clasificación, la clasificación
//!   efectiva, la limpieza, el presupuesto, `sfx_anchor` y la escena; no al
//!   prefijo del capítulo.
//! * El guion ordenado (orden, pertenencia a viñeta, tipo y texto fuente)
//!   forma el prefijo de `bible` y de todos los lotes de `translate`.
//! * La clasificación efectiva entra en `clean`, `budget`, `sfx_anchor`, la
//!   parte variable de `translate`, `typeset` y `export`; nunca retroalimenta
//!   `bible`.
//! * La tipografía de la configuración y de la guía entra en `budget`,
//!   `sfx_anchor`, `typeset` y en el `max_chars` que consume `translate`.
//! * Las dimensiones y el número de página entran en `budget` y en el
//!   `max_chars` de `translate`. La imagen de origen solo entra en
//!   `bible`/`translate` cuando `remote_images` está activo.
//! * Un parche de limpieza entra en `clean` y, a través del arte limpio, en
//!   `typeset` y `export`.
//!
//! **Alcance de S1.4.** `Ingest` no se planifica aquí: la ingesta real llega
//! en S2.1 y no hay unidades `Ingest` en [`compute_plan`]. `Export` conserva
//! su huella y su plan, pero la ejecución no despacha un ejecutor de `Export`
//! hasta que S1.5/S6.6 validen la instantánea aprobada.

use std::collections::{BTreeMap, BTreeSet};

use musubi_domain::{
    AssetRef, AssetRole, ChapterContent, CleanPatch, CulturalNote, EditorialText, FieldState,
    Fingerprint, MaskExtent, MaskQuality, MaskRef, NoteAnchor, NoteBandPosition, NoteDestination,
    NoteDisposition, OptionalField, Page, PageContent, Panel, PatchAction, Provenance,
    RegionGeometry, RegionId, RegionKind, ResolutionOrigin, Review, ReviewStatus, StageKind,
    StyleGuide, TextRegion, Tracked, UnitScope,
};
use musubi_store::{FingerprintHasher, SeriesSnapshot};

use crate::config::{PipelineConfig, TypographyConfig};
use crate::unit::{PlannedUnit, UnitKey};

// ---------------------------------------------------------------------------
// Codificación canónica

/// Contexto de huella por etapa. `Ingest` se conserva para la etiqueta de
/// versión, aunque S1.4 no planifica unidades de ingesta (S2.1).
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

fn hasher(stage: StageKind) -> FingerprintHasher {
    FingerprintHasher::new(stage_context(stage))
}

fn hash_bool(h: &mut FingerprintHasher, value: bool) {
    h.u64(if value { 1 } else { 0 });
}

fn hash_f32(h: &mut FingerprintHasher, value: f32) {
    let bits = if value == 0.0 { 0 } else { value.to_bits() };
    h.u64(u64::from(bits));
}

fn hash_rect(h: &mut FingerprintHasher, rect: musubi_domain::Rect) {
    hash_f32(h, rect.x());
    hash_f32(h, rect.y());
    hash_f32(h, rect.width());
    hash_f32(h, rect.height());
}

fn hash_point(h: &mut FingerprintHasher, point: musubi_domain::Point) {
    hash_f32(h, point.x());
    hash_f32(h, point.y());
}

fn hash_geometry(h: &mut FingerprintHasher, geometry: &RegionGeometry) {
    hash_rect(h, geometry.bbox());
    match geometry.polygon() {
        Some(polygon) => {
            h.u64(1);
            h.u64(polygon.points().len() as u64);
            for point in polygon.points() {
                hash_point(h, *point);
            }
        }
        None => {
            h.u64(0);
        }
    }
}

fn asset_role_tag(role: AssetRole) -> &'static str {
    match role {
        AssetRole::SourceImage => "source-image",
        AssetRole::CleanArt => "clean-art",
        AssetRole::TextMask => "text-mask",
        AssetRole::BubbleMask => "bubble-mask",
        AssetRole::PatchMask => "patch-mask",
        AssetRole::PatchPaint => "patch-paint",
    }
}

fn hash_asset_ref(h: &mut FingerprintHasher, asset: &AssetRef) {
    h.text(&asset.page_id.to_string());
    h.text(asset_role_tag(asset.role));
    h.fingerprint(asset.fingerprint);
}

fn hash_mask_ref(h: &mut FingerprintHasher, mask: &MaskRef) {
    hash_asset_ref(h, &mask.asset);
    match mask.extent {
        MaskExtent::FullPage => {
            h.text("full-page");
        }
        MaskExtent::Crop(rect) => {
            h.text("crop");
            h.u64(u64::from(rect.origin().x));
            h.u64(u64::from(rect.origin().y));
            h.u64(u64::from(rect.size().width()));
            h.u64(u64::from(rect.size().height()));
        }
    }
    h.text(match mask.quality {
        MaskQuality::Usable => "usable",
        MaskQuality::Provisional => "provisional",
    });
}

fn provenance_tag(provenance: Provenance) -> &'static str {
    match provenance {
        Provenance::Model => "model",
        Provenance::Heuristic => "heuristic",
        Provenance::Llm => "llm",
        Provenance::Human => "human",
    }
}

fn hash_tracked_state<T>(h: &mut FingerprintHasher, tracked: &Tracked<T>) {
    h.text(provenance_tag(tracked.provenance()));
    match tracked.confidence() {
        Some(confidence) => {
            h.text("confidence");
            hash_f32(h, confidence.value());
        }
        None => {
            h.text("no-confidence");
        }
    }
    if tracked.is_protected() {
        h.text("human-protected");
    } else if tracked.has_human_provenance() {
        h.text("human-released");
    } else {
        h.text("automatic");
    }
}

fn hash_tracked<T>(
    h: &mut FingerprintHasher,
    tracked: &Tracked<T>,
    value: impl FnOnce(&mut FingerprintHasher, &T),
) {
    hash_tracked_state(h, tracked);
    value(h, tracked.value());
}

fn hash_optional<T>(
    h: &mut FingerprintHasher,
    field: &OptionalField<T>,
    value: impl FnOnce(&mut FingerprintHasher, &T),
) {
    match field.state() {
        FieldState::Unset => {
            h.text("unset");
        }
        FieldState::Set(tracked) => {
            h.text("set");
            hash_tracked(h, tracked, value);
        }
        FieldState::ClearedByHuman { .. } => {
            h.text("cleared");
        }
    }
}

fn hash_text_value(h: &mut FingerprintHasher, text: &EditorialText) {
    h.text(text.as_str());
}

fn hash_stage_config(h: &mut FingerprintHasher, config: &PipelineConfig, stage: StageKind) {
    match config.version(stage) {
        Some(version) => {
            h.text("version");
            h.text(&version.version);
            h.text("model");
            h.text(&version.model);
            h.text("prompt");
            h.text(&version.prompt);
            h.text("schema");
            h.text(&version.schema);
        }
        None => {
            h.text("version:none");
        }
    }
    if let Some(settings) = config.stage_settings(stage) {
        for (key, value) in settings.iter() {
            h.text("setting");
            h.text(key);
            h.text(value);
        }
    }
}

/// Destino remoto efectivo de la configuración (sin exponerlo en `Debug`).
fn hash_remote_target(h: &mut FingerprintHasher, config: &PipelineConfig) {
    match config.remote_target() {
        Some(musubi_domain::stages::translation::ProviderTarget::Local) => {
            h.text("remote-target:local");
        }
        Some(musubi_domain::stages::translation::ProviderTarget::Remote(endpoint)) => {
            h.text("remote-target:remote");
            h.text(endpoint.provider());
            h.text(endpoint.base_url());
        }
        None => {
            h.text("remote-target:none");
        }
    }
}

fn note_destination_tag(destination: NoteDestination) -> &'static str {
    match destination {
        NoteDestination::Page => "page",
        NoteDestination::ChapterEnd => "chapter-end",
    }
}

fn note_disposition_tag(disposition: NoteDisposition) -> &'static str {
    match disposition {
        NoteDisposition::Candidate => "candidate",
        NoteDisposition::Included => "included",
        NoteDisposition::Excluded => "excluded",
    }
}

fn note_band_tag(position: NoteBandPosition) -> &'static str {
    match position {
        NoteBandPosition::Bottom => "bottom",
        NoteBandPosition::Top => "top",
    }
}

fn hash_style_linguistic(h: &mut FingerprintHasher, style: &StyleGuide) {
    h.text("target");
    h.text(style.target.tag());
    h.text("honorifics");
    hash_bool(h, style.honorifics.preserve);
    hash_bool(h, style.honorifics.standalone_lowercase);
    hash_bool(h, style.honorifics.italic);
    hash_bool(h, style.honorifics.macrons);
    h.text("quotes");
    h.u64(u64::from(u32::from(style.quotes.primary.open)));
    h.u64(u64::from(u32::from(style.quotes.primary.close)));
    h.u64(u64::from(u32::from(style.quotes.nested.open)));
    h.u64(u64::from(u32::from(style.quotes.nested.close)));
    h.text("note-policy");
    h.u64(u64::from(style.notes.max_chars.get()));
    h.text(note_destination_tag(style.notes.destination));
    h.text("background");
    h.text(style.background.relevant.wire_name());
    h.text(style.background.decorative.wire_name());
}

fn hash_style_typographic(h: &mut FingerprintHasher, style: &StyleGuide) {
    match style.typography.font_size {
        Some(range) => {
            h.u64(1);
            hash_f32(h, range.min_pt());
            hash_f32(h, range.max_pt());
        }
        None => {
            h.u64(0);
        }
    }
    hash_f32(h, style.typography.inner_margin.value());
}

fn hash_typography_config(h: &mut FingerprintHasher, typography: &TypographyConfig) {
    match &typography.font {
        Some(font) => {
            h.text("font");
            h.text(&font.family);
            h.fingerprint(font.fingerprint);
            h.u64(u64::from(font.face_index));
        }
        None => {
            h.text("no-font");
        }
    }
    match typography.min_size_milli_pt {
        Some(value) => {
            h.u64(1);
            h.u64(u64::from(value));
        }
        None => {
            h.u64(0);
        }
    }
    match typography.max_size_milli_pt {
        Some(value) => {
            h.u64(1);
            h.u64(u64::from(value));
        }
        None => {
            h.u64(0);
        }
    }
    match typography.inner_margin_milli {
        Some(value) => {
            h.u64(1);
            h.u64(u64::from(value));
        }
        None => {
            h.u64(0);
        }
    }
}

fn hash_review(h: &mut FingerprintHasher, review: &Review) {
    match review.status() {
        ReviewStatus::Pending => {
            h.text("pending");
        }
        ReviewStatus::Reviewed { revision } => {
            h.text("reviewed");
            h.fingerprint(revision);
        }
        ReviewStatus::Approved { revision } => {
            h.text("approved");
            h.fingerprint(revision);
        }
    }
}

fn hash_page_dims(h: &mut FingerprintHasher, page: &Page) {
    let dims = page.dimensions();
    let work = dims.work();
    h.u64(u64::from(work.width()));
    h.u64(u64::from(work.height()));
    let physical = dims.physical();
    hash_f32(h, physical.width_pt());
    hash_f32(h, physical.height_pt());
    h.text(match page.resolution() {
        ResolutionOrigin::Declared => "declared",
        ResolutionOrigin::Assumed => "assumed",
    });
}

fn hash_page_source(h: &mut FingerprintHasher, page: &Page) {
    hash_asset_ref(h, page.source());
}

fn hash_region_geometry_field(h: &mut FingerprintHasher, region: &TextRegion) {
    hash_tracked(h, region.geometry(), |h, geometry| {
        hash_geometry(h, geometry);
    });
}

fn hash_region_kind_field(h: &mut FingerprintHasher, region: &TextRegion) {
    hash_tracked(h, region.kind(), |h, kind| {
        h.text(kind.wire_name());
    });
}

fn hash_region_background_field(h: &mut FingerprintHasher, region: &TextRegion) {
    hash_optional(h, region.background(), |h, background| {
        h.text(background.wire_name());
    });
}

fn hash_region_mask_field(h: &mut FingerprintHasher, field: &OptionalField<MaskRef>) {
    hash_optional(h, field, hash_mask_ref);
}

fn hash_panel_id_field(h: &mut FingerprintHasher, region: &TextRegion) {
    hash_optional(h, region.panel_id(), |h, panel_id| {
        h.text(&panel_id.to_string());
    });
}

fn hash_note_anchor(h: &mut FingerprintHasher, anchor: &NoteAnchor) {
    match anchor {
        NoteAnchor::Text {
            region_id,
            text_hash,
            byte_range,
        } => {
            h.text("text");
            h.text(&region_id.to_string());
            h.fingerprint(*text_hash);
            h.u64(byte_range.start as u64);
            h.u64(byte_range.end as u64);
        }
        NoteAnchor::Background { region_id } => {
            h.text("background");
            h.text(&region_id.to_string());
        }
    }
}

fn hash_patch(h: &mut FingerprintHasher, patch: &CleanPatch) {
    h.text(&patch.id.to_string());
    h.text(&patch.page_id.to_string());
    h.fingerprint(patch.source_hash);
    hash_mask_ref(h, &patch.mask);
    match &patch.action {
        PatchAction::Restore => {
            h.text("restore");
        }
        PatchAction::Paint(asset) => {
            h.text("paint");
            hash_asset_ref(h, asset);
        }
    }
}

fn hash_region_full(h: &mut FingerprintHasher, region: &TextRegion) {
    h.text(&region.id().to_string());
    h.u64(u64::from(region.reading_order()));
    hash_region_geometry_field(h, region);
    hash_region_kind_field(h, region);
    hash_region_background_field(h, region);
    hash_region_mask_field(h, region.text_mask());
    hash_region_mask_field(h, region.bubble_mask());
    hash_panel_id_field(h, region);
    hash_optional(h, region.source_text(), hash_text_value);
    hash_optional(h, region.translation(), hash_text_value);
    hash_optional(h, region.speaker(), |h, speaker| {
        h.text(&speaker.to_string());
    });
    hash_optional(h, region.register(), |h, register| {
        h.text(register.wire_name());
    });
    hash_optional(h, region.sfx_anchor(), |h, anchor| {
        hash_point(h, *anchor);
    });
    hash_review(h, region.review());
}

fn hash_note_content(h: &mut FingerprintHasher, note: &CulturalNote) {
    h.text(&note.id().to_string());
    h.text(&note.origin_region_id().to_string());
    hash_tracked(h, note.term(), hash_text_value);
    hash_tracked(h, note.explanation(), hash_text_value);
    hash_tracked(h, note.anchor(), hash_note_anchor);
    hash_tracked(h, note.disposition(), |h, disposition| {
        h.text(note_disposition_tag(*disposition));
    });
    hash_optional(h, note.destination_override(), |h, destination| {
        h.text(note_destination_tag(*destination));
    });
}

fn hash_note_full(h: &mut FingerprintHasher, note: &CulturalNote) {
    hash_note_content(h, note);
    hash_review(h, note.review());
    hash_bool(h, note.overflow());
    hash_bool(h, note.collision());
}

// ---------------------------------------------------------------------------
// Contexto del plan

struct PlanContext<'a> {
    content: &'a ChapterContent,
    series: &'a SeriesSnapshot,
    config: &'a PipelineConfig,
    style: StyleGuide,
    /// Páginas ordenadas por número de página (y luego por ID).
    pages: Vec<&'a PageContent>,
    bible_key: Fingerprint,
    budget_keys: BTreeMap<RegionId, Fingerprint>,
    clean_keys: BTreeMap<PageIdOf, Fingerprint>,
}

type PageIdOf = musubi_domain::PageId;

impl<'a> PlanContext<'a> {
    fn new(
        content: &'a ChapterContent,
        series: &'a SeriesSnapshot,
        config: &'a PipelineConfig,
    ) -> Self {
        let style = content
            .chapter
            .effective_style(series.series())
            .unwrap_or_else(|_| series.series().style.clone());
        let mut pages: Vec<&PageContent> = content.pages.iter().collect();
        pages.sort_by_key(|page| (page.page.number().get(), page.page.id()));
        let mut context = Self {
            content,
            series,
            config,
            style,
            pages,
            bible_key: Fingerprint::from_bytes([0; 32]),
            budget_keys: BTreeMap::new(),
            clean_keys: BTreeMap::new(),
        };
        let bible_key = context.bible_key_raw();
        context.bible_key = bible_key;
        let mut budget_keys = BTreeMap::new();
        for page in &context.pages {
            let page = *page;
            for region in &page.regions {
                budget_keys.insert(region.id(), context.budget_key(page, region));
            }
        }
        context.budget_keys = budget_keys;
        let mut clean_keys = BTreeMap::new();
        for page in &context.pages {
            let page = *page;
            clean_keys.insert(page.page.id(), context.clean_key(page));
        }
        context.clean_keys = clean_keys;
        context
    }

    fn page(&self, page_id: PageIdOf) -> Option<&'a PageContent> {
        self.pages
            .iter()
            .copied()
            .find(|page| page.page.id() == page_id)
    }

    /// Guion ordenado común a `bible` y al prefijo de `translate`: no
    /// depende de la geometría, las máscaras ni la traducción.
    fn hash_script(&self, h: &mut FingerprintHasher) {
        for page in &self.pages {
            let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
            regions.sort_by_key(|region| (region.reading_order(), region.id()));
            for region in regions {
                h.text("script-line");
                h.text(&region.id().to_string());
                h.u64(u64::from(page.page.number().get()));
                h.u64(u64::from(region.reading_order()));
                hash_panel_id_field(h, region);
                hash_region_kind_field(h, region);
                hash_region_background_field(h, region);
                hash_optional(h, region.source_text(), hash_text_value);
            }
        }
    }

    // -- Huellas de cada etapa ---------------------------------------------

    fn detect_page_key(&self, page: &PageContent) -> Fingerprint {
        let mut h = hasher(StageKind::Detect);
        hash_stage_config(&mut h, self.config, StageKind::Detect);
        h.text("detect-page");
        h.text(&page.page.id().to_string());
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        h.finish()
    }

    fn detect_region_key(&self, page: &PageContent, region: &TextRegion) -> Fingerprint {
        let mut h = hasher(StageKind::Detect);
        hash_stage_config(&mut h, self.config, StageKind::Detect);
        h.text("detect-text-mask");
        h.text(&page.page.id().to_string());
        h.text(&region.id().to_string());
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        hash_region_geometry_field(&mut h, region);
        h.finish()
    }

    fn bubble_seg_key(&self, page: &PageContent, region: &TextRegion) -> Fingerprint {
        let mut h = hasher(StageKind::BubbleSeg);
        hash_stage_config(&mut h, self.config, StageKind::BubbleSeg);
        h.text("bubble-seg");
        h.text(&page.page.id().to_string());
        h.text(&region.id().to_string());
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        hash_region_geometry_field(&mut h, region);
        match region
            .panel_id()
            .value()
            .and_then(|panel_id| page.panels.iter().find(|panel| panel.id() == *panel_id))
        {
            Some(panel) => {
                h.text("panel");
                h.text(&panel.id().to_string());
                hash_tracked(&mut h, panel.geometry(), |h, geometry| {
                    hash_geometry(h, geometry);
                });
            }
            None => {
                h.text("no-panel");
            }
        }
        hash_region_mask_field(&mut h, region.text_mask());
        let mut others: Vec<&TextRegion> = page
            .regions
            .iter()
            .filter(|other| other.id() != region.id())
            .collect();
        others.sort_by_key(|other| other.id());
        for other in others {
            h.text("other-region");
            h.text(&other.id().to_string());
            hash_rect(&mut h, other.geometry().value().bbox());
        }
        h.finish()
    }

    fn panels_order_key(&self, page: &PageContent) -> Fingerprint {
        let mut h = hasher(StageKind::PanelsOrder);
        hash_stage_config(&mut h, self.config, StageKind::PanelsOrder);
        h.text("panels-order");
        h.text(&page.page.id().to_string());
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        for region_id in page.page.region_sequence() {
            h.text("region-sequence");
            h.text(&region_id.to_string());
        }
        for panel_id in page.page.panel_sequence() {
            h.text("panel-sequence");
            h.text(&panel_id.to_string());
        }
        let mut panels: Vec<&Panel> = page.panels.iter().collect();
        panels.sort_by_key(|panel| panel.id());
        for panel in panels {
            h.text("panel");
            h.text(&panel.id().to_string());
            h.u64(u64::from(panel.reading_order()));
            hash_tracked(&mut h, panel.geometry(), |h, geometry| {
                hash_geometry(h, geometry);
            });
        }
        let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
        regions.sort_by_key(|region| region.id());
        for region in regions {
            h.text("region");
            h.text(&region.id().to_string());
            h.u64(u64::from(region.reading_order()));
            hash_region_geometry_field(&mut h, region);
            hash_panel_id_field(&mut h, region);
        }
        h.finish()
    }

    fn classify_key(&self, page: &PageContent, region: &TextRegion) -> Fingerprint {
        let mut h = hasher(StageKind::Classify);
        hash_stage_config(&mut h, self.config, StageKind::Classify);
        h.text("classify");
        h.text(&page.page.id().to_string());
        h.text(&region.id().to_string());
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        hash_region_geometry_field(&mut h, region);
        hash_region_mask_field(&mut h, region.text_mask());
        hash_region_mask_field(&mut h, region.bubble_mask());
        h.finish()
    }

    fn ocr_key(&self, page: &PageContent, region: &TextRegion) -> Fingerprint {
        let mut h = hasher(StageKind::Ocr);
        hash_stage_config(&mut h, self.config, StageKind::Ocr);
        h.text("ocr");
        h.text(&page.page.id().to_string());
        h.text(&region.id().to_string());
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        hash_region_geometry_field(&mut h, region);
        h.text(self.content.chapter.source_language.tag());
        h.finish()
    }

    fn bible_key_raw(&self) -> Fingerprint {
        let mut h = hasher(StageKind::Bible);
        hash_stage_config(&mut h, self.config, StageKind::Bible);
        hash_remote_target(&mut h, self.config);
        h.text("bible");
        h.text(&self.content.chapter.id.to_string());
        h.text(self.content.chapter.source_language.tag());
        hash_style_linguistic(&mut h, &self.style);
        h.fingerprint(self.series.fingerprint());
        self.hash_script(&mut h);
        if self.config.remote_images() {
            for page in &self.pages {
                h.text("remote-image");
                hash_asset_ref(&mut h, page.page.source());
            }
        }
        h.finish()
    }

    fn effective_classification_key(&self, region: &TextRegion) -> Fingerprint {
        let mut h = hasher(StageKind::EffectiveClassification);
        hash_stage_config(&mut h, self.config, StageKind::EffectiveClassification);
        h.text("effective-classification");
        h.text(&region.id().to_string());
        hash_region_kind_field(&mut h, region);
        hash_region_background_field(&mut h, region);
        hash_region_mask_field(&mut h, region.text_mask());
        hash_region_mask_field(&mut h, region.bubble_mask());
        // La sugerencia de una biblia vigente entra como dependencia de
        // prefijo; la clasificación efectiva nunca retroalimenta la pasada A.
        h.fingerprint(self.bible_key);
        h.finish()
    }

    fn clean_key(&self, page: &PageContent) -> Fingerprint {
        let mut h = hasher(StageKind::Clean);
        hash_stage_config(&mut h, self.config, StageKind::Clean);
        h.text("clean");
        h.text(&page.page.id().to_string());
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        for patch in &self.content.patches {
            if patch.page_id == page.page.id() {
                h.text("patch");
                hash_patch(&mut h, patch);
            }
        }
        let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
        regions.sort_by_key(|region| region.id());
        for region in regions {
            h.text("region");
            h.text(&region.id().to_string());
            // La limpieza depende de la clasificación efectiva vigente
            // (tipo humano o sugerencia de una biblia vigente) y de las
            // máscaras, que ya entran en esa huella.
            h.text("effective-classification");
            h.fingerprint(self.effective_classification_key(region));
        }
        h.finish()
    }

    fn budget_key(&self, page: &PageContent, region: &TextRegion) -> Fingerprint {
        let mut h = hasher(StageKind::Budget);
        hash_stage_config(&mut h, self.config, StageKind::Budget);
        h.text("budget");
        h.text(&page.page.id().to_string());
        h.u64(u64::from(page.page.number().get()));
        h.text(&region.id().to_string());
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        hash_region_kind_field(&mut h, region);
        hash_region_background_field(&mut h, region);
        hash_region_geometry_field(&mut h, region);
        hash_region_mask_field(&mut h, region.text_mask());
        hash_region_mask_field(&mut h, region.bubble_mask());
        // La clasificación efectiva aporta el tipo/fondo efectivos y la
        // versión/ajustes de la etapa; a su vez depende de la biblia viva.
        h.text("effective-classification");
        h.fingerprint(self.effective_classification_key(region));
        hash_style_linguistic(&mut h, &self.style);
        hash_style_typographic(&mut h, &self.style);
        hash_typography_config(&mut h, self.config.typography());
        h.finish()
    }

    /// Parte del presupuesto que consume `translate` (`max_chars`): geometría,
    /// tipo, máscaras, tipografía, dimensiones y número de página. Excluye la
    /// imagen de origen para que un cambio de imagen invalide los derivados
    /// locales de la página pero no los lotes remotos mientras `remote_images`
    /// esté desactivado (§5.1). Las dimensiones sí entran porque cambian las
    /// medidas de la etiqueta.
    fn budget_fit_key(&self, page: &PageContent, region: &TextRegion) -> Fingerprint {
        let mut h = hasher(StageKind::Budget);
        hash_stage_config(&mut h, self.config, StageKind::Budget);
        h.text("budget-fit");
        h.text(&page.page.id().to_string());
        h.u64(u64::from(page.page.number().get()));
        h.text(&region.id().to_string());
        hash_page_dims(&mut h, &page.page);
        hash_region_kind_field(&mut h, region);
        hash_region_background_field(&mut h, region);
        hash_region_geometry_field(&mut h, region);
        hash_region_mask_field(&mut h, region.text_mask());
        hash_region_mask_field(&mut h, region.bubble_mask());
        hash_style_linguistic(&mut h, &self.style);
        hash_style_typographic(&mut h, &self.style);
        hash_typography_config(&mut h, self.config.typography());
        h.finish()
    }

    fn translate_key(&self, pages: &[PageIdOf]) -> Fingerprint {
        let mut h = hasher(StageKind::Translate);
        hash_stage_config(&mut h, self.config, StageKind::Translate);
        hash_remote_target(&mut h, self.config);
        h.text("translate");
        h.text(&self.content.chapter.id.to_string());
        h.text(self.content.chapter.source_language.tag());
        // Prefijo del capítulo: guion ordenado, contexto de serie con
        // glosario y personajes, guía lingüística, idioma y biblia.
        self.hash_script(&mut h);
        hash_style_linguistic(&mut h, &self.style);
        h.fingerprint(self.series.fingerprint());
        h.fingerprint(self.bible_key);
        // Parte variable: páginas del lote y regiones elegibles.
        h.text("batch");
        let mut batch_pages: Vec<&PageContent> = pages
            .iter()
            .filter_map(|page_id| self.page(*page_id))
            .collect();
        batch_pages.sort_by_key(|page| (page.page.number().get(), page.page.id()));
        for page in &batch_pages {
            h.text("batch-page");
            h.text(&page.page.id().to_string());
        }
        if self.config.remote_images() {
            for page in &batch_pages {
                h.text("remote-image");
                hash_asset_ref(&mut h, page.page.source());
            }
        }
        for page in batch_pages {
            let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
            regions.sort_by_key(|region| (region.reading_order(), region.id()));
            for region in regions {
                if region.kind().value() == &RegionKind::Ignore {
                    continue;
                }
                h.text("batch-region");
                h.text(&region.id().to_string());
                h.u64(u64::from(region.reading_order()));
                hash_panel_id_field(&mut h, region);
                hash_region_kind_field(&mut h, region);
                hash_region_background_field(&mut h, region);
                // La parte variable usa la clasificación efectiva: incluye
                // tipo/fondo efectivos y la versión/ajustes de la etapa.
                h.text("effective-classification");
                h.fingerprint(self.effective_classification_key(region));
                hash_optional(&mut h, region.source_text(), hash_text_value);
                h.text("max-chars");
                h.fingerprint(self.budget_fit_key(page, region));
            }
        }
        h.finish()
    }

    fn resolve_notes_key(&self) -> Fingerprint {
        let mut h = hasher(StageKind::ResolveNotes);
        hash_stage_config(&mut h, self.config, StageKind::ResolveNotes);
        h.text("resolve-notes");
        h.text(&self.content.chapter.id.to_string());
        for page in &self.pages {
            let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
            regions.sort_by_key(|region| (region.reading_order(), region.id()));
            for region in regions {
                h.text("region");
                h.text(&region.id().to_string());
                h.u64(u64::from(page.page.number().get()));
                h.u64(u64::from(region.reading_order()));
                hash_panel_id_field(&mut h, region);
                hash_region_kind_field(&mut h, region);
                hash_region_background_field(&mut h, region);
                hash_optional(&mut h, region.translation(), hash_text_value);
            }
        }
        let mut notes: Vec<&CulturalNote> = self.content.notes.iter().collect();
        notes.sort_by_key(|note| note.id());
        for note in notes {
            h.text("note");
            hash_note_content(&mut h, note);
        }
        h.u64(u64::from(self.style.notes.max_chars.get()));
        h.text(note_destination_tag(self.style.notes.destination));
        h.finish()
    }

    fn sfx_anchor_key(&self, page: &PageContent) -> Fingerprint {
        let mut h = hasher(StageKind::SfxAnchor);
        hash_stage_config(&mut h, self.config, StageKind::SfxAnchor);
        h.text("sfx-anchor");
        h.text(&page.page.id().to_string());
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        hash_style_linguistic(&mut h, &self.style);
        hash_style_typographic(&mut h, &self.style);
        hash_typography_config(&mut h, self.config.typography());
        let mut panels: Vec<&Panel> = page.panels.iter().collect();
        panels.sort_by_key(|panel| panel.id());
        for panel in panels {
            h.text("panel");
            h.text(&panel.id().to_string());
            hash_tracked(&mut h, panel.geometry(), |h, geometry| {
                hash_geometry(h, geometry);
            });
        }
        let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
        regions.sort_by_key(|region| region.id());
        for region in regions {
            h.text("region");
            h.text(&region.id().to_string());
            h.u64(u64::from(region.reading_order()));
            hash_region_geometry_field(&mut h, region);
            hash_region_kind_field(&mut h, region);
            hash_region_background_field(&mut h, region);
            hash_region_mask_field(&mut h, region.bubble_mask());
            hash_region_mask_field(&mut h, region.text_mask());
            h.text("effective-classification");
            h.fingerprint(self.effective_classification_key(region));
            hash_optional(&mut h, region.translation(), hash_text_value);
        }
        h.finish()
    }

    fn typeset_key(&self, page: &PageContent) -> Fingerprint {
        let mut h = hasher(StageKind::Typeset);
        hash_stage_config(&mut h, self.config, StageKind::Typeset);
        h.text("typeset");
        h.text(&page.page.id().to_string());
        h.u64(u64::from(page.page.number().get()));
        hash_page_source(&mut h, &page.page);
        hash_page_dims(&mut h, &page.page);
        hash_optional(&mut h, page.page.note_band(), |h, position| {
            h.text(note_band_tag(*position));
        });
        if let Some(clean) = self.clean_keys.get(&page.page.id()) {
            h.text("clean-art");
            h.fingerprint(*clean);
        }
        hash_style_linguistic(&mut h, &self.style);
        hash_style_typographic(&mut h, &self.style);
        hash_typography_config(&mut h, self.config.typography());
        for region_id in page.page.region_sequence() {
            h.text("region-sequence");
            h.text(&region_id.to_string());
        }
        for panel_id in page.page.panel_sequence() {
            h.text("panel-sequence");
            h.text(&panel_id.to_string());
        }
        let mut panels: Vec<&Panel> = page.panels.iter().collect();
        panels.sort_by_key(|panel| panel.id());
        for panel in panels {
            h.text("panel");
            h.text(&panel.id().to_string());
            hash_tracked(&mut h, panel.geometry(), |h, geometry| {
                hash_geometry(h, geometry);
            });
        }
        let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
        regions.sort_by_key(|region| region.id());
        let mut page_region_ids = BTreeSet::new();
        for region in &regions {
            page_region_ids.insert(region.id());
            h.text("region");
            h.text(&region.id().to_string());
            h.u64(u64::from(region.reading_order()));
            hash_region_geometry_field(&mut h, region);
            hash_region_kind_field(&mut h, region);
            hash_region_background_field(&mut h, region);
            hash_region_mask_field(&mut h, region.text_mask());
            hash_region_mask_field(&mut h, region.bubble_mask());
            hash_panel_id_field(&mut h, region);
            hash_optional(&mut h, region.translation(), hash_text_value);
            hash_optional(&mut h, region.sfx_anchor(), |h, anchor| {
                hash_point(h, *anchor);
            });
        }
        let mut notes: Vec<&CulturalNote> = self
            .content
            .notes
            .iter()
            .filter(|note| {
                page_region_ids.contains(&note.origin_region_id())
                    || page_region_ids.contains(&note.anchor().value().region_id())
            })
            .collect();
        notes.sort_by_key(|note| note.id());
        for note in notes {
            h.text("note");
            hash_note_content(&mut h, note);
        }
        h.finish()
    }

    /// Composición de la sección de notas al final del capítulo (D5). Solo
    /// se planifica cuando la guía efectiva usa `NoteDestination::ChapterEnd`.
    fn typeset_chapter_key(&self) -> Fingerprint {
        let mut h = hasher(StageKind::Typeset);
        hash_stage_config(&mut h, self.config, StageKind::Typeset);
        h.text("typeset-chapter");
        h.text(&self.content.chapter.id.to_string());
        hash_style_linguistic(&mut h, &self.style);
        hash_style_typographic(&mut h, &self.style);
        hash_typography_config(&mut h, self.config.typography());
        for page in &self.pages {
            h.text("page");
            h.text(&page.page.id().to_string());
            h.fingerprint(self.typeset_key(page));
        }
        let mut notes: Vec<&CulturalNote> = self.content.notes.iter().collect();
        notes.sort_by_key(|note| note.id());
        for note in notes {
            h.text("note");
            hash_note_content(&mut h, note);
        }
        h.finish()
    }

    fn export_key(&self) -> Fingerprint {
        let mut h = hasher(StageKind::Export);
        hash_stage_config(&mut h, self.config, StageKind::Export);
        h.text("export");
        h.text(&self.content.chapter.id.to_string());
        h.text(self.content.chapter.source_language.tag());
        hash_style_linguistic(&mut h, &self.style);
        hash_style_typographic(&mut h, &self.style);
        hash_typography_config(&mut h, self.config.typography());
        h.fingerprint(self.series.fingerprint());
        for page in &self.pages {
            h.text("page");
            h.text(&page.page.id().to_string());
            h.u64(u64::from(page.page.number().get()));
            hash_page_source(&mut h, &page.page);
            hash_page_dims(&mut h, &page.page);
            for region_id in page.page.region_sequence() {
                h.text("region-sequence");
                h.text(&region_id.to_string());
            }
            for panel_id in page.page.panel_sequence() {
                h.text("panel-sequence");
                h.text(&panel_id.to_string());
            }
            hash_optional(&mut h, page.page.note_band(), |h, position| {
                h.text(note_band_tag(*position));
            });
            h.optional_fingerprint(page.page.no_lettering());
            let mut panels: Vec<&Panel> = page.panels.iter().collect();
            panels.sort_by_key(|panel| panel.id());
            for panel in panels {
                h.text("panel");
                h.text(&panel.id().to_string());
                h.u64(u64::from(panel.reading_order()));
                hash_tracked(&mut h, panel.geometry(), |h, geometry| {
                    hash_geometry(h, geometry);
                });
            }
            let mut regions: Vec<&TextRegion> = page.regions.iter().collect();
            regions.sort_by_key(|region| region.id());
            for region in regions {
                h.text("region");
                hash_region_full(&mut h, region);
            }
            for patch in &self.content.patches {
                if patch.page_id == page.page.id() {
                    h.text("patch");
                    hash_patch(&mut h, patch);
                }
            }
            let typeset = self.typeset_key(page);
            h.text("typeset-scene");
            h.fingerprint(typeset);
        }
        if self.style.notes.destination == NoteDestination::ChapterEnd {
            h.text("typeset-chapter-scene");
            h.fingerprint(self.typeset_chapter_key());
        }
        let mut notes: Vec<&CulturalNote> = self.content.notes.iter().collect();
        notes.sort_by_key(|note| note.id());
        for note in notes {
            h.text("note");
            hash_note_full(&mut h, note);
        }
        h.finish()
    }

    fn plan(&self) -> Vec<PlannedUnit> {
        let mut units = Vec::new();
        let mut push = |stage: StageKind, scope: UnitScope, input_key: Fingerprint| {
            units.push(PlannedUnit {
                key: UnitKey::new(stage, scope),
                input_key,
            });
        };

        // detect: página (detección de cajas) y región (máscara de texto).
        for page in &self.pages {
            push(
                StageKind::Detect,
                UnitScope::Page(page.page.id()),
                self.detect_page_key(page),
            );
            for region in &page.regions {
                push(
                    StageKind::Detect,
                    UnitScope::Region(region.id()),
                    self.detect_region_key(page, region),
                );
            }
        }
        // bubble_seg: región.
        for page in &self.pages {
            for region in &page.regions {
                push(
                    StageKind::BubbleSeg,
                    UnitScope::Region(region.id()),
                    self.bubble_seg_key(page, region),
                );
            }
        }
        // panels_order: página.
        for page in &self.pages {
            push(
                StageKind::PanelsOrder,
                UnitScope::Page(page.page.id()),
                self.panels_order_key(page),
            );
        }
        // classify: región.
        for page in &self.pages {
            for region in &page.regions {
                push(
                    StageKind::Classify,
                    UnitScope::Region(region.id()),
                    self.classify_key(page, region),
                );
            }
        }
        // ocr: región.
        for page in &self.pages {
            for region in &page.regions {
                push(
                    StageKind::Ocr,
                    UnitScope::Region(region.id()),
                    self.ocr_key(page, region),
                );
            }
        }
        // bible: capítulo.
        push(
            StageKind::Bible,
            UnitScope::Chapter(self.content.chapter.id),
            self.bible_key,
        );
        // effective_classification: región.
        for page in &self.pages {
            for region in &page.regions {
                push(
                    StageKind::EffectiveClassification,
                    UnitScope::Region(region.id()),
                    self.effective_classification_key(region),
                );
            }
        }
        // clean: página.
        for page in &self.pages {
            push(
                StageKind::Clean,
                UnitScope::Page(page.page.id()),
                self.clean_key(page),
            );
        }
        // budget: región.
        for page in &self.pages {
            for region in &page.regions {
                if let Some(key) = self.budget_keys.get(&region.id()) {
                    push(StageKind::Budget, UnitScope::Region(region.id()), *key);
                }
            }
        }
        // translate: lote de páginas con regiones elegibles.
        for page in &self.pages {
            let has_eligible = page
                .regions
                .iter()
                .any(|region| region.kind().value() != &RegionKind::Ignore);
            if has_eligible {
                let batch = vec![page.page.id()];
                let key = self.translate_key(&batch);
                push(StageKind::Translate, UnitScope::Batch(batch), key);
            }
        }
        // resolve_notes: capítulo.
        push(
            StageKind::ResolveNotes,
            UnitScope::Chapter(self.content.chapter.id),
            self.resolve_notes_key(),
        );
        // sfx_anchor: página.
        for page in &self.pages {
            push(
                StageKind::SfxAnchor,
                UnitScope::Page(page.page.id()),
                self.sfx_anchor_key(page),
            );
        }
        // typeset: página y, si la guía agrupa notas al final, capítulo.
        for page in &self.pages {
            push(
                StageKind::Typeset,
                UnitScope::Page(page.page.id()),
                self.typeset_key(page),
            );
        }
        if self.style.notes.destination == NoteDestination::ChapterEnd {
            push(
                StageKind::Typeset,
                UnitScope::Chapter(self.content.chapter.id),
                self.typeset_chapter_key(),
            );
        }
        // export: capítulo.
        push(
            StageKind::Export,
            UnitScope::Chapter(self.content.chapter.id),
            self.export_key(),
        );

        drop(push);
        units.sort_by(|a, b| (a.key.stage, &a.key.scope).cmp(&(b.key.stage, &b.key.scope)));
        units
    }
}

/// Calcula todas las unidades modelables del capítulo con su huella
/// canónica. Orden determinista por etapa (orden de §5) y alcance.
pub fn compute_plan(
    content: &ChapterContent,
    series: &SeriesSnapshot,
    config: &PipelineConfig,
) -> Vec<PlannedUnit> {
    PlanContext::new(content, series, config).plan()
}

/// Huella de la unidad `bible`, útil para comprobar el prefijo del capítulo.
pub fn bible_input_key(
    content: &ChapterContent,
    series: &SeriesSnapshot,
    config: &PipelineConfig,
) -> Fingerprint {
    PlanContext::new(content, series, config).bible_key
}
