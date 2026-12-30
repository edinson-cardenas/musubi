//! Máscara de una región que propone una etapa: la de texto (`detect`) o la de
//! globo (`bubble_seg`). Las dos se guardan igual (§4.2, §6.4).

use musubi_domain::stages::vision::{InvalidVisionInput, MaskProposal, VisionError};
use musubi_domain::{
    AssetRef, AssetRole, AutomaticProvenance, Confidence, MaskExtent, MaskQuality, MaskRef,
    PageContent, PixelSize, Proposal, RegionId, TextRegion,
};
use musubi_store::{ChapterWriter, PublishedAsset, StoreError};

use crate::mask::encode_mask;
use crate::stages::{ProducedAsset, StageError, StageInput, StageOutcome};

/// Campo de la región en el que se guarda la máscara.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MaskField {
    Text,
    Bubble,
}

impl MaskField {
    const fn role(self) -> AssetRole {
        match self {
            Self::Text => AssetRole::TextMask,
            Self::Bubble => AssetRole::BubbleMask,
        }
    }
}

/// Resultado de la unidad de una región que calcula una de sus máscaras.
pub(crate) struct RegionMask {
    region: RegionId,
    field: MaskField,
    mask: MaskOutcome,
}

enum MaskOutcome {
    /// La región no la necesita o la decidió el editor: no cambia nada.
    Skipped,
    /// No hay una máscara utilizable.
    Missing,
    Found {
        png: ProducedAsset,
        extent: MaskExtent,
        quality: MaskQuality,
        confidence: Option<Confidence>,
    },
}

impl RegionMask {
    pub(crate) const fn skipped(region: RegionId, field: MaskField) -> Self {
        Self {
            region,
            field,
            mask: MaskOutcome::Skipped,
        }
    }

    /// Lo que devolvió el adaptador, si es de la página de la región. Una
    /// máscara vacía es como ninguna: no hay nada que limpiar con ella.
    pub(crate) fn new(
        region: &TextRegion,
        field: MaskField,
        found: Option<&MaskProposal>,
        page: PixelSize,
    ) -> Result<Self, StageError> {
        let mask = match found {
            Some(found) => {
                let mask = &found.mask;
                let extent = mask.extent();
                if !extent.fits_within(page) || extent.pixel_size(page) != mask.size() {
                    tracing::debug!("la máscara propuesta no es de esta página");
                    return Err(StageError::Rejected);
                }
                if mask.bits().contains(&true) {
                    MaskOutcome::Found {
                        png: ProducedAsset {
                            page_id: region.page_id(),
                            role: field.role(),
                            bytes: encode_mask(mask).map_err(StageError::Adapter)?,
                        },
                        extent,
                        quality: found.quality,
                        confidence: found.confidence,
                    }
                } else {
                    MaskOutcome::Missing
                }
            }
            None => MaskOutcome::Missing,
        };
        Ok(Self {
            region: region.id(),
            field,
            mask,
        })
    }
}

impl StageOutcome for RegionMask {
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        match &self.mask {
            MaskOutcome::Found { png, .. } => vec![png.clone()],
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
            (
                MaskOutcome::Found {
                    extent,
                    quality,
                    confidence,
                    ..
                },
                [asset],
            ) => {
                let mask = MaskRef {
                    asset: AssetRef {
                        page_id: asset.page_id(),
                        role: self.field.role(),
                        fingerprint: asset.fingerprint(),
                    },
                    extent: *extent,
                    quality: *quality,
                };
                // Sale de reglas sobre la imagen, no de un modelo (§6.4).
                let proposal = Proposal::new(mask, AutomaticProvenance::Heuristic);
                Some(match confidence {
                    Some(confidence) => proposal.with_confidence(*confidence),
                    None => proposal,
                })
            }
            (MaskOutcome::Found { .. }, _) => return Err(StoreError::MissingAsset),
        };
        writer.update_region(self.region, |region| {
            let mut field = match self.field {
                MaskField::Text => region.text_mask_mut(),
                MaskField::Bubble => region.bubble_mask_mut(),
            };
            // Si el editor la decidió entretanto, ninguna de las dos la cambia.
            let _ = match proposal {
                Some(proposal) => field.propose(proposal),
                None => field.retract_proposal(),
            };
            Ok(())
        })
    }
}

/// Región de la unidad y su página.
pub(crate) fn region_of<'a>(
    input: &StageInput<'a>,
    id: RegionId,
) -> Result<(&'a PageContent, &'a TextRegion), StageError> {
    input
        .chapter
        .pages
        .iter()
        .find_map(|page| {
            let region = page.regions.iter().find(|region| region.id() == id)?;
            Some((page, region))
        })
        .ok_or(StageError::Rejected)
}

/// Error de la etapa que corresponde al de un adaptador de visión.
pub(crate) fn stage_error(error: VisionError) -> StageError {
    match error {
        VisionError::ModelUnavailable => StageError::ModelUnavailable,
        VisionError::Inference(failure) => StageError::Adapter(failure),
        VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge) => StageError::ImageTooLarge,
        VisionError::InvalidInput(_) | VisionError::UnsupportedLanguage(_) => {
            // El error de la etapa no lleva el motivo.
            tracing::debug!(%error, "el adaptador rechazó la entrada");
            StageError::Rejected
        }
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
