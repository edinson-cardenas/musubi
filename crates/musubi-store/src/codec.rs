//! Codificación JSON de las entidades del dominio.
//!
//! El dominio no depende de `serde`, así que el almacén traduce cada tipo a
//! un `serde_json::Value` explícito. La reconstrucción usa en exclusiva los
//! constructores validados y `from_persisted`; la extracción usa
//! `into_parts` e `into_persisted`. Los objetos JSON ordenan sus claves, de
//! modo que la misma entidad produce siempre los mismos bytes: el almacén
//! compara esas cadenas para detectar cambios y calcula huellas sobre ellas.
//!
//! Los `f32` se escriben como números decimales de ida y vuelta exacta y se
//! rechazan los valores no finitos al leer.

use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::str::FromStr;

use musubi_domain::stages::translation::{Gender, GlossaryEntry, KnownCharacter};
use musubi_domain::style::{
    BackgroundPolicy, FontSizeRange, HonorificPolicy, MarginRatio, NotePolicy, QuotePair,
    QuoteStyle, TypographyGuide,
};
use musubi_domain::{
    AssetRef, AssetRole, AutomaticProvenance, BackgroundTreatment, Chapter, ChapterStyle,
    CleanPatch, Confidence, ConflictReason, CulturalNote, CulturalNoteParts, EditorialText,
    Fingerprint, Issue, LinguisticGuide, LlmFlag, MaskExtent, MaskQuality, MaskRef, NoteAnchor,
    NoteBandPosition, NoteDestination, NoteDisposition, OptionalField, Page, PageDimensions,
    PageParts, Panel, PanelConflictRecord, PanelDetection, PanelParts, PatchAction,
    PendingProposal, PersistedField, PersistedTracked, PhysicalSize, PixelPoint, PixelRect,
    PixelSize, Point, Polygon, Proposal, Provenance, ReconciliationConflict, Rect,
    RegionConflictRecord, RegionDetection, RegionGeometry, RegionKind, Register, ResolutionOrigin,
    Review, ReviewStatus, Series, SourceLanguage, StateError, StyleGuide, TargetLanguage,
    TextRegion, TextRegionParts, Tracked,
};
use serde_json::{Map, Value, json};

/// Fallo al reconstruir una entidad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeError {
    /// El JSON no tiene la forma esperada o un valor no es válido.
    Malformed,
    /// El dominio rechazó un estado incoherente.
    State(StateError),
}

impl From<StateError> for DecodeError {
    fn from(error: StateError) -> Self {
        Self::State(error)
    }
}

pub(crate) type Decoded<T> = Result<T, DecodeError>;

/// Serialización canónica: sin espacios y con las claves de cada objeto
/// ordenadas por sus bytes UTF-8, de forma recursiva. No depende del tipo de
/// mapa de `serde_json` (la característica `preserve_order` conserva el
/// orden de inserción si otro crate del grafo la activa).
pub(crate) fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            // Los escalares de `serde_json` ya son deterministas: números en
            // su forma más corta de ida y vuelta y cadenas con el escape
            // mínimo.
            out.push_str(&value.to_string());
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_unstable_by(|(a, _), (b, _)| a.as_bytes().cmp(b.as_bytes()));
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_canonical(item, out);
            }
            out.push('}');
        }
    }
}

pub(crate) fn parse(text: &str) -> Decoded<Value> {
    serde_json::from_str(text).map_err(|_| DecodeError::Malformed)
}

// ---------------------------------------------------------------------------
// Lectura genérica

fn object(value: &Value) -> Decoded<&Map<String, Value>> {
    value.as_object().ok_or(DecodeError::Malformed)
}

pub(crate) fn get<'a>(value: &'a Value, key: &str) -> Decoded<&'a Value> {
    object(value)?.get(key).ok_or(DecodeError::Malformed)
}

pub(crate) fn string(value: &Value) -> Decoded<&str> {
    value.as_str().ok_or(DecodeError::Malformed)
}

fn boolean(value: &Value) -> Decoded<bool> {
    value.as_bool().ok_or(DecodeError::Malformed)
}

pub(crate) fn unsigned(value: &Value) -> Decoded<u64> {
    value.as_u64().ok_or(DecodeError::Malformed)
}

fn u32_value(value: &Value) -> Decoded<u32> {
    u32::try_from(unsigned(value)?).map_err(|_| DecodeError::Malformed)
}

fn usize_value(value: &Value) -> Decoded<usize> {
    usize::try_from(unsigned(value)?).map_err(|_| DecodeError::Malformed)
}

fn float(value: &Value) -> Decoded<f32> {
    let wide = value.as_f64().ok_or(DecodeError::Malformed)?;
    // Se escribió desde un `f32`: el redondeo al `f32` más cercano recupera
    // el valor original aunque el análisis decimal difiera en el último bit.
    #[allow(clippy::cast_possible_truncation)]
    let narrow = wide as f32;
    if narrow.is_finite() {
        Ok(narrow)
    } else {
        Err(DecodeError::Malformed)
    }
}

pub(crate) fn array(value: &Value) -> Decoded<&Vec<Value>> {
    value.as_array().ok_or(DecodeError::Malformed)
}

fn optional<'a, T>(
    value: &'a Value,
    decode: impl FnOnce(&'a Value) -> Decoded<T>,
) -> Decoded<Option<T>> {
    if value.is_null() {
        Ok(None)
    } else {
        decode(value).map(Some)
    }
}

pub(crate) fn parsed<T: FromStr>(value: &Value) -> Decoded<T> {
    string(value)?.parse().map_err(|_| DecodeError::Malformed)
}

fn list<T>(value: &Value, decode: impl Fn(&Value) -> Decoded<T>) -> Decoded<Vec<T>> {
    array(value)?.iter().map(decode).collect()
}

/// Nombres de una enumeración en el JSON y en las columnas. La conversión
/// a texto es un `match` exhaustivo: una variante nueva del dominio no
/// compila hasta tener nombre.
macro_rules! wire_names {
    ($vis:vis $ty:ty, $to:ident, $from:ident, { $($variant:path => $name:literal),+ $(,)? }) => {
        $vis const fn $to(value: $ty) -> &'static str {
            match value {
                $($variant => $name,)+
            }
        }

        $vis fn $from(name: &str) -> Option<$ty> {
            match name {
                $($name => Some($variant),)+
                _ => None,
            }
        }
    };
}
pub(crate) use wire_names;

fn named<T>(value: &Value, from_name: impl FnOnce(&str) -> Option<T>) -> Decoded<T> {
    from_name(string(value)?).ok_or(DecodeError::Malformed)
}

fn name_value(name: &'static str) -> Value {
    Value::String(name.to_owned())
}

fn f32_json(value: f32) -> Value {
    Value::from(f64::from(value))
}

fn char_json(value: char) -> Value {
    Value::String(value.to_string())
}

fn single_char(value: &Value) -> Decoded<char> {
    let mut chars = string(value)?.chars();
    match (chars.next(), chars.next()) {
        (Some(single), None) => Ok(single),
        _ => Err(DecodeError::Malformed),
    }
}

// ---------------------------------------------------------------------------
// Identificadores, huellas y procedencia

pub(crate) fn fingerprint(value: Fingerprint) -> Value {
    Value::String(value.to_hex())
}

pub(crate) fn decode_fingerprint(value: &Value) -> Decoded<Fingerprint> {
    parsed(value)
}

fn optional_fingerprint(value: Option<Fingerprint>) -> Value {
    value.map_or(Value::Null, fingerprint)
}

pub(crate) fn id<T: ToString>(value: T) -> Value {
    Value::String(value.to_string())
}

wire_names!(Provenance, provenance_name, provenance_from_name, {
    Provenance::Model => "model",
    Provenance::Heuristic => "heuristic",
    Provenance::Llm => "llm",
    Provenance::Human => "human",
});

fn encode_persisted<T>(persisted: PersistedTracked<T>, value: impl FnOnce(T) -> Value) -> Value {
    json!({
        "v": value(persisted.value),
        "p": name_value(provenance_name(persisted.provenance)),
        "c": persisted.confidence.map_or(Value::Null, |c| f32_json(c.value())),
        "h": optional_fingerprint(persisted.input_hash),
        "r": persisted.released,
    })
}

fn decode_persisted<T>(
    value: &Value,
    decode: impl FnOnce(&Value) -> Decoded<T>,
) -> Decoded<PersistedTracked<T>> {
    let confidence = optional(get(value, "c")?, |c| {
        Confidence::new(float(c)?).map_err(|_| DecodeError::Malformed)
    })?;
    Ok(PersistedTracked {
        value: decode(get(value, "v")?)?,
        provenance: named(get(value, "p")?, provenance_from_name)?,
        confidence,
        input_hash: optional(get(value, "h")?, decode_fingerprint)?,
        released: boolean(get(value, "r")?)?,
    })
}

fn tracked<T>(field: Tracked<T>, value: impl FnOnce(T) -> Value) -> Value {
    encode_persisted(field.into_persisted(), value)
}

fn decode_tracked<T>(
    value: &Value,
    decode: impl FnOnce(&Value) -> Decoded<T>,
) -> Decoded<Tracked<T>> {
    Ok(Tracked::from_persisted(decode_persisted(value, decode)?)?)
}

fn field<T>(field: OptionalField<T>, value: impl FnOnce(T) -> Value) -> Value {
    match field.into_persisted() {
        PersistedField::Unset => json!({ "s": "unset" }),
        PersistedField::Set(persisted) => json!({
            "s": "set",
            "t": encode_persisted(persisted, value),
        }),
        PersistedField::ClearedByHuman { input_hash } => json!({
            "s": "cleared",
            "h": optional_fingerprint(input_hash),
        }),
    }
}

fn decode_field<T>(
    value: &Value,
    decode: impl FnOnce(&Value) -> Decoded<T>,
) -> Decoded<OptionalField<T>> {
    let persisted = match string(get(value, "s")?)? {
        "unset" => PersistedField::Unset,
        "set" => PersistedField::Set(decode_persisted(get(value, "t")?, decode)?),
        "cleared" => PersistedField::ClearedByHuman {
            input_hash: optional(get(value, "h")?, decode_fingerprint)?,
        },
        _ => return Err(DecodeError::Malformed),
    };
    Ok(OptionalField::from_persisted(persisted)?)
}

// ---------------------------------------------------------------------------
// Geometría

fn point(value: Point) -> Value {
    json!([f32_json(value.x()), f32_json(value.y())])
}

fn decode_point(value: &Value) -> Decoded<Point> {
    match array(value)?.as_slice() {
        [x, y] => Point::new(float(x)?, float(y)?).map_err(|_| DecodeError::Malformed),
        _ => Err(DecodeError::Malformed),
    }
}

fn rect(value: Rect) -> Value {
    json!([
        f32_json(value.x()),
        f32_json(value.y()),
        f32_json(value.width()),
        f32_json(value.height())
    ])
}

fn decode_rect(value: &Value) -> Decoded<Rect> {
    match array(value)?.as_slice() {
        [x, y, width, height] => Rect::new(float(x)?, float(y)?, float(width)?, float(height)?)
            .map_err(|_| DecodeError::Malformed),
        _ => Err(DecodeError::Malformed),
    }
}

fn geometry(value: RegionGeometry) -> Value {
    json!({
        "bbox": rect(value.bbox()),
        "polygon": value.polygon().map_or(Value::Null, |polygon| {
            Value::Array(polygon.points().iter().copied().map(point).collect())
        }),
    })
}

fn decode_geometry(value: &Value) -> Decoded<RegionGeometry> {
    let polygon = optional(get(value, "polygon")?, |points| {
        Polygon::new(list(points, decode_point)?).map_err(|_| DecodeError::Malformed)
    })?;
    RegionGeometry::new(decode_rect(get(value, "bbox")?)?, polygon)
        .map_err(|_| DecodeError::Malformed)
}

fn pixel_size(value: PixelSize) -> Value {
    json!([value.width(), value.height()])
}

fn decode_pixel_size(value: &Value) -> Decoded<PixelSize> {
    match array(value)?.as_slice() {
        [width, height] => PixelSize::new(u32_value(width)?, u32_value(height)?)
            .map_err(|_| DecodeError::Malformed),
        _ => Err(DecodeError::Malformed),
    }
}

fn dimensions(value: PageDimensions) -> Value {
    let physical = value.physical();
    json!({
        "work": pixel_size(value.work()),
        "physical": [f32_json(physical.width_pt()), f32_json(physical.height_pt())],
    })
}

fn decode_dimensions(value: &Value) -> Decoded<PageDimensions> {
    let physical = match array(get(value, "physical")?)?.as_slice() {
        [width, height] => {
            PhysicalSize::new(float(width)?, float(height)?).map_err(|_| DecodeError::Malformed)?
        }
        _ => return Err(DecodeError::Malformed),
    };
    Ok(PageDimensions::new(
        decode_pixel_size(get(value, "work")?)?,
        physical,
    ))
}

// ---------------------------------------------------------------------------
// Recursos y máscaras

wire_names!(pub(crate) AssetRole, asset_role_name, asset_role_from_name, {
    AssetRole::SourceImage => "source_image",
    AssetRole::CleanArt => "clean_art",
    AssetRole::TextMask => "text_mask",
    AssetRole::BubbleMask => "bubble_mask",
    AssetRole::PatchMask => "patch_mask",
    AssetRole::PatchPaint => "patch_paint",
    AssetRole::Detections => "detections",
});

pub(crate) fn asset(value: AssetRef) -> Value {
    json!({
        "page": id(value.page_id),
        "role": name_value(asset_role_name(value.role)),
        "fp": fingerprint(value.fingerprint),
    })
}

pub(crate) fn decode_asset(value: &Value) -> Decoded<AssetRef> {
    Ok(AssetRef {
        page_id: parsed(get(value, "page")?)?,
        role: named(get(value, "role")?, asset_role_from_name)?,
        fingerprint: decode_fingerprint(get(value, "fp")?)?,
    })
}

wire_names!(MaskQuality, mask_quality_name, mask_quality_from_name, {
    MaskQuality::Usable => "usable",
    MaskQuality::Provisional => "provisional",
});

fn mask(value: MaskRef) -> Value {
    let extent = match value.extent {
        MaskExtent::FullPage => Value::String("full".to_owned()),
        MaskExtent::Crop(crop) => json!({
            "crop": [crop.origin().x, crop.origin().y, crop.size().width(), crop.size().height()],
        }),
    };
    json!({
        "asset": asset(value.asset),
        "extent": extent,
        "quality": name_value(mask_quality_name(value.quality)),
    })
}

fn decode_mask(value: &Value) -> Decoded<MaskRef> {
    let extent = get(value, "extent")?;
    let extent = if extent.as_str() == Some("full") {
        MaskExtent::FullPage
    } else {
        match array(get(extent, "crop")?)?.as_slice() {
            [x, y, width, height] => {
                let origin = PixelPoint {
                    x: u32_value(x)?,
                    y: u32_value(y)?,
                };
                let size = PixelSize::new(u32_value(width)?, u32_value(height)?)
                    .map_err(|_| DecodeError::Malformed)?;
                MaskExtent::Crop(PixelRect::new(origin, size).map_err(|_| DecodeError::Malformed)?)
            }
            _ => return Err(DecodeError::Malformed),
        }
    };
    Ok(MaskRef {
        asset: decode_asset(get(value, "asset")?)?,
        extent,
        quality: named(get(value, "quality")?, mask_quality_from_name)?,
    })
}

// ---------------------------------------------------------------------------
// Revisión e incidencias

fn review(value: &Review) -> Value {
    match value.status() {
        ReviewStatus::Pending => json!({ "s": "pending" }),
        ReviewStatus::Reviewed { revision } => {
            json!({ "s": "reviewed", "rev": fingerprint(revision) })
        }
        ReviewStatus::Approved { revision } => {
            json!({ "s": "approved", "rev": fingerprint(revision) })
        }
    }
}

fn decode_review(value: &Value) -> Decoded<Review> {
    let status = match string(get(value, "s")?)? {
        "pending" => ReviewStatus::Pending,
        "reviewed" => ReviewStatus::Reviewed {
            revision: decode_fingerprint(get(value, "rev")?)?,
        },
        "approved" => ReviewStatus::Approved {
            revision: decode_fingerprint(get(value, "rev")?)?,
        },
        _ => return Err(DecodeError::Malformed),
    };
    Ok(Review::from_persisted(status))
}

/// Nombres de las incidencias; las banderas del LLM usan `flag:<nombre>`.
fn issue_name(value: Issue) -> Result<&'static str, LlmFlag> {
    Ok(match value {
        Issue::LowKindConfidence => "low_kind_confidence",
        Issue::LowOcrConfidence => "low_ocr_confidence",
        Issue::MissingBubbleMask => "missing_bubble_mask",
        Issue::MissingTextMask => "missing_text_mask",
        Issue::ProtectedArtOverlap => "protected_art_overlap",
        Issue::InpaintFailed => "inpaint_failed",
        Issue::NoSfxAnchor => "no_sfx_anchor",
        Issue::Overflow => "overflow",
        Issue::MissingGlyph => "missing_glyph",
        Issue::LayoutCollision => "layout_collision",
        Issue::TranslationFailed => "translation_failed",
        Issue::StaleTranslation => "stale_translation",
        Issue::StaleHumanField => "stale_human_field",
        Issue::RegionConflict => "region_conflict",
        Issue::NoteConflict => "note_conflict",
        Issue::Flag(flag) => return Err(flag),
    })
}

fn issue_from_name(name: &str) -> Option<Issue> {
    Some(match name {
        "low_kind_confidence" => Issue::LowKindConfidence,
        "low_ocr_confidence" => Issue::LowOcrConfidence,
        "missing_bubble_mask" => Issue::MissingBubbleMask,
        "missing_text_mask" => Issue::MissingTextMask,
        "protected_art_overlap" => Issue::ProtectedArtOverlap,
        "inpaint_failed" => Issue::InpaintFailed,
        "no_sfx_anchor" => Issue::NoSfxAnchor,
        "overflow" => Issue::Overflow,
        "missing_glyph" => Issue::MissingGlyph,
        "layout_collision" => Issue::LayoutCollision,
        "translation_failed" => Issue::TranslationFailed,
        "stale_translation" => Issue::StaleTranslation,
        "stale_human_field" => Issue::StaleHumanField,
        "region_conflict" => Issue::RegionConflict,
        "note_conflict" => Issue::NoteConflict,
        _ => return None,
    })
}

const FLAG_PREFIX: &str = "flag:";

fn issue(value: Issue) -> Value {
    match issue_name(value) {
        Ok(name) => name_value(name),
        Err(flag) => Value::String(format!("{FLAG_PREFIX}{}", flag.wire_name())),
    }
}

fn decode_issue(value: &Value) -> Decoded<Issue> {
    let name = string(value)?;
    if let Some(flag) = name.strip_prefix(FLAG_PREFIX) {
        return LlmFlag::from_wire_name(flag)
            .map(Issue::Flag)
            .ok_or(DecodeError::Malformed);
    }
    issue_from_name(name).ok_or(DecodeError::Malformed)
}

fn issues(value: &BTreeSet<Issue>) -> Value {
    Value::Array(value.iter().copied().map(issue).collect())
}

fn decode_issues(value: &Value) -> Decoded<BTreeSet<Issue>> {
    let decoded = list(value, decode_issue)?;
    let count = decoded.len();
    let set: BTreeSet<Issue> = decoded.into_iter().collect();
    // Un conjunto persistido no repite elementos.
    if set.len() == count {
        Ok(set)
    } else {
        Err(DecodeError::Malformed)
    }
}

// ---------------------------------------------------------------------------
// Enumeraciones editoriales

fn editorial(value: EditorialText) -> Value {
    Value::String(value.into_string())
}

fn decode_editorial(value: &Value) -> Decoded<EditorialText> {
    Ok(EditorialText::new(string(value)?))
}

fn kind(value: RegionKind) -> Value {
    Value::String(value.wire_name().to_owned())
}

fn decode_kind(value: &Value) -> Decoded<RegionKind> {
    RegionKind::from_wire_name(string(value)?).ok_or(DecodeError::Malformed)
}

fn background(value: BackgroundTreatment) -> Value {
    Value::String(value.wire_name().to_owned())
}

fn decode_background(value: &Value) -> Decoded<BackgroundTreatment> {
    BackgroundTreatment::from_wire_name(string(value)?).ok_or(DecodeError::Malformed)
}

fn register(value: Register) -> Value {
    Value::String(value.wire_name().to_owned())
}

fn decode_register(value: &Value) -> Decoded<Register> {
    Register::from_wire_name(string(value)?).ok_or(DecodeError::Malformed)
}

wire_names!(ResolutionOrigin, resolution_name, resolution_from_name, {
    ResolutionOrigin::Declared => "declared",
    ResolutionOrigin::Assumed => "assumed",
});

wire_names!(NoteBandPosition, note_band_name, note_band_from_name, {
    NoteBandPosition::Bottom => "bottom",
    NoteBandPosition::Top => "top",
});

wire_names!(NoteDisposition, disposition_name, disposition_from_name, {
    NoteDisposition::Candidate => "candidate",
    NoteDisposition::Included => "included",
    NoteDisposition::Excluded => "excluded",
});

wire_names!(NoteDestination, destination_name, destination_from_name, {
    NoteDestination::Page => "page",
    NoteDestination::ChapterEnd => "chapter_end",
});

wire_names!(pub(crate) Gender, gender_name, gender_from_name, {
    Gender::Female => "f",
    Gender::Male => "m",
    Gender::Other => "otro",
    Gender::Unknown => "desconocido",
});

// ---------------------------------------------------------------------------
// Entidades del capítulo

pub(crate) fn page(value: Page) -> Value {
    let PageParts {
        id: page_id,
        chapter_id,
        number,
        dimensions: page_dimensions,
        resolution,
        source,
        region_sequence,
        panel_sequence,
        note_band,
        no_lettering,
    } = value.into_parts();
    json!({
        "id": id(page_id),
        "chapter": id(chapter_id),
        "number": number.get(),
        "dimensions": dimensions(page_dimensions),
        "resolution": name_value(resolution_name(resolution)),
        "source": asset(source),
        "region_sequence": region_sequence.into_iter().map(id).collect::<Vec<_>>(),
        "panel_sequence": panel_sequence.into_iter().map(id).collect::<Vec<_>>(),
        "note_band": field(note_band, |band| name_value(note_band_name(band))),
        "no_lettering": optional_fingerprint(no_lettering),
    })
}

pub(crate) fn decode_page(value: &Value) -> Decoded<Page> {
    let number =
        NonZeroU32::new(u32_value(get(value, "number")?)?).ok_or(DecodeError::Malformed)?;
    Ok(Page::from_persisted(PageParts {
        id: parsed(get(value, "id")?)?,
        chapter_id: parsed(get(value, "chapter")?)?,
        number,
        dimensions: decode_dimensions(get(value, "dimensions")?)?,
        resolution: named(get(value, "resolution")?, resolution_from_name)?,
        source: decode_asset(get(value, "source")?)?,
        region_sequence: list(get(value, "region_sequence")?, parsed)?,
        panel_sequence: list(get(value, "panel_sequence")?, parsed)?,
        note_band: decode_field(get(value, "note_band")?, |band| {
            named(band, note_band_from_name)
        })?,
        no_lettering: optional(get(value, "no_lettering")?, decode_fingerprint)?,
    }))
}

pub(crate) fn panel(value: Panel) -> Value {
    let parts = value.into_parts();
    json!({
        "id": id(parts.id),
        "page": id(parts.page_id),
        "geometry": tracked(parts.geometry, geometry),
        "reading_order": parts.reading_order,
    })
}

pub(crate) fn decode_panel(value: &Value) -> Decoded<Panel> {
    Ok(Panel::from_persisted(PanelParts {
        id: parsed(get(value, "id")?)?,
        page_id: parsed(get(value, "page")?)?,
        geometry: decode_tracked(get(value, "geometry")?, decode_geometry)?,
        reading_order: u32_value(get(value, "reading_order")?)?,
    }))
}

pub(crate) fn region(value: TextRegion) -> Value {
    let parts = value.into_parts();
    json!({
        "id": id(parts.id),
        "page": id(parts.page_id),
        "panel": field(parts.panel_id, id),
        "geometry": tracked(parts.geometry, geometry),
        "kind": tracked(parts.kind, kind),
        "background": field(parts.background, background),
        "text_mask": field(parts.text_mask, mask),
        "bubble_mask": field(parts.bubble_mask, mask),
        "reading_order": parts.reading_order,
        "source_text": field(parts.source_text, editorial),
        "translation": field(parts.translation, editorial),
        "speaker": field(parts.speaker, id),
        "register": field(parts.register, register),
        "sfx_anchor": field(parts.sfx_anchor, point),
        "review": review(&parts.review),
        "issues": issues(&parts.issues),
    })
}

pub(crate) fn decode_region(value: &Value) -> Decoded<TextRegion> {
    Ok(TextRegion::from_persisted(TextRegionParts {
        id: parsed(get(value, "id")?)?,
        page_id: parsed(get(value, "page")?)?,
        panel_id: decode_field(get(value, "panel")?, parsed)?,
        geometry: decode_tracked(get(value, "geometry")?, decode_geometry)?,
        kind: decode_tracked(get(value, "kind")?, decode_kind)?,
        background: decode_field(get(value, "background")?, decode_background)?,
        text_mask: decode_field(get(value, "text_mask")?, decode_mask)?,
        bubble_mask: decode_field(get(value, "bubble_mask")?, decode_mask)?,
        reading_order: u32_value(get(value, "reading_order")?)?,
        source_text: decode_field(get(value, "source_text")?, decode_editorial)?,
        translation: decode_field(get(value, "translation")?, decode_editorial)?,
        speaker: decode_field(get(value, "speaker")?, parsed)?,
        register: decode_field(get(value, "register")?, decode_register)?,
        sfx_anchor: decode_field(get(value, "sfx_anchor")?, decode_point)?,
        review: decode_review(get(value, "review")?)?,
        issues: decode_issues(get(value, "issues")?)?,
    })?)
}

fn anchor(value: NoteAnchor) -> Value {
    match value {
        NoteAnchor::Text {
            region_id,
            text_hash,
            byte_range,
        } => json!({
            "type": "text",
            "region": id(region_id),
            "text_hash": fingerprint(text_hash),
            "start": byte_range.start,
            "end": byte_range.end,
        }),
        NoteAnchor::Background { region_id } => json!({
            "type": "background",
            "region": id(region_id),
        }),
    }
}

fn decode_anchor(value: &Value) -> Decoded<NoteAnchor> {
    let region_id = parsed(get(value, "region")?)?;
    match string(get(value, "type")?)? {
        "text" => Ok(NoteAnchor::Text {
            region_id,
            text_hash: decode_fingerprint(get(value, "text_hash")?)?,
            byte_range: usize_value(get(value, "start")?)?..usize_value(get(value, "end")?)?,
        }),
        "background" => Ok(NoteAnchor::Background { region_id }),
        _ => Err(DecodeError::Malformed),
    }
}

pub(crate) fn note(value: CulturalNote) -> Value {
    let parts = value.into_parts();
    json!({
        "id": id(parts.id),
        "chapter": id(parts.chapter_id),
        "origin": id(parts.origin_region_id),
        "term": tracked(parts.term, editorial),
        "explanation": tracked(parts.explanation, editorial),
        "anchor": tracked(parts.anchor, anchor),
        "disposition": tracked(parts.disposition, |d| name_value(disposition_name(d))),
        "destination_override": field(parts.destination_override, |d| name_value(destination_name(d))),
        "review": review(&parts.review),
        "overflow": parts.overflow,
        "collision": parts.collision,
    })
}

pub(crate) fn decode_note(value: &Value) -> Decoded<CulturalNote> {
    Ok(CulturalNote::from_persisted(CulturalNoteParts {
        id: parsed(get(value, "id")?)?,
        chapter_id: parsed(get(value, "chapter")?)?,
        origin_region_id: parsed(get(value, "origin")?)?,
        term: decode_tracked(get(value, "term")?, decode_editorial)?,
        explanation: decode_tracked(get(value, "explanation")?, decode_editorial)?,
        anchor: decode_tracked(get(value, "anchor")?, decode_anchor)?,
        disposition: decode_tracked(get(value, "disposition")?, |d| {
            named(d, disposition_from_name)
        })?,
        destination_override: decode_field(get(value, "destination_override")?, |d| {
            named(d, destination_from_name)
        })?,
        review: decode_review(get(value, "review")?)?,
        overflow: boolean(get(value, "overflow")?)?,
        collision: boolean(get(value, "collision")?)?,
    })?)
}

pub(crate) fn patch(value: &CleanPatch) -> Value {
    let action = match value.action {
        PatchAction::Restore => Value::String("restore".to_owned()),
        PatchAction::Paint(paint) => json!({ "paint": asset(paint) }),
    };
    json!({
        "id": id(value.id),
        "page": id(value.page_id),
        "source_hash": fingerprint(value.source_hash),
        "mask": mask(value.mask),
        "action": action,
    })
}

pub(crate) fn decode_patch(value: &Value) -> Decoded<CleanPatch> {
    let action = get(value, "action")?;
    let action = if action.as_str() == Some("restore") {
        PatchAction::Restore
    } else {
        PatchAction::Paint(decode_asset(get(action, "paint")?)?)
    };
    Ok(CleanPatch {
        id: parsed(get(value, "id")?)?,
        page_id: parsed(get(value, "page")?)?,
        source_hash: decode_fingerprint(get(value, "source_hash")?)?,
        mask: decode_mask(get(value, "mask")?)?,
        action,
    })
}

fn target(value: TargetLanguage) -> Value {
    Value::String(value.tag().to_owned())
}

fn decode_target(value: &Value) -> Decoded<TargetLanguage> {
    TargetLanguage::from_tag(string(value)?).ok_or(DecodeError::Malformed)
}

pub(crate) fn chapter(value: &Chapter) -> Value {
    json!({
        "id": id(value.id),
        "series": id(value.series_id),
        "source_language": value.source_language.tag(),
        "style": { "target": value.style.target.map_or(Value::Null, target) },
    })
}

pub(crate) fn decode_chapter(value: &Value) -> Decoded<Chapter> {
    let style = get(value, "style")?;
    Ok(Chapter {
        id: parsed(get(value, "id")?)?,
        series_id: parsed(get(value, "series")?)?,
        source_language: SourceLanguage::from_tag(string(get(value, "source_language")?)?)
            .ok_or(DecodeError::Malformed)?,
        style: ChapterStyle {
            target: optional(get(style, "target")?, decode_target)?,
        },
    })
}

// ---------------------------------------------------------------------------
// Serie

fn quote_pair(value: QuotePair) -> Value {
    json!([char_json(value.open), char_json(value.close)])
}

fn decode_quote_pair(value: &Value) -> Decoded<QuotePair> {
    match array(value)?.as_slice() {
        [open, close] => Ok(QuotePair {
            open: single_char(open)?,
            close: single_char(close)?,
        }),
        _ => Err(DecodeError::Malformed),
    }
}

fn honorifics(value: HonorificPolicy) -> Value {
    json!({
        "preserve": value.preserve,
        "standalone_lowercase": value.standalone_lowercase,
        "italic": value.italic,
        "macrons": value.macrons,
    })
}

fn quotes(value: QuoteStyle) -> Value {
    json!({
        "primary": quote_pair(value.primary),
        "nested": quote_pair(value.nested),
    })
}

fn background_policy(value: BackgroundPolicy) -> Value {
    json!({
        "relevant": background(value.relevant),
        "decorative": background(value.decorative),
    })
}

/// Forma canónica de la parte lingüística de la guía. Solo se usa para
/// calcular su huella.
pub(crate) fn linguistic_guide(value: &LinguisticGuide) -> Value {
    json!({
        "target": target(value.target),
        "honorifics": honorifics(value.honorifics),
        "quotes": quotes(value.quotes),
        "note_max_chars": value.note_max_chars.get(),
        "background": background_policy(value.background),
    })
}

pub(crate) fn style(value: &StyleGuide) -> Value {
    let font_size = value.typography.font_size.map_or(Value::Null, |range| {
        json!([f32_json(range.min_pt()), f32_json(range.max_pt())])
    });
    json!({
        "target": target(value.target),
        "honorifics": honorifics(value.honorifics),
        "quotes": quotes(value.quotes),
        "notes": {
            "max_chars": value.notes.max_chars.get(),
            "destination": name_value(destination_name(value.notes.destination)),
        },
        "background": background_policy(value.background),
        "typography": {
            "font_size": font_size,
            "inner_margin": f32_json(value.typography.inner_margin.value()),
        },
    })
}

pub(crate) fn decode_style(value: &Value) -> Decoded<StyleGuide> {
    let honorifics = get(value, "honorifics")?;
    let quotes = get(value, "quotes")?;
    let notes = get(value, "notes")?;
    let background_policy = get(value, "background")?;
    let typography = get(value, "typography")?;
    let font_size = optional(get(typography, "font_size")?, |range| {
        match array(range)?.as_slice() {
            [min, max] => {
                FontSizeRange::new(float(min)?, float(max)?).map_err(|_| DecodeError::Malformed)
            }
            _ => Err(DecodeError::Malformed),
        }
    })?;
    Ok(StyleGuide {
        target: decode_target(get(value, "target")?)?,
        honorifics: HonorificPolicy {
            preserve: boolean(get(honorifics, "preserve")?)?,
            standalone_lowercase: boolean(get(honorifics, "standalone_lowercase")?)?,
            italic: boolean(get(honorifics, "italic")?)?,
            macrons: boolean(get(honorifics, "macrons")?)?,
        },
        quotes: QuoteStyle {
            primary: decode_quote_pair(get(quotes, "primary")?)?,
            nested: decode_quote_pair(get(quotes, "nested")?)?,
        },
        notes: NotePolicy {
            max_chars: NonZeroU32::new(u32_value(get(notes, "max_chars")?)?)
                .ok_or(DecodeError::Malformed)?,
            destination: named(get(notes, "destination")?, destination_from_name)?,
        },
        background: BackgroundPolicy {
            relevant: decode_background(get(background_policy, "relevant")?)?,
            decorative: decode_background(get(background_policy, "decorative")?)?,
        },
        typography: TypographyGuide {
            font_size,
            inner_margin: MarginRatio::new(float(get(typography, "inner_margin")?)?)
                .map_err(|_| DecodeError::Malformed)?,
        },
    })
}

pub(crate) fn series(value: &Series) -> Value {
    json!({
        "id": id(value.id),
        "name": value.name,
        "style": style(&value.style),
    })
}

pub(crate) fn decode_series(value: &Value) -> Decoded<Series> {
    Ok(Series {
        id: parsed(get(value, "id")?)?,
        name: string(get(value, "name")?)?.to_owned(),
        style: decode_style(get(value, "style")?)?,
    })
}

pub(crate) fn glossary_entry(value: &GlossaryEntry) -> Value {
    json!({
        "source": value.source.as_str(),
        "target": value.target.as_str(),
    })
}

pub(crate) fn decode_glossary_entry(value: &Value) -> Decoded<GlossaryEntry> {
    Ok(GlossaryEntry {
        source: decode_editorial(get(value, "source")?)?,
        target: decode_editorial(get(value, "target")?)?,
    })
}

pub(crate) fn character(value: &KnownCharacter) -> Value {
    json!({
        "id": id(value.id),
        "name": value.name.as_str(),
        "gender": name_value(gender_name(value.gender)),
    })
}

pub(crate) fn decode_character(value: &Value) -> Decoded<KnownCharacter> {
    Ok(KnownCharacter {
        id: parsed(get(value, "id")?)?,
        name: decode_editorial(get(value, "name")?)?,
        gender: named(get(value, "gender")?, gender_from_name)?,
    })
}

// ---------------------------------------------------------------------------
// Conflictos de reconciliación

fn proposal<T>(value: Proposal<T>, encode: impl FnOnce(T) -> Value) -> Value {
    json!({
        "v": encode(value.value),
        "p": name_value(provenance_name(value.provenance.into())),
        "c": value.confidence.map_or(Value::Null, |c| f32_json(c.value())),
        "h": optional_fingerprint(value.input_hash),
    })
}

/// Una propuesta nunca tiene procedencia humana.
fn decode_proposal<T>(
    value: &Value,
    decode: impl FnOnce(&Value) -> Decoded<T>,
) -> Decoded<Proposal<T>> {
    let provenance = match named(get(value, "p")?, provenance_from_name)? {
        Provenance::Model => AutomaticProvenance::Model,
        Provenance::Heuristic => AutomaticProvenance::Heuristic,
        Provenance::Llm => AutomaticProvenance::Llm,
        Provenance::Human => return Err(DecodeError::Malformed),
    };
    let mut proposal = Proposal::new(decode(get(value, "v")?)?, provenance);
    proposal.confidence = optional(get(value, "c")?, |c| {
        Confidence::new(float(c)?).map_err(|_| DecodeError::Malformed)
    })?;
    proposal.input_hash = optional(get(value, "h")?, decode_fingerprint)?;
    Ok(proposal)
}

wire_names!(ConflictReason, reason_name, reason_from_name, {
    ConflictReason::Merge => "merge",
    ConflictReason::Split => "split",
    ConflictReason::IgnoreOverlap => "ignore_overlap",
    ConflictReason::Disappeared => "disappeared",
});

fn conflicts<Id: Copy + ToString, D: Clone>(
    list: &[ReconciliationConflict<Id, D>],
    detection: impl Fn(D) -> Value,
) -> Value {
    Value::Array(
        list.iter()
            .map(|conflict| {
                json!({
                    "reasons": conflict
                        .reasons
                        .iter()
                        .map(|reason| name_value(reason_name(*reason)))
                        .collect::<Vec<_>>(),
                    "existing": conflict.existing.iter().copied().map(id).collect::<Vec<_>>(),
                    "proposals": conflict
                        .proposals
                        .iter()
                        .map(|pending| json!({
                            "id": id(pending.id),
                            "detection": detection(pending.detection.clone()),
                        }))
                        .collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

fn decode_conflicts<Id: FromStr, D>(
    value: &Value,
    detection: impl Fn(&Value) -> Decoded<D>,
) -> Decoded<Vec<ReconciliationConflict<Id, D>>> {
    list(value, |conflict| {
        let names = array(get(conflict, "reasons")?)?;
        let reasons: BTreeSet<ConflictReason> = names
            .iter()
            .map(|name| named(name, reason_from_name))
            .collect::<Decoded<_>>()?;
        if reasons.len() != names.len() {
            return Err(DecodeError::Malformed);
        }
        Ok(ReconciliationConflict {
            reasons,
            existing: list(get(conflict, "existing")?, parsed)?,
            proposals: list(get(conflict, "proposals")?, |pending| {
                Ok(PendingProposal {
                    id: parsed(get(pending, "id")?)?,
                    detection: detection(get(pending, "detection")?)?,
                })
            })?,
        })
    })
}

pub(crate) fn region_conflicts(list: &[RegionConflictRecord]) -> Value {
    conflicts(list, |detection: RegionDetection| {
        json!({
            "geometry": proposal(detection.geometry, geometry),
            "kind": proposal(detection.kind, kind),
        })
    })
}

pub(crate) fn decode_region_conflicts(value: &Value) -> Decoded<Vec<RegionConflictRecord>> {
    decode_conflicts(value, |detection| {
        let kind = decode_proposal(get(detection, "kind")?, decode_kind)?;
        if kind.value == RegionKind::Ignore {
            return Err(DecodeError::State(StateError::EditorOnlyValue));
        }
        Ok(RegionDetection {
            geometry: decode_proposal(get(detection, "geometry")?, decode_geometry)?,
            kind,
        })
    })
}

pub(crate) fn panel_conflicts(list: &[PanelConflictRecord]) -> Value {
    conflicts(
        list,
        |detection: PanelDetection| json!({ "geometry": proposal(detection.geometry, geometry) }),
    )
}

pub(crate) fn decode_panel_conflicts(value: &Value) -> Decoded<Vec<PanelConflictRecord>> {
    decode_conflicts(value, |detection| {
        Ok(PanelDetection {
            geometry: decode_proposal(get(detection, "geometry")?, decode_geometry)?,
        })
    })
}

pub(crate) fn decode_list<T>(
    value: &Value,
    decode: impl Fn(&Value) -> Decoded<T>,
) -> Decoded<Vec<T>> {
    list(value, decode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use musubi_domain::{AutomaticProvenance, PageId, Proposal, SequentialIdGenerator};

    #[test]
    fn canonical_json_sorts_keys_recursively_and_fixes_the_bytes() {
        let text =
            r#"{ "b": 1, "a": {"d": [true, null, {"z": 0, "y": "é\"\n"}], "c": -0.5}, "B": 2 }"#;
        let value: Value = serde_json::from_str(text).unwrap();
        let expected = r#"{"B":2,"a":{"c":-0.5,"d":[true,null,{"y":"é\"\n","z":0}]},"b":1}"#;
        assert_eq!(canonical(&value), expected);
        // Independiente del orden de inserción del mapa.
        let mut reversed = Map::new();
        reversed.insert("b".to_owned(), json!(1));
        reversed.insert("B".to_owned(), json!(2));
        reversed.insert("a".to_owned(), value["a"].clone());
        assert_eq!(canonical(&Value::Object(reversed)), expected);
        assert_eq!(canonical(&parse(expected).unwrap()), expected);
    }

    #[test]
    fn floats_round_trip_exactly() {
        for value in [0.1_f32, 1.0 / 3.0, f32::MAX, f32::MIN_POSITIVE, -0.0, 515.9] {
            let text = canonical(&f32_json(value));
            let back = float(&parse(&text).unwrap()).unwrap();
            assert_eq!(back.to_bits(), value.to_bits());
        }
        assert_eq!(float(&json!(1e300)), Err(DecodeError::Malformed));
    }

    #[test]
    fn incoherent_states_are_rejected_by_the_domain() {
        let released_model = json!({"v": 1, "p": "model", "c": null, "h": null, "r": true});
        assert_eq!(
            decode_tracked(&released_model, u32_value),
            Err(DecodeError::State(StateError::ReleasedWithoutHuman))
        );
        let human_with_confidence = json!({"v": 1, "p": "human", "c": 0.5, "h": null, "r": false});
        assert_eq!(
            decode_tracked(&human_with_confidence, u32_value),
            Err(DecodeError::State(StateError::HumanWithConfidence))
        );
    }

    #[test]
    fn an_automatic_ignore_is_rejected_on_load() {
        let mut ids = SequentialIdGenerator::new(5);
        let page_id = PageId::generate(&mut ids);
        let region = TextRegion::new(
            musubi_domain::RegionId::generate(&mut ids),
            page_id,
            Tracked::from_proposal(Proposal::new(
                RegionGeometry::from_bbox(Rect::new(0.0, 0.0, 1.0, 1.0).unwrap()),
                AutomaticProvenance::Model,
            )),
            Tracked::human(RegionKind::Ignore, None),
            0,
        )
        .unwrap();
        let mut encoded = super::region(region);
        encoded["kind"]["p"] = json!("model");
        assert_eq!(
            decode_region(&encoded),
            Err(DecodeError::State(StateError::EditorOnlyValue))
        );
    }

    #[test]
    fn issues_and_flags_round_trip() {
        let names = [
            "low_kind_confidence",
            "low_ocr_confidence",
            "missing_bubble_mask",
            "missing_text_mask",
            "protected_art_overlap",
            "inpaint_failed",
            "no_sfx_anchor",
            "overflow",
            "missing_glyph",
            "layout_collision",
            "translation_failed",
            "stale_translation",
            "stale_human_field",
            "region_conflict",
            "note_conflict",
        ];
        let all: BTreeSet<Issue> = names
            .iter()
            .map(|name| issue_from_name(name).unwrap())
            .chain(LlmFlag::ALL.into_iter().map(Issue::Flag))
            .collect();
        assert_eq!(all.len(), names.len() + LlmFlag::ALL.len());
        assert_eq!(decode_issues(&issues(&all)), Ok(all));
        assert_eq!(
            decode_issues(&json!(["overflow", "overflow"])),
            Err(DecodeError::Malformed)
        );
    }

    #[test]
    fn panel_conflicts_round_trip_with_proposals() {
        use musubi_domain::PanelId;
        let mut ids = SequentialIdGenerator::new(11);
        let panel_id = PanelId::generate(&mut ids);
        let detection = PanelDetection {
            geometry: Proposal::new(
                RegionGeometry::from_bbox(Rect::new(10.0, 20.0, 300.0, 200.0).unwrap()),
                AutomaticProvenance::Heuristic,
            )
            .with_confidence(Confidence::new(0.8).unwrap())
            .with_input_hash(Fingerprint::from_bytes([7; 32])),
        };
        let record = PanelConflictRecord {
            reasons: BTreeSet::from([ConflictReason::Merge, ConflictReason::Split]),
            existing: vec![panel_id],
            proposals: vec![PendingProposal {
                id: PanelId::generate(&mut ids),
                detection: detection.clone(),
            }],
        };
        let encoded = panel_conflicts(std::slice::from_ref(&record));
        let text = canonical(&encoded);
        let decoded = decode_panel_conflicts(&parse(&text).unwrap()).unwrap();
        assert_eq!(decoded, vec![record]);
    }

    #[test]
    fn style_round_trips_with_non_default_values() {
        let mut guide = StyleGuide {
            target: TargetLanguage::EuropeanSpanish,
            ..StyleGuide::default()
        };
        guide.honorifics.macrons = true;
        guide.quotes.nested = QuotePair {
            open: '‘',
            close: '’',
        };
        guide.typography.font_size = Some(FontSizeRange::new(7.5, 13.25).unwrap());
        guide.typography.inner_margin = MarginRatio::new(0.1).unwrap();
        assert_eq!(decode_style(&style(&guide)), Ok(guide));
    }
}
