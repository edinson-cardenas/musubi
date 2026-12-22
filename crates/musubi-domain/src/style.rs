//! Guía de estilo de la serie y su herencia en el capítulo (§2, D3, D5).
//!
//! La serie define una [`StyleGuide`] completa a partir de los valores por
//! defecto. El capítulo la hereda y puede fijar su destino editorial
//! ([`ChapterStyle`]). Solo se modelan los ajustes que la especificación
//! declara configurables; las reglas de producto (SFX en mayúsculas,
//! protección del arte, aprobación humana, prefijo `N. del T.:`) no son parte
//! de la guía.
//!
//! **Huecos pendientes.** Estos tipos son mínimos y neutrales. Quedan por
//! decidir, con la tarea indicada:
//! * «Variantes permitidas» del capítulo (§2) y ajustes del capítulo distintos
//!   del destino: S5.2.
//! * Excepciones de serie para honoríficos y su relación con el glosario
//!   (§2.2): S5.2.
//! * Valores por defecto de `min_pt` y `max_pt`, fuentes de la guía y si el
//!   margen interior inicial del 12 % se mantiene (§6.6): S6.2.
//! * Posición de la banda de notas más allá de arriba o abajo (§4.3, §6.6) y
//!   forma de las llamadas por defecto: S6.3.
//! * Si el umbral del 92 % del relleno plano (§6.4) pertenece a la guía: S4.3.

use std::num::NonZeroU32;

use crate::language::TargetLanguage;
use crate::note::NoteDestination;
use crate::region::BackgroundTreatment;

/// Error de validación de la guía.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StyleGuideError {
    #[error("el tamaño mínimo y máximo deben ser finitos, positivos y min ≤ max")]
    InvalidFontSizeRange,
    #[error("el margen interior debe ser un número finito en [0, 0.5)")]
    InvalidInnerMargin,
}

/// Prefijo obligatorio de toda nota (§2.5). No es configurable.
pub const NOTE_PREFIX: &str = "N. del T.:";

/// Longitud máxima por defecto de una nota, en caracteres (§2.5).
pub const DEFAULT_NOTE_MAX_CHARS: NonZeroU32 = match NonZeroU32::new(220) {
    Some(value) => value,
    None => unreachable!(),
};

/// Error de una explicación de nota respecto de la guía (§2.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoteTextError {
    #[error("la nota debe empezar por «N. del T.:»")]
    MissingPrefix,
    #[error("la nota tiene {length} caracteres y el máximo es {max}")]
    TooLong { length: usize, max: u32 },
}

/// Honoríficos (§2.2, D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HonorificPolicy {
    /// Conservar los honoríficos. Solo la guía puede pedir lo contrario.
    pub preserve: bool,
    /// Minúscula cuando el honorífico va solo, salvo a comienzo de frase.
    pub standalone_lowercase: bool,
    pub italic: bool,
    /// Romanización Hepburn con macrones; por defecto sin ellos.
    pub macrons: bool,
}

impl Default for HonorificPolicy {
    fn default() -> Self {
        Self {
            preserve: true,
            standalone_lowercase: true,
            italic: false,
            macrons: false,
        }
    }
}

/// Par de comillas de apertura y cierre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QuotePair {
    pub open: char,
    pub close: char,
}

/// Comillas (§2.6): por defecto « » con “ ” anidadas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QuoteStyle {
    pub primary: QuotePair,
    pub nested: QuotePair,
}

impl Default for QuoteStyle {
    fn default() -> Self {
        Self {
            primary: QuotePair {
                open: '«',
                close: '»',
            },
            nested: QuotePair {
                open: '“',
                close: '”',
            },
        }
    }
}

/// Notas del traductor (§2.5, D5).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NotePolicy {
    /// Longitud máxima de la explicación, en caracteres Unicode.
    pub max_chars: NonZeroU32,
    /// Cintillo por página o agrupadas al final del capítulo.
    pub destination: NoteDestination,
}

impl Default for NotePolicy {
    fn default() -> Self {
        Self {
            max_chars: DEFAULT_NOTE_MAX_CHARS,
            destination: NoteDestination::Page,
        }
    }
}

impl NotePolicy {
    /// Comprueba el prefijo fijo y la longitud de una explicación.
    pub fn check_explanation(&self, explanation: &str) -> Result<(), NoteTextError> {
        if !explanation.starts_with(NOTE_PREFIX) {
            return Err(NoteTextError::MissingPrefix);
        }
        let length = explanation.chars().count();
        if length > self.max_chars.get() as usize {
            return Err(NoteTextError::TooLong {
                length,
                max: self.max_chars.get(),
            });
        }
        Ok(())
    }
}

/// Tratamiento propuesto para `BackgroundText` (§2.4). Por defecto se propone
/// etiqueta si el texto es relevante y descarte si es decorativo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BackgroundPolicy {
    pub relevant: BackgroundTreatment,
    pub decorative: BackgroundTreatment,
}

impl Default for BackgroundPolicy {
    fn default() -> Self {
        Self {
            relevant: BackgroundTreatment::Label,
            decorative: BackgroundTreatment::Ignore,
        }
    }
}

/// Intervalo de tamaños de fuente en puntos (§6.6).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontSizeRange {
    min_pt: f32,
    max_pt: f32,
}

impl FontSizeRange {
    pub fn new(min_pt: f32, max_pt: f32) -> Result<Self, StyleGuideError> {
        if min_pt.is_finite() && max_pt.is_finite() && min_pt > 0.0 && min_pt <= max_pt {
            Ok(Self { min_pt, max_pt })
        } else {
            Err(StyleGuideError::InvalidFontSizeRange)
        }
    }

    pub const fn min_pt(self) -> f32 {
        self.min_pt
    }

    pub const fn max_pt(self) -> f32 {
        self.max_pt
    }
}

/// Margen interior del área útil como fracción del lado menor de la caja.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarginRatio(f32);

impl MarginRatio {
    pub fn new(value: f32) -> Result<Self, StyleGuideError> {
        if value.is_finite() && (0.0..0.5).contains(&value) {
            Ok(Self(value))
        } else {
            Err(StyleGuideError::InvalidInnerMargin)
        }
    }

    pub const fn value(self) -> f32 {
        self.0
    }
}

impl Default for MarginRatio {
    /// Valor inicial para la prueba: 12 % (§6.6).
    fn default() -> Self {
        Self(0.12)
    }
}

/// Ajustes tipográficos de la guía.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TypographyGuide {
    /// `min_pt` y `max_pt`. La especificación no fija valores por defecto;
    /// `None` significa que la guía aún no los define.
    pub font_size: Option<FontSizeRange>,
    pub inner_margin: MarginRatio,
}

/// Guía de estilo efectiva. Sus componentes se validan al construirse.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StyleGuide {
    pub target: TargetLanguage,
    pub honorifics: HonorificPolicy,
    pub quotes: QuoteStyle,
    pub notes: NotePolicy,
    pub background: BackgroundPolicy,
    pub typography: TypographyGuide,
}

/// Parte lingüística de una guía de estilo: lo que condiciona el texto que se
/// pide a la biblia y a la traducción (§2, §6.5).
///
/// No incluye la tipografía ni el destino de las notas, que solo cambian la
/// composición. Un cambio en ellos no debe dejar obsoleta una propuesta
/// remota (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinguisticGuide {
    pub target: TargetLanguage,
    pub honorifics: HonorificPolicy,
    pub quotes: QuoteStyle,
    /// Longitud máxima de la explicación de una nota.
    pub note_max_chars: NonZeroU32,
    pub background: BackgroundPolicy,
}

/// Ajustes propios del capítulo sobre la guía de la serie (§2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ChapterStyle {
    /// Destino editorial del capítulo; `None` hereda el de la serie.
    pub target: Option<TargetLanguage>,
}

impl StyleGuide {
    /// Guía efectiva del capítulo: la de la serie con los ajustes del capítulo.
    pub fn for_chapter(&self, chapter: &ChapterStyle) -> Self {
        let mut effective = self.clone();
        if let Some(target) = chapter.target {
            effective.target = target;
        }
        effective
    }

    /// Parte lingüística de la guía.
    pub fn linguistic(&self) -> LinguisticGuide {
        // La desestructuración completa obliga a decidir si un ajuste nuevo
        // de la guía condiciona el texto.
        let Self {
            target,
            honorifics,
            quotes,
            notes:
                NotePolicy {
                    max_chars,
                    destination: _,
                },
            background,
            typography: _,
        } = self;
        LinguisticGuide {
            target: *target,
            honorifics: *honorifics,
            quotes: *quotes,
            note_max_chars: *max_chars,
            background: *background,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_specification() {
        let guide = StyleGuide::default();
        assert_eq!(guide.target, TargetLanguage::LatinAmericanSpanish);
        assert!(guide.honorifics.preserve);
        assert!(guide.honorifics.standalone_lowercase);
        assert!(!guide.honorifics.italic);
        assert_eq!(guide.quotes.primary.open, '«');
        assert_eq!(guide.quotes.nested.close, '”');
        assert_eq!(guide.notes.max_chars.get(), 220);
        assert_eq!(guide.notes.destination, NoteDestination::Page);
        assert_eq!(guide.background.relevant, BackgroundTreatment::Label);
        assert_eq!(guide.background.decorative, BackgroundTreatment::Ignore);
        assert_eq!(guide.typography.inner_margin.value(), 0.12);
        assert_eq!(guide.typography.font_size, None);
    }

    #[test]
    fn the_chapter_inherits_the_series_guide_and_may_set_its_target() {
        let mut series = StyleGuide::default();
        series.honorifics.italic = true;
        let inherited = series.for_chapter(&ChapterStyle::default());
        assert_eq!(inherited, series);
        let spain = series.for_chapter(&ChapterStyle {
            target: Some(TargetLanguage::EuropeanSpanish),
        });
        assert_eq!(spain.target, TargetLanguage::EuropeanSpanish);
        assert!(spain.honorifics.italic);
    }

    #[test]
    fn the_linguistic_guide_ignores_composition_settings() {
        let guide = StyleGuide::default();
        let mut composition = guide.clone();
        composition.typography.font_size = Some(FontSizeRange::new(8.0, 14.0).unwrap());
        composition.typography.inner_margin = MarginRatio::new(0.2).unwrap();
        composition.notes.destination = NoteDestination::ChapterEnd;
        assert_eq!(composition.linguistic(), guide.linguistic());

        let changes: [fn(&mut StyleGuide); 5] = [
            |guide| guide.target = TargetLanguage::EuropeanSpanish,
            |guide| guide.honorifics.italic = true,
            |guide| guide.quotes.primary.open = '“',
            |guide| guide.notes.max_chars = NonZeroU32::new(100).unwrap(),
            |guide| guide.background.decorative = BackgroundTreatment::Label,
        ];
        for change in changes {
            let mut changed = guide.clone();
            change(&mut changed);
            assert_ne!(changed.linguistic(), guide.linguistic());
        }
    }

    #[test]
    fn validates_typography() {
        assert!(FontSizeRange::new(8.0, 14.0).is_ok());
        assert!(FontSizeRange::new(8.0, 8.0).is_ok());
        assert_eq!(
            FontSizeRange::new(14.0, 8.0),
            Err(StyleGuideError::InvalidFontSizeRange)
        );
        assert_eq!(
            FontSizeRange::new(0.0, 8.0),
            Err(StyleGuideError::InvalidFontSizeRange)
        );
        assert_eq!(
            MarginRatio::new(f32::NAN),
            Err(StyleGuideError::InvalidInnerMargin)
        );
        assert_eq!(
            MarginRatio::new(0.5),
            Err(StyleGuideError::InvalidInnerMargin)
        );
    }

    #[test]
    fn checks_the_fixed_prefix_and_a_configurable_length() {
        let policy = NotePolicy::default();
        let short = NotePolicy {
            max_chars: NonZeroU32::new(12).unwrap(),
            ..NotePolicy::default()
        };
        assert_eq!(short.check_explanation("N. del T.: X"), Ok(()));
        assert_eq!(
            short.check_explanation("N. del T.: XY"),
            Err(NoteTextError::TooLong {
                length: 13,
                max: 12
            })
        );
        assert_eq!(
            policy.check_explanation("Nota: festival escolar."),
            Err(NoteTextError::MissingPrefix)
        );
        assert_eq!(
            policy.check_explanation("N. del T.: Festival escolar."),
            Ok(())
        );
        assert_eq!(
            policy.check_explanation("Festival escolar."),
            Err(NoteTextError::MissingPrefix)
        );
        // 220 caracteres con tildes caben aunque ocupen más bytes.
        let exact = format!("N. del T.:{}", "á".repeat(210));
        assert_eq!(policy.check_explanation(&exact), Ok(()));
        let long = format!("{exact}é");
        assert_eq!(
            policy.check_explanation(&long),
            Err(NoteTextError::TooLong {
                length: 221,
                max: 220
            })
        );
    }
}
