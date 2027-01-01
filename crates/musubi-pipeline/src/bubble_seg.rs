//! Etapa `bubble_seg` (§5, §6.4): máscara del interior del globo de cada región.
//!
//! Lee la imagen, la caja efectiva, la máscara de texto vigente, las cajas de las
//! demás regiones y los globos y la clase de los textos que encontró `detect`.
//!
//! El resultado de la unidad, [`UnitResult::OutsideBubble`], dice si el texto está fuera
//! de todo globo. Con él, `issues.rs` distingue un texto suelto de un globo cuya máscara
//! falló, que tiene la incidencia `MissingBubbleMask`. Sin una detección vigente de la
//! página no se sabe, y cuenta como que puede estar en un globo.

use std::sync::Arc;

use musubi_domain::stages::vision::{BubbleSegmentInput, BubbleSegmenter};
use musubi_domain::{Rect, RegionId, StageKind, UnitResult, UnitScope};

use crate::fingerprint::{skips_bubble_mask, skips_bubble_seg, text_boxes};
use crate::region_input::{page_detections, read_mask, region_of, stage_error};
use crate::region_mask::{MaskField, RegionMask};
use crate::stages::{StageDriver, StageError, StageInput, StageOutcome};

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
        if skips_bubble_seg(region) {
            return Ok(RegionMask::skipped(region_id, MaskField::Bubble));
        }
        let region_bbox = region.geometry().value().bbox();
        let found = page_detections(input, page)?;
        let is_outside = found
            .as_ref()
            .is_some_and(|found| found.is_outside_bubble(region_bbox));
        let result = UnitResult::OutsideBubble(is_outside);
        if skips_bubble_mask(region) {
            return Ok(RegionMask::kept(region_id, MaskField::Bubble).with_result(result));
        }
        let container = found.and_then(|found| found.container(region_bbox));
        let page_id = page.page.id();
        let image = input.page_image(page_id)?;
        let text_mask = read_mask(input, region.text_mask(), image.size())?;
        let others: Vec<Rect> = text_boxes(page)
            .filter(|(other, _)| *other != region_id)
            .map(|(_, bbox)| bbox)
            .collect();
        input.check_cancelled()?;
        let mask = self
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
        let mask = RegionMask::new(region, MaskField::Bubble, mask.as_ref(), image.size())?;
        Ok(mask.with_result(result))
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
