//! Contrato de composición: presupuesto, medida de etiquetas, escena por
//! página y sección de notas del capítulo (§5 `budget` y `typeset`, §6.4,
//! §6.6, §2.5, D5).
//!
//! La escena está en coordenadas de trabajo y conserva el texto lógico, la
//! relación entre texto y glifos, la fuente efectiva, el tamaño, la posición,
//! la rotación y el estilo. Desktop y la exportación consumen la misma
//! escena; el tamaño físico se aplica al exportar.
//!
//! La numeración de las notas llega resuelta para todo el capítulo
//! ([`NoteCallLabel`], [`NoteSection`]): la composición inserta las llamadas
//! recibidas y no renumera. La forma de calcularla (§2.5, D5) se implementa en
//! S6.3. La representación de la escena puede ajustarse con la decisión de
//! S0.5 y S6.1.

use std::fmt;
use std::num::NonZeroU32;
use std::ops::Range;

use super::AdapterFailure;
use crate::asset::AssetRef;
use crate::fingerprint::Fingerprint;
use crate::geometry::{PageDimensions, Point, RegionGeometry, WorkSize};
use crate::id::{ChapterId, NoteId, PageId, RegionId};
use crate::image::{ImageView, MaskBitmap};
use crate::issue::Issue;
use crate::note::NoteAnchor;
use crate::page::NoteBandPosition;
use crate::region::{BackgroundTreatment, RegionKind};
use crate::style::StyleGuide;
use crate::text::EditorialText;

/// Cara de fuente identificada por la huella del archivo y su índice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FontFace {
    pub fingerprint: Fingerprint,
    pub face_index: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextStyle {
    pub bold: bool,
    pub italic: bool,
}

/// Valor numérico de la escena fuera de rango.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SceneValueError {
    #[error("el tamaño de fuente debe ser finito y positivo")]
    InvalidFontSize,
    #[error("la rotación debe ser finita")]
    InvalidRotation,
}

/// Tamaño de fuente en puntos; finito y positivo.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct FontSizePt(f32);

impl FontSizePt {
    pub fn new(value: f32) -> Result<Self, SceneValueError> {
        if value.is_finite() && value > 0.0 {
            Ok(Self(value))
        } else {
            Err(SceneValueError::InvalidFontSize)
        }
    }

    pub const fn value(self) -> f32 {
        self.0
    }
}

/// Rotación en grados, sentido horario en coordenadas de trabajo; finita.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct RotationDeg(f32);

impl RotationDeg {
    pub fn new(value: f32) -> Result<Self, SceneValueError> {
        if value.is_finite() {
            Ok(Self(value))
        } else {
            Err(SceneValueError::InvalidRotation)
        }
    }

    pub const fn value(self) -> f32 {
        self.0
    }
}

/// Base de arte de la escena: el arte limpio, o el original en un borrador
/// (§6.6). La huella del recurso forma parte de la revisión de la región
/// (§4.4).
#[derive(Debug, Clone, Copy)]
pub struct ArtBase<'a> {
    /// Recurso con rol `CleanArt` o `SourceImage`.
    pub asset: AssetRef,
    pub image: ImageView<'a>,
}

#[derive(Debug, Clone, Copy)]
pub struct BudgetInput<'a> {
    pub region_id: RegionId,
    pub kind: RegionKind,
    pub geometry: &'a RegionGeometry,
    /// Máscara apta del globo; `None` si no la hay.
    pub bubble_mask: Option<&'a MaskBitmap>,
    pub style: &'a StyleGuide,
}

/// `max_chars` orientativo; `None` si no aplica al tipo de región.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BudgetOutput {
    pub max_chars: Option<NonZeroU32>,
}

/// Etiqueta que se mide antes de buscar su ancla (§6.4 «Ancla SFX»): una
/// `SfxFloating` o un `BackgroundText` tratado como `Label`.
#[derive(Debug, Clone, Copy)]
pub struct LabelMeasureInput<'a> {
    pub region_id: RegionId,
    pub kind: RegionKind,
    pub background: Option<BackgroundTreatment>,
    pub text: &'a EditorialText,
    pub style: &'a StyleGuide,
}

impl LabelMeasureInput<'_> {
    /// La región se rotula como etiqueta.
    pub fn is_label(&self) -> bool {
        match self.kind {
            RegionKind::SfxFloating => true,
            RegionKind::BackgroundText => self.background == Some(BackgroundTreatment::Label),
            _ => false,
        }
    }
}

/// Medida de una etiqueta compuesta, en píxeles de trabajo, incluido su
/// contorno.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelMeasure {
    pub size: WorkSize,
    pub rotation: RotationDeg,
}

/// Región que se compone en la página.
#[derive(Debug, Clone)]
pub struct LayoutRegion<'a> {
    pub region_id: RegionId,
    pub kind: RegionKind,
    pub background: Option<BackgroundTreatment>,
    pub geometry: &'a RegionGeometry,
    pub bubble_mask: Option<&'a MaskBitmap>,
    /// Texto traducido editable; la llamada de nota la inserta la escena.
    pub text: &'a EditorialText,
    /// Ancla de la etiqueta para SFX y texto de fondo tratado como etiqueta.
    pub label_anchor: Option<Point>,
}

/// Llamada de una nota (§2.5, D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NoteCallLabel {
    /// `*`: única nota local de la página.
    Asterisk,
    /// `1`, `2`…: varias notas locales de la página, o numeración corrida
    /// cuando la serie agrupa las notas al final del capítulo.
    Number(NonZeroU32),
    /// `C1`, `C2`…: nota trasladada al final en el modo por página.
    ChapterEnd(NonZeroU32),
}

impl fmt::Display for NoteCallLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Asterisk => f.write_str("*"),
            Self::Number(number) => write!(f, "{number}"),
            Self::ChapterEnd(number) => write!(f, "C{number}"),
        }
    }
}

/// Dónde se presenta el texto de la nota.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NoteSection {
    /// Banda de la página de la llamada.
    PageBand(PageId),
    /// Sección de notas al final del capítulo.
    ChapterEnd,
}

/// Nota incluida, pendiente o aprobada, con su llamada y sección ya
/// resueltas para todo el capítulo.
#[derive(Debug, Clone)]
pub struct ResolvedNote<'a> {
    pub note_id: NoteId,
    /// Página en la que aparece la llamada o el origen.
    pub page_id: PageId,
    pub anchor: &'a NoteAnchor,
    pub explanation: &'a EditorialText,
    /// `None` para `BackgroundText` tratado como nota: la banda identifica
    /// el origen por página y región sin insertar marcador en el arte.
    pub call: Option<NoteCallLabel>,
    pub section: NoteSection,
}

/// Composición de una página.
#[derive(Debug, Clone)]
pub struct LayoutInput<'a> {
    pub page_id: PageId,
    pub dimensions: PageDimensions,
    pub art: ArtBase<'a>,
    pub regions: Vec<LayoutRegion<'a>>,
    /// Notas cuyas llamadas o banda pertenecen a esta página.
    pub notes: Vec<ResolvedNote<'a>>,
    /// Posición fijada por el editor; `None` usa la posición por defecto.
    pub note_band: Option<NoteBandPosition>,
    pub style: &'a StyleGuide,
}

/// Composición de la sección de notas al final del capítulo.
#[derive(Debug, Clone)]
pub struct ChapterNotesInput<'a> {
    pub chapter_id: ChapterId,
    /// Dimensiones de referencia para las páginas de notas.
    pub dimensions: PageDimensions,
    /// Notas con sección `ChapterEnd`, en el orden de sus llamadas.
    pub notes: Vec<ResolvedNote<'a>>,
    pub style: &'a StyleGuide,
}

/// Glifo posicionado.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneGlyph {
    pub font: FontFace,
    pub glyph_id: u16,
    /// Origen del glifo sobre la línea base, en coordenadas de trabajo.
    pub origin: Point,
    /// Intervalo UTF-8 del texto lógico que representa.
    pub text_range: Range<usize>,
}

/// Elemento de la escena al que pertenece un bloque de texto o incidencia.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SceneTarget {
    Region(RegionId),
    Note(NoteId),
    Page(PageId),
}

/// Bloque de texto compuesto.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneRun {
    pub target: SceneTarget,
    /// Texto lógico, incluidas las llamadas insertadas.
    pub text: EditorialText,
    pub font_size: FontSizePt,
    pub rotation: RotationDeg,
    pub style: TextStyle,
    pub glyphs: Vec<SceneGlyph>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SceneIssue {
    pub target: SceneTarget,
    pub issue: Issue,
}

/// Escena compuesta de una página.
#[derive(Debug, Clone, PartialEq)]
pub struct PageScene {
    pub page_id: PageId,
    /// Huella de la base de arte sobre la que se compuso.
    pub art: Fingerprint,
    pub runs: Vec<SceneRun>,
    /// `Overflow`, `MissingGlyph`, `LayoutCollision` y colisiones de notas.
    pub issues: Vec<SceneIssue>,
}

/// Página de la sección de notas del capítulo.
#[derive(Debug, Clone, PartialEq)]
pub struct NotesPageScene {
    pub runs: Vec<SceneRun>,
    pub issues: Vec<SceneIssue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChapterNotesScene {
    pub chapter_id: ChapterId,
    pub pages: Vec<NotesPageScene>,
}

/// Motivo de una entrada rechazada por la composición.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InvalidTypesetInput {
    /// La región no se rotula como etiqueta.
    NotALabel,
    /// La base de arte no es `CleanArt` ni `SourceImage` o no es de la página.
    InvalidArtBase,
    /// La máscara no corresponde a la página.
    MaskSizeMismatch,
    /// Una nota no pertenece a la sección o página indicada.
    NoteOutOfSection,
}

/// Error de composición. `Adapter` describe la causa técnica y nunca incluye
/// texto editorial.
#[derive(Debug, thiserror::Error)]
pub enum TypesetError {
    #[error("no hay una fuente disponible para componer")]
    FontUnavailable,
    #[error("la guía no define el intervalo de tamaños de fuente")]
    MissingFontSizeRange,
    #[error("la entrada no es válida para la composición: {0:?}")]
    InvalidInput(InvalidTypesetInput),
    #[error("falló el adaptador de composición")]
    Adapter(#[source] AdapterFailure),
}

/// Composición. El desborde o un glifo ausente no son errores: se informan
/// como incidencias de la escena.
pub trait Typesetter: Send + Sync {
    fn budget(&self, input: &BudgetInput<'_>) -> Result<BudgetOutput, TypesetError>;

    /// Medida de una etiqueta SFX o de texto de fondo tratado como etiqueta,
    /// que `sfx_anchor` usa para buscar su posición (§6.4). Rechaza otras
    /// regiones con `InvalidTypesetInput::NotALabel`.
    fn measure_label(&self, input: &LabelMeasureInput<'_>) -> Result<LabelMeasure, TypesetError>;

    fn layout_page(&self, input: &LayoutInput<'_>) -> Result<PageScene, TypesetError>;

    fn layout_chapter_notes(
        &self,
        input: &ChapterNotesInput<'_>,
    ) -> Result<ChapterNotesScene, TypesetError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_labels_render_as_in_the_specification() {
        let n = |value| NonZeroU32::new(value).unwrap();
        assert_eq!(NoteCallLabel::Asterisk.to_string(), "*");
        assert_eq!(NoteCallLabel::Number(n(2)).to_string(), "2");
        assert_eq!(NoteCallLabel::ChapterEnd(n(1)).to_string(), "C1");
    }

    #[test]
    fn scene_values_reject_non_finite_numbers() {
        assert!(FontSizePt::new(9.5).is_ok());
        assert_eq!(FontSizePt::new(0.0), Err(SceneValueError::InvalidFontSize));
        assert_eq!(
            RotationDeg::new(f32::INFINITY),
            Err(SceneValueError::InvalidRotation)
        );
    }

    #[test]
    fn only_sfx_and_background_labels_are_measured_as_labels() {
        let style = StyleGuide::default();
        let text = EditorialText::new("¡BUM!");
        let input = |kind, background| LabelMeasureInput {
            region_id: RegionId::from_raw(crate::id::RawUlid::from_u128(1)),
            kind,
            background,
            text: &text,
            style: &style,
        };
        assert!(input(RegionKind::SfxFloating, None).is_label());
        assert!(input(RegionKind::BackgroundText, Some(BackgroundTreatment::Label)).is_label());
        assert!(!input(RegionKind::BackgroundText, Some(BackgroundTreatment::Note)).is_label());
        assert!(!input(RegionKind::DialogueBubble, None).is_label());
    }
}
