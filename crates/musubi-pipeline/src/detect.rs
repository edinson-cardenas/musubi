//! Etapa `detect` (§5, §6.4): cajas de la página y máscara de texto de cada
//! región.
//!
//! * **Página.** Las cajas de texto son las regiones, que se reconcilian con las
//!   que ya hubiera (§4.4). Todas las cajas, también las de los globos, se
//!   guardan en el recurso [`AssetRole::Detections`].
//! * **Región.** La máscara se calcula en la caja efectiva, que el editor puede
//!   haber movido. Cambiarla no repite la detección de la página.
//!
//! La incidencia `MissingTextMask` no se registra aquí: lo hace `bubble_seg` en
//! S3.3, que sabe si la región necesita la máscara.

use std::sync::Arc;

use musubi_domain::reconcile::RegionDetection;
use musubi_domain::stages::vision::{
    DetectInput, Detection, DetectionClass, Detector, InvalidVisionInput, MaskProposal,
    TextMaskInput, VisionError,
};
use musubi_domain::{
    AssetRef, AssetRole, AutomaticProvenance, Confidence, MaskExtent, MaskQuality, MaskRef, PageId,
    PixelSize, Proposal, RegionGeometry, RegionId, RegionKind, StageKind, UnitScope,
};
use musubi_store::{ChapterWriter, PublishedAsset, StoreError, SystemIdGenerator};

use crate::detections::PageDetections;
use crate::fingerprint::skips_text_mask;
use crate::mask::encode_mask;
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
            regions: found.detections().iter().filter_map(region).collect(),
        })
    }

    fn text_mask(
        &self,
        input: &StageInput<'_>,
        region_id: RegionId,
    ) -> Result<TextMask, StageError> {
        let (page, region) = input
            .chapter
            .pages
            .iter()
            .find_map(|page| {
                let region = page
                    .regions
                    .iter()
                    .find(|region| region.id() == region_id)?;
                Some((&page.page, region))
            })
            .ok_or(StageError::Rejected)?;
        let outcome = |mask| TextMask {
            page_id: page.id(),
            region_id,
            mask,
        };
        if skips_text_mask(region) {
            return Ok(outcome(MaskOutcome::Skipped));
        }
        let image = input.page_image(page.id())?;
        input.check_cancelled()?;
        let found = self
            .detector
            .text_mask(&TextMaskInput {
                page_id: page.id(),
                region_id,
                image: image.view(),
                bbox: region.geometry().value().bbox(),
            })
            .map_err(stage_error)?;
        input.check_cancelled()?;
        Ok(outcome(match found {
            Some(found) => MaskOutcome::Found(FoundMask::new(&found, image.size())?),
            None => MaskOutcome::Missing,
        }))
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

fn stage_error(error: VisionError) -> StageError {
    match error {
        VisionError::ModelUnavailable => StageError::ModelUnavailable,
        VisionError::Inference(failure) => StageError::Adapter(failure),
        VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge) => StageError::ImageTooLarge,
        VisionError::InvalidInput(_) | VisionError::UnsupportedLanguage(_) => {
            // El error de la etapa no lleva el motivo.
            tracing::debug!(%error, "el detector rechazó la entrada");
            StageError::Rejected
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

/// Resultado de la unidad de una región.
struct TextMask {
    page_id: PageId,
    region_id: RegionId,
    mask: MaskOutcome,
}

enum MaskOutcome {
    /// La región no la necesita o la decidió el editor: no cambia nada.
    Skipped,
    /// No hay una máscara utilizable.
    Missing,
    Found(FoundMask),
}

struct FoundMask {
    png: Vec<u8>,
    extent: MaskExtent,
    quality: MaskQuality,
    confidence: Option<Confidence>,
}

impl FoundMask {
    fn new(found: &MaskProposal, page: PixelSize) -> Result<Self, StageError> {
        let mask = &found.mask;
        let extent = mask.extent();
        if !extent.fits_within(page) || extent.pixel_size(page) != mask.size() {
            tracing::debug!("la máscara del detector no es de esta página");
            return Err(StageError::Rejected);
        }
        Ok(Self {
            png: encode_mask(mask).map_err(StageError::Adapter)?,
            extent,
            quality: found.quality,
            confidence: found.confidence,
        })
    }
}

impl StageOutcome for TextMask {
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        match &self.mask {
            MaskOutcome::Found(found) => vec![ProducedAsset {
                page_id: self.page_id,
                role: AssetRole::TextMask,
                bytes: found.png.clone(),
            }],
            MaskOutcome::Skipped | MaskOutcome::Missing => Vec::new(),
        }
    }

    fn is_skipped(&self) -> bool {
        matches!(self.mask, MaskOutcome::Skipped)
    }

    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        let proposal = match (&self.mask, published) {
            (MaskOutcome::Skipped, _) => return Ok(()),
            (MaskOutcome::Missing, _) => None,
            (MaskOutcome::Found(found), [asset]) => {
                let mask = MaskRef {
                    asset: AssetRef {
                        page_id: asset.page_id(),
                        role: AssetRole::TextMask,
                        fingerprint: asset.fingerprint(),
                    },
                    extent: found.extent,
                    quality: found.quality,
                };
                // Sale de un umbral sobre la imagen, no del modelo (§6.4).
                let proposal = Proposal::new(mask, AutomaticProvenance::Heuristic);
                Some(match found.confidence {
                    Some(confidence) => proposal.with_confidence(confidence),
                    None => proposal,
                })
            }
            (MaskOutcome::Found(_), _) => return Err(StoreError::MissingAsset),
        };
        writer.update_region(self.region_id, |region| {
            let mut field = region.text_mask_mut();
            // Si el editor la decidió entretanto, ninguna de las dos la cambia.
            let _ = match proposal {
                Some(proposal) => field.propose(proposal),
                None => field.retract_proposal(),
            };
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use musubi_domain::SourceLanguage;
    use musubi_domain::stages::AdapterFailure;

    use super::*;

    #[test]
    fn only_a_missing_model_is_not_a_failure_of_the_unit() {
        for (error, expected) in [
            (VisionError::ModelUnavailable, StageError::ModelUnavailable),
            (
                VisionError::Inference(AdapterFailure::Runtime),
                StageError::Adapter(AdapterFailure::Runtime),
            ),
            (
                VisionError::Inference(AdapterFailure::InvalidData),
                StageError::Adapter(AdapterFailure::InvalidData),
            ),
            (
                VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge),
                StageError::ImageTooLarge,
            ),
            (
                VisionError::InvalidInput(InvalidVisionInput::UnsupportedPixelFormat),
                StageError::Rejected,
            ),
            (
                VisionError::UnsupportedLanguage(SourceLanguage::Japanese),
                StageError::Rejected,
            ),
        ] {
            assert_eq!(stage_error(error), expected);
        }
    }
}
