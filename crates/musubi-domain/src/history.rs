//! Deshacer y rehacer por campos (§4.4, §6.2).
//!
//! Deshacer un comando no devuelve la entidad a su estado anterior: restaura
//! solo los campos que cambió el comando ([`EditorialField`]). Así se
//! conserva lo que otras confirmaciones hicieron después en los demás.
//!
//! Para cada campo se comparan tres valores: `from`, el que dejó el comando;
//! `to`, el que hay que recuperar; y el actual. Al rehacer, `from` y `to` se
//! intercambian.
//!
//! * `from == to`: el comando no tocó el campo y conserva su valor actual.
//! * El actual sigue siendo `from`, o es automático: se restaura `to` completo,
//!   con su procedencia, su marca de liberado y su huella de entradas.
//! * El actual es otra decisión humana: no se cambia nada y se devuelve un
//!   [`FieldConflict`].
//!
//! Un valor es *automático* si no contiene trabajo del editor: un campo sin
//! valor o propuesto por una etapa, una revisión `Pending` o la ausencia de
//! «sin rotulación». Un valor humano liberado sigue siendo un valor humano:
//! solo el editor pudo fijarlo y liberarlo. Una secuencia manual y un parche
//! son siempre decisiones humanas.
//!
//! Los valores derivados (ordinales, incidencias y marcas de composición) no
//! son campos editoriales: no se comparan ni se restauran, se recalculan.

use std::fmt;

use crate::fingerprint::Fingerprint;
use crate::patch::CleanPatch;
use crate::review::{Review, ReviewStatus};
use crate::tracked::{OptionalField, Tracked};

/// Campo editorial de una entidad: lo que se compara y se restaura al
/// deshacer y rehacer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EditorialField {
    /// La entidad está activa. Deshacer una creación la archiva.
    Existence,
    /// Geometría de una región o viñeta.
    Geometry,
    Kind,
    Background,
    /// Viñeta de una región.
    Panel,
    TextMask,
    BubbleMask,
    SourceText,
    Translation,
    Speaker,
    Register,
    SfxAnchor,
    /// Revisión de una región o nota.
    Review,
    RegionSequence,
    PanelSequence,
    NoteBand,
    /// Confirmación «sin rotulación» de una página.
    NoLettering,
    Term,
    Explanation,
    /// Anclaje de una nota.
    Anchor,
    Disposition,
    /// Destino propio de una nota.
    Destination,
    /// Parche de limpieza completo.
    Patch,
    /// Conflictos de reconciliación de las regiones de una página.
    RegionConflicts,
    /// Conflictos de reconciliación de las viñetas de una página.
    PanelConflicts,
}

impl EditorialField {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Existence => "existencia",
            Self::Geometry => "geometría",
            Self::Kind => "tipo",
            Self::Background => "tratamiento de fondo",
            Self::Panel => "viñeta",
            Self::TextMask => "máscara de texto",
            Self::BubbleMask => "máscara de globo",
            Self::SourceText => "texto fuente",
            Self::Translation => "traducción",
            Self::Speaker => "personaje",
            Self::Register => "registro",
            Self::SfxAnchor => "ancla",
            Self::Review => "revisión",
            Self::RegionSequence => "secuencia de regiones",
            Self::PanelSequence => "secuencia de viñetas",
            Self::NoteBand => "banda de notas",
            Self::NoLettering => "sin rotulación",
            Self::Term => "término",
            Self::Explanation => "explicación",
            Self::Anchor => "anclaje",
            Self::Disposition => "selección",
            Self::Destination => "destino",
            Self::Patch => "parche",
            Self::RegionConflicts => "conflictos de regiones",
            Self::PanelConflicts => "conflictos de viñetas",
        }
    }
}

impl fmt::Display for EditorialField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Otra decisión humana cambió el campo después del comando que se deshace o
/// se rehace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("otra decisión del editor cambió después el campo «{0}»")]
pub struct FieldConflict(pub EditorialField);

/// Valor de un campo editorial.
pub(crate) trait EditorialValue: Clone + PartialEq {
    /// Contiene trabajo del editor, aunque esté liberado para propuestas.
    fn has_human_work(&self) -> bool;
}

impl<T: Clone + PartialEq> EditorialValue for Tracked<T> {
    fn has_human_work(&self) -> bool {
        self.has_human_provenance()
    }
}

impl<T: Clone + PartialEq> EditorialValue for OptionalField<T> {
    fn has_human_work(&self) -> bool {
        !self.is_pure_proposal()
    }
}

impl EditorialValue for Review {
    fn has_human_work(&self) -> bool {
        self.status() != ReviewStatus::Pending
    }
}

/// Confirmación «sin rotulación».
impl EditorialValue for Option<Fingerprint> {
    fn has_human_work(&self) -> bool {
        self.is_some()
    }
}

/// Secuencia manual. Solo la cambia el editor, también al vaciarla.
impl<Id: Clone + PartialEq> EditorialValue for Vec<Id> {
    fn has_human_work(&self) -> bool {
        true
    }
}

impl EditorialValue for CleanPatch {
    fn has_human_work(&self) -> bool {
        true
    }
}

/// Aplica a un campo la regla del módulo.
pub(crate) fn restore_value<V: EditorialValue>(
    current: &mut V,
    from: &V,
    to: &V,
    field: EditorialField,
) -> Result<(), FieldConflict> {
    if from == to || current == to {
        return Ok(());
    }
    if current != from && current.has_human_work() {
        return Err(FieldConflict(field));
    }
    *current = to.clone();
    Ok(())
}

/// Genera para una entidad las operaciones por campos a partir de la lista
/// de sus campos editoriales.
macro_rules! editorial_fields {
    ($entity:ty { $($field:ident => $name:ident,)* }) => {
        impl $entity {
            /// Campos editoriales distintos entre `self` y `other`. Los
            /// valores derivados no cuentan.
            pub fn changed_fields(&self, other: &Self) -> Vec<$crate::history::EditorialField> {
                let mut fields = Vec::new();
                $(
                    if self.$field != other.$field {
                        fields.push($crate::history::EditorialField::$name);
                    }
                )*
                fields
            }

            /// Restaura en `self` los campos que cambian de `from` a `to` y
            /// conserva los demás (véase [`crate::history`]). Falla sin
            /// devolver ningún estado si otra decisión humana cambió uno.
            pub fn restore_fields(
                &self,
                from: &Self,
                to: &Self,
            ) -> Result<Self, $crate::history::FieldConflict> {
                let mut restored = self.clone();
                $(
                    $crate::history::restore_value(
                        &mut restored.$field,
                        &from.$field,
                        &to.$field,
                        $crate::history::EditorialField::$name,
                    )?;
                )*
                Ok(restored)
            }

            /// Primer campo con trabajo del editor que difiere de `left`, el
            /// estado que dejó un comando. Impide deshacer una creación que
            /// el editor siguió modificando.
            pub fn later_human_change(
                &self,
                left: &Self,
            ) -> Option<$crate::history::EditorialField> {
                $(
                    if self.$field != left.$field
                        && $crate::history::EditorialValue::has_human_work(&self.$field)
                    {
                        return Some($crate::history::EditorialField::$name);
                    }
                )*
                None
            }
        }
    };
}
pub(crate) use editorial_fields;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracked::{AutomaticProvenance, Proposal};

    fn auto(value: &str) -> OptionalField<String> {
        let mut field = OptionalField::unset();
        let _ = field.propose(Proposal::new(value.to_owned(), AutomaticProvenance::Llm));
        field
    }

    fn human(value: &str) -> OptionalField<String> {
        let mut field = OptionalField::unset();
        field.set_by_human(value.to_owned(), Some(Fingerprint::from_bytes([1; 32])));
        field
    }

    fn released(value: &str) -> OptionalField<String> {
        let mut field = human(value);
        let _ = field.reenable_proposals();
        field
    }

    fn cleared() -> OptionalField<String> {
        let mut field = OptionalField::unset();
        field.clear_by_human(None);
        field
    }

    #[test]
    fn a_field_is_restored_only_over_the_command_value_or_an_automatic_one() {
        let (from, to) = (human("comando"), auto("antes"));
        let field = EditorialField::Translation;
        for current in [from.clone(), auto("después"), OptionalField::unset()] {
            let mut value = current;
            restore_value(&mut value, &from, &to, field).unwrap();
            assert_eq!(value, to);
        }
        for current in [
            human("otra"),
            released("otra"),
            released("comando"),
            cleared(),
        ] {
            let mut value = current.clone();
            assert_eq!(
                restore_value(&mut value, &from, &to, field),
                Err(FieldConflict(field))
            );
            assert_eq!(value, current);
        }
    }

    #[test]
    fn an_untouched_field_keeps_any_current_value() {
        let same = human("comando");
        for current in [
            human("otra"),
            auto("otra"),
            cleared(),
            OptionalField::unset(),
        ] {
            let mut value = current.clone();
            restore_value(&mut value, &same, &same, EditorialField::Translation).unwrap();
            assert_eq!(value, current);
        }
    }

    #[test]
    fn a_withdrawn_review_is_restored_but_another_approval_is_a_conflict() {
        let revision = |byte| Fingerprint::from_bytes([byte; 32]);
        let approved = |byte| {
            let mut review = Review::pending();
            review.approve(revision(byte), revision(byte)).unwrap();
            review
        };
        let field = EditorialField::Review;
        let mut review = Review::pending();
        restore_value(&mut review, &approved(2), &approved(1), field).unwrap();
        assert_eq!(review, approved(1));
        let mut review = approved(3);
        assert_eq!(
            restore_value(&mut review, &approved(2), &approved(1), field),
            Err(FieldConflict(field))
        );
    }

    #[test]
    fn a_manual_sequence_changed_later_is_a_conflict_even_if_emptied() {
        let field = EditorialField::RegionSequence;
        let mut sequence: Vec<u8> = Vec::new();
        assert_eq!(
            restore_value(&mut sequence, &vec![1, 2], &vec![2, 1], field),
            Err(FieldConflict(field))
        );
    }
}
