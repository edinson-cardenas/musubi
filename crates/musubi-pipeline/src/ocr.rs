//! Etapa `ocr` (§5, §6.4): texto de cada región.
//!
//! Lee la imagen de origen, la geometría efectiva y el idioma del capítulo. No mira
//! el tipo, salvo para omitir las regiones que descartó el editor, así que ni la
//! clasificación local ni una sugerencia del LLM la repiten.
//!
//! De la confianza que guarda sale la incidencia `LowOcrConfidence` de una SFX, que
//! se calcula al leer (`issues.rs`).

use std::collections::BTreeMap;
use std::sync::Arc;

use musubi_domain::stages::vision::{OcrEngine, OcrInput};
use musubi_domain::{
    AutomaticProvenance, EditorialText, Proposal, RegionId, SourceLanguage, StageKind, UnitScope,
};
use musubi_store::{ChapterWriter, PublishedAsset, StoreError};

use crate::fingerprint::skips_ocr;
use crate::region_input::{region_of, stage_error};
use crate::stages::{StageDriver, StageError, StageInput, StageOutcome};

/// Ejecutor de `ocr` con un lector por idioma de origen.
///
/// Los reales se registran con [`crate::Orchestrator::register_models`]. Si el idioma del
/// capítulo no tiene ninguno, la unidad queda pendiente
/// ([`StageError::ModelUnavailable`]): nunca se usa el de otro idioma.
///
/// **Cancelación.** Se comprueba al pedir la imagen y antes y después de llamar al
/// lector. Una llamada en curso no se interrumpe, pero su resultado se descarta.
pub struct OcrStage {
    readers: BTreeMap<SourceLanguage, Arc<dyn OcrEngine>>,
}

impl OcrStage {
    pub fn new(readers: impl IntoIterator<Item = (SourceLanguage, Arc<dyn OcrEngine>)>) -> Self {
        Self {
            readers: readers.into_iter().collect(),
        }
    }

    fn read(&self, input: &StageInput<'_>, region_id: RegionId) -> Result<Reading, StageError> {
        let (page, region) = region_of(input, region_id)?;
        if skips_ocr(region) {
            return Ok(Reading::Skipped);
        }
        let language = input.chapter.chapter.source_language;
        let reader = self
            .readers
            .get(&language)
            .ok_or(StageError::ModelUnavailable)?;
        if input.config.ocr_reader(language).is_none() {
            // La lectura se guardaría con la huella de un idioma sin lector.
            tracing::error!("la configuración no identifica el lector del idioma");
            return Err(StageError::Rejected);
        }
        let page_id = page.page.id();
        let image = input.page_image(page_id)?;
        input.check_cancelled()?;
        let geometry = region.geometry().value();
        let found = reader
            .recognize(&OcrInput {
                page_id,
                region_id,
                image: image.view(),
                bbox: geometry.bbox(),
                polygon: geometry.polygon(),
                language,
            })
            .map_err(stage_error)?;
        input.check_cancelled()?;
        if found.raw_text.is_some() {
            // El proyecto no tiene dónde guardarla y hay que conservarla (§6.4).
            tracing::debug!("el lector corrigió el texto y no se puede guardar el original");
            return Err(StageError::Rejected);
        }
        if found.text.as_str().trim().is_empty() {
            return Ok(Reading::Empty);
        }
        let proposal = Proposal::new(found.text, AutomaticProvenance::Model);
        Ok(Reading::Text(match found.confidence {
            Some(confidence) => proposal.with_confidence(confidence),
            None => proposal,
        }))
    }
}

impl StageDriver for OcrStage {
    fn stage(&self) -> StageKind {
        StageKind::Ocr
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        match &input.unit.scope {
            UnitScope::Region(region) => Ok(Box::new(ReadRegion {
                region: *region,
                reading: self.read(input, *region)?,
            })),
            _ => Err(StageError::Rejected),
        }
    }
}

struct ReadRegion {
    region: RegionId,
    reading: Reading,
}

enum Reading {
    /// El texto lo decidió el editor, o descartó la región.
    Skipped,
    /// No se leyó nada.
    Empty,
    Text(Proposal<EditorialText>),
}

impl StageOutcome for ReadRegion {
    fn is_skipped(&self) -> bool {
        matches!(self.reading, Reading::Skipped)
    }

    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        if self.is_skipped() {
            return Ok(());
        }
        writer.update_region(self.region, |region| {
            let mut text = region.source_text_mut();
            // Si el editor lo decidió entretanto, ninguna de las dos lo cambia.
            let _ = match &self.reading {
                Reading::Text(proposal) => text.propose(proposal.clone()),
                // Una lectura anterior ya no vale. Lo que escribió el editor sigue
                // visible aunque lo haya liberado: no hay nada que lo reemplace (§4.4).
                Reading::Empty if text.get().is_pure_proposal() => text.retract_proposal(),
                Reading::Empty | Reading::Skipped => return Ok(()),
            };
            Ok(())
        })
    }
}
