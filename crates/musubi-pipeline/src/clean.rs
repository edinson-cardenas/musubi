//! Etapa `clean` (§5, §6.4): arte limpio de cada página.
//!
//! Lee la imagen, las máscaras vigentes y qué hacer con cada región, que decide
//! [`crate::fingerprint::Planner::cleaning`]. De cada región que se limpia calcula el área
//! autorizada, pide al [`Inpainter`] sus píxeles y copia solo los del área. Todas parten
//! del original, así que el resultado de una no depende de las demás.
//!
//! Antes comprueba que cada una tiene texto en su globo. La que no, se conserva y se
//! protege de las demás: su máscara de texto o, si está vacía, su caja.
//!
//! Publica el arte si alguna región tiene área. Si no, la unidad queda vigente sin
//! recurso, y quien la lee usa el original (§6.6).
//!
//! Guarda en cada región por qué se conservó algo que parecía limpiable, y lo retira de
//! las que ya no lo cumplen:
//!
//! * `ProtectedArtOverlap`, si una zona protegida tapa texto del globo.
//! * `MissingTextMask`, si su máscara de texto está vacía.
//! * `MissingBubbleMask`, si su máscara de globo no contiene el texto.
//!
//! Ninguna huella ni revisión lee esas incidencias. Cómo se muestran está en `issues.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::NormalizedImage;
use musubi_domain::stages::vision::{InpaintInput, Inpainter};
use musubi_domain::{
    AssetRole, Issue, MaskBitmap, MaskExtent, OwnedImage, PageContent, PageId, PixelFormat,
    PixelSize, Rect, RegionId, StageKind, TextRegion, UnitScope,
};
use musubi_ingest::encode_png;
use musubi_store::{ChapterWriter, PublishedAsset, StoreError};
use musubi_vision::{
    AuthorizedArea, ProtectedZone, TextInBubble, authorized_area, compose, text_in_bubble,
};

use crate::region_input::{read_mask, stage_error};
use crate::stages::{ProducedAsset, StageDriver, StageError, StageInput, StageOutcome};

/// Lo que hace `clean` con una región (§6.4). Se protege toda la que no se puede limpiar,
/// también una `Ignore`. Una que borró el editor ya no está en la página y no se protege.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cleaning {
    Clean,
    /// Se protege lo que marca su máscara de texto, que es fiable. Si está vacía, su caja.
    ProtectMask,
    ProtectBox,
}

impl Cleaning {
    pub(crate) const fn tag(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::ProtectMask => "protect-mask",
            Self::ProtectBox => "protect-box",
        }
    }
}

/// Las incidencias que guarda esta etapa.
const ISSUES: [Issue; 3] = [
    Issue::MissingTextMask,
    Issue::MissingBubbleMask,
    Issue::ProtectedArtOverlap,
];

/// Ejecutor de `clean` con cualquier relleno.
///
/// Ninguna función de [`crate::Orchestrator`] lo registra: los rellenos de verdad son de
/// S4.3. Rechaza una página con parches del editor, que aplica S4.4: sin ellos, el arte
/// los perdería en silencio.
///
/// Si falla el relleno de una región, falla la unidad y no se publica ningún arte.
///
/// **Cancelación.** Se comprueba antes de cada lectura, antes y después de cada relleno y
/// antes de codificar el arte. Una llamada en curso no se interrumpe, pero su resultado
/// se descarta.
pub struct CleanStage {
    inpainter: Arc<dyn Inpainter>,
}

impl CleanStage {
    pub fn new(inpainter: Arc<dyn Inpainter>) -> Self {
        Self { inpainter }
    }

    fn page(&self, input: &StageInput<'_>, page_id: PageId) -> Result<CleanPage, StageError> {
        let pages = &input.chapter.pages;
        let page = pages.iter().find(|page| page.page.id() == page_id);
        let page = page.ok_or(StageError::Rejected)?;
        let patches = &input.chapter.patches;
        if patches.iter().any(|patch| patch.page_id == page_id) {
            tracing::debug!("la página tiene parches y todavía no se aplican");
            return Err(StageError::Rejected);
        }
        let mut cleaned = CleanPage {
            page_id,
            art: None,
            issues: BTreeMap::new(),
        };
        let mut plans = input.cleaning.iter();
        if !plans.any(|(_, plan)| *plan == Cleaning::Clean) {
            return Ok(cleaned);
        }

        // Antes de reservar nada: el tamaño que declara la página solo es de fiar si es el
        // de su imagen.
        let image = input.page_image(page_id)?;
        let size = image.size();
        let regions = PageRegions::read(input, page, size)?;
        cleaned.issues = regions.issues;
        let boxes = regions.boxes.iter().map(|bbox| ProtectedZone::Box(*bbox));
        let mask = regions.mask.iter().map(ProtectedZone::Mask);
        let zones: Vec<_> = boxes.chain(mask).collect();
        let mut art: Option<OwnedImage> = None;
        for region in regions.cleaned {
            let found = {
                let [text, bubble] = masks(input, region, size)?;
                authorized_area(page.page.dimensions(), &text, &bubble, &zones)
                    .map_err(stage_error)?
            };
            let area = match found {
                AuthorizedArea::Whole(area) => Some(area),
                AuthorizedArea::Overlap(area) => {
                    let issue = Issue::ProtectedArtOverlap;
                    cleaned.issues.insert(region.id(), issue);
                    area
                }
                // Ya se comprobó que tiene texto en el globo. Conservarla ahora sería
                // tarde: las anteriores no la habrían protegido.
                AuthorizedArea::NoText | AuthorizedArea::TextOutsideBubble => {
                    return Err(StageError::Rejected);
                }
            };
            let Some(area) = area else {
                continue;
            };
            input.check_cancelled()?;
            let filled = self
                .inpainter
                .inpaint(&InpaintInput {
                    page_id,
                    image: image.view(),
                    authorized: &area,
                })
                .map_err(stage_error)?;
            input.check_cancelled()?;
            let art = art.get_or_insert_with(|| OwnedImage::clone(&image));
            compose(art, &area, &filled).map_err(stage_error)?;
        }
        drop(image);
        input.check_cancelled()?;
        cleaned.art = art.map(encode).transpose()?;
        Ok(cleaned)
    }
}

impl StageDriver for CleanStage {
    fn stage(&self) -> StageKind {
        StageKind::Clean
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        match &input.unit.scope {
            UnitScope::Page(page) => Ok(Box::new(self.page(input, *page)?)),
            _ => Err(StageError::Rejected),
        }
    }
}

/// Qué se hace con cada región de la página una vez leídas sus máscaras.
struct PageRegions<'a> {
    /// Las que se limpian: tienen texto en su globo.
    cleaned: Vec<&'a TextRegion>,
    /// Lo que ninguna puede tocar. Las máscaras van juntas en una del tamaño de la página:
    /// así ocupan lo mismo sean las que sean.
    boxes: Vec<Rect>,
    mask: Option<MaskBitmap>,
    /// Por qué se conserva cada una que el plan limpiaba.
    issues: BTreeMap<RegionId, Issue>,
}

impl<'a> PageRegions<'a> {
    /// Se decide antes de limpiar nada: una que al final se conserva también tiene que
    /// estar protegida de las demás, en cualquier orden. Las máscaras de las que se limpian
    /// se leen otra vez después, para no retenerlas.
    fn read(
        input: &StageInput<'a>,
        page: &'a PageContent,
        size: PixelSize,
    ) -> Result<Self, StageError> {
        let plans: BTreeMap<RegionId, Cleaning> = input.cleaning.iter().copied().collect();
        let mut cleaned = Vec::new();
        let mut issues = BTreeMap::new();
        let mut boxes = Vec::new();
        let mut bits = Vec::new();
        let (width, height) = (size.width() as usize, size.height() as usize);
        for region in &page.regions {
            // Una sin decisión es un error interno: no se protegería.
            let plan = plans.get(&region.id()).ok_or(StageError::Rejected)?;
            let mask = match plan {
                Cleaning::Clean => {
                    let [text, bubble] = masks(input, region, size)?;
                    let issue = match text_in_bubble(size, &text, &bubble).map_err(stage_error)? {
                        TextInBubble::Inside => {
                            cleaned.push(region);
                            continue;
                        }
                        TextInBubble::NoText => Issue::MissingTextMask,
                        TextInBubble::Outside => Issue::MissingBubbleMask,
                    };
                    issues.insert(region.id(), issue);
                    Some(text)
                }
                Cleaning::ProtectMask => read_mask(input, region.text_mask(), size)?,
                Cleaning::ProtectBox => None,
            };
            match mask.filter(|mask| mask.bits().contains(&true)) {
                Some(mask) => {
                    bits.resize(width * height, false);
                    add(&mut bits, width, &mask);
                }
                None => boxes.push(region.geometry().value().bbox()),
            }
        }
        let mask = (!bits.is_empty())
            .then(|| MaskBitmap::new(MaskExtent::FullPage, size, bits))
            .transpose()
            .map_err(|_| StageError::Rejected)?;
        Ok(Self {
            cleaned,
            boxes,
            mask,
            issues,
        })
    }
}

/// Las máscaras de texto y de globo de una región que se limpia.
fn masks(
    input: &StageInput<'_>,
    region: &TextRegion,
    page: PixelSize,
) -> Result<[MaskBitmap; 2], StageError> {
    let text = read_mask(input, region.text_mask(), page)?;
    let bubble = read_mask(input, region.bubble_mask(), page)?;
    match (text, bubble) {
        (Some(text), Some(bubble)) => Ok([text, bubble]),
        _ => Err(StageError::Rejected),
    }
}

/// Añade los píxeles de una máscara a los de la página, que tiene `width` de ancho.
fn add(page: &mut [bool], width: usize, mask: &MaskBitmap) {
    let (left, top) = match mask.extent() {
        MaskExtent::FullPage => (0, 0),
        MaskExtent::Crop(rect) => (rect.origin().x as usize, rect.origin().y as usize),
    };
    let rows = mask.bits().chunks_exact(mask.size().width() as usize);
    for (row, y) in rows.zip(top..) {
        let start = y * width + left;
        for (cell, &set) in page[start..start + row.len()].iter_mut().zip(row) {
            *cell |= set;
        }
    }
}

/// PNG del arte, en gris o RGB como la página y sin metadatos. Los mismos píxeles dan
/// siempre los mismos bytes.
fn encode(art: OwnedImage) -> Result<Vec<u8>, StageError> {
    let (size, format) = (art.size(), art.format());
    let image = match format {
        PixelFormat::Gray8 => NormalizedImage::gray8(size, art.into_data()),
        PixelFormat::Rgb8 => NormalizedImage::rgb8(size, art.into_data()),
        PixelFormat::Rgba8 => return Err(StageError::Rejected),
    };
    let image = image.map_err(|_| StageError::Adapter(AdapterFailure::Other))?;
    encode_png(&image).map_err(StageError::Adapter)
}

/// Resultado de la unidad de una página.
struct CleanPage {
    page_id: PageId,
    /// PNG del arte. `None` si no hay nada que limpiar.
    art: Option<Vec<u8>>,
    /// Por qué se conservó, entera o en parte, una región que se limpia.
    issues: BTreeMap<RegionId, Issue>,
}

impl StageOutcome for CleanPage {
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        let art = self.art.iter().map(|png| ProducedAsset {
            page_id: self.page_id,
            role: AssetRole::CleanArt,
            bytes: png.clone(),
        });
        art.collect()
    }

    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        let Some(page) = writer.page_content(self.page_id)? else {
            return Ok(());
        };
        for region in &page.regions {
            let mut issues: BTreeSet<Issue> = region.issues().clone();
            issues.retain(|issue| !ISSUES.contains(issue));
            issues.extend(self.issues.get(&region.id()));
            if issues != *region.issues() {
                writer.update_region(region.id(), |region| {
                    *region.issues_mut() = issues;
                    Ok(())
                })?;
            }
        }
        Ok(())
    }
}
