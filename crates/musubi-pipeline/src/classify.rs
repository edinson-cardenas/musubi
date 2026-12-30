//! Etapa `classify` (§5, §6.4): tipo de cada región con heurísticas locales.
//!
//! Lee la imagen, la caja efectiva, lo que encontró `detect` en ella y las máscaras
//! vigentes. Guarda el tipo en la región, y en el resultado de la unidad si hay duda
//! entre limpiarla y proteger el arte. De esa duda salen la incidencia
//! `LowKindConfidence`, que se calcula al leer (`issues.rs`), y la clasificación
//! efectiva.

use std::sync::Arc;

use musubi_domain::stages::vision::{BubbleMask, ClassifyInput, KindProposal, RegionClassifier};
use musubi_domain::{
    AutomaticProvenance, MaskQuality, Proposal, RegionId, RegionKind, StageKind, Tracked,
    UnitResult, UnitScope,
};
use musubi_store::{ChapterWriter, PublishedAsset, StoreError};

use crate::fingerprint::skips_classify;
use crate::region_input::{page_detections, read_mask, region_of, stage_error};
use crate::stages::{StageDriver, StageError, StageInput, StageOutcome};

/// Ejecutor de `classify` con cualquier clasificador.
///
/// El real se registra con [`crate::Orchestrator::register_classifier`].
///
/// **Cancelación.** Se comprueba antes de cada lectura y antes y después de
/// llamar al clasificador. Una llamada en curso no se interrumpe, pero su
/// resultado se descarta.
pub struct ClassifyStage {
    classifier: Arc<dyn RegionClassifier>,
}

impl ClassifyStage {
    pub fn new(classifier: Arc<dyn RegionClassifier>) -> Self {
        Self { classifier }
    }

    fn region_kind(
        &self,
        input: &StageInput<'_>,
        region_id: RegionId,
    ) -> Result<ProposedKind, StageError> {
        let (page, region) = region_of(input, region_id)?;
        if skips_classify(region) {
            return Ok(ProposedKind {
                region_id,
                proposal: None,
            });
        }
        let page_id = page.page.id();
        let image = input.page_image(page_id)?;
        let region_bbox = region.geometry().value().bbox();
        let found = page_detections(input, page)?;
        let text_mask = read_mask(input, region.text_mask(), image.size())?;
        let bubble_mask = read_mask(input, region.bubble_mask(), image.size())?;
        // Una provisional que confirmó el editor también es apta.
        let allows_cleaning = region
            .bubble_mask()
            .tracked()
            .is_some_and(Tracked::allows_cleaning);
        input.check_cancelled()?;
        let proposal = self
            .classifier
            .classify(&ClassifyInput {
                page_id,
                region_id,
                image: image.view(),
                region_bbox,
                detected: found.as_ref().and_then(|found| found.text_at(region_bbox)),
                container: found
                    .as_ref()
                    .and_then(|found| found.container(region_bbox)),
                text_mask: text_mask.as_ref(),
                bubble_mask: bubble_mask.as_ref().map(|mask| BubbleMask {
                    mask,
                    quality: if allows_cleaning {
                        MaskQuality::Usable
                    } else {
                        MaskQuality::Provisional
                    },
                }),
            })
            .map_err(stage_error)?;
        input.check_cancelled()?;
        if proposal.kind == RegionKind::Ignore {
            tracing::debug!("solo el editor puede descartar una región");
            return Err(StageError::Rejected);
        }
        Ok(ProposedKind {
            region_id,
            proposal: Some(proposal),
        })
    }
}

impl StageDriver for ClassifyStage {
    fn stage(&self) -> StageKind {
        StageKind::Classify
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        match &input.unit.scope {
            UnitScope::Region(region) => Ok(Box::new(self.region_kind(input, *region)?)),
            _ => Err(StageError::Rejected),
        }
    }
}

struct ProposedKind {
    region_id: RegionId,
    /// `None` si el tipo lo decidió el editor.
    proposal: Option<KindProposal>,
}

impl StageOutcome for ProposedKind {
    fn result(&self) -> UnitResult {
        self.proposal.map_or(UnitResult::None, |proposal| {
            UnitResult::CleaningDoubt(proposal.has_cleaning_doubt)
        })
    }

    fn is_skipped(&self) -> bool {
        self.proposal.is_none()
    }

    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        let Some(found) = self.proposal else {
            return Ok(());
        };
        writer.update_region(self.region_id, |region| {
            // Si el editor lo decidió entretanto, no lo cambia.
            let _ = region.kind_mut().propose(
                Proposal::new(found.kind, AutomaticProvenance::Heuristic)
                    .with_confidence(found.confidence),
            );
            Ok(())
        })
    }
}
