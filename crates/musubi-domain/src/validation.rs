//! Errores de pertenencia y referencias entre entidades (§4.1).

use std::fmt;
use std::num::NonZeroU32;

use crate::asset::AssetRole;
use crate::id::{ChapterId, NoteId, PageId, PanelId, PatchId, RegionId, SeriesId};

/// Elemento al que se refiere un error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ElementRef {
    Page(PageId),
    Panel(PanelId),
    Region(RegionId),
    Note(NoteId),
    Patch(PatchId),
}

impl fmt::Display for ElementRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Page(id) => write!(f, "página {id}"),
            Self::Panel(id) => write!(f, "viñeta {id}"),
            Self::Region(id) => write!(f, "región {id}"),
            Self::Note(id) => write!(f, "nota {id}"),
            Self::Patch(id) => write!(f, "parche {id}"),
        }
    }
}

/// Una referencia no pertenece a su página o capítulo, o la geometría sale
/// de la página.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReferenceError {
    #[error("el capítulo {chapter} pertenece a la serie {actual}, no a {expected}")]
    ChapterOfOtherSeries {
        chapter: ChapterId,
        expected: SeriesId,
        actual: SeriesId,
    },
    #[error("la página {page} pertenece a otro capítulo ({actual})")]
    PageOfOtherChapter { page: PageId, actual: ChapterId },
    #[error("{element} pertenece a otra página ({actual})")]
    ElementOfOtherPage { element: ElementRef, actual: PageId },
    #[error("{element} está duplicado")]
    Duplicate { element: ElementRef },
    #[error("el número de página {number} está repetido")]
    DuplicatePageNumber { number: NonZeroU32 },
    #[error("la región {region} se asocia a la viñeta {panel}, que no está en su página")]
    PanelOutsidePage { region: RegionId, panel: PanelId },
    #[error("{owner} referencia un recurso de otra página ({asset_page})")]
    AssetOfOtherPage {
        owner: ElementRef,
        asset_page: PageId,
    },
    #[error("{owner} espera un recurso {expected:?} y recibió {found:?}")]
    WrongAssetRole {
        owner: ElementRef,
        expected: AssetRole,
        found: AssetRole,
    },
    #[error("la máscara de {owner} sale de la página")]
    MaskOutsidePage { owner: ElementRef },
    #[error("la geometría de {element} sale de la página")]
    GeometryOutsidePage { element: ElementRef },
    #[error("el ancla SFX de la región {region} sale de la página")]
    AnchorOutsidePage { region: RegionId },
    #[error("la secuencia de la página {page} contiene {element}, que no está en la página")]
    UnknownInSequence { page: PageId, element: ElementRef },
    #[error("la secuencia de la página {page} repite {element}")]
    RepeatedInSequence { page: PageId, element: ElementRef },
    #[error("la nota {note} pertenece a otro capítulo ({actual})")]
    NoteOfOtherChapter { note: NoteId, actual: ChapterId },
    #[error("la nota {note} referencia la región {region}, que no está en el capítulo")]
    NoteRegionOutsideChapter { note: NoteId, region: RegionId },
    #[error("el anclaje de la nota {note} no es un intervalo UTF-8 no vacío")]
    InvalidNoteRange { note: NoteId },
    #[error("el parche {patch} referencia la página {page}, que no está en el capítulo")]
    PatchPageOutsideChapter { patch: PatchId, page: PageId },
}
