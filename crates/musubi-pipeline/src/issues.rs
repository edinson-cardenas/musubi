//! Incidencias de una región: las guardadas y las que se calculan al leer.
//!
//! `MissingTextMask` y `MissingBubbleMask` no se guardan. Dependen solo del tipo,
//! de la máscara y de su unidad, y así están siempre al día tras confirmar una
//! unidad, editar, deshacer, reconciliar o cambiar el tipo automático, sin
//! escribir nada ni afectar a ninguna aprobación. Las de una nota y una viñeta
//! también se calculan al resumir el proyecto.

use std::collections::BTreeSet;

use musubi_domain::{
    Issue, MaskRef, OptionalField, StageKind, TextRegion, Tracked, UnitScope, UnitStatus,
};

use crate::unit::{UnitKey, UnitStates};

pub(crate) fn region_issues(region: &TextRegion, states: &UnitStates) -> BTreeSet<Issue> {
    let mut issues = region.issues().clone();
    for (issue, mask, stage) in [
        (
            Issue::MissingTextMask,
            region.text_mask(),
            StageKind::Detect,
        ),
        (
            Issue::MissingBubbleMask,
            region.bubble_mask(),
            StageKind::BubbleSeg,
        ),
    ] {
        let unit = UnitKey::new(stage, UnitScope::Region(region.id()));
        let status = states.get(&unit).map(|unit| unit.state.status);
        if is_missing(region, mask, status) {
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
