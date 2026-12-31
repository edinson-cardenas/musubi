use std::collections::BTreeSet;

use std::fmt;

use musubi_pipeline::{
    BackgroundTreatment, Fingerprint, PageDimensions, PageId, PanelId, PhysicalSize, PixelSize,
    Point, Polygon, Rect, RegionGeometry, RegionId, RegionKind, ResolutionOrigin, SourceLanguage,
    TargetLanguage,
};
use serde::{Deserialize, Deserializer, Serialize};

use super::CorpusError;

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_PAGE_JSON_BYTES: u64 = 4 * 1024 * 1024;
/// Suma de los `pages/*.json` de un capítulo, que se leen enteros.
pub const MAX_CHAPTER_JSON_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_PAGES: usize = 2000;
/// Regiones de una página, y también viñetas.
pub const MAX_ELEMENTS: usize = 2000;
/// Comprobar que un contorno no se cruza cuesta el cuadrado de sus vértices.
pub const MAX_POLYGON_POINTS: usize = 1024;
const MAX_ALIAS_LEN: usize = 64;

pub(crate) const MANIFEST_FILE: &str = "manifest.json";
pub(super) const PAGES_DIR: &str = "pages";
pub(super) const MASKS_DIR: &str = "masks";
pub(super) const BALLOONS_DIR: &str = "balloons";

/// Partición del corpus (§8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorpusSplit {
    Calibration,
    Evaluation,
}

impl CorpusSplit {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Calibration => "calibration",
            Self::Evaluation => "evaluation",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        [Self::Calibration, Self::Evaluation]
            .into_iter()
            .find(|split| split.as_str() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskState {
    Todo,
    Reviewed,
    NotApplicable,
}

/// Máscara de una página. Solo tiene archivo si está revisada.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaskRef {
    pub state: MaskState,
    #[serde(deserialize_with = "explicit")]
    pub file: Option<String>,
}

impl MaskRef {
    pub(super) const TODO: Self = Self {
        state: MaskState::Todo,
        file: None,
    };

    /// Archivo de una máscara revisada, si el estado concuerda con él.
    pub(super) fn reviewed_file(
        &self,
        page: u32,
        field: &'static str,
        folder: &'static str,
    ) -> Result<Option<&str>, CorpusError> {
        match (self.state, &self.file) {
            (MaskState::Todo | MaskState::NotApplicable, None) => Ok(None),
            (MaskState::Reviewed, Some(file)) => {
                validate_file_name(page, file, field, folder, "png")?;
                Ok(Some(file))
            }
            _ => Err(CorpusError::InvalidMaskState { page, field }),
        }
    }
}

/// Origen de la resolución guardada para la página (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireResolutionOrigin {
    Declared,
    Assumed,
}

impl From<ResolutionOrigin> for WireResolutionOrigin {
    fn from(value: ResolutionOrigin) -> Self {
        match value {
            ResolutionOrigin::Declared => Self::Declared,
            ResolutionOrigin::Assumed => Self::Assumed,
        }
    }
}

/// Píxeles de trabajo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePixelSize {
    pub width: u32,
    pub height: u32,
}

/// Puntos PDF.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePhysicalSize {
    pub width: f32,
    pub height: f32,
}

/// Coordenada en el espacio de trabajo (§4.2).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextState {
    /// Falta transcribirlo.
    Unset,
    Set,
    /// No hay nada que transcribir.
    Cleared,
}

/// Texto de referencia de una región. Solo lleva `value` con `Set`.
// No es un enum etiquetado: serde guardaría en memoria cualquier `value` antes
// de comprobar su tipo.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSourceText {
    pub state: TextState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub value: Option<String>,
}

// Es el guion (§8).
impl fmt::Debug for WireSourceText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireSourceText")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WirePanel {
    pub id: String,
    pub reading_order: u32,
    pub bbox: WireRect,
    #[serde(deserialize_with = "explicit")]
    pub polygon: Option<Vec<WirePoint>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireRegion {
    pub id: String,
    #[serde(deserialize_with = "explicit")]
    pub panel_id: Option<String>,
    pub reading_order: u32,
    pub kind: String,
    #[serde(deserialize_with = "explicit")]
    pub background: Option<String>,
    pub bbox: WireRect,
    #[serde(deserialize_with = "explicit")]
    pub polygon: Option<Vec<WirePoint>>,
    pub source_text: WireSourceText,
}

/// Página en `manifest.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CorpusPageEntry {
    pub number: u32,
    pub page_id: String,
    pub annotation_file: String,
    pub image_sha256: String,
    pub work_size: WirePixelSize,
    pub physical_size_pt: WirePhysicalSize,
    pub resolution_origin: WireResolutionOrigin,
    pub complete: bool,
    pub text_mask: MaskRef,
    pub balloon_mask: MaskRef,
}

/// `manifest.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CorpusManifest {
    pub schema_version: u32,
    pub alias: String,
    pub split: CorpusSplit,
    pub source_language: String,
    pub target_language: String,
    pub pages: Vec<CorpusPageEntry>,
}

/// `pages/NNN.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageAnnotation {
    pub schema_version: u32,
    pub page_id: String,
    pub number: u32,
    pub work_size: WirePixelSize,
    pub physical_size_pt: WirePhysicalSize,
    pub resolution_origin: WireResolutionOrigin,
    pub image_sha256: String,
    pub panels: Vec<WirePanel>,
    pub regions: Vec<WireRegion>,
}

/// Un campo que puede ser `null`, pero no faltar: si alguien lo borra al editar
/// el archivo, no se confunde con «sin valor».
fn explicit<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

/// Un campo que puede faltar, pero no ser `null`.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// Un alias sirve de nombre de carpeta en Windows y no puede llevar una ruta.
pub fn validate_alias(alias: &str) -> Result<(), CorpusError> {
    let valid = (1..=MAX_ALIAS_LEN).contains(&alias.len())
        && alias
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        && !alias.starts_with(['.', '-'])
        && !alias.ends_with('.')
        && !alias.contains("..")
        && !is_windows_reserved_name(alias);
    valid.then_some(()).ok_or(CorpusError::InvalidAlias)
}

/// Dispositivos cuyo nombre cabe en un alias, con o sin extensión.
fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        port => ["COM", "LPT"]
            .iter()
            .filter_map(|device| port.strip_prefix(device))
            .any(|number| matches!(number.as_bytes(), [b'0'..=b'9'])),
    }
}

/// Solo se admite `<folder>/<número de la página>.<extension>`: un corpus ajeno
/// no puede nombrar ninguna otra ruta.
fn validate_file_name(
    page: u32,
    raw: &str,
    field: &'static str,
    folder: &'static str,
    extension: &'static str,
) -> Result<(), CorpusError> {
    let digits = raw
        .strip_prefix(folder)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|rest| rest.strip_suffix(extension))
        .and_then(|rest| rest.strip_suffix('.'))
        .filter(|digits| digits.len() <= 10 && digits.bytes().all(|byte| byte.is_ascii_digit()));
    if digits.and_then(|digits| digits.parse().ok()) != Some(page) {
        return Err(CorpusError::FileName {
            page,
            field,
            folder,
            extension,
        });
    }
    Ok(())
}

pub(super) fn validate_manifest(manifest: &CorpusManifest) -> Result<(), CorpusError> {
    validate_version(MANIFEST_FILE, manifest.schema_version)?;
    validate_alias(&manifest.alias)?;
    // El coreano es de la Fase 2 (§2.1).
    if !matches!(
        SourceLanguage::from_tag(&manifest.source_language),
        Some(SourceLanguage::Japanese | SourceLanguage::English)
    ) {
        return Err(CorpusError::InvalidSourceLanguage);
    }
    if TargetLanguage::from_tag(&manifest.target_language).is_none() {
        return Err(CorpusError::InvalidTargetLanguage);
    }
    if manifest.pages.is_empty() {
        return Err(CorpusError::EmptyChapter);
    }
    if manifest.pages.len() > MAX_PAGES {
        return Err(CorpusError::TooManyPages { limit: MAX_PAGES });
    }
    let mut ids = BTreeSet::new();
    for (position, entry) in (1..).zip(&manifest.pages) {
        let page = entry.number;
        if usize::try_from(page) != Ok(position) {
            return Err(CorpusError::InvalidPageSequence { position });
        }
        let field = "page_id";
        let id: PageId = entry
            .page_id
            .parse()
            .map_err(|_| CorpusError::InvalidId { page, field })?;
        if !ids.insert(id) {
            return Err(CorpusError::DuplicateId { page, field });
        }
        validate_sha256(page, &entry.image_sha256)?;
        validate_file_name(
            page,
            &entry.annotation_file,
            "annotation_file",
            PAGES_DIR,
            "json",
        )?;
        validate_dimensions(page, entry.work_size, entry.physical_size_pt)?;
        entry
            .text_mask
            .reviewed_file(page, "text_mask", MASKS_DIR)?;
        entry
            .balloon_mask
            .reviewed_file(page, "balloon_mask", BALLOONS_DIR)?;
    }
    Ok(())
}

pub(super) fn validate_page(
    entry: &CorpusPageEntry,
    annotation: &PageAnnotation,
) -> Result<(), CorpusError> {
    let page = entry.number;
    validate_version(&entry.annotation_file, annotation.schema_version)?;
    for (field, same) in [
        ("page_id", annotation.page_id == entry.page_id),
        ("number", annotation.number == entry.number),
        ("work_size", annotation.work_size == entry.work_size),
        (
            "physical_size_pt",
            annotation.physical_size_pt == entry.physical_size_pt,
        ),
        (
            "resolution_origin",
            annotation.resolution_origin == entry.resolution_origin,
        ),
        (
            "image_sha256",
            annotation.image_sha256 == entry.image_sha256,
        ),
    ] {
        if !same {
            return Err(CorpusError::ManifestMismatch { page, field });
        }
    }
    let dimensions = validate_dimensions(page, annotation.work_size, annotation.physical_size_pt)?;
    for (elements, count) in [
        ("viñetas", annotation.panels.len()),
        ("regiones", annotation.regions.len()),
    ] {
        if count > MAX_ELEMENTS {
            return Err(CorpusError::TooManyElements {
                page,
                elements,
                limit: MAX_ELEMENTS,
            });
        }
    }

    let mut panels = BTreeSet::new();
    for (position, panel) in (1..).zip(&annotation.panels) {
        let field = "el ID de una viñeta";
        let id: PanelId = panel
            .id
            .parse()
            .map_err(|_| CorpusError::InvalidId { page, field })?;
        if !panels.insert(id) {
            return Err(CorpusError::DuplicateId { page, field });
        }
        let element = Element {
            page,
            name: "viñeta",
            position,
        };
        element.validate_order(panel.reading_order)?;
        element.validate_geometry(dimensions, panel.bbox, panel.polygon.as_deref())?;
    }

    let mut regions = BTreeSet::new();
    for (position, region) in (1..).zip(&annotation.regions) {
        let field = "el ID de una región";
        let id: RegionId = region
            .id
            .parse()
            .map_err(|_| CorpusError::InvalidId { page, field })?;
        if !regions.insert(id) {
            return Err(CorpusError::DuplicateId { page, field });
        }
        let element = Element {
            page,
            name: "región",
            position,
        };
        element.validate_order(region.reading_order)?;
        element.validate_geometry(dimensions, region.bbox, region.polygon.as_deref())?;
        if let Some(panel) = &region.panel_id
            && !panel.parse().is_ok_and(|id| panels.contains(&id))
        {
            return Err(CorpusError::UnknownPanel { page, position });
        }
        let kind = RegionKind::from_wire_name(&region.kind)
            .ok_or(CorpusError::InvalidRegionKind { page, position })?;
        if let Some(background) = &region.background
            && (kind != RegionKind::BackgroundText
                || BackgroundTreatment::from_wire_name(background).is_none())
        {
            return Err(CorpusError::InvalidBackground { page, position });
        }
        let WireSourceText { state, value } = &region.source_text;
        if (*state == TextState::Set) != value.is_some() {
            return Err(CorpusError::InvalidSourceText { page, position });
        }
        let pending = match value {
            Some(value) => value.trim().is_empty(),
            None => *state == TextState::Unset,
        };
        // Lo descartado no tiene texto que leer.
        if entry.complete && pending && kind != RegionKind::Ignore {
            return Err(CorpusError::PendingText { page, position });
        }
    }
    Ok(())
}

fn validate_version(file: &str, found: u32) -> Result<(), CorpusError> {
    if found != SCHEMA_VERSION {
        return Err(CorpusError::UnsupportedSchemaVersion {
            file: file.to_owned(),
            found,
            expected: SCHEMA_VERSION,
        });
    }
    Ok(())
}

fn validate_sha256(page: u32, hex: &str) -> Result<(), CorpusError> {
    let lowercase = !hex.bytes().any(|byte| byte.is_ascii_uppercase());
    if hex.len() != 64 || !lowercase || hex.parse::<Fingerprint>().is_err() {
        return Err(CorpusError::InvalidSha256 { page });
    }
    Ok(())
}

fn validate_dimensions(
    page: u32,
    work: WirePixelSize,
    physical: WirePhysicalSize,
) -> Result<PageDimensions, CorpusError> {
    let invalid = |_| CorpusError::InvalidDimensions { page };
    Ok(PageDimensions::new(
        PixelSize::new(work.width, work.height).map_err(invalid)?,
        PhysicalSize::new(physical.width, physical.height).map_err(invalid)?,
    ))
}

/// Viñeta o región que se está comprobando.
struct Element {
    page: u32,
    name: &'static str,
    position: usize,
}

impl Element {
    fn validate_order(&self, order: u32) -> Result<(), CorpusError> {
        if usize::try_from(order) != Ok(self.position) {
            return Err(CorpusError::InvalidReadingOrder {
                page: self.page,
                element: self.name,
                position: self.position,
            });
        }
        Ok(())
    }

    /// Aplica las reglas del dominio (§4.2, §4.3).
    fn validate_geometry(
        &self,
        dimensions: PageDimensions,
        bbox: WireRect,
        polygon: Option<&[WirePoint]>,
    ) -> Result<(), CorpusError> {
        if polygon.is_some_and(|points| points.len() > MAX_POLYGON_POINTS) {
            return Err(CorpusError::TooManyPoints {
                page: self.page,
                element: self.name,
                position: self.position,
                limit: MAX_POLYGON_POINTS,
            });
        }
        let geometry = Rect::new(bbox.x, bbox.y, bbox.width, bbox.height).and_then(|bbox| {
            let polygon = polygon
                .map(|points| {
                    points
                        .iter()
                        .map(|point| Point::new(point.x, point.y))
                        .collect::<Result<Vec<_>, _>>()
                        .and_then(Polygon::new)
                })
                .transpose()?;
            RegionGeometry::new(bbox, polygon)
        });
        if !geometry.is_ok_and(|geometry| dimensions.contains_geometry(&geometry)) {
            return Err(CorpusError::InvalidGeometry {
                page: self.page,
                element: self.name,
                position: self.position,
            });
        }
        Ok(())
    }
}
