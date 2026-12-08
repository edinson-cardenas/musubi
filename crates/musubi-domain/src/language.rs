//! Idiomas de origen y destino (§2.1).

/// Idioma de origen del capítulo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SourceLanguage {
    Japanese,
    English,
    /// Fase 2.
    Korean,
}

impl SourceLanguage {
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Japanese => "ja",
            Self::English => "en",
            Self::Korean => "ko",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        [Self::Japanese, Self::English, Self::Korean]
            .into_iter()
            .find(|language| language.tag() == tag)
    }
}

/// Destino editorial. `es-419` es el valor por defecto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum TargetLanguage {
    #[default]
    LatinAmericanSpanish,
    EuropeanSpanish,
}

impl TargetLanguage {
    pub const fn tag(self) -> &'static str {
        match self {
            Self::LatinAmericanSpanish => "es-419",
            Self::EuropeanSpanish => "es-ES",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        [Self::LatinAmericanSpanish, Self::EuropeanSpanish]
            .into_iter()
            .find(|language| language.tag() == tag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_round_trip_and_default_to_es_419() {
        assert_eq!(
            SourceLanguage::from_tag("ja"),
            Some(SourceLanguage::Japanese)
        );
        assert_eq!(SourceLanguage::from_tag("es"), None);
        assert_eq!(TargetLanguage::default().tag(), "es-419");
        assert_eq!(
            TargetLanguage::from_tag("es-ES"),
            Some(TargetLanguage::EuropeanSpanish)
        );
    }
}
