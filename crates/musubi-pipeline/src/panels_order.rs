//! Etapa `panels_order` (§4.4, §5, §6.4): viñetas de una página, viñeta de cada
//! región y orden de lectura.
//!
//! El segmentador propone las viñetas. La reconciliación conserva las del editor y
//! las que descartó, asocia las regiones que admiten propuestas y numera las dos
//! cosas en la misma confirmación.

use std::sync::Arc;

use musubi_domain::stages::vision::{PanelCandidate, PanelDetector, PanelInput};
use musubi_domain::{
    AutomaticProvenance, PageId, PanelDetection, Proposal, Rect, StageKind, UnitScope,
};
use musubi_store::{ChapterWriter, PublishedAsset, StoreError, SystemIdGenerator};

use crate::fingerprint::text_boxes;
use crate::region_input::stage_error;
use crate::stages::{StageDriver, StageError, StageInput, StageOutcome};

/// Ejecutor de `panels_order` con cualquier segmentador de viñetas.
///
/// El real se registra con [`crate::Orchestrator::register_panel_detector`].
///
/// **Cancelación.** Se comprueba antes y después de llamar al segmentador. Una
/// llamada en curso no se interrumpe, pero su resultado se descarta.
pub struct PanelsOrderStage {
    detector: Arc<dyn PanelDetector>,
}

impl PanelsOrderStage {
    pub fn new(detector: Arc<dyn PanelDetector>) -> Self {
        Self { detector }
    }

    fn page_panels(
        &self,
        input: &StageInput<'_>,
        page_id: PageId,
    ) -> Result<PagePanels, StageError> {
        let page = input
            .chapter
            .pages
            .iter()
            .find(|page| page.page.id() == page_id)
            .ok_or(StageError::Rejected)?;
        let image = input.page_image(page_id)?;
        // También las de las regiones `Ignore`: su texto sigue en la imagen.
        let boxes: Vec<Rect> = text_boxes(page).map(|(_, bbox)| bbox).collect();
        input.check_cancelled()?;
        let panels = self
            .detector
            .panels(&PanelInput {
                page_id,
                image: image.view(),
                text_boxes: &boxes,
            })
            .map_err(stage_error)?;
        input.check_cancelled()?;
        let dimensions = page.page.dimensions();
        if !panels
            .iter()
            .all(|panel| dimensions.contains_geometry(&panel.geometry))
        {
            tracing::debug!("una viñeta propuesta no es de esta página");
            return Err(StageError::Rejected);
        }
        Ok(PagePanels { page_id, panels })
    }
}

impl StageDriver for PanelsOrderStage {
    fn stage(&self) -> StageKind {
        StageKind::PanelsOrder
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        match &input.unit.scope {
            UnitScope::Page(page) => Ok(Box::new(self.page_panels(input, *page)?)),
            _ => Err(StageError::Rejected),
        }
    }
}

struct PagePanels {
    page_id: PageId,
    panels: Vec<PanelCandidate>,
}

impl StageOutcome for PagePanels {
    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        let detections = self
            .panels
            .iter()
            .map(|panel| {
                // Sale de reglas sobre la imagen, no de un modelo (§6.4).
                let geometry =
                    Proposal::new(panel.geometry.clone(), AutomaticProvenance::Heuristic);
                PanelDetection {
                    geometry: match panel.confidence {
                        Some(confidence) => geometry.with_confidence(confidence),
                        None => geometry,
                    },
                }
            })
            .collect();
        writer.reconcile_panels(self.page_id, detections, &mut SystemIdGenerator::new()?)?;
        Ok(())
    }
}
