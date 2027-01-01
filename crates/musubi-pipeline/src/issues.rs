//! Incidencias de una región: las guardadas y las que se calculan al leer.
//!
//! `MissingTextMask`, `MissingBubbleMask` y `LowKindConfidence` se calculan.
//! Dependen solo del tipo, de las máscaras y de sus unidades, y así están siempre al
//! día tras confirmar una unidad, editar, deshacer, reconciliar o cambiar el tipo
//! automático, sin escribir nada ni afectar a ninguna aprobación. Las de una nota y
//! una viñeta también se calculan al resumir el proyecto.
//!
//! `clean` guarda lo que solo se sabe al mirar los píxeles (`clean.rs`):
//! `ProtectedArtOverlap` e `InpaintFailed`, que pone y retira ella, y las dos `Missing…` de
//! una máscara que no sirve aunque parezca apta, como una vacía. Solo cuentan mientras ese
//! `clean` está vigente, así que desaparecen en cuanto el editor corrige, sin esperar a que
//! se repita.
//!
//! `LowOcrConfidence` se calcula para una onomatopeya de lectura dudosa. Además puede
//! estar guardada: `translate` la escribe con el aviso `ocr_dudoso` (A.2), también para
//! otros tipos, y solo ella la retira.

use std::collections::BTreeSet;

use musubi_domain::{
    FieldState, Issue, MaskRef, OptionalField, RegionKind, StageKind, TextRegion, Tracked,
    UnitResult, UnitScope, UnitStatus,
};

use crate::fingerprint::Planner;
use crate::unit::UnitKey;

pub(crate) fn region_issues(planner: &Planner<'_>, region: &TextRegion) -> BTreeSet<Issue> {
    let missing = |mask, stage| {
        let unit = UnitKey::new(stage, UnitScope::Region(region.id()));
        let status = planner.stored(&unit).map(|unit| unit.state.status);
        is_missing(region, mask, status)
    };
    // Lo que el editor puede cambiar para resolverlas entra en la huella de `clean`: el
    // tipo, las cajas y las máscaras de la página.
    let found_by_clean = |issue| {
        let clean = UnitKey::new(StageKind::Clean, UnitScope::Page(region.page_id()));
        region.issues().contains(&issue) && planner.current(&clean).is_some()
    };
    let mut issues = region.issues().clone();
    for (issue, present) in [
        (
            Issue::MissingTextMask,
            missing(region.text_mask(), StageKind::Detect)
                || found_by_clean(Issue::MissingTextMask),
        ),
        (
            Issue::MissingBubbleMask,
            missing(region.bubble_mask(), StageKind::BubbleSeg) && !is_loose_text(planner, region)
                || found_by_clean(Issue::MissingBubbleMask),
        ),
        (
            Issue::ProtectedArtOverlap,
            found_by_clean(Issue::ProtectedArtOverlap),
        ),
        (Issue::InpaintFailed, found_by_clean(Issue::InpaintFailed)),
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
    if is_unconfirmed_sfx(region, MIN_SFX_CONFIDENCE) {
        issues.insert(Issue::LowOcrConfidence);
    }
    issues
}

/// Diálogo, pensamiento o narración escrito fuera de todo globo y sin recuadro (§6.4,
/// D11): no le falta la máscara de globo, porque no tiene globo. Una provisional no lo
/// es. Tampoco si `bubble_seg` no está vigente: el globo puede existir.
pub(crate) fn is_loose_text(planner: &Planner<'_>, region: &TextRegion) -> bool {
    let unit = UnitKey::new(StageKind::BubbleSeg, UnitScope::Region(region.id()));
    region.kind().value().is_cleanable()
        && region.bubble_mask().value().is_none()
        && planner
            .current(&unit)
            .is_some_and(|unit| unit.result == UnitResult::OutsideBubble(true))
}

/// Confianza desde la que se da por buena la lectura de una onomatopeya. Es provisional:
/// se eligió con textos japoneses dibujados, no con páginas reales, y se calibra en S3.6. Al
/// inglés se le aplica el mismo sin haberlo medido, y su lector calcula la confianza de
/// otra forma. No detecta un kanji cambiado por otro parecido ni una caja que incluya texto
/// vecino. Cambiarla deja obsoleto el guion solo si alguna lectura pasa de dudosa a buena o
/// al revés.
pub(crate) const MIN_SFX_CONFIDENCE: f32 = 0.85;

/// Onomatopeya cuya lectura espera a que el editor la confirme o la corrija (§6.4).
/// Despejar el texto no la confirma (§4.4), y como la confianza anterior no se conserva,
/// vale para cualquiera despejada. Sin leer todavía no hay nada que confirmar.
///
/// Es la única regla: `translate` debe usarla, con [`MIN_SFX_CONFIDENCE`], para dejar la
/// región fuera del lote y su texto fuera del guion (§6.5).
pub(crate) fn is_unconfirmed_sfx(region: &TextRegion, min_confidence: f32) -> bool {
    let is_unconfirmed = match region.source_text().state() {
        FieldState::Unset => false,
        FieldState::ClearedByHuman { .. } => true,
        FieldState::Set(text) => {
            !text.is_protected()
                && text
                    .confidence()
                    .is_none_or(|confidence| confidence.value() < min_confidence)
        }
    };
    *region.kind().value() == RegionKind::SfxFloating && is_unconfirmed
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
