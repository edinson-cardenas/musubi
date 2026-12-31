//! Etapa `detect` (§5, §6.4): cajas de la página y máscara de texto de cada
//! región.
//!
//! * **Página.** Las cajas de texto son las regiones, que se reconcilian con las
//!   que ya hubiera (§4.4). Todas las cajas, también las de los globos, se
//!   guardan en el recurso [`AssetRole::Detections`].
//! * **Región.** La máscara se calcula en la caja efectiva, que el editor puede
//!   haber movido. Cambiarla no repite la detección de la página.
//!
//! Una región sin máscara de texto que habría que limpiar tiene la incidencia
//! `MissingTextMask`, que no se guarda: se calcula al leer (`issues.rs`).

use std::sync::Arc;

use musubi_domain::reconcile::RegionDetection;
use musubi_domain::stages::vision::{
    DetectInput, Detection, DetectionClass, Detector, TextMaskInput,
};
use musubi_domain::{
    AssetRole, AutomaticProvenance, Fingerprint, PageId, Proposal, RegionGeometry, RegionId,
    RegionKind, StageKind, UnitResult, UnitScope,
};
use musubi_store::{ChapterWriter, PublishedAsset, StoreError, SystemIdGenerator};

use crate::detections::PageDetections;
use crate::fingerprint::skips_text_mask;
use crate::region_input::{region_of, stage_error};
use crate::region_mask::{MaskField, RegionMask};
use crate::stages::{ProducedAsset, StageDriver, StageError, StageInput, StageOutcome};

/// Ejecutor de `detect` con cualquier detector.
///
/// El real se registra con [`crate::Orchestrator::register_detector`], que le da
/// los ajustes que entran en la huella.
///
/// **Cancelación.** Se comprueba al pedir la imagen y antes y después de llamar
/// al detector. Una llamada en curso no se interrumpe: hay que esperar a que
/// terminen las páginas que se estén detectando, una por tarea de CPU, y la
/// primera incluye cargar el modelo. Sus resultados se descartan.
pub struct DetectStage {
    detector: Arc<dyn Detector>,
}

impl DetectStage {
    pub fn new(detector: Arc<dyn Detector>) -> Self {
        Self { detector }
    }

    fn page(&self, input: &StageInput<'_>, page_id: PageId) -> Result<PageBoxes, StageError> {
        let image = input.page_image(page_id)?;
        input.check_cancelled()?;
        let found = self
            .detector
            .detect(&DetectInput {
                page_id,
                image: image.view(),
            })
            .map_err(stage_error)?;
        input.check_cancelled()?;
        let rejected = |error| {
            tracing::debug!(%error, "las cajas del detector no son válidas");
            StageError::Rejected
        };
        let found = PageDetections::new(image.size(), found.detections).map_err(rejected)?;
        Ok(PageBoxes {
            page_id,
            stored: found.encode().map_err(rejected)?,
            bubbles: found.bubbles_digest(),
            regions: found.detections().iter().filter_map(region).collect(),
        })
    }

    fn text_mask(
        &self,
        input: &StageInput<'_>,
        region_id: RegionId,
    ) -> Result<RegionMask, StageError> {
        let (page, region) = region_of(input, region_id)?;
        if skips_text_mask(region) {
            return Ok(RegionMask::skipped(region_id, MaskField::Text));
        }
        let page_id = page.page.id();
        let image = input.page_image(page_id)?;
        input.check_cancelled()?;
        let found = self
            .detector
            .text_mask(&TextMaskInput {
                page_id,
                region_id,
                image: image.view(),
                bbox: region.geometry().value().bbox(),
            })
            .map_err(stage_error)?;
        input.check_cancelled()?;
        RegionMask::new(region, MaskField::Text, found.as_ref(), image.size())
    }
}

impl StageDriver for DetectStage {
    fn stage(&self) -> StageKind {
        StageKind::Detect
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        match &input.unit.scope {
            UnitScope::Page(page) => Ok(Box::new(self.page(input, *page)?)),
            UnitScope::Region(region) => Ok(Box::new(self.text_mask(input, *region)?)),
            UnitScope::Batch(_) | UnitScope::Chapter(_) => Err(StageError::Rejected),
        }
    }
}

/// Región que propone una caja. Los globos no lo son.
///
/// El tipo es provisional: lo decide `classify`. Un texto fuera de un globo
/// empieza como SFX, que nunca se limpia. No lleva confianza porque el detector
/// mide la de la caja, no la del tipo.
fn region(found: &Detection) -> Option<RegionDetection> {
    let kind = match found.class {
        DetectionClass::Bubble => return None,
        DetectionClass::TextBubble => RegionKind::DialogueBubble,
        DetectionClass::TextFree => RegionKind::SfxFloating,
    };
    let geometry = RegionGeometry::from_bbox(found.bbox);
    Some(RegionDetection {
        geometry: Proposal::new(geometry, AutomaticProvenance::Model)
            .with_confidence(found.confidence),
        kind: Proposal::new(kind, AutomaticProvenance::Model),
    })
}

/// Resultado de la unidad de una página.
struct PageBoxes {
    page_id: PageId,
    stored: Vec<u8>,
    /// Resumen de las cajas de los globos.
    bubbles: Fingerprint,
    regions: Vec<RegionDetection>,
}

impl StageOutcome for PageBoxes {
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        vec![ProducedAsset {
            page_id: self.page_id,
            role: AssetRole::Detections,
            bytes: self.stored.clone(),
        }]
    }

    /// Es lo que entra en la huella de `bubble_seg`: así no se repite si solo
    /// cambian las confianzas o las cajas de texto.
    fn result(&self) -> UnitResult {
        UnitResult::Digest(self.bubbles)
    }

    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        let mut ids = SystemIdGenerator::new()?;
        writer.reconcile_regions(self.page_id, self.regions.clone(), &mut ids)?;
        Ok(())
    }
}
