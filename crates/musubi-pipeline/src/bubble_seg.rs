//! Etapa `bubble_seg` (§5, §6.4): máscara del interior del globo de cada región.
//!
//! Lee la imagen, la caja efectiva, la máscara de texto vigente, las cajas de las
//! demás regiones y los globos que encontró `detect`. Una región sin máscara de
//! globo apta que habría que limpiar tiene la incidencia `MissingBubbleMask`, que
//! no se guarda: se calcula al leer (`issues.rs`).

use std::sync::Arc;

use musubi_domain::stages::vision::{BubbleSegmentInput, BubbleSegmenter};
use musubi_domain::{
    AssetRole, MaskBitmap, PageContent, PixelSize, Rect, RegionId, StageKind, TextRegion, UnitScope,
};

use crate::detections::{MAX_DETECTIONS_BYTES, PageDetections};
use crate::fingerprint::{skips_bubble_mask, text_boxes};
use crate::mask::{MAX_MASK_BYTES, decode_mask};
use crate::region_mask::{MaskField, RegionMask, region_of, stage_error};
use crate::stages::{StageDriver, StageError, StageInput, StageOutcome};

/// Parte de la caja de la región que debe quedar dentro de un globo detectado
/// para que la contenga.
const MIN_CONTAINED: f64 = 0.5;

/// Ejecutor de `bubble_seg` con cualquier segmentador.
///
/// El real se registra con [`crate::Orchestrator::register_bubble_segmenter`].
///
/// **Cancelación.** Se comprueba antes de cada lectura y antes y después de
/// llamar al segmentador. Una llamada en curso no se interrumpe, pero su
/// resultado se descarta.
pub struct BubbleSegStage {
    segmenter: Arc<dyn BubbleSegmenter>,
}

impl BubbleSegStage {
    pub fn new(segmenter: Arc<dyn BubbleSegmenter>) -> Self {
        Self { segmenter }
    }

    fn bubble_mask(
        &self,
        input: &StageInput<'_>,
        region_id: RegionId,
    ) -> Result<RegionMask, StageError> {
        let (page, region) = region_of(input, region_id)?;
        if skips_bubble_mask(region) {
            return Ok(RegionMask::skipped(region_id, MaskField::Bubble));
        }
        let page_id = page.page.id();
        let image = input.page_image(page_id)?;
        let region_bbox = region.geometry().value().bbox();
        let container = container(input, page, region_bbox)?;
        let text_mask = text_mask(input, region, image.size())?;
        let others: Vec<Rect> = text_boxes(page)
            .filter(|(other, _)| *other != region_id)
            .map(|(_, bbox)| bbox)
            .collect();
        input.check_cancelled()?;
        let found = self
            .segmenter
            .segment(&BubbleSegmentInput {
                page_id,
                region_id,
                image: image.view(),
                region_bbox,
                container,
                text_mask: text_mask.as_ref(),
                other_text_boxes: &others,
            })
            .map_err(stage_error)?;
        input.check_cancelled()?;
        RegionMask::new(region, MaskField::Bubble, found.as_ref(), image.size())
    }
}

impl StageDriver for BubbleSegStage {
    fn stage(&self) -> StageKind {
        StageKind::BubbleSeg
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        match &input.unit.scope {
            UnitScope::Region(region) => Ok(Box::new(self.bubble_mask(input, *region)?)),
            _ => Err(StageError::Rejected),
        }
    }
}

/// Globo detectado que contiene la región. No lo hay si la página no tiene una
/// detección vigente, como puede ocurrir con una región que añadió el editor.
fn container(
    input: &StageInput<'_>,
    page: &PageContent,
    region: Rect,
) -> Result<Option<Rect>, StageError> {
    let stored = input
        .dependencies
        .iter()
        .filter(|dependency| dependency.current)
        .flat_map(|dependency| &dependency.outputs)
        .find(|output| output.role == AssetRole::Detections);
    let Some(stored) = stored else {
        return Ok(None);
    };
    let bytes = input.asset(stored, MAX_DETECTIONS_BYTES)?;
    let found = PageDetections::decode(&bytes, page.page.dimensions().work()).map_err(|error| {
        tracing::debug!(%error, "no se pueden usar las detecciones de la página");
        StageError::UnreadableAsset
    })?;
    Ok(best_container(region, found.bubbles()))
}

/// El globo que más parte de la caja cubre, si llega a [`MIN_CONTAINED`]. Entre
/// los que cubren lo mismo, el menor, que es el más ajustado. Si también tienen
/// la misma área, el primero, y [`PageDetections`] los da en un orden fijo.
fn best_container(region: Rect, bubbles: impl Iterator<Item = Rect>) -> Option<Rect> {
    let covered = |bubble: Rect| bubble.intersection_area(region);
    bubbles
        .filter(|bubble| covered(*bubble) >= MIN_CONTAINED * region.area())
        .min_by(|a, b| {
            covered(*b)
                .total_cmp(&covered(*a))
                .then_with(|| a.area().total_cmp(&b.area()))
        })
}

/// Máscara de texto vigente, la que propuso `detect` o la del editor.
fn text_mask(
    input: &StageInput<'_>,
    region: &TextRegion,
    page: PixelSize,
) -> Result<Option<MaskBitmap>, StageError> {
    let Some(mask) = region.text_mask().value() else {
        return Ok(None);
    };
    let png = input.asset(&mask.asset, MAX_MASK_BYTES)?;
    match decode_mask(&png, mask.extent, page) {
        Some(mask) => Ok(Some(mask)),
        None => {
            tracing::debug!("la máscara de texto no es un PNG de 1 bit de su tamaño");
            Err(StageError::UnreadableAsset)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect::new(x, y, width, height).unwrap()
    }

    #[test]
    fn the_container_is_the_tightest_bubble_that_covers_the_most() {
        let region = rect(20.0, 20.0, 40.0, 20.0);
        let page = rect(0.0, 0.0, 200.0, 300.0);
        let tight = rect(15.0, 15.0, 50.0, 30.0);
        // La misma área que el anterior, y también lo contiene.
        let same_area = rect(15.0, 10.0, 50.0, 30.0);
        let half = rect(40.0, 0.0, 50.0, 100.0);
        let less = rect(40.5, 0.0, 50.0, 100.0);
        let find = |bubbles: &[Rect]| best_container(region, bubbles.iter().copied());
        assert_eq!(find(&[]), None);
        assert_eq!(find(&[less]), None);
        assert_eq!(find(&[less, half]), Some(half));
        for bubbles in [
            [half, page, tight],
            [tight, half, page],
            [page, tight, half],
        ] {
            assert_eq!(find(&bubbles), Some(tight));
        }
        assert_eq!(find(&[same_area, tight]), Some(same_area));
    }
}
