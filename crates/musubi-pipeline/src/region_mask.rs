//! Máscara de una región que propone una etapa: la de texto (`detect`) o la de
//! globo (`bubble_seg`). Las dos se guardan igual (§4.2, §6.4).

use musubi_domain::stages::vision::MaskProposal;
use musubi_domain::{
    AssetRef, AssetRole, AutomaticProvenance, Confidence, MaskExtent, MaskQuality, MaskRef,
    PixelSize, Proposal, RegionId, TextRegion, UnitResult,
};
use musubi_store::{ChapterWriter, PublishedAsset, StoreError};

use crate::mask::encode_mask;
use crate::stages::{ProducedAsset, StageError, StageOutcome};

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
    result: UnitResult,
}

enum MaskOutcome {
    /// La región no la necesita o la decidió el editor: no cambia nada.
    Skipped,
    /// La decidió el editor, pero la unidad tiene un resultado propio.
    Kept,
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
            result: UnitResult::None,
        }
    }

    /// No cambia la máscara, que decidió el editor.
    pub(crate) const fn kept(region: RegionId, field: MaskField) -> Self {
        Self {
            region,
            field,
            mask: MaskOutcome::Kept,
            result: UnitResult::None,
        }
    }

    pub(crate) const fn with_result(mut self, result: UnitResult) -> Self {
        self.result = result;
        self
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
            result: UnitResult::None,
        })
    }
}

impl StageOutcome for RegionMask {
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        match &self.mask {
            MaskOutcome::Found { png, .. } => vec![png.clone()],
            MaskOutcome::Skipped | MaskOutcome::Kept | MaskOutcome::Missing => Vec::new(),
        }
    }

    fn result(&self) -> UnitResult {
        self.result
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
            (MaskOutcome::Skipped | MaskOutcome::Kept, _) => return Ok(()),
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
