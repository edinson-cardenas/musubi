//! Notas culturales del capítulo (§2.5, §4.3).

use std::ops::Range;

use crate::fingerprint::Fingerprint;
use crate::history::editorial_fields;
use crate::id::{ChapterId, NoteId, RegionId};
use crate::review::{Review, ReviewError};
use crate::text::EditorialText;
use crate::tracked::{FieldEditor, OptionalField, RequiredFieldEditor, StateError, Tracked};

/// Anclaje de la llamada de una nota.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NoteAnchor {
    /// Ocurrencia del término en la traducción de una región: intervalo UTF-8
    /// y huella del texto en el que se calculó.
    Text {
        region_id: RegionId,
        text_hash: Fingerprint,
        byte_range: Range<usize>,
    },
    /// `BackgroundText` tratado como nota; sin marcador sobre el arte.
    Background { region_id: RegionId },
}

impl NoteAnchor {
    pub fn region_id(&self) -> RegionId {
        match self {
            Self::Text { region_id, .. } | Self::Background { region_id } => *region_id,
        }
    }

    /// El intervalo es no vacío y está dentro del texto en límites de carácter.
    /// La huella la compara quien llama, porque el dominio no calcula hashes.
    pub fn fits_text(&self, text: &str) -> bool {
        match self {
            Self::Text { byte_range, .. } => {
                byte_range.start < byte_range.end
                    && byte_range.end <= text.len()
                    && text.is_char_boundary(byte_range.start)
                    && text.is_char_boundary(byte_range.end)
            }
            Self::Background { .. } => true,
        }
    }

    pub(crate) fn has_valid_range(&self) -> bool {
        match self {
            Self::Text { byte_range, .. } => byte_range.start < byte_range.end,
            Self::Background { .. } => true,
        }
    }
}

/// Estado editorial de una nota.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NoteDisposition {
    Candidate,
    Included,
    /// Exclusión editorial (§4.4): solo la fija el editor.
    Excluded,
}

/// `Excluded` solo lo fija el editor, igual que `RegionKind::Ignore`.
fn editor_only_disposition(disposition: &NoteDisposition) -> bool {
    *disposition == NoteDisposition::Excluded
}

/// Destino de las notas: cintillo de la página o final del capítulo (D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NoteDestination {
    Page,
    ChapterEnd,
}

/// Nota del traductor. Pertenece al capítulo y conserva la región que originó
/// la propuesta aunque su llamada termine en otra (§4.3).
///
/// Los campos son privados: se leen con métodos homónimos y los campos
/// editoriales solo cambian mediante los editores `*_mut`. Una propuesta
/// automática de [`NoteDisposition::Excluded`] se rechaza: solo el editor
/// excluye una nota.
#[derive(Debug, Clone, PartialEq)]
pub struct CulturalNote {
    id: NoteId,
    chapter_id: ChapterId,
    origin_region_id: RegionId,
    term: Tracked<EditorialText>,
    explanation: Tracked<EditorialText>,
    anchor: Tracked<NoteAnchor>,
    disposition: Tracked<NoteDisposition>,
    destination_override: OptionalField<NoteDestination>,
    review: Review,
    overflow: bool,
    collision: bool,
}

/// Todos los campos de una nota, para persistirla y reconstruirla.
#[derive(Debug, Clone, PartialEq)]
pub struct CulturalNoteParts {
    pub id: NoteId,
    pub chapter_id: ChapterId,
    pub origin_region_id: RegionId,
    pub term: Tracked<EditorialText>,
    pub explanation: Tracked<EditorialText>,
    pub anchor: Tracked<NoteAnchor>,
    pub disposition: Tracked<NoteDisposition>,
    pub destination_override: OptionalField<NoteDestination>,
    pub review: Review,
    pub overflow: bool,
    pub collision: bool,
}

impl CulturalNote {
    /// Nota nueva, propuesta por una etapa o creada por el editor. Rechaza un
    /// `Excluded` que no proceda del editor.
    pub fn new(
        id: NoteId,
        chapter_id: ChapterId,
        origin_region_id: RegionId,
        term: Tracked<EditorialText>,
        explanation: Tracked<EditorialText>,
        anchor: Tracked<NoteAnchor>,
        disposition: Tracked<NoteDisposition>,
    ) -> Result<Self, StateError> {
        Self::from_persisted(CulturalNoteParts {
            id,
            chapter_id,
            origin_region_id,
            term,
            explanation,
            anchor,
            disposition,
            destination_override: OptionalField::unset(),
            review: Review::pending(),
            overflow: false,
            collision: false,
        })
    }

    /// Reconstrucción desde persistencia, reservada al almacén. Rechaza un
    /// `Excluded` que no proceda del editor.
    pub fn from_persisted(parts: CulturalNoteParts) -> Result<Self, StateError> {
        if editor_only_disposition(parts.disposition.value())
            && !parts.disposition.has_human_provenance()
        {
            return Err(StateError::EditorOnlyValue);
        }
        Ok(Self {
            id: parts.id,
            chapter_id: parts.chapter_id,
            origin_region_id: parts.origin_region_id,
            term: parts.term,
            explanation: parts.explanation,
            anchor: parts.anchor,
            disposition: parts.disposition,
            destination_override: parts.destination_override,
            review: parts.review,
            overflow: parts.overflow,
            collision: parts.collision,
        })
    }

    pub fn into_parts(self) -> CulturalNoteParts {
        CulturalNoteParts {
            id: self.id,
            chapter_id: self.chapter_id,
            origin_region_id: self.origin_region_id,
            term: self.term,
            explanation: self.explanation,
            anchor: self.anchor,
            disposition: self.disposition,
            destination_override: self.destination_override,
            review: self.review,
            overflow: self.overflow,
            collision: self.collision,
        }
    }

    pub const fn id(&self) -> NoteId {
        self.id
    }

    pub const fn chapter_id(&self) -> ChapterId {
        self.chapter_id
    }

    pub const fn origin_region_id(&self) -> RegionId {
        self.origin_region_id
    }

    pub const fn term(&self) -> &Tracked<EditorialText> {
        &self.term
    }

    pub fn term_mut(&mut self) -> RequiredFieldEditor<'_, EditorialText> {
        RequiredFieldEditor::new(&mut self.term)
    }

    pub const fn explanation(&self) -> &Tracked<EditorialText> {
        &self.explanation
    }

    pub fn explanation_mut(&mut self) -> RequiredFieldEditor<'_, EditorialText> {
        RequiredFieldEditor::new(&mut self.explanation)
    }

    pub const fn anchor(&self) -> &Tracked<NoteAnchor> {
        &self.anchor
    }

    pub fn anchor_mut(&mut self) -> RequiredFieldEditor<'_, NoteAnchor> {
        RequiredFieldEditor::new(&mut self.anchor)
    }

    pub const fn disposition(&self) -> &Tracked<NoteDisposition> {
        &self.disposition
    }

    pub fn disposition_mut(&mut self) -> RequiredFieldEditor<'_, NoteDisposition> {
        RequiredFieldEditor::with_editor_only(&mut self.disposition, editor_only_disposition)
    }

    pub const fn destination_override(&self) -> &OptionalField<NoteDestination> {
        &self.destination_override
    }

    pub fn destination_override_mut(&mut self) -> FieldEditor<'_, NoteDestination> {
        FieldEditor::new(&mut self.destination_override)
    }

    pub const fn review(&self) -> &Review {
        &self.review
    }

    pub fn approve(&mut self, seen: Fingerprint, current: Fingerprint) -> Result<(), ReviewError> {
        self.review.approve(seen, current)
    }

    pub fn mark_reviewed(
        &mut self,
        seen: Fingerprint,
        current: Fingerprint,
    ) -> Result<(), ReviewError> {
        self.review.mark_reviewed(seen, current)
    }

    pub fn withdraw_review_if_outdated(&mut self, current: Fingerprint) -> bool {
        self.review.withdraw_if_outdated(current)
    }

    /// Devuelve la revisión a `Pending` porque cambió una entrada editorial
    /// de la nota. Devuelve `true` si estaba revisada o aprobada.
    pub fn withdraw_review(&mut self) -> bool {
        let withdrawn = self.review != Review::pending();
        self.review.withdraw();
        withdrawn
    }

    pub const fn overflow(&self) -> bool {
        self.overflow
    }

    pub const fn collision(&self) -> bool {
        self.collision
    }

    /// Resultado de componer la escena; no es una decisión editorial.
    pub fn set_layout_flags(&mut self, overflow: bool, collision: bool) {
        self.overflow = overflow;
        self.collision = collision;
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) no altera
    /// el estado reservado al editor (§4.4): identidad y región de origen,
    /// decisiones humanas de sus campos (protegidas o despejadas) y su
    /// revisión o aprobación. Las marcas de composición pueden cambiar.
    pub fn preserves_human_decisions(&self, after: &Self) -> bool {
        self.id == after.id
            && self.chapter_id == after.chapter_id
            && self.origin_region_id == after.origin_region_id
            && self.term.preserves_human_decision(&after.term)
            && self
                .explanation
                .preserves_human_decision(&after.explanation)
            && self.anchor.preserves_human_decision(&after.anchor)
            && self
                .disposition
                .preserves_human_decision(&after.disposition)
            && self
                .destination_override
                .preserves_human_decision(&after.destination_override)
            && self.review == after.review
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) es un
    /// efecto derivado de otro cambio (§4.4): solo retira la revisión, que
    /// pasa a `Pending`.
    pub fn allows_derived_change(&self, after: &Self) -> bool {
        let mut expected = self.clone();
        if after.review == Review::pending() {
            expected.withdraw_review();
        }
        expected == *after
    }

    /// Comprueba que la nota solo contiene valores propuestos por etapas
    /// automáticas, sin decisiones humanas, descartes, revisión ni
    /// `Excluded` (§4.4, §5). Es la condición para crearla en modo pipeline.
    pub fn is_pure_proposal(&self) -> bool {
        *self.disposition.value() != NoteDisposition::Excluded
            && self.term.is_pure_proposal()
            && self.explanation.is_pure_proposal()
            && self.anchor.is_pure_proposal()
            && self.disposition.is_pure_proposal()
            && self.destination_override.is_pure_proposal()
            && self.review == Review::pending()
    }

    /// Algún campo contiene una decisión humana protegida.
    pub fn has_human_field(&self) -> bool {
        self.term.is_protected()
            || self.explanation.is_protected()
            || self.anchor.is_protected()
            || self.disposition.is_protected()
            || self.destination_override.is_human_decision()
    }
}

editorial_fields!(CulturalNote {
    term => Term,
    explanation => Explanation,
    anchor => Anchor,
    disposition => Disposition,
    destination_override => Destination,
    review => Review,
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::SequentialIdGenerator;

    #[test]
    fn text_anchors_must_cover_whole_characters() {
        let mut ids = SequentialIdGenerator::new(0);
        let region_id = RegionId::generate(&mut ids);
        let anchor = |byte_range| NoteAnchor::Text {
            region_id,
            text_hash: Fingerprint::from_bytes([0; 32]),
            byte_range,
        };
        let text = "¡Llegas tarde, senpai!";
        let start = text.find("senpai").unwrap();
        assert!(anchor(start..start + 6).fits_text(text));
        // «¡» ocupa dos bytes: cortar en medio no es un límite de carácter.
        assert!(!anchor(1..3).fits_text(text));
        assert!(!anchor(start..start).fits_text(text));
        assert!(!anchor(start..text.len() + 1).fits_text(text));
        assert!(NoteAnchor::Background { region_id }.fits_text(""));
    }
}
