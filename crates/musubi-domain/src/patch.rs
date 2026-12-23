//! Parches de limpieza (§4.3, §4.4 «Limpieza»).

use crate::asset::{AssetRef, MaskRef};
use crate::fingerprint::Fingerprint;
use crate::history::{EditorialField, FieldConflict, restore_value};
use crate::id::{PageId, PatchId};

/// Acción de un parche sobre los píxeles de su máscara.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PatchAction {
    /// Recupera los píxeles de la imagen de origen.
    Restore,
    /// Pinta los píxeles del recurso indicado.
    Paint(AssetRef),
}

/// Parche de limpieza humano. Su orden de aplicación es el de los comandos
/// persistidos, no un campo del parche.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CleanPatch {
    pub id: PatchId,
    pub page_id: PageId,
    /// Huella de la imagen de origen sobre la que se definió.
    pub source_hash: Fingerprint,
    pub mask: MaskRef,
    pub action: PatchAction,
}

/// Si un parche puede aplicarse sobre la imagen de origen vigente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchApplicability {
    Apply,
    /// La imagen de origen o su sistema de coordenadas cambió: el parche se
    /// conserva y se marca para revisión en lugar de aplicar coordenadas
    /// antiguas.
    NeedsReview,
}

impl CleanPatch {
    /// Un parche es un único campo editorial: devuelve [`EditorialField::Patch`]
    /// si `other` es distinto.
    pub fn changed_fields(&self, other: &Self) -> Vec<EditorialField> {
        if self == other {
            Vec::new()
        } else {
            vec![EditorialField::Patch]
        }
    }

    /// Restaura el parche completo si cambia de `from` a `to` (véase
    /// [`crate::history`]).
    pub fn restore_fields(&self, from: &Self, to: &Self) -> Result<Self, FieldConflict> {
        let mut restored = *self;
        restore_value(&mut restored, from, to, EditorialField::Patch)?;
        Ok(restored)
    }

    /// El editor cambió el parche después del estado `left`.
    pub fn later_human_change(&self, left: &Self) -> Option<EditorialField> {
        (self != left).then_some(EditorialField::Patch)
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) no altera
    /// el parche. Todos sus campos son editoriales o de identidad (§4.4
    /// «Limpieza»), así que una etapa automática no puede modificarlo.
    pub fn preserves_human_decisions(&self, after: &Self) -> bool {
        self == after
    }

    /// Un parche de limpieza es una edición humana (§4.4 «Limpieza»), no una
    /// propuesta automática: el pipeline no crea parches. Siempre `false`.
    pub fn is_pure_proposal(&self) -> bool {
        false
    }

    pub fn applicability(&self, current_source: Fingerprint) -> PatchApplicability {
        if self.source_hash == current_source {
            PatchApplicability::Apply
        } else {
            PatchApplicability::NeedsReview
        }
    }
}
