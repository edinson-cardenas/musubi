//! Regiones de texto (§4.3).

use std::collections::BTreeSet;

use crate::asset::MaskRef;
use crate::fingerprint::Fingerprint;
use crate::geometry::{Point, RegionGeometry};
use crate::history::editorial_fields;
use crate::id::{CharacterId, PageId, PanelId, RegionId};
use crate::issue::Issue;
use crate::review::{Review, ReviewError};
use crate::text::EditorialText;
use crate::tracked::{FieldEditor, OptionalField, RequiredFieldEditor, StateError, Tracked};

/// Tipo editorial de una región.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RegionKind {
    DialogueBubble,
    ThoughtBubble,
    NarrationBox,
    SfxFloating,
    BackgroundText,
    /// Descartada por el editor.
    Ignore,
}

impl RegionKind {
    pub const ALL: [Self; 6] = [
        Self::DialogueBubble,
        Self::ThoughtBubble,
        Self::NarrationBox,
        Self::SfxFloating,
        Self::BackgroundText,
        Self::Ignore,
    ];

    /// Tipos que se limpian y se rotulan (§4.3, §6.4).
    pub const fn is_cleanable(self) -> bool {
        matches!(
            self,
            Self::DialogueBubble | Self::ThoughtBubble | Self::NarrationBox
        )
    }

    /// Tipos cuyo arte queda protegido de la limpieza automática (§6.4).
    pub const fn protects_art(self) -> bool {
        !self.is_cleanable()
    }

    /// Nombre en los contratos JSON (Apéndice A).
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::DialogueBubble => "DialogueBubble",
            Self::ThoughtBubble => "ThoughtBubble",
            Self::NarrationBox => "NarrationBox",
            Self::SfxFloating => "SfxFloating",
            Self::BackgroundText => "BackgroundText",
            Self::Ignore => "Ignore",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.wire_name() == name)
    }
}

/// Tratamiento de `BackgroundText` (§2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BackgroundTreatment {
    Label,
    Note,
    Ignore,
}

impl BackgroundTreatment {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Label => "Label",
            Self::Note => "Note",
            Self::Ignore => "Ignore",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<Self> {
        [Self::Label, Self::Note, Self::Ignore]
            .into_iter()
            .find(|treatment| treatment.wire_name() == name)
    }
}

/// Registro de trato (Apéndice A.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Register {
    Tu,
    Usted,
    Vosotros,
    Ustedes,
}

impl Register {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Tu => "tu",
            Self::Usted => "usted",
            Self::Vosotros => "vosotros",
            Self::Ustedes => "ustedes",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<Self> {
        [Self::Tu, Self::Usted, Self::Vosotros, Self::Ustedes]
            .into_iter()
            .find(|register| register.wire_name() == name)
    }
}

/// `Ignore` solo lo fija el editor (§4.3, §4.4).
fn editor_only_kind(kind: &RegionKind) -> bool {
    *kind == RegionKind::Ignore
}

/// Región de texto de una página (§4.3).
///
/// Los campos son privados. Se leen con métodos homónimos y solo cambian con
/// propuestas y acciones editoriales mediante los editores `*_mut`, que no
/// permiten asignar un estado arbitrario. Una propuesta automática de
/// `RegionKind::Ignore` se rechaza: solo el editor descarta una región.
///
/// El progreso no se almacena aquí: se deriva con
/// [`crate::progress::Stage::from_units`] a partir de los estados de sus
/// unidades de trabajo, que se guardan por separado (§5).
#[derive(Debug, Clone, PartialEq)]
pub struct TextRegion {
    id: RegionId,
    page_id: PageId,
    panel_id: OptionalField<PanelId>,
    geometry: Tracked<RegionGeometry>,
    kind: Tracked<RegionKind>,
    background: OptionalField<BackgroundTreatment>,
    text_mask: OptionalField<MaskRef>,
    bubble_mask: OptionalField<MaskRef>,
    reading_order: u32,
    source_text: OptionalField<EditorialText>,
    translation: OptionalField<EditorialText>,
    speaker: OptionalField<CharacterId>,
    register: OptionalField<Register>,
    sfx_anchor: OptionalField<Point>,
    review: Review,
    issues: BTreeSet<Issue>,
}

/// Todos los campos de una región, para persistirla y reconstruirla.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRegionParts {
    pub id: RegionId,
    pub page_id: PageId,
    pub panel_id: OptionalField<PanelId>,
    pub geometry: Tracked<RegionGeometry>,
    pub kind: Tracked<RegionKind>,
    pub background: OptionalField<BackgroundTreatment>,
    pub text_mask: OptionalField<MaskRef>,
    pub bubble_mask: OptionalField<MaskRef>,
    pub reading_order: u32,
    pub source_text: OptionalField<EditorialText>,
    pub translation: OptionalField<EditorialText>,
    pub speaker: OptionalField<CharacterId>,
    pub register: OptionalField<Register>,
    pub sfx_anchor: OptionalField<Point>,
    pub review: Review,
    pub issues: BTreeSet<Issue>,
}

macro_rules! optional_accessors {
    ($($field:ident, $field_mut:ident: $ty:ty;)*) => {
        $(
            pub fn $field(&self) -> &OptionalField<$ty> {
                &self.$field
            }

            pub fn $field_mut(&mut self) -> FieldEditor<'_, $ty> {
                FieldEditor::new(&mut self.$field)
            }
        )*
    };
}

impl TextRegion {
    /// Región nueva: detectada (geometría y tipo propuestos) o creada por el
    /// editor. Los campos opcionales quedan `Unset`. Rechaza un `Ignore` que
    /// no proceda del editor.
    pub fn new(
        id: RegionId,
        page_id: PageId,
        geometry: Tracked<RegionGeometry>,
        kind: Tracked<RegionKind>,
        reading_order: u32,
    ) -> Result<Self, StateError> {
        Self::from_persisted(TextRegionParts {
            id,
            page_id,
            panel_id: OptionalField::unset(),
            geometry,
            kind,
            background: OptionalField::unset(),
            text_mask: OptionalField::unset(),
            bubble_mask: OptionalField::unset(),
            reading_order,
            source_text: OptionalField::unset(),
            translation: OptionalField::unset(),
            speaker: OptionalField::unset(),
            register: OptionalField::unset(),
            sfx_anchor: OptionalField::unset(),
            review: Review::pending(),
            issues: BTreeSet::new(),
        })
    }

    /// Reconstrucción desde persistencia.
    pub fn from_persisted(parts: TextRegionParts) -> Result<Self, StateError> {
        if editor_only_kind(parts.kind.value()) && !parts.kind.has_human_provenance() {
            return Err(StateError::EditorOnlyValue);
        }
        Ok(Self {
            id: parts.id,
            page_id: parts.page_id,
            panel_id: parts.panel_id,
            geometry: parts.geometry,
            kind: parts.kind,
            background: parts.background,
            text_mask: parts.text_mask,
            bubble_mask: parts.bubble_mask,
            reading_order: parts.reading_order,
            source_text: parts.source_text,
            translation: parts.translation,
            speaker: parts.speaker,
            register: parts.register,
            sfx_anchor: parts.sfx_anchor,
            review: parts.review,
            issues: parts.issues,
        })
    }

    pub fn into_parts(self) -> TextRegionParts {
        TextRegionParts {
            id: self.id,
            page_id: self.page_id,
            panel_id: self.panel_id,
            geometry: self.geometry,
            kind: self.kind,
            background: self.background,
            text_mask: self.text_mask,
            bubble_mask: self.bubble_mask,
            reading_order: self.reading_order,
            source_text: self.source_text,
            translation: self.translation,
            speaker: self.speaker,
            register: self.register,
            sfx_anchor: self.sfx_anchor,
            review: self.review,
            issues: self.issues,
        }
    }

    pub const fn id(&self) -> RegionId {
        self.id
    }

    pub const fn page_id(&self) -> PageId {
        self.page_id
    }

    pub const fn geometry(&self) -> &Tracked<RegionGeometry> {
        &self.geometry
    }

    pub fn geometry_mut(&mut self) -> RequiredFieldEditor<'_, RegionGeometry> {
        RequiredFieldEditor::new(&mut self.geometry)
    }

    pub const fn kind(&self) -> &Tracked<RegionKind> {
        &self.kind
    }

    /// Las propuestas de `Ignore` se rechazan con
    /// [`crate::tracked::ProposalOutcome::RejectedEditorOnlyValue`].
    pub fn kind_mut(&mut self) -> RequiredFieldEditor<'_, RegionKind> {
        RequiredFieldEditor::with_editor_only(&mut self.kind, editor_only_kind)
    }

    optional_accessors! {
        panel_id, panel_id_mut: PanelId;
        background, background_mut: BackgroundTreatment;
        text_mask, text_mask_mut: MaskRef;
        bubble_mask, bubble_mask_mut: MaskRef;
        source_text, source_text_mut: EditorialText;
        translation, translation_mut: EditorialText;
        speaker, speaker_mut: CharacterId;
        register, register_mut: Register;
        sfx_anchor, sfx_anchor_mut: Point;
    }

    /// Ordinal derivado en la página; no es identidad.
    pub const fn reading_order(&self) -> u32 {
        self.reading_order
    }

    /// El pipeline renumera el ordinal respetando las secuencias del editor.
    pub fn set_reading_order(&mut self, reading_order: u32) {
        self.reading_order = reading_order;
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

    /// Devuelve la revisión a `Pending` si cambió la revisión vigente.
    pub fn withdraw_review_if_outdated(&mut self, current: Fingerprint) -> bool {
        self.review.withdraw_if_outdated(current)
    }

    /// Devuelve la revisión a `Pending` porque cambió una entrada editorial
    /// de la región. Devuelve `true` si estaba revisada o aprobada.
    pub fn withdraw_review(&mut self) -> bool {
        let withdrawn = self.review != Review::pending();
        self.review.withdraw();
        withdrawn
    }

    /// Incidencias derivadas por el pipeline; no son decisiones editoriales.
    pub const fn issues(&self) -> &BTreeSet<Issue> {
        &self.issues
    }

    pub fn issues_mut(&mut self) -> &mut BTreeSet<Issue> {
        &mut self.issues
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) no altera
    /// el estado reservado al editor (§4.4): identidad y página, decisiones
    /// humanas de sus campos (protegidas o despejadas) y su revisión o
    /// aprobación. El ordinal derivado y las incidencias pueden cambiar.
    pub fn preserves_human_decisions(&self, after: &Self) -> bool {
        self.id == after.id
            && self.page_id == after.page_id
            && self.geometry.preserves_human_decision(&after.geometry)
            && self.kind.preserves_human_decision(&after.kind)
            && self.panel_id.preserves_human_decision(&after.panel_id)
            && self.background.preserves_human_decision(&after.background)
            && self.text_mask.preserves_human_decision(&after.text_mask)
            && self
                .bubble_mask
                .preserves_human_decision(&after.bubble_mask)
            && self
                .source_text
                .preserves_human_decision(&after.source_text)
            && self
                .translation
                .preserves_human_decision(&after.translation)
            && self.speaker.preserves_human_decision(&after.speaker)
            && self.register.preserves_human_decision(&after.register)
            && self.sfx_anchor.preserves_human_decision(&after.sfx_anchor)
            && self.review == after.review
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) es un
    /// efecto derivado de otro cambio (§4.4): solo retira la revisión, que
    /// pasa a `Pending`, y pone o quita las incidencias de obsolescencia
    /// [`Issue::StaleTranslation`] y [`Issue::StaleHumanField`].
    pub fn allows_derived_change(&self, after: &Self) -> bool {
        let mut expected = self.clone();
        if after.review == Review::pending() {
            expected.withdraw_review();
        }
        for issue in [Issue::StaleTranslation, Issue::StaleHumanField] {
            if after.issues.contains(&issue) {
                expected.issues.insert(issue);
            } else {
                expected.issues.remove(&issue);
            }
        }
        expected == *after
    }

    /// Comprueba que la región solo contiene valores propuestos por etapas
    /// automáticas, sin decisiones humanas, descartes, revisión ni `Ignore`
    /// (§4.4, §5). Es la condición para crearla en modo pipeline.
    pub fn is_pure_proposal(&self) -> bool {
        *self.kind.value() != RegionKind::Ignore
            && self.geometry.is_pure_proposal()
            && self.kind.is_pure_proposal()
            && self.panel_id.is_pure_proposal()
            && self.background.is_pure_proposal()
            && self.text_mask.is_pure_proposal()
            && self.bubble_mask.is_pure_proposal()
            && self.source_text.is_pure_proposal()
            && self.translation.is_pure_proposal()
            && self.speaker.is_pure_proposal()
            && self.register.is_pure_proposal()
            && self.sfx_anchor.is_pure_proposal()
            && self.review == Review::pending()
    }

    /// Algún campo contiene una decisión humana protegida: un valor `Human`
    /// no liberado (incluida una posición fijada) o un descarte. No incluye
    /// aprobaciones ni notas, que se evalúan aparte.
    pub fn has_human_field(&self) -> bool {
        self.geometry.is_protected()
            || self.kind.is_protected()
            || self.panel_id.is_human_decision()
            || self.background.is_human_decision()
            || self.text_mask.is_human_decision()
            || self.bubble_mask.is_human_decision()
            || self.source_text.is_human_decision()
            || self.translation.is_human_decision()
            || self.speaker.is_human_decision()
            || self.register.is_human_decision()
            || self.sfx_anchor.is_human_decision()
    }
}

editorial_fields!(TextRegion {
    geometry => Geometry,
    kind => Kind,
    background => Background,
    panel_id => Panel,
    text_mask => TextMask,
    bubble_mask => BubbleMask,
    source_text => SourceText,
    translation => Translation,
    speaker => Speaker,
    register => Register,
    sfx_anchor => SfxAnchor,
    review => Review,
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bubbles_and_narration_are_cleanable() {
        let cleanable: Vec<_> = RegionKind::ALL
            .into_iter()
            .filter(|kind| kind.is_cleanable())
            .collect();
        assert_eq!(
            cleanable,
            [
                RegionKind::DialogueBubble,
                RegionKind::ThoughtBubble,
                RegionKind::NarrationBox
            ]
        );
        assert!(RegionKind::SfxFloating.protects_art());
        assert!(RegionKind::BackgroundText.protects_art());
        assert!(RegionKind::Ignore.protects_art());
    }

    #[test]
    fn wire_names_round_trip() {
        for kind in RegionKind::ALL {
            assert_eq!(RegionKind::from_wire_name(kind.wire_name()), Some(kind));
        }
        assert_eq!(
            BackgroundTreatment::from_wire_name("Note"),
            Some(BackgroundTreatment::Note)
        );
        assert_eq!(
            Register::from_wire_name("vosotros"),
            Some(Register::Vosotros)
        );
        assert_eq!(Register::from_wire_name("vos"), None);
    }
}
