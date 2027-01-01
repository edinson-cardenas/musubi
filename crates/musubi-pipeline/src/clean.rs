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
//! Si falla el relleno de una región, conserva sus píxeles y también queda protegida de
//! las demás, se rellenaran antes o después. La página se publica sin ella.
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
//! * `InpaintFailed`, si falló su relleno.
//!
//! Ninguna huella ni revisión lee esas incidencias. Cómo se muestran está en `issues.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::NormalizedImage;
use musubi_domain::stages::vision::{InpaintInput, InpaintOutput, Inpainter, VisionError};
use musubi_domain::{
    AssetRole, Issue, MaskBitmap, MaskExtent, OwnedImage, PageContent, PageDimensions, PageId,
    PixelFormat, PixelPoint, PixelSize, Rect, RegionId, StageKind, TextRegion, UnitScope,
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
const ISSUES: [Issue; 4] = [
    Issue::MissingTextMask,
    Issue::MissingBubbleMask,
    Issue::ProtectedArtOverlap,
    Issue::InpaintFailed,
];

/// Ejecutor de `clean` con cualquier relleno.
///
/// El real se registra con [`crate::Orchestrator::register_models`]. Rechaza una página
/// con parches del editor, que aplica S4.4: sin ellos, el arte los perdería en silencio.
///
/// Sin el modelo que necesita alguna región no se publica ningún arte de la página. Con
/// cualquier otro fallo del relleno se publica sin esa región.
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
            issues: BTreeSet::new(),
        };
        let mut plans = input.cleaning.iter();
        if !plans.any(|(_, plan)| *plan == Cleaning::Clean) {
            return Ok(cleaned);
        }

        // Antes de reservar nada: el tamaño que declara la página solo es de fiar si es el
        // de su imagen.
        let image = input.page_image(page_id)?;
        let regions = PageRegions::read(input, page, image.size())?;
        cleaned.issues.clone_from(&regions.issues);
        let mut art = OwnedImage::clone(&image);
        let mut has_art = false;
        let mut failed = BTreeSet::new();
        for region in &regions.cleaned {
            let [text, bubble] = masks(input, region, image.size())?;
            let (area, has_overlap) = regions.area(&text, &bubble, None)?;
            if has_overlap {
                let issue = Issue::ProtectedArtOverlap;
                cleaned.issues.insert((region.id(), issue));
            }
            drop(text);
            let Some(area) = area else {
                continue;
            };
            input.check_cancelled()?;
            let filled = self.inpainter.inpaint(&InpaintInput {
                page_id,
                image: image.view(),
                authorized: &area,
                bubble: Some(&bubble),
                text: &regions.text,
            });
            input.check_cancelled()?;
            match filled.and_then(|filled| compose(&mut art, &area, &filled)) {
                Ok(()) => has_art = true,
                Err(VisionError::ModelUnavailable) => return Err(StageError::ModelUnavailable),
                Err(error) => {
                    tracing::warn!(region = %region.id(), %error, "falló el relleno de una región");
                    cleaned.issues.insert((region.id(), Issue::InpaintFailed));
                    failed.insert(region.id());
                }
            }
        }
        if has_art && !failed.is_empty() {
            let (is_left, overlaps) = regions.restore(input, &failed, &image, &mut art)?;
            has_art = is_left;
            cleaned.issues.extend(overlaps);
        }
        drop(image);
        input.check_cancelled()?;
        cleaned.art = has_art.then(|| encode(art)).transpose()?;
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
    page: PageDimensions,
    /// Las que se limpian: tienen texto en su globo.
    cleaned: Vec<&'a TextRegion>,
    /// Lo que ninguna puede tocar. Las máscaras van juntas en una del tamaño de la página:
    /// así ocupan lo mismo sean las que sean.
    boxes: Vec<Rect>,
    mask: Option<MaskBitmap>,
    /// Las letras de todas las regiones, también las de una máscara poco fiable.
    text: MaskBitmap,
    /// Por qué se conserva cada una que el plan limpiaba.
    issues: BTreeSet<(RegionId, Issue)>,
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
        let mut issues = BTreeSet::new();
        let mut boxes = Vec::new();
        let (mut protected, mut letters) = (PageMask::new(size), PageMask::new(size));
        for region in &page.regions {
            // Una sin decisión es un error interno: no se protegería.
            let plan = plans.get(&region.id()).ok_or(StageError::Rejected)?;
            let text = if *plan == Cleaning::Clean {
                let [text, bubble] = masks(input, region, size)?;
                letters.add(&text);
                let issue = match text_in_bubble(size, &text, &bubble).map_err(stage_error)? {
                    TextInBubble::Inside => {
                        cleaned.push(region);
                        continue;
                    }
                    TextInBubble::NoText => Issue::MissingTextMask,
                    TextInBubble::Outside => Issue::MissingBubbleMask,
                };
                issues.insert((region.id(), issue));
                Some(text)
            } else {
                let text = read_mask(input, region.text_mask(), size)?;
                if let Some(text) = &text {
                    letters.add(text);
                }
                text.filter(|_| *plan == Cleaning::ProtectMask)
            };
            match text.filter(|mask| mask.bits().contains(&true)) {
                Some(mask) => protected.add(&mask),
                None => boxes.push(region.geometry().value().bbox()),
            }
        }
        Ok(Self {
            page: page.page.dimensions(),
            cleaned,
            boxes,
            mask: protected.finish()?,
            text: letters.finish()?.ok_or(StageError::Rejected)?,
            issues,
        })
    }

    /// Área de una que se limpia, si queda algo fuera de las zonas protegidas y de `kept`,
    /// y si esas zonas tapan texto de su globo.
    fn area(
        &self,
        text: &MaskBitmap,
        bubble: &MaskBitmap,
        kept: Option<&MaskBitmap>,
    ) -> Result<(Option<MaskBitmap>, bool), StageError> {
        let boxes = self.boxes.iter().map(|bbox| ProtectedZone::Box(*bbox));
        let masks = self.mask.iter().chain(kept).map(ProtectedZone::Mask);
        let zones: Vec<_> = boxes.chain(masks).collect();
        match authorized_area(self.page, text, bubble, &zones).map_err(stage_error)? {
            AuthorizedArea::Whole(area) => Ok((Some(area), false)),
            AuthorizedArea::Overlap(area) => Ok((area, true)),
            // Ya se comprobó que tiene texto en el globo. Conservarla ahora sería tarde:
            // las anteriores no la habrían protegido.
            AuthorizedArea::NoText | AuthorizedArea::TextOutsideBubble => Err(StageError::Rejected),
        }
    }

    /// Protege de las demás las regiones cuyo relleno falló. Devuelve al arte los píxeles de
    /// su texto dilatado, que es lo que perdería el área de cada una si se hubiera sabido
    /// antes: así no hay que guardar todos los rellenos hasta el final. Devuelve si queda
    /// algo limpio y las que se quedan con texto sin limpiar.
    ///
    /// Trabaja con la página entera: que falle un relleno es raro.
    fn restore(
        &self,
        input: &StageInput<'_>,
        failed: &BTreeSet<RegionId>,
        original: &OwnedImage,
        art: &mut OwnedImage,
    ) -> Result<(bool, Vec<(RegionId, Issue)>), StageError> {
        let size = original.size();
        let mut kept = PageMask::new(size);
        let (lost, filled): (Vec<&TextRegion>, Vec<_>) = self
            .cleaned
            .iter()
            .partition(|region| failed.contains(&region.id()));
        for region in lost {
            let [text, _] = masks(input, region, size)?;
            kept.add(&text);
        }
        let Some(kept) = kept.finish()? else {
            return Ok((true, Vec::new()));
        };
        let (mut is_left, mut overlaps) = (false, Vec::new());
        for region in filled {
            let [text, bubble] = masks(input, region, size)?;
            let (area, has_overlap) = self.area(&text, &bubble, Some(&kept))?;
            is_left |= area.is_some();
            if has_overlap {
                overlaps.push((region.id(), Issue::ProtectedArtOverlap));
            }
        }
        let everywhere = vec![true; size.pixel_count() as usize];
        let everywhere = page_mask(size, everywhere)?;
        let area = authorized_area(self.page, &kept, &everywhere, &[]).map_err(stage_error)?;
        if let AuthorizedArea::Whole(area) = area {
            let original = InpaintOutput {
                origin: PixelPoint { x: 0, y: 0 },
                pixels: original.clone(),
            };
            compose(art, &area, &original).map_err(stage_error)?;
        }
        Ok((is_left, overlaps))
    }
}

/// Junta varias máscaras en una del tamaño de la página. No reserva nada hasta la primera.
struct PageMask {
    size: PixelSize,
    bits: Vec<bool>,
}

impl PageMask {
    const fn new(size: PixelSize) -> Self {
        Self {
            size,
            bits: Vec::new(),
        }
    }

    fn add(&mut self, mask: &MaskBitmap) {
        let width = self.size.width() as usize;
        self.bits.resize(width * self.size.height() as usize, false);
        let (left, top) = match mask.extent() {
            MaskExtent::FullPage => (0, 0),
            MaskExtent::Crop(rect) => (rect.origin().x as usize, rect.origin().y as usize),
        };
        let rows = mask.bits().chunks_exact(mask.size().width() as usize);
        for (row, y) in rows.zip(top..) {
            let start = y * width + left;
            for (cell, &set) in self.bits[start..start + row.len()].iter_mut().zip(row) {
                *cell |= set;
            }
        }
    }

    /// `None` si no se añadió ninguna.
    fn finish(self) -> Result<Option<MaskBitmap>, StageError> {
        let Self { size, bits } = self;
        (!bits.is_empty())
            .then(|| page_mask(size, bits))
            .transpose()
    }
}

fn page_mask(size: PixelSize, bits: Vec<bool>) -> Result<MaskBitmap, StageError> {
    MaskBitmap::new(MaskExtent::FullPage, size, bits).map_err(|_| StageError::Rejected)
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
    issues: BTreeSet<(RegionId, Issue)>,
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
            let found = self.issues.iter().filter(|(id, _)| *id == region.id());
            issues.extend(found.map(|(_, issue)| *issue));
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
