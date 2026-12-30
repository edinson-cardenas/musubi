//! Reconciliación de viñetas con el mismo criterio que las regiones (§4.4).
//!
//! Se aplica el criterio implementado para regiones: geometría humana,
//! secuencia fijada de viñetas y asociación humana de una región cuentan
//! como intervención. `Panel` no tiene `Review` ni `Issue` en §4.3, así que
//! no se añade aprobación ni incidencia a las viñetas; su conflicto queda en
//! el registro de conflictos de la página.
//!
//! Una viñeta que archivó el editor está **descartada** y absorbe las
//! detecciones que coinciden con ella, con los umbrales de una región
//! `Ignore`, salvo que una viñeta activa pueda emparejarse con ellas y tenga
//! un IoU igual o mayor. No está activa, así que se recibe aparte y no figura
//! en [`ReconciliationPlan::existing`] ni en los conflictos.
//!
//! Al aplicar el plan se propone la viñeta de cada región que admite
//! propuestas, con [`associate_panel`], y se derivan los ordinales de viñetas
//! y regiones.

use std::collections::{BTreeMap, BTreeSet};

use crate::geometry::{Rect, RegionGeometry};
use crate::id::{IdGenerator, PageId, PanelId};
use crate::order::{associate_panel, page_order, panel_boxes};
use crate::page::{PageContent, Panel};
use crate::region::TextRegion;
use crate::tracked::{AutomaticProvenance, Proposal, Tracked};

use super::matching::{self, Candidate, Dismissal};
use super::{
    ExistingOutcome, Intervention, ReconcileError, ReconciliationConflict, ReconciliationPlan,
    cmp_geometry_proposal,
};

/// Viñeta detectada.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelDetection {
    pub geometry: Proposal<RegionGeometry>,
}

impl PanelDetection {
    /// Viñeta nueva con la geometría detectada como propuesta. El ordinal se
    /// deriva después.
    pub fn to_panel(&self, id: PanelId, page_id: PageId) -> Panel {
        Panel::new(
            id,
            page_id,
            Tracked::from_proposal(self.geometry.clone()),
            0,
        )
    }
}

pub type PanelPlan = ReconciliationPlan<PanelId, PanelDetection>;
pub type PanelConflictRecord = ReconciliationConflict<PanelId, PanelDetection>;

/// Estado resultante de aplicar un [`PanelPlan`].
#[derive(Debug, Clone, PartialEq)]
pub struct PanelChanges {
    /// Viñetas existentes que cambian por una propuesta o por el ordinal.
    pub updated: Vec<Panel>,
    pub created: Vec<Panel>,
    pub archived: Vec<PanelId>,
    /// Regiones que cambian de viñeta o de ordinal. Un `panel_id` automático
    /// que ya no corresponde se retira y el campo vuelve a `Unset`. Uno humano
    /// liberado se conserva hasta que lo reemplaza una propuesta, salvo que su
    /// viñeta se archive. Uno protegido o despejado no cambia.
    pub updated_regions: Vec<TextRegion>,
    /// Conflictos de viñetas de la página tras la reconciliación.
    pub conflicts: Vec<PanelConflictRecord>,
}

/// Motivos por los que una viñeta cuenta como intervenida (véase el módulo).
pub fn panel_intervention(panel: &Panel, content: &PageContent) -> BTreeSet<Intervention> {
    let id = panel.id();
    let mut reasons = BTreeSet::new();
    if panel.geometry().is_protected() {
        reasons.insert(Intervention::HumanField);
    }
    if content.page.panel_sequence().contains(&id) {
        reasons.insert(Intervention::FixedPosition);
    }
    // Solo una asociación humana protegida: un valor liberado ya acepta que
    // una propuesta lo reemplace.
    let associated = content.regions.iter().any(|region| {
        region
            .panel_id()
            .tracked()
            .is_some_and(|tracked| *tracked.value() == id && tracked.is_protected())
    });
    if associated {
        reasons.insert(Intervention::HumanAssociation);
    }
    reasons
}

/// La viñeta descartada interviene en la reconciliación de la detección si
/// las viñetas activas de su página son `active`.
///
/// Hace falta que coincida con ella (IoU de al menos
/// [`super::IOU_THRESHOLD`] o al menos la mitad de la detección dentro) y que
/// ninguna viñeta activa se imponga: para eso su IoU debe alcanzar
/// [`super::IOU_THRESHOLD`] y superar al de la descartada. Si alcanza el
/// umbral y empata, hay un conflicto con las activas; en los demás casos, la
/// descartada absorbe la detección.
///
/// Al aceptar una detección se retiran los descartes que intervendrían en
/// ella aun con la viñeta creada ya activa, es decir, los que tienen la misma
/// caja. Los demás se conservan: gana la viñeta creada y siguen haciendo
/// falta para que no vuelva lo que descartó el editor.
pub fn panel_absorbs(dismissed: &Panel, active: &[Panel], detection: &PanelDetection) -> bool {
    matching::dismissal(
        &[(dismissed.id(), dismissed.geometry().value().bbox())],
        active.iter().map(|panel| panel.geometry().value().bbox()),
        detection.geometry.value.bbox(),
    ) != Dismissal::None
}

/// Calcula el plan de reconciliación de las viñetas de una página.
/// `dismissed` son las viñetas de la página que descartó el editor.
/// `previous` son los conflictos de viñetas persistidos de la página: una
/// detección pendiente que coincide con una propuesta anterior conserva su
/// ID reservado.
pub fn reconcile_panels(
    content: &PageContent,
    dismissed: &[Panel],
    mut detections: Vec<PanelDetection>,
    previous: &[PanelConflictRecord],
    ids: &mut (impl IdGenerator + ?Sized),
) -> Result<PanelPlan, ReconcileError> {
    if dismissed
        .iter()
        .any(|panel| panel.page_id() != content.page.id())
    {
        return Err(ReconcileError::WrongPage);
    }
    let dimensions = content.page.dimensions();
    if detections
        .iter()
        .any(|detection| !dimensions.contains_geometry(&detection.geometry.value))
    {
        return Err(ReconcileError::DetectionOutsidePage);
    }
    detections.sort_by(|a, b| cmp_geometry_proposal(&a.geometry, &b.geometry));
    let mut candidates: Vec<Candidate<PanelId>> = content
        .panels
        .iter()
        .map(|panel| Candidate {
            id: panel.id(),
            bbox: panel.geometry().value().bbox(),
            intervened: !panel_intervention(panel, content).is_empty(),
            ignore: false,
        })
        .collect();
    candidates.sort_by_key(|candidate| candidate.id);
    let boxes: Vec<_> = detections
        .iter()
        .map(|detection| detection.geometry.value.bbox())
        .collect();
    let dismissed: Vec<_> = dismissed
        .iter()
        .map(|panel| (panel.id(), panel.geometry().value().bbox()))
        .collect();
    let core = matching::reconcile(&candidates, &dismissed, &boxes);
    Ok(PanelPlan::assemble(
        content.page.id(),
        BTreeSet::from([content.page.id()]),
        core,
        detections,
        previous,
        || PanelId::generate(ids),
    ))
}

/// Propone a una región la viñeta que le corresponde entre `panels`, o retira
/// la que ya no. Falla con [`ReconcileError::StalePlan`] si el editor la asoció
/// a una viñeta que se archiva.
fn associate(
    region: &mut TextRegion,
    panels: &[(PanelId, Rect)],
    archived: &BTreeSet<PanelId>,
) -> Result<(), ReconcileError> {
    let field = region.panel_id();
    let current = field.value().copied();
    let is_archived = current.is_some_and(|panel| archived.contains(&panel));
    if !field.accepts_proposals() {
        return if is_archived {
            Err(ReconcileError::StalePlan)
        } else {
            Ok(())
        };
    }
    let is_automatic = field.is_pure_proposal();
    let found = associate_panel(region.geometry().value().bbox(), panels);
    match found {
        // Conserva la procedencia de una propuesta que sigue siendo válida.
        Some(_) if found == current && is_automatic => {}
        Some(panel) => {
            let proposal = Proposal::new(panel, AutomaticProvenance::Heuristic);
            let _ = region.panel_id_mut().propose(proposal);
        }
        None if is_automatic || is_archived => {
            let _ = region.panel_id_mut().retract_proposal();
        }
        None => {}
    }
    Ok(())
}

impl ReconciliationPlan<PanelId, PanelDetection> {
    /// Estado resultante de aplicar el plan a `content`, que debe ser el
    /// estado sobre el que se calculó. Falla con
    /// [`ReconcileError::StalePlan`] si las viñetas no son las del plan o si
    /// una que se archivaría tiene intervención entretanto (geometría
    /// humana, posición fijada o asociación humana de una región). Falla con
    /// [`ReconcileError::InvalidDetection`] si una detección del plan no cabe
    /// en las dimensiones vigentes de la página.
    pub fn apply(&self, content: &PageContent) -> Result<PanelChanges, ReconcileError> {
        if content.page.id() != self.page_id() {
            return Err(ReconcileError::WrongPage);
        }
        let current: BTreeSet<PanelId> = content.panels.iter().map(Panel::id).collect();
        if current.len() != content.panels.len() || !current.iter().eq(self.existing().keys()) {
            return Err(ReconcileError::StalePlan);
        }
        let dimensions = content.page.dimensions();

        let matched = self.matched_by_id();
        let mut result = Vec::with_capacity(content.panels.len());
        let mut archived = Vec::new();
        for panel in &content.panels {
            let outcome = self.outcome(panel.id()).ok_or(ReconcileError::StalePlan)?;
            let mut next = panel.clone();
            match outcome {
                ExistingOutcome::Matched { .. } => {
                    let detection = matched.get(&panel.id()).ok_or(ReconcileError::StalePlan)?;
                    if !dimensions.contains_geometry(&detection.geometry.value) {
                        return Err(ReconcileError::InvalidDetection);
                    }
                    let _ = next.geometry_mut().propose(detection.geometry.clone());
                }
                ExistingOutcome::Conflict | ExistingOutcome::Kept => {}
                ExistingOutcome::Archived => {
                    if !panel_intervention(panel, content).is_empty() {
                        return Err(ReconcileError::StalePlan);
                    }
                    archived.push(panel.id());
                    continue;
                }
            }
            result.push(next);
        }

        let created_iter = self.created();
        let mut created = Vec::new();
        for (id, detection) in created_iter {
            if !dimensions.contains_geometry(&detection.geometry.value) {
                return Err(ReconcileError::InvalidDetection);
            }
            created.push(detection.to_panel(id, content.page.id()));
        }

        let archived_set: BTreeSet<PanelId> = archived.iter().copied().collect();
        let boxes = panel_boxes(result.iter().chain(&created));
        let mut regions = content.regions.clone();
        for region in &mut regions {
            associate(region, &boxes, &archived_set)?;
        }
        let order = page_order(&content.page, result.iter().chain(&created), &regions);
        order.number(result.iter_mut().chain(&mut created), &mut regions);

        let originals: BTreeMap<PanelId, &Panel> = content
            .panels
            .iter()
            .map(|panel| (panel.id(), panel))
            .collect();
        let updated = result
            .into_iter()
            .filter(|panel| originals.get(&panel.id()) != Some(&panel))
            .collect();

        let updated_regions = regions
            .into_iter()
            .zip(&content.regions)
            .filter(|(region, original)| region != *original)
            .map(|(region, _)| region)
            .collect();
        Ok(PanelChanges {
            updated,
            created,
            archived,
            updated_regions,
            conflicts: self.conflicts().to_vec(),
        })
    }
}
