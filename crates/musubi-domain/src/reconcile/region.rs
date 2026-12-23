//! Reconciliación de regiones de texto (§4.4).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::geometry::RegionGeometry;
use crate::id::{IdGenerator, NoteId, PageId, RegionId};
use crate::issue::Issue;
use crate::note::CulturalNote;
use crate::order::derive_ordinals;
use crate::page::{Page, PageContent};
use crate::region::{RegionKind, TextRegion};
use crate::review::ReviewStatus;
use crate::tracked::{Proposal, Tracked};

use super::matching::{self, Candidate};
use super::{
    ExistingOutcome, Intervention, ReconcileError, ReconciliationConflict, ReconciliationPlan,
    cmp_geometry_proposal, cmp_proposal_meta,
};

/// Región detectada: geometría y tipo propuestos por el detector.
#[derive(Debug, Clone, PartialEq)]
pub struct RegionDetection {
    pub geometry: Proposal<RegionGeometry>,
    /// No puede ser `Ignore`, que solo fija el editor.
    pub kind: Proposal<RegionKind>,
}

impl RegionDetection {
    /// Región nueva con la geometría y el tipo detectados como propuestas. El
    /// ordinal se deriva después. Falla con
    /// [`ReconcileError::InvalidDetection`] si el tipo solo lo fija el editor.
    pub fn to_region(&self, id: RegionId, page_id: PageId) -> Result<TextRegion, ReconcileError> {
        TextRegion::new(
            id,
            page_id,
            Tracked::from_proposal(self.geometry.clone()),
            Tracked::from_proposal(self.kind.clone()),
            0,
        )
        .map_err(|_| ReconcileError::InvalidDetection)
    }

    fn canonical_cmp(&self, other: &Self) -> Ordering {
        cmp_geometry_proposal(&self.geometry, &other.geometry)
            .then_with(|| self.kind.value.cmp(&other.kind.value))
            .then_with(|| cmp_proposal_meta(&self.kind, &other.kind))
    }
}

/// Nota activa que origina o ancla una región de la página reconciliada,
/// con las páginas de su región de origen y de su región de anclaje. Las
/// páginas permiten calcular [`ReconciliationPlan::required_pages`] cuando
/// una de las dos regiones está en otra página.
#[derive(Debug, Clone, PartialEq)]
pub struct PageNote {
    pub note: CulturalNote,
    pub origin_page: PageId,
    pub anchor_page: PageId,
}

impl PageNote {
    fn regions(&self) -> [RegionId; 2] {
        [
            self.note.origin_region_id(),
            self.note.anchor().value().region_id(),
        ]
    }

    fn pages(&self) -> [PageId; 2] {
        [self.origin_page, self.anchor_page]
    }
}

pub type RegionPlan = ReconciliationPlan<RegionId, RegionDetection>;
pub type RegionConflictRecord = ReconciliationConflict<RegionId, RegionDetection>;

/// Estado resultante de aplicar un [`RegionPlan`].
#[derive(Debug, Clone, PartialEq)]
pub struct RegionChanges {
    /// Estado completo de las regiones existentes que cambian: propuestas
    /// aplicadas, `RegionConflict` añadida o retirada, u ordinal renumerado.
    pub updated: Vec<TextRegion>,
    /// Regiones nuevas, en el orden canónico de sus detecciones.
    pub created: Vec<TextRegion>,
    /// Regiones que se archivan con su ID.
    pub archived: Vec<RegionId>,
    /// Notas sin intervención que originan o anclan una región archivada;
    /// se archivan con ella.
    pub archived_notes: Vec<NoteId>,
    /// Conflictos de la página tras la reconciliación. Sustituyen a los
    /// anteriores.
    pub conflicts: Vec<RegionConflictRecord>,
}

/// La nota tiene intervención editorial: una decisión humana protegida o una
/// revisión distinta de `Pending`.
pub fn note_has_intervention(note: &CulturalNote) -> bool {
    note.has_human_field() || note.review().status() != ReviewStatus::Pending
}

/// Motivos por los que una región cuenta como intervenida (véase el módulo).
/// `notes` son las notas activas del capítulo; se tienen en cuenta las que
/// originan o anclan la región.
pub fn region_intervention(
    region: &TextRegion,
    page: &Page,
    notes: &[CulturalNote],
) -> BTreeSet<Intervention> {
    intervention(region, page, notes.iter())
}

fn intervention<'a>(
    region: &TextRegion,
    page: &Page,
    mut notes: impl Iterator<Item = &'a CulturalNote>,
) -> BTreeSet<Intervention> {
    let id = region.id();
    let mut reasons = BTreeSet::new();
    if region.has_human_field() {
        reasons.insert(Intervention::HumanField);
    }
    if page.region_sequence().contains(&id) {
        reasons.insert(Intervention::FixedPosition);
    }
    if region.review().status() != ReviewStatus::Pending {
        reasons.insert(Intervention::Review);
    }
    let edited_note = notes.any(|note| {
        (note.origin_region_id() == id || note.anchor().value().region_id() == id)
            && note_has_intervention(note)
    });
    if edited_note {
        reasons.insert(Intervention::EditedNote);
    }
    reasons
}

/// Calcula el plan de reconciliación de las regiones de una página.
///
/// `content` es el estado activo de la página, `notes`, las notas activas
/// que originan o anclan alguna de sus regiones, y `previous`, los conflictos
/// persistidos de la página. Las detecciones pendientes que coinciden con una
/// propuesta anterior conservan su ID reservado; los IDs nuevos se piden a
/// `ids` en el orden canónico de las detecciones. Con el mismo estado del
/// generador y los mismos conflictos previos, las mismas entradas dan el
/// mismo plan en cualquier orden de `detections`.
///
/// Falla con [`ReconcileError::InconsistentNote`] si una nota no referencia
/// ninguna región de la página o declara otra página para una de ellas.
pub fn reconcile_regions(
    content: &PageContent,
    notes: &[PageNote],
    mut detections: Vec<RegionDetection>,
    previous: &[RegionConflictRecord],
    ids: &mut (impl IdGenerator + ?Sized),
) -> Result<RegionPlan, ReconcileError> {
    check_notes(content, notes)?;
    let dimensions = content.page.dimensions();
    for detection in &detections {
        if detection.kind.value == RegionKind::Ignore {
            return Err(ReconcileError::EditorOnlyKind);
        }
        if !dimensions.contains_geometry(&detection.geometry.value) {
            return Err(ReconcileError::DetectionOutsidePage);
        }
    }
    detections.sort_by(RegionDetection::canonical_cmp);
    let mut candidates: Vec<Candidate<RegionId>> = content
        .regions
        .iter()
        .map(|region| Candidate {
            id: region.id(),
            bbox: region.geometry().value().bbox(),
            intervened: !intervention(region, &content.page, notes.iter().map(|n| &n.note))
                .is_empty(),
            // Se mira el tipo visible: un `Ignore` sigue siendo descarte
            // aunque su valor humano se haya liberado para aceptar
            // propuestas; solo deja de serlo si el tipo cambia.
            ignore: *region.kind().value() == RegionKind::Ignore,
        })
        .collect();
    candidates.sort_by_key(|candidate| candidate.id);
    let boxes: Vec<_> = detections
        .iter()
        .map(|detection| detection.geometry.value.bbox())
        .collect();
    let core = matching::reconcile(&candidates, &[], &boxes);
    let archived: BTreeSet<RegionId> = core
        .existing
        .iter()
        .filter(|(_, outcome)| matches!(outcome, ExistingOutcome::Archived))
        .map(|(id, _)| *id)
        .collect();
    let mut required = BTreeSet::from([content.page.id()]);
    for note in notes {
        if note
            .regions()
            .iter()
            .any(|region| archived.contains(region))
        {
            required.extend(note.pages());
        }
    }
    Ok(RegionPlan::assemble(
        content.page.id(),
        required,
        core,
        detections,
        previous,
        || RegionId::generate(ids),
    ))
}

/// Cada nota referencia alguna región de la página, y las páginas que
/// declara coinciden con la de esas regiones.
fn check_notes(content: &PageContent, notes: &[PageNote]) -> Result<(), ReconcileError> {
    let page = content.page.id();
    let local: BTreeSet<RegionId> = content.regions.iter().map(TextRegion::id).collect();
    for note in notes {
        let regions = note.regions();
        if !regions.iter().any(|region| local.contains(region)) {
            return Err(ReconcileError::InconsistentNote);
        }
        for (region, declared) in regions.iter().zip(note.pages()) {
            if local.contains(region) != (declared == page) {
                return Err(ReconcileError::InconsistentNote);
            }
        }
    }
    Ok(())
}

impl ReconciliationPlan<RegionId, RegionDetection> {
    /// Estado resultante de aplicar el plan a `content`, que debe ser el
    /// estado sobre el que se calculó (el almacén lo garantiza con la
    /// revisión de las páginas del plan). `notes` son las notas activas que
    /// originan o anclan alguna región de la página.
    ///
    /// * Las regiones emparejadas reciben la geometría y el tipo detectados
    ///   como propuestas, que nunca reemplazan una decisión humana.
    /// * Los ordinales se derivan de nuevo con [`derive_ordinals`] a partir
    ///   de la secuencia manual, que no cambia, y del orden provisional.
    ///
    /// Falla con [`ReconcileError::StalePlan`] si las regiones activas no son
    /// las del plan, si una región que se archivaría tiene intervención
    /// (incluido un tipo `Ignore`, una posición fijada o una nota editada
    /// entretanto) o si una conservada como `Ignore` ya no lo es. Falla con
    /// [`ReconcileError::InvalidDetection`] si una detección del plan no cabe
    /// en las dimensiones vigentes de la página.
    pub fn apply(
        &self,
        content: &PageContent,
        notes: &[PageNote],
    ) -> Result<RegionChanges, ReconcileError> {
        if content.page.id() != self.page_id() {
            return Err(ReconcileError::WrongPage);
        }
        check_notes(content, notes)?;
        let current: BTreeSet<RegionId> = content.regions.iter().map(TextRegion::id).collect();
        if current.len() != content.regions.len() || !current.iter().eq(self.existing().keys()) {
            return Err(ReconcileError::StalePlan);
        }
        let dimensions = content.page.dimensions();

        let matched = self.matched_by_id();
        let mut result = Vec::with_capacity(content.regions.len());
        let mut archived = Vec::new();
        for region in &content.regions {
            let outcome = self.outcome(region.id()).ok_or(ReconcileError::StalePlan)?;
            let mut next = region.clone();
            match outcome {
                ExistingOutcome::Matched { .. } => {
                    let detection = matched.get(&region.id()).ok_or(ReconcileError::StalePlan)?;
                    if !dimensions.contains_geometry(&detection.geometry.value) {
                        return Err(ReconcileError::InvalidDetection);
                    }
                    let _ = next.geometry_mut().propose(detection.geometry.clone());
                    let _ = next.kind_mut().propose(detection.kind.clone());
                    next.issues_mut().remove(&Issue::RegionConflict);
                }
                ExistingOutcome::Kept => {
                    if *region.kind().value() != RegionKind::Ignore {
                        return Err(ReconcileError::StalePlan);
                    }
                    next.issues_mut().remove(&Issue::RegionConflict);
                }
                ExistingOutcome::Conflict => {
                    next.issues_mut().insert(Issue::RegionConflict);
                }
                ExistingOutcome::Archived => {
                    let notes = notes.iter().map(|note| &note.note);
                    if !intervention(region, &content.page, notes).is_empty() {
                        return Err(ReconcileError::StalePlan);
                    }
                    archived.push(region.id());
                    continue;
                }
            }
            result.push(next);
        }

        let mut created = Vec::new();
        for (id, detection) in self.created() {
            if !dimensions.contains_geometry(&detection.geometry.value) {
                return Err(ReconcileError::InvalidDetection);
            }
            created.push(detection.to_region(id, content.page.id())?);
        }

        let order = derive_ordinals(
            content.page.region_sequence(),
            result
                .iter()
                .chain(&created)
                .map(|region| (region.id(), region.geometry().value().bbox())),
        );
        for region in result.iter_mut().chain(created.iter_mut()) {
            if let Some(ordinal) = order.get(&region.id()) {
                region.set_reading_order(*ordinal);
            }
        }

        let originals: BTreeMap<RegionId, &TextRegion> = content
            .regions
            .iter()
            .map(|region| (region.id(), region))
            .collect();
        let updated = result
            .into_iter()
            .filter(|region| originals.get(&region.id()) != Some(&region))
            .collect();
        let archived_set: BTreeSet<RegionId> = archived.iter().copied().collect();
        let mut archived_notes = Vec::new();
        for note in notes {
            if note
                .regions()
                .iter()
                .any(|region| archived_set.contains(region))
            {
                if note
                    .pages()
                    .iter()
                    .any(|page| !self.required_pages().contains(page))
                {
                    return Err(ReconcileError::StalePlan);
                }
                archived_notes.push(note.note.id());
            }
        }
        Ok(RegionChanges {
            updated,
            created,
            archived,
            archived_notes,
            conflicts: self.conflicts().to_vec(),
        })
    }
}
