//! Parches de limpieza (§4.3, §4.4 «Limpieza»).

use crate::asset::{AssetRef, MaskRef};
use crate::fingerprint::Fingerprint;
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
