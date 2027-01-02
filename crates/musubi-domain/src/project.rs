//! Serie, capítulo y validación de las referencias del capítulo (§4.1).

use std::collections::{BTreeMap, BTreeSet};

use crate::asset::AssetRole;
use crate::id::{ChapterId, NoteId, PageId, PanelId, PatchId, RegionId, SeriesId};
use crate::language::SourceLanguage;
use crate::note::CulturalNote;
use crate::page::{PageContent, check_asset, check_mask};
use crate::patch::{CleanPatch, PatchAction, PatchApplicability};
use crate::style::{ChapterStyle, StyleGuide};
use crate::validation::{ElementRef, ReferenceError};

/// Serie: aporta la guía de estilo, y en el almacén el glosario y los
/// personajes, a uno o más capítulos.
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub id: SeriesId,
    pub name: String,
    pub style: StyleGuide,
}

/// Capítulo, proyecto de trabajo con páginas.
#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub id: ChapterId,
    pub series_id: SeriesId,
    pub source_language: SourceLanguage,
    pub style: ChapterStyle,
}

impl Chapter {
    /// Guía efectiva: la de la serie con los ajustes del capítulo.
    pub fn effective_style(&self, series: &Series) -> Result<StyleGuide, ReferenceError> {
        if series.id != self.series_id {
            return Err(ReferenceError::ChapterOfOtherSeries {
                chapter: self.id,
                expected: series.id,
                actual: self.series_id,
            });
        }
        Ok(series.style.for_chapter(&self.style))
    }
}

/// Capítulo con sus páginas, notas y parches. Las notas pueden anclarse en
/// una región de cualquier página del capítulo.
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterContent {
    pub chapter: Chapter,
    pub pages: Vec<PageContent>,
    pub notes: Vec<CulturalNote>,
    pub patches: Vec<CleanPatch>,
}

impl ChapterContent {
    /// Comprueba que páginas, notas y parches pertenecen al capítulo y que
    /// cada página es válida. Devuelve el primer error en orden determinista.
    pub fn validate(&self) -> Result<(), ReferenceError> {
        let mut pages = BTreeMap::new();
        let mut numbers = BTreeSet::new();
        let mut panels: BTreeSet<PanelId> = BTreeSet::new();
        let mut regions: BTreeSet<RegionId> = BTreeSet::new();
        for content in &self.pages {
            let page = &content.page;
            if page.chapter_id() != self.chapter.id {
                return Err(ReferenceError::PageOfOtherChapter {
                    page: page.id(),
                    actual: page.chapter_id(),
                });
            }
            if pages.insert(page.id(), content).is_some() {
                return Err(ReferenceError::Duplicate {
                    element: ElementRef::Page(page.id()),
                });
            }
            if !numbers.insert(page.number()) {
                return Err(ReferenceError::DuplicatePageNumber {
                    number: page.number(),
                });
            }
            content.validate()?;
            for panel in &content.panels {
                if !panels.insert(panel.id()) {
                    return Err(ReferenceError::Duplicate {
                        element: ElementRef::Panel(panel.id()),
                    });
                }
            }
            for region in &content.regions {
                if !regions.insert(region.id()) {
                    return Err(ReferenceError::Duplicate {
                        element: ElementRef::Region(region.id()),
                    });
                }
            }
        }

        let mut notes: BTreeSet<NoteId> = BTreeSet::new();
        for note in &self.notes {
            if !notes.insert(note.id()) {
                return Err(ReferenceError::Duplicate {
                    element: ElementRef::Note(note.id()),
                });
            }
            self.validate_note(note, &regions)?;
        }

        let mut patches: BTreeSet<PatchId> = BTreeSet::new();
        for patch in &self.patches {
            if !patches.insert(patch.id) {
                return Err(ReferenceError::Duplicate {
                    element: ElementRef::Patch(patch.id),
                });
            }
            validate_patch(patch, &pages)?;
        }
        Ok(())
    }

    fn validate_note(
        &self,
        note: &CulturalNote,
        regions: &BTreeSet<RegionId>,
    ) -> Result<(), ReferenceError> {
        if note.chapter_id() != self.chapter.id {
            return Err(ReferenceError::NoteOfOtherChapter {
                note: note.id(),
                actual: note.chapter_id(),
            });
        }
        for region in [note.origin_region_id(), note.anchor().value().region_id()] {
            if !regions.contains(&region) {
                return Err(ReferenceError::NoteRegionOutsideChapter {
                    note: note.id(),
                    region,
                });
            }
        }
        if !note.anchor().value().has_valid_range() {
            return Err(ReferenceError::InvalidNoteRange { note: note.id() });
        }
        Ok(())
    }
}

fn validate_patch(
    patch: &CleanPatch,
    pages: &BTreeMap<PageId, &PageContent>,
) -> Result<(), ReferenceError> {
    let Some(content) = pages.get(&patch.page_id) else {
        return Err(ReferenceError::PatchPageOutsideChapter {
            patch: patch.id,
            page: patch.page_id,
        });
    };
    let owner = ElementRef::Patch(patch.id);
    check_asset(
        owner,
        patch.page_id,
        &patch.mask.asset,
        AssetRole::PatchMask,
    )?;
    // Un parche de otra imagen se conserva sin aplicarse, aunque la nueva sea menor (§4.4).
    if patch.applicability(content.page.source().fingerprint) == PatchApplicability::Apply {
        check_mask(owner, &content.page, &patch.mask, AssetRole::PatchMask)?;
    }
    if let PatchAction::Paint(paint) = &patch.action {
        check_asset(owner, patch.page_id, paint, AssetRole::PatchPaint)?;
    }
    Ok(())
}
