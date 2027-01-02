//! Lo que leen las etapas de visión de una región: su página, las detecciones, y las
//! máscaras vigentes (§5, §6.4).

use std::sync::Arc;

use musubi_domain::stages::vision::{InvalidVisionInput, VisionError};
use musubi_domain::{
    AssetRole, MaskBitmap, MaskRef, OptionalField, PageContent, PixelSize, RegionId, TextRegion,
};

use crate::detections::{MAX_DETECTIONS_BYTES, PageDetections};
use crate::mask::{MAX_MASK_BYTES, decode_mask};
use crate::stages::{StageError, StageInput};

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

/// Detecciones de la página de una región. No las hay si la página no tiene una
/// detección vigente, como puede ocurrir con una región que añadió el editor.
pub(crate) fn page_detections(
    input: &StageInput<'_>,
    page: &PageContent,
) -> Result<Option<Arc<PageDetections>>, StageError> {
    let stored = input
        .dependencies
        .iter()
        .filter(|dependency| dependency.current)
        .flat_map(|dependency| &dependency.outputs)
        .find(|output| output.role == AssetRole::Detections);
    let Some(stored) = stored else {
        return Ok(None);
    };
    let found = input.images.detections(*stored, || {
        let bytes = input.asset(stored, MAX_DETECTIONS_BYTES)?;
        PageDetections::decode(&bytes, page.page.dimensions().work()).map_err(|error| {
            tracing::debug!(%error, "no se pueden usar las detecciones de la página");
            StageError::UnreadableAsset
        })
    })?;
    Ok(Some(found))
}

/// Máscara vigente de una región, la que propuso una etapa o la del editor.
pub(crate) fn read_mask(
    input: &StageInput<'_>,
    mask: &OptionalField<MaskRef>,
    page: PixelSize,
) -> Result<Option<MaskBitmap>, StageError> {
    mask.value()
        .map(|mask| read_mask_ref(input, mask, page))
        .transpose()
}

/// Píxeles de una máscara del proyecto.
pub(crate) fn read_mask_ref(
    input: &StageInput<'_>,
    mask: &MaskRef,
    page: PixelSize,
) -> Result<MaskBitmap, StageError> {
    let png = input.asset(&mask.asset, MAX_MASK_BYTES)?;
    decode_mask(&png, mask.extent, page).ok_or_else(|| {
        tracing::debug!("la máscara no es un PNG de 1 bit de su tamaño");
        StageError::UnreadableAsset
    })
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
