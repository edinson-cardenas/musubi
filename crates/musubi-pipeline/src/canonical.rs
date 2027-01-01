//! Codificación canónica de los valores que entran en una huella (§4.4, §5).
//!
//! Cada función añade al resumen un valor del dominio con etiquetas que lo
//! separan de los vecinos. Hay tres lecturas de un campo editorial, según lo
//! que use la etapa:
//!
//! * [`hash_value`]: el valor efectivo. Un descarte se distingue de un campo
//!   sin valor, porque es una decisión del editor.
//! * [`hash_tracked`] y [`hash_optional`]: el valor con su procedencia, su
//!   confianza y su protección, para las etapas que las leen.
//! * [`hash_human`] y [`hash_human_tracked`]: solo la decisión humana. Es la
//!   lectura que hace una etapa de los campos que ella misma escribe: su
//!   propia propuesta nunca entra en su huella.

use musubi_domain::{
    AssetRef, AssetRole, CleanPatch, CulturalNote, EditorialText, FieldState, MaskExtent,
    MaskQuality, MaskRef, NoteAnchor, NoteBandPosition, NoteDestination, NoteDisposition,
    OptionalField, Page, PatchAction, Provenance, RegionGeometry, ResolutionOrigin, Review,
    ReviewStatus, StageKind, StyleGuide, TextRegion, Tracked, UnitResult,
};
use musubi_store::{FingerprintHasher, StoredUnit};

use crate::config::{PipelineConfig, TypographyConfig};

pub(crate) fn hash_bool(h: &mut FingerprintHasher, value: bool) {
    h.u64(if value { 1 } else { 0 });
}

pub(crate) fn hash_f32(h: &mut FingerprintHasher, value: f32) {
    let bits = if value == 0.0 { 0 } else { value.to_bits() };
    h.u64(u64::from(bits));
}

pub(crate) fn hash_rect(h: &mut FingerprintHasher, rect: musubi_domain::Rect) {
    hash_f32(h, rect.x());
    hash_f32(h, rect.y());
    hash_f32(h, rect.width());
    hash_f32(h, rect.height());
}

pub(crate) fn hash_point(h: &mut FingerprintHasher, point: musubi_domain::Point) {
    hash_f32(h, point.x());
    hash_f32(h, point.y());
}

pub(crate) fn hash_geometry(h: &mut FingerprintHasher, geometry: &RegionGeometry) {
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

pub(crate) fn asset_role_tag(role: AssetRole) -> &'static str {
    match role {
        AssetRole::SourceImage => "source-image",
        AssetRole::CleanArt => "clean-art",
        AssetRole::TextMask => "text-mask",
        AssetRole::BubbleMask => "bubble-mask",
        AssetRole::PatchMask => "patch-mask",
        AssetRole::PatchPaint => "patch-paint",
        AssetRole::Detections => "detections",
    }
}

pub(crate) fn hash_asset_ref(h: &mut FingerprintHasher, asset: &AssetRef) {
    h.text(&asset.page_id.to_string());
    h.text(asset_role_tag(asset.role));
    h.fingerprint(asset.fingerprint);
}

pub(crate) fn hash_mask_ref(h: &mut FingerprintHasher, mask: &MaskRef) {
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

pub(crate) fn provenance_tag(provenance: Provenance) -> &'static str {
    match provenance {
        Provenance::Model => "model",
        Provenance::Heuristic => "heuristic",
        Provenance::Llm => "llm",
        Provenance::Human => "human",
    }
}

pub(crate) fn hash_tracked_state<T>(h: &mut FingerprintHasher, tracked: &Tracked<T>) {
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

pub(crate) fn hash_tracked<T>(
    h: &mut FingerprintHasher,
    tracked: &Tracked<T>,
    value: impl FnOnce(&mut FingerprintHasher, &T),
) {
    hash_tracked_state(h, tracked);
    value(h, tracked.value());
}

pub(crate) fn hash_optional<T>(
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

/// Valor efectivo de un campo, sin su procedencia ni su confianza.
pub(crate) fn hash_value<T>(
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
            value(h, tracked.value());
        }
        FieldState::ClearedByHuman { .. } => {
            h.text("cleared");
        }
    }
}

/// Decisión humana de un campo que la propia etapa escribe. Una propuesta
/// automática, un campo vacío y un valor humano liberado son lo mismo: la
/// etapa puede proponer.
pub(crate) fn hash_human<T>(
    h: &mut FingerprintHasher,
    field: &OptionalField<T>,
    value: impl FnOnce(&mut FingerprintHasher, &T),
) {
    if field.is_human_decision() {
        hash_value(h, field, value);
    } else {
        h.text("open");
    }
}

/// Como [`hash_human`], para un campo obligatorio.
pub(crate) fn hash_human_tracked<T>(
    h: &mut FingerprintHasher,
    tracked: &Tracked<T>,
    value: impl FnOnce(&mut FingerprintHasher, &T),
) {
    if tracked.is_protected() {
        h.text("human");
        value(h, tracked.value());
    } else {
        h.text("open");
    }
}

/// Resultado confirmado de una unidad: sus recursos y su valor propio. No
/// incluye la huella de entradas que lo produjo, de modo que un resultado
/// igual tras recalcular no invalida a quien lo lee (§5.1).
pub(crate) fn hash_unit_result(h: &mut FingerprintHasher, unit: &StoredUnit) {
    hash_result(h, &unit.outputs, unit.result);
}

/// Salidas y resultado propio de una unidad.
pub(crate) fn hash_result(h: &mut FingerprintHasher, outputs: &[AssetRef], result: UnitResult) {
    h.u64(outputs.len() as u64);
    for output in outputs {
        hash_asset_ref(h, output);
    }
    match result {
        UnitResult::None => {
            h.text("no-result");
        }
        UnitResult::MaxChars(None) => {
            h.text("max-chars:none");
        }
        UnitResult::MaxChars(Some(value)) => {
            h.text("max-chars");
            h.u64(u64::from(value.get()));
        }
        UnitResult::Digest(digest) => {
            h.text("digest");
            h.fingerprint(digest);
        }
        UnitResult::CleaningDoubt(doubt) => {
            h.text("cleaning-doubt");
            hash_bool(h, doubt);
        }
        UnitResult::OutsideBubble(outside) => {
            h.text("outside-bubble");
            hash_bool(h, outside);
        }
    }
}

pub(crate) fn hash_text_value(h: &mut FingerprintHasher, text: &EditorialText) {
    h.text(text.as_str());
}

pub(crate) fn hash_stage_config(
    h: &mut FingerprintHasher,
    config: &PipelineConfig,
    stage: StageKind,
) {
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
    if stage == StageKind::Detect {
        for (key, value) in config.detection().identity() {
            h.text("detection");
            h.text(key);
            h.text(&value);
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
pub(crate) fn hash_remote_target(h: &mut FingerprintHasher, config: &PipelineConfig) {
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

pub(crate) fn note_destination_tag(destination: NoteDestination) -> &'static str {
    match destination {
        NoteDestination::Page => "page",
        NoteDestination::ChapterEnd => "chapter-end",
    }
}

pub(crate) fn note_disposition_tag(disposition: NoteDisposition) -> &'static str {
    match disposition {
        NoteDisposition::Candidate => "candidate",
        NoteDisposition::Included => "included",
        NoteDisposition::Excluded => "excluded",
    }
}

pub(crate) fn note_band_tag(position: NoteBandPosition) -> &'static str {
    match position {
        NoteBandPosition::Bottom => "bottom",
        NoteBandPosition::Top => "top",
    }
}

pub(crate) fn hash_style_typographic(h: &mut FingerprintHasher, style: &StyleGuide) {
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

pub(crate) fn hash_typography_config(h: &mut FingerprintHasher, typography: &TypographyConfig) {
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

pub(crate) fn hash_review(h: &mut FingerprintHasher, review: &Review) {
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

pub(crate) fn hash_page_dims(h: &mut FingerprintHasher, page: &Page) {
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

pub(crate) fn hash_page_source(h: &mut FingerprintHasher, page: &Page) {
    hash_asset_ref(h, page.source());
}

pub(crate) fn hash_note_anchor(h: &mut FingerprintHasher, anchor: &NoteAnchor) {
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

pub(crate) fn hash_patch(h: &mut FingerprintHasher, patch: &CleanPatch) {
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

/// Región completa, con su revisión. Solo la lee `export`.
pub(crate) fn hash_region_full(h: &mut FingerprintHasher, region: &TextRegion) {
    h.text(&region.id().to_string());
    h.u64(u64::from(region.reading_order()));
    hash_tracked(h, region.geometry(), hash_geometry);
    hash_tracked(h, region.kind(), |h, kind| {
        h.text(kind.wire_name());
    });
    hash_optional(h, region.background(), |h, background| {
        h.text(background.wire_name());
    });
    hash_optional(h, region.text_mask(), hash_mask_ref);
    hash_optional(h, region.bubble_mask(), hash_mask_ref);
    hash_optional(h, region.panel_id(), |h, panel_id| {
        h.text(&panel_id.to_string());
    });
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

/// Nota completa, con su revisión y sus marcas de composición. Solo la lee
/// `export`.
pub(crate) fn hash_note_full(h: &mut FingerprintHasher, note: &CulturalNote) {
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
    hash_review(h, note.review());
    hash_bool(h, note.overflow());
    hash_bool(h, note.collision());
}
