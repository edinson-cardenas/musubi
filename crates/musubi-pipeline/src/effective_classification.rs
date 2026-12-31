//! Clasificación efectiva de una región (§5): si se puede limpiar sin dudar de su tipo.
//!
//! El tipo efectivo es el que decidió el editor o, si no lo hay, el de `classify`. Los
//! dos están en `region.kind`, así que el resultado solo lleva la duda. No escribe en
//! ese campo: es una entrada de `bible`, que no puede depender de lo que ella misma
//! sugiere.
//!
//! **Sugerencias de la biblia (S5.3).** La biblia ya entra en la huella y llega en
//! [`StageInput::dependencies`], también si está obsoleta. Aquí se combinará su
//! sugerencia con el tipo heurístico; hoy no se lee.

use musubi_domain::{RegionId, StageKind, UnitResult, UnitScope};
use musubi_store::{ChapterWriter, PublishedAsset, StoreError};

use crate::region_input::region_of;
use crate::stages::{StageDriver, StageError, StageInput, StageOutcome};

/// Ejecutor de la clasificación efectiva. No necesita ningún modelo ni la imagen.
#[derive(Debug, Clone, Copy, Default)]
pub struct EffectiveClassificationStage;

impl EffectiveClassificationStage {
    fn has_cleaning_doubt(input: &StageInput<'_>, region: RegionId) -> Result<bool, StageError> {
        let (_, region) = region_of(input, region)?;
        if region.kind().is_protected() {
            return Ok(false);
        }
        let classified = input
            .dependencies
            .iter()
            .find(|dependency| dependency.key.stage == StageKind::Classify)
            .map(|classified| classified.result);
        // Nadie miró si hay duda: se conservan los píxeles.
        Ok(!matches!(
            classified,
            Some(UnitResult::CleaningDoubt(false))
        ))
    }
}

impl StageDriver for EffectiveClassificationStage {
    fn stage(&self) -> StageKind {
        StageKind::EffectiveClassification
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        match &input.unit.scope {
            UnitScope::Region(region) => Ok(Box::new(EffectiveKind {
                has_cleaning_doubt: Self::has_cleaning_doubt(input, *region)?,
            })),
            _ => Err(StageError::Rejected),
        }
    }
}

struct EffectiveKind {
    has_cleaning_doubt: bool,
}

impl StageOutcome for EffectiveKind {
    fn result(&self) -> UnitResult {
        UnitResult::CleaningDoubt(self.has_cleaning_doubt)
    }

    fn apply(
        &self,
        _writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        Ok(())
    }
}
