//! Incidencias de revisión (§4.3) y banderas del LLM (Apéndice A.2).

/// Bandera orientativa devuelta por la pasada B (Apéndice A.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LlmFlag {
    /// `ocr_dudoso`
    DoubtfulOcr,
    /// `no_cabe`
    DoesNotFit,
    /// `ambiguo`
    Ambiguous,
    /// `juego_de_palabras`
    Wordplay,
}

impl LlmFlag {
    pub const ALL: [Self; 4] = [
        Self::DoubtfulOcr,
        Self::DoesNotFit,
        Self::Ambiguous,
        Self::Wordplay,
    ];

    /// Nombre en el contrato JSON.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::DoubtfulOcr => "ocr_dudoso",
            Self::DoesNotFit => "no_cabe",
            Self::Ambiguous => "ambiguo",
            Self::Wordplay => "juego_de_palabras",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|flag| flag.wire_name() == name)
    }
}

/// Incidencia de una región o nota (§4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Issue {
    LowKindConfidence,
    LowOcrConfidence,
    MissingBubbleMask,
    MissingTextMask,
    ProtectedArtOverlap,
    /// Falló el relleno de la región y se conservan sus píxeles (§6.4).
    InpaintFailed,
    NoSfxAnchor,
    Overflow,
    MissingGlyph,
    LayoutCollision,
    TranslationFailed,
    StaleTranslation,
    StaleHumanField,
    RegionConflict,
    NoteConflict,
    Flag(LlmFlag),
}

impl Issue {
    /// Traduce una bandera del LLM a incidencia. `ocr_dudoso` se representa
    /// una sola vez como incidencia de confianza (Apéndice A.2).
    pub const fn from_llm_flag(flag: LlmFlag) -> Self {
        match flag {
            LlmFlag::DoubtfulOcr => Self::LowOcrConfidence,
            other => Self::Flag(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn wire_names_round_trip() {
        for flag in LlmFlag::ALL {
            assert_eq!(LlmFlag::from_wire_name(flag.wire_name()), Some(flag));
        }
        assert_eq!(LlmFlag::from_wire_name("otro"), None);
    }

    #[test]
    fn doubtful_ocr_collapses_into_a_single_confidence_issue() {
        let issues: BTreeSet<_> = [LlmFlag::DoubtfulOcr, LlmFlag::Ambiguous]
            .into_iter()
            .map(Issue::from_llm_flag)
            .chain([Issue::LowOcrConfidence])
            .collect();
        assert_eq!(
            issues,
            BTreeSet::from([Issue::LowOcrConfidence, Issue::Flag(LlmFlag::Ambiguous)])
        );
    }
}
