//! Valores con procedencia y reglas de protección del trabajo humano (§4.3, §4.4).
//!
//! Una etapa automática solo puede entregar una [`Proposal`], cuya procedencia
//! es [`AutomaticProvenance`] y por tanto nunca `Human`. Las reglas de
//! [`Tracked::propose`] y [`OptionalField::propose`] rechazan cualquier
//! propuesta sobre un valor humano protegido o un descarte del editor. Solo
//! las acciones editoriales (`set_by_human`, `clear_by_human`,
//! `confirm_by_human`, `reenable_proposals`) cambian esas decisiones.
//!
//! **Reactivar propuestas.** El editor puede volver a habilitar las propuestas
//! en un campo. Un valor humano sigue visible, con procedencia `Human`, pero
//! queda *liberado*: ya no cuenta como decisión protegida y la siguiente
//! propuesta automática lo reemplaza. Un descarte (`ClearedByHuman`) pasa a
//! `Unset`. La acción devuelve el estado anterior para el historial.
//!
//! [`OptionalField`] es opaco: su estado se lee con [`OptionalField::state`] y
//! solo cambia mediante esas operaciones. Las entidades exponen sus campos con
//! [`FieldEditor`] y [`RequiredFieldEditor`], que no permiten asignar un valor
//! arbitrario.

use crate::fingerprint::Fingerprint;

/// Procedencia de un valor (§4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Provenance {
    Model,
    Heuristic,
    Llm,
    Human,
}

/// Procedencia admitida en una propuesta automática.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AutomaticProvenance {
    Model,
    Heuristic,
    Llm,
}

impl From<AutomaticProvenance> for Provenance {
    fn from(value: AutomaticProvenance) -> Self {
        match value {
            AutomaticProvenance::Model => Self::Model,
            AutomaticProvenance::Heuristic => Self::Heuristic,
            AutomaticProvenance::Llm => Self::Llm,
        }
    }
}

/// Confianza finita en `[0, 1]`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Confidence(f32);

/// La confianza no es un número finito entre 0 y 1.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[error("la confianza debe ser un número finito entre 0 y 1")]
pub struct InvalidConfidence;

impl Confidence {
    pub fn new(value: f32) -> Result<Self, InvalidConfidence> {
        if value.is_finite() && (0.0..=1.0).contains(&value) {
            Ok(Self(value))
        } else {
            Err(InvalidConfidence)
        }
    }

    pub const fn value(self) -> f32 {
        self.0
    }
}

/// Valor de una etapa automática que todavía no se ha aplicado.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal<T> {
    pub value: T,
    pub provenance: AutomaticProvenance,
    pub confidence: Option<Confidence>,
    /// Huella de las entradas efectivas que produjeron el valor.
    pub input_hash: Option<Fingerprint>,
}

impl<T> Proposal<T> {
    pub fn new(value: T, provenance: AutomaticProvenance) -> Self {
        Self {
            value,
            provenance,
            confidence: None,
            input_hash: None,
        }
    }

    pub fn with_confidence(mut self, confidence: Confidence) -> Self {
        self.confidence = Some(confidence);
        self
    }

    pub fn with_input_hash(mut self, input_hash: Fingerprint) -> Self {
        self.input_hash = Some(input_hash);
        self
    }
}

/// Resultado de aplicar una propuesta automática.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalOutcome {
    /// El campo aceptaba propuestas y ahora contiene el valor propuesto.
    Applied,
    /// La operación no tenía nada que retirar o proponer: el campo ya estaba
    /// en el estado destino. No es un cambio.
    Unchanged,
    /// El campo contiene un valor humano protegido y no cambia.
    RejectedHumanValue,
    /// El editor despejó el campo y no cambia.
    RejectedClearedByHuman,
    /// El valor solo lo puede fijar el editor (por ejemplo `RegionKind::Ignore`).
    RejectedEditorOnlyValue,
}

impl ProposalOutcome {
    /// `true` solo si el campo cambió de estado.
    pub const fn is_applied(self) -> bool {
        matches!(self, Self::Applied)
    }

    /// `true` si no había nada que cambiar.
    pub const fn is_unchanged(self) -> bool {
        matches!(self, Self::Unchanged)
    }
}

/// Vigencia de un valor respecto de la huella actual de sus entradas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// No hay valor ni decisión que evaluar (`Unset`).
    Empty,
    /// La huella registrada coincide con la actual.
    Current,
    /// Valor automático (o humano liberado) con entradas cambiadas; se
    /// conserva como referencia.
    StaleAutomatic,
    /// Decisión humana protegida (valor o descarte) con entradas cambiadas;
    /// se conserva y corresponde `StaleHumanField`.
    StaleHuman,
}

/// Error de una acción editorial sobre un campo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    #[error("el campo no tiene un valor ni un descarte que confirmar")]
    NothingToConfirm,
}

/// Estado persistido incoherente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StateError {
    #[error("solo un valor humano puede estar liberado para propuestas")]
    ReleasedWithoutHuman,
    #[error("un valor de procedencia humana no lleva confianza automática")]
    HumanWithConfidence,
    #[error("solo el editor puede fijar este valor")]
    EditorOnlyValue,
}

/// Forma persistida de un [`Tracked`], para reconstruirlo desde el almacén.
#[derive(Debug, Clone, PartialEq)]
pub struct PersistedTracked<T> {
    pub value: T,
    pub provenance: Provenance,
    pub confidence: Option<Confidence>,
    pub input_hash: Option<Fingerprint>,
    /// Valor humano liberado por «reactivar propuestas».
    pub released: bool,
}

/// Valor con procedencia, confianza y huella de entradas (§4.3).
#[derive(Debug, Clone, PartialEq)]
pub struct Tracked<T> {
    value: T,
    provenance: Provenance,
    confidence: Option<Confidence>,
    input_hash: Option<Fingerprint>,
    released: bool,
}

impl<T> Tracked<T> {
    /// Decisión del editor. No lleva confianza automática.
    pub fn human(value: T, input_hash: Option<Fingerprint>) -> Self {
        Self {
            value,
            provenance: Provenance::Human,
            confidence: None,
            input_hash,
            released: false,
        }
    }

    pub fn from_proposal(proposal: Proposal<T>) -> Self {
        Self {
            value: proposal.value,
            provenance: proposal.provenance.into(),
            confidence: proposal.confidence,
            input_hash: proposal.input_hash,
            released: false,
        }
    }

    /// Reconstrucción desde persistencia. No es un camino para propuestas ni
    /// para ediciones: esas usan [`Tracked::from_proposal`], `propose` y las
    /// acciones editoriales.
    pub fn from_persisted(persisted: PersistedTracked<T>) -> Result<Self, StateError> {
        let human = persisted.provenance == Provenance::Human;
        if persisted.released && !human {
            return Err(StateError::ReleasedWithoutHuman);
        }
        if human && persisted.confidence.is_some() {
            return Err(StateError::HumanWithConfidence);
        }
        Ok(Self {
            value: persisted.value,
            provenance: persisted.provenance,
            confidence: persisted.confidence,
            input_hash: persisted.input_hash,
            released: persisted.released,
        })
    }

    pub fn into_persisted(self) -> PersistedTracked<T> {
        PersistedTracked {
            value: self.value,
            provenance: self.provenance,
            confidence: self.confidence,
            input_hash: self.input_hash,
            released: self.released,
        }
    }

    pub const fn value(&self) -> &T {
        &self.value
    }

    pub fn into_value(self) -> T {
        self.value
    }

    pub const fn provenance(&self) -> Provenance {
        self.provenance
    }

    pub const fn confidence(&self) -> Option<Confidence> {
        self.confidence
    }

    pub const fn input_hash(&self) -> Option<Fingerprint> {
        self.input_hash
    }

    /// Procedencia `Human`, protegida **o liberada**. No indica que el valor
    /// esté protegido frente a propuestas: para eso se usa
    /// [`Tracked::is_protected`].
    pub fn has_human_provenance(&self) -> bool {
        self.provenance == Provenance::Human
    }

    /// Valor humano liberado: visible, pero acepta propuestas.
    pub const fn is_released(&self) -> bool {
        self.released
    }

    /// Decisión humana que ninguna etapa automática puede cambiar.
    pub fn is_protected(&self) -> bool {
        self.has_human_provenance() && !self.released
    }

    pub fn accepts_proposals(&self) -> bool {
        !self.is_protected()
    }

    /// Valor propuesto por una etapa automática: no tiene procedencia humana,
    /// ni protegida ni liberada. Es la condición para crear una entidad en
    /// modo pipeline (§4.4, §5).
    pub fn is_pure_proposal(&self) -> bool {
        !self.has_human_provenance()
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) no altera
    /// una decisión humana ni crea una (§4.4). Una decisión humana protegida
    /// debe conservarse idéntica; un valor humano liberado puede recibir una
    /// propuesta automática, pero no convertirse en una decisión protegida ni
    /// en otro valor humano. Desde un valor automático no se puede
    /// promocionar a `Human`.
    pub fn preserves_human_decision(&self, after: &Self) -> bool
    where
        T: PartialEq,
    {
        if self.is_protected() {
            self == after
        } else if self.has_human_provenance() {
            !after.has_human_provenance() || self == after
        } else {
            !after.has_human_provenance()
        }
    }

    /// Aplica una propuesta salvo que el valor sea una decisión protegida.
    pub fn propose(&mut self, proposal: Proposal<T>) -> ProposalOutcome {
        if self.is_protected() {
            return ProposalOutcome::RejectedHumanValue;
        }
        *self = Self::from_proposal(proposal);
        ProposalOutcome::Applied
    }

    /// Edición del editor: fija el valor y la huella de las entradas vistas.
    pub fn set_by_human(&mut self, value: T, input_hash: Option<Fingerprint>) {
        *self = Self::human(value, input_hash);
    }

    /// El editor confirma o adopta el valor vigente con las entradas actuales.
    /// Un valor automático adoptado pasa a ser `Human` protegido.
    pub fn confirm_by_human(&mut self, input_hash: Option<Fingerprint>) {
        self.provenance = Provenance::Human;
        self.confidence = None;
        self.input_hash = input_hash;
        self.released = false;
    }

    /// El editor vuelve a habilitar las propuestas. Un valor humano sigue
    /// visible y queda liberado. Devuelve el estado anterior.
    #[must_use = "el estado anterior se registra en el historial"]
    pub fn reenable_proposals(&mut self) -> Self
    where
        T: Clone,
    {
        let previous = self.clone();
        if self.has_human_provenance() {
            self.released = true;
        }
        previous
    }

    pub fn freshness(&self, current_inputs: Option<Fingerprint>) -> Freshness {
        if self.input_hash == current_inputs {
            Freshness::Current
        } else if self.is_protected() {
            Freshness::StaleHuman
        } else {
            Freshness::StaleAutomatic
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Slot<T> {
    Unset,
    Set(Tracked<T>),
    Cleared { input_hash: Option<Fingerprint> },
}

/// Lectura del estado de un [`OptionalField`].
#[derive(Debug, PartialEq)]
pub enum FieldState<'a, T> {
    /// Sin valor; una etapa puede proponer uno.
    Unset,
    Set(&'a Tracked<T>),
    /// El editor despejó el campo.
    ClearedByHuman {
        input_hash: Option<Fingerprint>,
    },
}

/// Forma persistida de un [`OptionalField`].
#[derive(Debug, Clone, PartialEq)]
pub enum PersistedField<T> {
    Unset,
    Set(PersistedTracked<T>),
    ClearedByHuman { input_hash: Option<Fingerprint> },
}

/// Campo opcional que distingue «sin valor» de «despejado por el editor» (§4.3).
#[derive(Debug, Clone, PartialEq)]
pub struct OptionalField<T>(Slot<T>);

impl<T> Default for OptionalField<T> {
    fn default() -> Self {
        Self::unset()
    }
}

impl<T> OptionalField<T> {
    pub const fn unset() -> Self {
        Self(Slot::Unset)
    }

    /// Reconstrucción desde persistencia.
    pub fn from_persisted(persisted: PersistedField<T>) -> Result<Self, StateError> {
        Ok(Self(match persisted {
            PersistedField::Unset => Slot::Unset,
            PersistedField::Set(tracked) => Slot::Set(Tracked::from_persisted(tracked)?),
            PersistedField::ClearedByHuman { input_hash } => Slot::Cleared { input_hash },
        }))
    }

    pub fn into_persisted(self) -> PersistedField<T> {
        match self.0 {
            Slot::Unset => PersistedField::Unset,
            Slot::Set(tracked) => PersistedField::Set(tracked.into_persisted()),
            Slot::Cleared { input_hash } => PersistedField::ClearedByHuman { input_hash },
        }
    }

    pub fn state(&self) -> FieldState<'_, T> {
        match &self.0 {
            Slot::Unset => FieldState::Unset,
            Slot::Set(tracked) => FieldState::Set(tracked),
            Slot::Cleared { input_hash } => FieldState::ClearedByHuman {
                input_hash: *input_hash,
            },
        }
    }

    pub fn value(&self) -> Option<&T> {
        self.tracked().map(Tracked::value)
    }

    pub fn tracked(&self) -> Option<&Tracked<T>> {
        match &self.0 {
            Slot::Set(tracked) => Some(tracked),
            Slot::Unset | Slot::Cleared { .. } => None,
        }
    }

    pub fn is_unset(&self) -> bool {
        matches!(self.0, Slot::Unset)
    }

    pub fn is_cleared_by_human(&self) -> bool {
        matches!(self.0, Slot::Cleared { .. })
    }

    /// Contiene una decisión humana protegida: un valor `Human` no liberado o
    /// un descarte.
    pub fn is_human_decision(&self) -> bool {
        match &self.0 {
            Slot::Set(tracked) => tracked.is_protected(),
            Slot::Cleared { .. } => true,
            Slot::Unset => false,
        }
    }

    pub fn accepts_proposals(&self) -> bool {
        !self.is_human_decision()
    }

    /// Estado de propuesta pura: `Unset` o un valor automático, sin valor
    /// humano (protegido o liberado) ni descarte del editor. Es la condición
    /// para crear una entidad en modo pipeline (§4.4, §5).
    pub fn is_pure_proposal(&self) -> bool {
        match &self.0 {
            Slot::Unset => true,
            Slot::Set(tracked) => !tracked.has_human_provenance(),
            Slot::Cleared { .. } => false,
        }
    }

    /// Comprueba que el paso de `self` (antes) a `after` (después) no altera
    /// una decisión humana ni crea una (§4.4). Un descarte del editor y un
    /// valor humano protegido deben conservarse idénticos. Un campo `Unset`,
    /// automático o con un valor humano liberado puede recibir propuestas o
    /// retirarse, pero no convertirse en un valor humano protegido ni en un
    /// descarte.
    pub fn preserves_human_decision(&self, after: &Self) -> bool
    where
        T: PartialEq,
    {
        match self.state() {
            FieldState::ClearedByHuman { .. } => self == after,
            FieldState::Set(tracked) if tracked.is_protected() => self == after,
            FieldState::Set(tracked) => match after.state() {
                FieldState::Set(next) => tracked.preserves_human_decision(next),
                FieldState::ClearedByHuman { .. } => false,
                FieldState::Unset => true,
            },
            FieldState::Unset => match after.state() {
                FieldState::Set(next) => !next.has_human_provenance(),
                FieldState::ClearedByHuman { .. } => false,
                FieldState::Unset => true,
            },
        }
    }

    /// Aplica una propuesta automática si el campo está `Unset` o contiene un
    /// valor que acepta propuestas. Nunca modifica una decisión protegida.
    pub fn propose(&mut self, proposal: Proposal<T>) -> ProposalOutcome {
        match &mut self.0 {
            Slot::Cleared { .. } => ProposalOutcome::RejectedClearedByHuman,
            Slot::Set(tracked) => tracked.propose(proposal),
            Slot::Unset => {
                self.0 = Slot::Set(Tracked::from_proposal(proposal));
                ProposalOutcome::Applied
            }
        }
    }

    /// Una etapa retira un valor que no protege una decisión humana y el
    /// campo vuelve a `Unset`, por ejemplo cuando la reconciliación archiva
    /// la viñeta a la que apuntaba (§4.4). Retira valores automáticos y
    /// valores humanos liberados, que ya aceptan que una etapa los
    /// reemplace. Nunca toca un valor humano protegido ni un descarte. Un
    /// campo `Unset` no cambia. El historial conserva el valor retirado.
    pub fn retract_proposal(&mut self) -> ProposalOutcome {
        match &self.0 {
            Slot::Cleared { .. } => ProposalOutcome::RejectedClearedByHuman,
            Slot::Set(tracked) if tracked.is_protected() => ProposalOutcome::RejectedHumanValue,
            Slot::Set(_) => {
                self.0 = Slot::Unset;
                ProposalOutcome::Applied
            }
            Slot::Unset => ProposalOutcome::Unchanged,
        }
    }

    /// Edición del editor.
    pub fn set_by_human(&mut self, value: T, input_hash: Option<Fingerprint>) {
        self.0 = Slot::Set(Tracked::human(value, input_hash));
    }

    /// Registra el descarte del editor, también si el campo ya estaba vacío.
    pub fn clear_by_human(&mut self, input_hash: Option<Fingerprint>) {
        self.0 = Slot::Cleared { input_hash };
    }

    /// Acción explícita del editor que vuelve a habilitar las propuestas. Un
    /// valor humano sigue visible y queda liberado; un descarte pasa a
    /// `Unset`. Devuelve el estado anterior para el historial.
    #[must_use = "el estado anterior se registra en el historial"]
    pub fn reenable_proposals(&mut self) -> Self
    where
        T: Clone,
    {
        let previous = self.clone();
        match &mut self.0 {
            Slot::Cleared { .. } => self.0 = Slot::Unset,
            Slot::Set(tracked) => {
                let _ = tracked.reenable_proposals();
            }
            Slot::Unset => {}
        }
        previous
    }

    /// El editor confirma el valor o el descarte vigente con las entradas
    /// actuales. Un valor automático adoptado pasa a ser `Human` protegido.
    pub fn confirm_by_human(&mut self, input_hash: Option<Fingerprint>) -> Result<(), EditError> {
        match &mut self.0 {
            Slot::Unset => Err(EditError::NothingToConfirm),
            Slot::Set(tracked) => {
                tracked.confirm_by_human(input_hash);
                Ok(())
            }
            Slot::Cleared { input_hash: stored } => {
                *stored = input_hash;
                Ok(())
            }
        }
    }

    pub fn freshness(&self, current_inputs: Option<Fingerprint>) -> Freshness {
        match &self.0 {
            Slot::Unset => Freshness::Empty,
            Slot::Set(tracked) => tracked.freshness(current_inputs),
            Slot::Cleared { input_hash } if *input_hash == current_inputs => Freshness::Current,
            Slot::Cleared { .. } => Freshness::StaleHuman,
        }
    }
}

/// Acceso de edición a un campo opcional de una entidad. Solo admite
/// propuestas y acciones editoriales; no permite asignar un estado arbitrario.
#[derive(Debug)]
pub struct FieldEditor<'a, T> {
    field: &'a mut OptionalField<T>,
}

impl<'a, T> FieldEditor<'a, T> {
    pub(crate) fn new(field: &'a mut OptionalField<T>) -> Self {
        Self { field }
    }

    pub fn get(&self) -> &OptionalField<T> {
        self.field
    }

    pub fn propose(&mut self, proposal: Proposal<T>) -> ProposalOutcome {
        self.field.propose(proposal)
    }

    /// Véase [`OptionalField::retract_proposal`].
    pub fn retract_proposal(&mut self) -> ProposalOutcome {
        self.field.retract_proposal()
    }

    pub fn set_by_human(&mut self, value: T, input_hash: Option<Fingerprint>) {
        self.field.set_by_human(value, input_hash);
    }

    pub fn clear_by_human(&mut self, input_hash: Option<Fingerprint>) {
        self.field.clear_by_human(input_hash);
    }

    #[must_use = "el estado anterior se registra en el historial"]
    pub fn reenable_proposals(&mut self) -> OptionalField<T>
    where
        T: Clone,
    {
        self.field.reenable_proposals()
    }

    pub fn confirm_by_human(&mut self, input_hash: Option<Fingerprint>) -> Result<(), EditError> {
        self.field.confirm_by_human(input_hash)
    }
}

/// Acceso de edición a un campo obligatorio de una entidad. Puede rechazar
/// como propuesta los valores que solo fija el editor.
#[derive(Debug)]
pub struct RequiredFieldEditor<'a, T> {
    field: &'a mut Tracked<T>,
    editor_only: fn(&T) -> bool,
}

impl<'a, T> RequiredFieldEditor<'a, T> {
    pub(crate) fn new(field: &'a mut Tracked<T>) -> Self {
        Self {
            field,
            editor_only: |_| false,
        }
    }

    pub(crate) fn with_editor_only(field: &'a mut Tracked<T>, editor_only: fn(&T) -> bool) -> Self {
        Self { field, editor_only }
    }

    pub fn get(&self) -> &Tracked<T> {
        self.field
    }

    pub fn propose(&mut self, proposal: Proposal<T>) -> ProposalOutcome {
        if (self.editor_only)(&proposal.value) {
            return ProposalOutcome::RejectedEditorOnlyValue;
        }
        self.field.propose(proposal)
    }

    pub fn set_by_human(&mut self, value: T, input_hash: Option<Fingerprint>) {
        self.field.set_by_human(value, input_hash);
    }

    pub fn confirm_by_human(&mut self, input_hash: Option<Fingerprint>) {
        self.field.confirm_by_human(input_hash);
    }

    #[must_use = "el estado anterior se registra en el historial"]
    pub fn reenable_proposals(&mut self) -> Tracked<T>
    where
        T: Clone,
    {
        self.field.reenable_proposals()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(byte: u8) -> Fingerprint {
        Fingerprint::from_bytes([byte; 32])
    }

    fn proposal(text: &str) -> Proposal<String> {
        Proposal::new(text.to_owned(), AutomaticProvenance::Llm)
            .with_confidence(Confidence::new(0.9).unwrap())
            .with_input_hash(hash(1))
    }

    #[test]
    fn confidence_rejects_out_of_range_values() {
        assert!(Confidence::new(0.0).is_ok());
        assert!(Confidence::new(1.0).is_ok());
        assert_eq!(Confidence::new(1.01), Err(InvalidConfidence));
        assert_eq!(Confidence::new(-0.1), Err(InvalidConfidence));
        assert_eq!(Confidence::new(f32::NAN), Err(InvalidConfidence));
    }

    #[test]
    fn unset_accepts_a_proposal_with_its_provenance() {
        let mut field = OptionalField::unset();
        assert_eq!(field.propose(proposal("hola")), ProposalOutcome::Applied);
        let tracked = field.tracked().unwrap();
        assert_eq!(tracked.value(), "hola");
        assert_eq!(tracked.provenance(), Provenance::Llm);
        assert_eq!(tracked.input_hash(), Some(hash(1)));
    }

    #[test]
    fn an_automatic_value_is_replaced_by_a_newer_proposal() {
        let mut field = OptionalField::unset();
        let _ = field.propose(proposal("uno"));
        assert!(field.propose(proposal("dos")).is_applied());
        assert_eq!(field.value().map(String::as_str), Some("dos"));
    }

    #[test]
    fn a_human_value_rejects_proposals() {
        let mut field = OptionalField::unset();
        field.set_by_human("editor".to_owned(), Some(hash(2)));
        let before = field.clone();
        assert_eq!(
            field.propose(proposal("máquina")),
            ProposalOutcome::RejectedHumanValue
        );
        assert_eq!(field, before);
        assert_eq!(
            field.state(),
            FieldState::Set(&Tracked::human("editor".to_owned(), Some(hash(2))))
        );
    }

    #[test]
    fn clearing_records_intent_even_when_already_empty_and_blocks_proposals() {
        let mut field: OptionalField<String> = OptionalField::unset();
        field.clear_by_human(Some(hash(3)));
        assert_eq!(
            field.state(),
            FieldState::ClearedByHuman {
                input_hash: Some(hash(3))
            }
        );
        assert_eq!(
            field.propose(proposal("x")),
            ProposalOutcome::RejectedClearedByHuman
        );
        assert!(field.value().is_none());
        assert!(!field.is_unset());
    }

    #[test]
    fn reenabling_a_clear_leaves_the_field_unset() {
        let mut field: OptionalField<String> = OptionalField::unset();
        field.clear_by_human(None);
        let previous = field.reenable_proposals();
        assert!(previous.is_cleared_by_human());
        assert!(field.is_unset());
        assert!(field.propose(proposal("nuevo")).is_applied());
    }

    #[test]
    fn reenabling_keeps_a_human_value_visible_until_the_next_proposal() {
        let mut field = OptionalField::unset();
        field.set_by_human("editor".to_owned(), Some(hash(2)));
        let previous = field.reenable_proposals();
        assert!(previous.is_human_decision());

        let tracked = field.tracked().unwrap();
        assert_eq!(tracked.value(), "editor");
        assert_eq!(tracked.provenance(), Provenance::Human);
        assert!(tracked.is_released());
        assert!(!field.is_human_decision());
        assert_eq!(field.freshness(Some(hash(9))), Freshness::StaleAutomatic);

        assert!(field.propose(proposal("máquina")).is_applied());
        assert_eq!(field.tracked().unwrap().provenance(), Provenance::Llm);
    }

    #[test]
    fn reenabling_a_required_field_releases_it() {
        let mut geometry = Tracked::human(1_u8, None);
        assert!(
            !geometry
                .propose(Proposal::new(2, AutomaticProvenance::Model))
                .is_applied()
        );
        let previous = geometry.reenable_proposals();
        assert!(previous.is_protected());
        assert_eq!(*geometry.value(), 1);
        assert!(
            geometry
                .propose(Proposal::new(2, AutomaticProvenance::Model))
                .is_applied()
        );
        assert_eq!(*geometry.value(), 2);
    }

    #[test]
    fn freshness_distinguishes_automatic_from_human_staleness() {
        let mut field = OptionalField::unset();
        assert_eq!(field.freshness(Some(hash(1))), Freshness::Empty);
        let _ = field.propose(proposal("auto"));
        assert_eq!(field.freshness(Some(hash(1))), Freshness::Current);
        assert_eq!(field.freshness(Some(hash(9))), Freshness::StaleAutomatic);

        field.set_by_human("humano".to_owned(), Some(hash(1)));
        assert_eq!(field.freshness(Some(hash(9))), Freshness::StaleHuman);

        field.clear_by_human(Some(hash(1)));
        assert_eq!(field.freshness(Some(hash(1))), Freshness::Current);
        assert_eq!(field.freshness(Some(hash(9))), Freshness::StaleHuman);
    }

    #[test]
    fn confirming_updates_the_input_hash_and_adopts_automatic_values() {
        let mut field = OptionalField::unset();
        assert_eq!(
            field.confirm_by_human(Some(hash(5))),
            Err(EditError::NothingToConfirm)
        );
        let _ = field.propose(proposal("auto"));
        field.confirm_by_human(Some(hash(5))).unwrap();
        let tracked = field.tracked().unwrap();
        assert!(tracked.is_protected());
        assert_eq!(tracked.confidence(), None);
        assert_eq!(field.freshness(Some(hash(5))), Freshness::Current);

        field.clear_by_human(Some(hash(5)));
        field.confirm_by_human(Some(hash(6))).unwrap();
        assert_eq!(
            field.state(),
            FieldState::ClearedByHuman {
                input_hash: Some(hash(6))
            }
        );
    }

    #[test]
    fn persisted_state_round_trips_and_rejects_incoherent_values() {
        let mut field = OptionalField::unset();
        field.set_by_human(7_u8, Some(hash(1)));
        let _ = field.reenable_proposals();
        let persisted = field.clone().into_persisted();
        assert_eq!(OptionalField::from_persisted(persisted), Ok(field));

        let released_model = PersistedTracked {
            value: 1_u8,
            provenance: Provenance::Model,
            confidence: None,
            input_hash: None,
            released: true,
        };
        assert_eq!(
            Tracked::from_persisted(released_model),
            Err(StateError::ReleasedWithoutHuman)
        );
        let human_with_confidence = PersistedTracked {
            value: 1_u8,
            provenance: Provenance::Human,
            confidence: Some(Confidence::new(0.5).unwrap()),
            input_hash: None,
            released: false,
        };
        assert_eq!(
            Tracked::from_persisted(human_with_confidence),
            Err(StateError::HumanWithConfidence)
        );
    }

    #[test]
    fn required_editor_rejects_editor_only_proposals() {
        let mut kind = Tracked::from_proposal(Proposal::new(1_u8, AutomaticProvenance::Heuristic));
        let outcome = RequiredFieldEditor::with_editor_only(&mut kind, |value| *value == 0)
            .propose(Proposal::new(0, AutomaticProvenance::Model));
        assert_eq!(outcome, ProposalOutcome::RejectedEditorOnlyValue);
        assert_eq!(*kind.value(), 1);
        RequiredFieldEditor::with_editor_only(&mut kind, |value| *value == 0).set_by_human(0, None);
        assert_eq!(*kind.value(), 0);
    }

    #[test]
    fn retracting_only_removes_values_that_do_not_protect_a_human_decision() {
        let mut automatic = OptionalField::unset();
        assert!(automatic.propose(proposal("auto")).is_applied());
        assert_eq!(automatic.retract_proposal(), ProposalOutcome::Applied);
        assert!(automatic.is_unset());
        assert_eq!(automatic.retract_proposal(), ProposalOutcome::Unchanged);

        let mut human = OptionalField::unset();
        human.set_by_human("editor".to_owned(), None);
        assert_eq!(
            human.retract_proposal(),
            ProposalOutcome::RejectedHumanValue
        );
        assert_eq!(human.value().map(String::as_str), Some("editor"));
        // Un valor humano liberado ya acepta que una etapa lo reemplace.
        let _ = human.reenable_proposals();
        assert_eq!(human.retract_proposal(), ProposalOutcome::Applied);
        assert!(human.is_unset());

        let mut cleared: OptionalField<String> = OptionalField::unset();
        cleared.clear_by_human(None);
        assert_eq!(
            cleared.retract_proposal(),
            ProposalOutcome::RejectedClearedByHuman
        );
        assert!(cleared.is_cleared_by_human());
    }
}
