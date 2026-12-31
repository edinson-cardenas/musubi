//! Incidencias de una región: las guardadas y las que se calculan al leer.
//!
//! `MissingTextMask`, `MissingBubbleMask` y `LowKindConfidence` no se guardan.
//! Dependen solo del tipo, de las máscaras y de sus unidades, y así están siempre al
//! día tras confirmar una unidad, editar, deshacer, reconciliar o cambiar el tipo
//! automático, sin escribir nada ni afectar a ninguna aprobación. Las de una nota y
//! una viñeta también se calculan al resumir el proyecto.

use std::collections::BTreeSet;

use musubi_domain::{
    Issue, MaskRef, OptionalField, StageKind, TextRegion, Tracked, UnitScope, UnitStatus,
};

use crate::fingerprint::Planner;
use crate::unit::UnitKey;

pub(crate) fn region_issues(planner: &Planner<'_>, region: &TextRegion) -> BTreeSet<Issue> {
    let missing = |mask, stage| {
        let unit = UnitKey::new(stage, UnitScope::Region(region.id()));
        let status = planner.stored(&unit).map(|unit| unit.state.status);
        is_missing(region, mask, status)
    };
    let mut issues = region.issues().clone();
    for (issue, present) in [
        (
            Issue::MissingTextMask,
            missing(region.text_mask(), StageKind::Detect),
        ),
        (
            Issue::MissingBubbleMask,
            missing(region.bubble_mask(), StageKind::BubbleSeg),
        ),
        // La decisión del editor resuelve la duda; aprobar la región, no (§4.4).
        (
            Issue::LowKindConfidence,
            planner.has_cleaning_doubt(region) == Some(true),
        ),
    ] {
        if present {
            issues.insert(issue);
        } else {
            issues.remove(&issue);
        }
    }
    issues
}

/// Habría que limpiar la región y su máscara no lo permite (§6.4), aunque ya se
/// intentó calcular o la decidió el editor. Mientras el cálculo está pendiente no
/// falta nada, y si se omitió porque la región era `Ignore`, tampoco se intentó.
fn is_missing(
    region: &TextRegion,
    mask: &OptionalField<MaskRef>,
    status: Option<UnitStatus>,
) -> bool {
    let is_settled = mask.is_human_decision()
        || matches!(
            status,
            Some(UnitStatus::Current | UnitStatus::Stale | UnitStatus::Failed)
        );
    region.kind().value().is_cleanable()
        && is_settled
        && !mask.tracked().is_some_and(Tracked::allows_cleaning)
}
