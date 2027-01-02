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
//! Al final aplica los parches del editor, en el orden de sus comandos (§4.4). Pueden
//! cambiar cualquier parte de la página salvo las onomatopeyas, los textos sueltos, el
//! texto de fondo, las regiones `Ignore` y las que podrían ser de esos tipos. Una región
//! que se conserva por otro motivo no los limita. Uno de otra imagen no se aplica: espera
//! a que el editor lo revise ([`crate::QueueTarget::Patch`]).
//!
//! Publica el arte si alguna región tiene área o los parches cambian algún píxel. Si no, la
//! unidad queda vigente sin recurso, y quien la lee usa el original (§6.6).
//!
//! Guarda en cada región por qué se conservó algo que parecía limpiable, y lo retira de
//! las que ya no lo cumplen:
//!
//! * `ProtectedArtOverlap`, si una zona protegida tapa texto del globo.
//! * `MissingTextMask`, si su máscara de texto está vacía.
//! * `MissingBubbleMask`, si su máscara de globo no contiene el texto.
//! * `InpaintFailed`, si falló su relleno, salvo que lo que se ve en todo su texto sea lo
//!   que pintó el editor.
//!
//! Ninguna huella ni revisión lee esas incidencias. Cómo se muestran está en `issues.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::NormalizedImage;
use musubi_domain::stages::vision::{
    InpaintInput, InpaintOutput, Inpainter, InvalidVisionInput, VisionError,
};
use musubi_domain::{
    AssetRef, AssetRole, ChapterContent, CleanPatch, Issue, MaskBitmap, MaskExtent, OwnedImage,
    Page, PageContent, PageDimensions, PageId, PatchAction, PatchApplicability, PixelFormat,
    PixelPoint, PixelRect, PixelSize, Rect, RegionId, StageKind, TextRegion, UnitScope,
};
use musubi_ingest::encode_png;
use musubi_store::{ChapterWriter, PublishedAsset, StoreError};
use musubi_vision::{
    AuthorizedArea, ProtectedZone, TextInBubble, authorized_area, compose, crop, patch_area,
    restore, text_in_bubble,
};

use crate::error::PatchFailure;
use crate::images::decode_png;
use crate::page_image::{MAX_PNG_BYTES, check_header};
use crate::region_input::{read_mask, read_mask_ref, stage_error};
use crate::stages::{ProducedAsset, StageDriver, StageError, StageInput, StageOutcome};

/// Lo que hace `clean` con una región (§6.4). Se protege toda la que no se puede limpiar,
/// también una `Ignore`. Una que borró el editor ya no está en la página y no se protege.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cleaning {
    Clean,
    Protect {
        /// Se protege lo que marca su máscara de texto, que es fiable. Si está vacía, o no
        /// lo es, su caja.
        by_mask: bool,
        /// También se protege de los parches del editor.
        from_patches: bool,
    },
}

impl Cleaning {
    pub(crate) const fn tag(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Protect { by_mask: true, .. } => "protect-mask",
            Self::Protect { by_mask: false, .. } => "protect-box",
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
/// El real se registra con [`crate::Orchestrator::register_models`].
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
        let patches = applicable_patches(input.chapter, &page.page);
        let mut cleaned = CleanPage {
            page_id,
            art: None,
            issues: BTreeSet::new(),
        };
        let mut plans = input.cleaning.iter();
        if patches.is_empty() && !plans.any(|(_, plan)| *plan == Cleaning::Clean) {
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
        if !patches.is_empty() {
            let covered = regions.patch(input, &patches, &failed, &image, &mut art)?;
            for region in covered {
                cleaned.issues.remove(&(region, Issue::InpaintFailed));
            }
            // Un parche puede no cambiar nada o devolver todo lo que se limpió.
            has_art = art != *image;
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

/// Parches de la página que se pueden aplicar, en el orden de sus comandos (§4.4).
fn applicable_patches<'a>(chapter: &'a ChapterContent, page: &Page) -> Vec<&'a CleanPatch> {
    let source = page.source().fingerprint;
    chapter
        .patches
        .iter()
        .filter(|patch| patch.page_id == page.id())
        .filter(|patch| patch.applicability(source) == PatchApplicability::Apply)
        .collect()
}

/// Píxeles que pinta un parche, del tamaño de lo que cubre su máscara.
pub(crate) fn read_paint(
    input: &StageInput<'_>,
    asset: &AssetRef,
    extent: MaskExtent,
    page: PixelSize,
) -> Result<OwnedImage, StageError> {
    let size = extent.pixel_size(page);
    let png = input.asset(asset, MAX_PNG_BYTES)?;
    let paint = check_header(&png, size)
        .map_err(Into::into)
        .and_then(|()| decode_png(&png, size));
    paint.map_err(|error| {
        tracing::debug!(%error, "no se puede usar la pintura de un parche");
        StageError::UnreadableAsset
    })
}

/// Zona que marcó el editor, ya rellena.
pub(crate) struct FilledZone {
    /// Lo que no está protegido, recortado a lo que ocupa.
    pub(crate) area: MaskBitmap,
    /// Los píxeles del recorte de `area`.
    pub(crate) paint: OwnedImage,
    pub(crate) is_clipped: bool,
}

/// Rellena una zona de la página con las reglas de la limpieza (§6.4), fuera de todo globo.
///
/// Parte del original con los parches que ya tiene la página, no del arte limpio: así no
/// depende de que esté vigente. Lo que queda de las letras no importa, porque el relleno
/// no mira las de ninguna región con máscara.
pub(crate) fn fill_zone(
    input: &StageInput<'_>,
    page: &PageContent,
    inpainter: &dyn Inpainter,
    zone: &MaskBitmap,
) -> Result<FilledZone, PatchFailure> {
    let page_id = page.page.id();
    let image = input.page_image(page_id)?;
    let regions = PageRegions::read(input, page, image.size())?;
    // Las demás máscaras ya se leyeron con el tamaño de la página.
    let found = patch_area(regions.page, zone, &regions.patch_zones())
        .map_err(|_| PatchFailure::InvalidMask)?;
    let area = found.area.ok_or(if found.is_clipped {
        PatchFailure::ProtectedZone
    } else {
        PatchFailure::EmptyZone
    })?;
    let MaskExtent::Crop(rect) = area.extent() else {
        return Err(StageError::Rejected.into());
    };
    let mut art = OwnedImage::clone(&image);
    let patches = applicable_patches(input.chapter, &page.page);
    regions.patch(input, &patches, &BTreeSet::new(), &image, &mut art)?;
    drop(image);
    input.check_cancelled()?;
    let filled = inpainter.inpaint(&InpaintInput {
        page_id,
        image: art.view(),
        authorized: &area,
        bubble: None,
        text: &regions.text,
    });
    input.check_cancelled()?;
    let filled = filled.map_err(|error| match error {
        VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge) => PatchFailure::ZoneTooLarge,
        other => stage_error(other).into(),
    })?;
    compose(&mut art, &area, &filled).map_err(stage_error)?;
    let paint = crop(&art, rect).ok_or(StageError::Rejected)?;
    Ok(FilledZone {
        area,
        paint,
        is_clipped: found.is_clipped,
    })
}

/// Zonas que no se pueden tocar. Las máscaras van juntas en una del tamaño de la página:
/// así ocupan lo mismo sean las que sean.
struct Protection {
    boxes: Vec<Rect>,
    mask: Option<MaskBitmap>,
}

impl Protection {
    fn zones(&self) -> impl Iterator<Item = ProtectedZone<'_>> {
        let boxes = self.boxes.iter().map(|bbox| ProtectedZone::Box(*bbox));
        boxes.chain(self.mask.iter().map(ProtectedZone::Mask))
    }
}

/// Qué se hace con cada región de la página una vez leídas sus máscaras.
struct PageRegions<'a> {
    page: PageDimensions,
    /// Las que se limpian: tienen texto en su globo.
    cleaned: Vec<&'a TextRegion>,
    /// Lo que ninguna puede tocar.
    protected: Protection,
    /// Lo que tampoco puede tocar un parche.
    protected_from_patches: Protection,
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
        let mut letters = PageMask::new(size);
        // Lo que se protege de la limpieza y, aparte, lo que también de los parches.
        let mut zones = [(); 2].map(|()| (Vec::new(), PageMask::new(size)));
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
                text.filter(|_| matches!(plan, Cleaning::Protect { by_mask: true, .. }))
            };
            let text = text.filter(|mask| mask.bits().contains(&true));
            let from_patches = matches!(
                plan,
                Cleaning::Protect {
                    from_patches: true,
                    ..
                }
            );
            let count = if from_patches { 2 } else { 1 };
            for (boxes, masks) in &mut zones[..count] {
                match &text {
                    Some(mask) => masks.add(mask),
                    None => boxes.push(region.geometry().value().bbox()),
                }
            }
        }
        let [protected, protected_from_patches] = zones.map(|(boxes, masks)| {
            let mask = masks.finish()?;
            Ok::<_, StageError>(Protection { boxes, mask })
        });
        Ok(Self {
            page: page.page.dimensions(),
            cleaned,
            protected: protected?,
            protected_from_patches: protected_from_patches?,
            text: letters.finish()?.map_or_else(|| no_pixels(size), Ok)?,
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
        let kept = kept.map(ProtectedZone::Mask);
        let zones: Vec<_> = self.protected.zones().chain(kept).collect();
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
            restore(art, &area, original).map_err(stage_error)?;
        }
        Ok((is_left, overlaps))
    }

    fn patch_zones(&self) -> Vec<ProtectedZone<'_>> {
        self.protected_from_patches.zones().collect()
    }

    /// Aplica los parches en su orden. Devuelve las regiones de `failed` en las que ya no se
    /// ve el texto: lo último que hay en cada píxel del que está en su globo es pintura.
    fn patch(
        &self,
        input: &StageInput<'_>,
        patches: &[&CleanPatch],
        failed: &BTreeSet<RegionId>,
        original: &OwnedImage,
        art: &mut OwnedImage,
    ) -> Result<Vec<RegionId>, StageError> {
        let size = original.size();
        let zones = self.patch_zones();
        let mut painted = PageMask::new(size);
        for patch in patches {
            let mask = read_mask_ref(input, &patch.mask, size)?;
            let found = patch_area(self.page, &mask, &zones).map_err(stage_error)?;
            let Some(area) = found.area else {
                continue;
            };
            match &patch.action {
                PatchAction::Restore => restore(art, &area, original),
                PatchAction::Paint(asset) => {
                    let extent = patch.mask.extent;
                    let paint = InpaintOutput {
                        origin: origin(extent),
                        pixels: read_paint(input, asset, extent, size)?,
                    };
                    compose(art, &area, &paint)
                }
            }
            .map_err(stage_error)?;
            if !failed.is_empty() {
                painted.write(&area, matches!(patch.action, PatchAction::Paint(_)));
            }
        }
        let Some(painted) = painted.finish()? else {
            return Ok(Vec::new());
        };
        let mut covered = Vec::new();
        let mut lost = self.cleaned.iter();
        while let Some(region) = lost.find(|region| failed.contains(&region.id())) {
            let [text, bubble] = masks(input, region, size)?;
            let mut letters = points(&text).filter(|point| bubble.is_set_at_page(*point));
            if letters.all(|point| painted.is_set_at_page(point)) {
                covered.push(region.id());
            }
        }
        Ok(covered)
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
        self.write(mask, true);
    }

    /// Pone `value` en los píxeles que marca la máscara.
    fn write(&mut self, mask: &MaskBitmap, value: bool) {
        let width = self.size.width() as usize;
        self.bits.resize(width * self.size.height() as usize, false);
        let PixelPoint { x, y } = origin(mask.extent());
        let (left, top) = (x as usize, y as usize);
        let rows = mask.bits().chunks_exact(mask.size().width() as usize);
        for (row, y) in rows.zip(top..) {
            let start = y * width + left;
            for (cell, &set) in self.bits[start..start + row.len()].iter_mut().zip(row) {
                if set {
                    *cell = value;
                }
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

/// Máscara que no marca nada, sin ocupar la página.
fn no_pixels(page: PixelSize) -> Result<MaskBitmap, StageError> {
    let corner = PixelSize::new(1, 1)
        .and_then(|size| PixelRect::new(PixelPoint { x: 0, y: 0 }, size))
        .map_err(|_| StageError::Rejected)?;
    MaskBitmap::new(MaskExtent::Crop(corner), page, vec![false]).map_err(|_| StageError::Rejected)
}

fn origin(extent: MaskExtent) -> PixelPoint {
    match extent {
        MaskExtent::FullPage => PixelPoint { x: 0, y: 0 },
        MaskExtent::Crop(rect) => rect.origin(),
    }
}

/// Píxeles de la página que marca una máscara.
fn points(mask: &MaskBitmap) -> impl Iterator<Item = PixelPoint> {
    let (corner, width) = (origin(mask.extent()), mask.size().width());
    let marked = (0_u32..).zip(mask.bits()).filter(|(_, set)| **set);
    marked.map(move |(index, _)| PixelPoint {
        x: corner.x + index % width,
        y: corner.y + index / width,
    })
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
pub(crate) fn encode(art: OwnedImage) -> Result<Vec<u8>, StageError> {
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
