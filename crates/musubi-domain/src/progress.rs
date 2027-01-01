//! Estado de las unidades de trabajo y vista de progreso de una región (§4.3, §5).
//!
//! El estado de cada unidad (pendiente, vigente, obsoleta, fallida, omitida o
//! intento incierto) se guarda por separado. [`Stage`] no se almacena en la
//! región: es una vista derivada de qué salidas están vigentes.

use std::num::NonZeroU32;

use crate::fingerprint::Fingerprint;
use crate::id::{ChapterId, PageId, RegionId};

/// Etapas del pipeline (§5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StageKind {
    Ingest,
    Detect,
    BubbleSeg,
    PanelsOrder,
    Classify,
    Ocr,
    Bible,
    EffectiveClassification,
    Clean,
    Budget,
    Translate,
    ResolveNotes,
    SfxAnchor,
    Typeset,
    Export,
}

impl StageKind {
    /// Las etapas que pueden hacer peticiones remotas (§5, §6.5).
    pub const fn is_remote(self) -> bool {
        matches!(self, Self::Bible | Self::Translate)
    }
}

/// Alcance de una unidad de trabajo.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnitScope {
    Chapter(ChapterId),
    Page(PageId),
    Region(RegionId),
    /// Lote de la pasada B, identificado por sus páginas.
    Batch(Vec<PageId>),
}

/// Estado de una unidad de trabajo (§5 «Caché» y «Reanudación»).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnitStatus {
    /// Todavía no se ha ejecutado para sus entradas. Una unidad remota sin
    /// consentimiento queda en este estado (§6.5).
    Pending,
    /// Resultado confirmado para la huella vigente de sus entradas.
    Current,
    /// Resultado conservado cuyas entradas cambiaron.
    Stale,
    Failed,
    /// Omisión intencional; no es un resultado pendiente.
    Skipped,
    /// Petición remota enviada sin resultado registrado.
    Uncertain,
}

/// Estado de una unidad junto con la huella de las entradas que lo produjeron.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnitState {
    pub stage: StageKind,
    pub scope: UnitScope,
    pub status: UnitStatus,
    pub input_key: Option<Fingerprint>,
}

/// Resultado de una unidad que no es un recurso ni un campo de una entidad
/// (§5 «Caché»).
///
/// Se guarda junto con las salidas de la unidad. Una etapa posterior depende
/// de las salidas y de este valor, nunca de la huella de entradas que lo
/// produjo: si al recalcular la unidad el resultado es igual, sus
/// consumidores siguen vigentes.
///
/// Como las salidas, se conserva cuando la unidad deja de estar `Current`, y
/// una etapa posterior puede seguir leyéndolo: por ejemplo, el último
/// `max_chars` calculado o una biblia obsoleta que aún no se ha relanzado. El
/// valor no indica si está vigente; eso lo dice el [`UnitStatus`] que lo
/// acompaña, y quien lo lee decide si le basta un resultado anterior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UnitResult {
    /// La unidad no deja ningún valor fuera de sus salidas y de los campos de
    /// las entidades.
    #[default]
    None,
    /// `max_chars` calculado por `budget`. `None` es un resultado: el tipo de
    /// la región no lleva presupuesto (§6.5).
    MaxChars(Option<NonZeroU32>),
    /// Huella de un resultado que la etapa guarda con su propio formato, por
    /// ejemplo la biblia.
    Digest(Fingerprint),
    /// Si hay duda entre un tipo que se limpia y otro que protege el arte. En
    /// `classify` es la evidencia heurística y en la clasificación efectiva,
    /// el resultado de combinarla (§5). `Issue::LowKindConfidence` se calcula
    /// al leer a partir de este valor y no se guarda en la región.
    CleaningDoubt(bool),
    /// Resultado de `bubble_seg` en una región: `true` si ninguna caja `bubble`
    /// del detector la contiene y el detector no vio su texto dentro de un
    /// globo. Sin máscara de globo, un tipo que se limpia es un texto suelto si
    /// es `true` (D11); si es `false`, su globo existe y la máscara falló (§6.4).
    /// No decide el tipo ni autoriza a limpiar.
    OutsideBubble(bool),
}

impl UnitStatus {
    /// La unidad no impide avanzar en la vista de progreso: tiene un
    /// resultado vigente o se omitió de forma intencional.
    pub const fn counts_as_done(self) -> bool {
        matches!(self, Self::Current | Self::Skipped)
    }
}

/// Vista de progreso de una región (§4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    Detected,
    Recognized,
    Translated,
    Typeset,
}

/// Estados de las unidades de una región que alimentan la vista de progreso.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RegionUnits {
    pub ocr: UnitStatus,
    pub translate: UnitStatus,
    pub typeset: UnitStatus,
}

impl Stage {
    /// La etapa más avanzada con todas las anteriores hechas.
    ///
    /// Un paso cuenta como hecho si su unidad está `Current` o `Skipped`
    /// ([`UnitStatus::counts_as_done`]). `Stale`, `Failed`, `Uncertain` y
    /// `Pending` detienen la vista en el paso anterior. Una omisión
    /// intencional (por ejemplo, no traducir una región `Ignore` o un texto de
    /// fondo descartado) no deja la región atrasada: el pipeline marca esas
    /// unidades como `Skipped`, y la vista llega a `Typeset` cuando no queda
    /// nada pendiente. Que la región se publique o no lo decide la revisión,
    /// no esta vista.
    pub const fn from_units(units: RegionUnits) -> Self {
        if !units.ocr.counts_as_done() {
            Self::Detected
        } else if !units.translate.counts_as_done() {
            Self::Recognized
        } else if !units.typeset.counts_as_done() {
            Self::Translated
        } else {
            Self::Typeset
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use UnitStatus::{Current, Failed, Pending, Skipped, Stale, Uncertain};

    fn view(ocr: UnitStatus, translate: UnitStatus, typeset: UnitStatus) -> Stage {
        Stage::from_units(RegionUnits {
            ocr,
            translate,
            typeset,
        })
    }

    #[test]
    fn progress_is_derived_from_contiguous_done_units() {
        assert_eq!(view(Pending, Pending, Pending), Stage::Detected);
        assert_eq!(view(Current, Pending, Pending), Stage::Recognized);
        assert_eq!(view(Current, Current, Stale), Stage::Translated);
        assert_eq!(view(Current, Current, Current), Stage::Typeset);
        // Una traducción vigente sin OCR vigente no adelanta la vista.
        assert_eq!(view(Stale, Current, Current), Stage::Detected);
        assert_eq!(view(Current, Failed, Current), Stage::Recognized);
        assert_eq!(view(Current, Uncertain, Current), Stage::Recognized);
    }

    #[test]
    fn intentional_omissions_do_not_hold_progress_back() {
        assert_eq!(view(Current, Skipped, Skipped), Stage::Typeset);
        assert_eq!(view(Skipped, Skipped, Skipped), Stage::Typeset);
    }

    #[test]
    fn only_bible_and_translate_are_remote() {
        assert!(StageKind::Bible.is_remote());
        assert!(StageKind::Translate.is_remote());
        assert!(!StageKind::Ocr.is_remote());
    }
}
