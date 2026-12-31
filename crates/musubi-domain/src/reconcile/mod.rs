//! Reconciliación al redetectar regiones y viñetas (§4.4).
//!
//! Al volver a detectar una página, las detecciones nuevas se comparan con
//! los elementos existentes para conservar IDs y trabajo editorial. Las
//! funciones [`reconcile_regions`] y [`reconcile_panels`] son puras: reciben
//! el estado de la página, las detecciones y los conflictos persistidos de la
//! página, y devuelven un [`ReconciliationPlan`] determinista. Con
//! [`ReconciliationPlan::apply`] se obtiene el estado resultante, que el
//! almacén confirma en una transacción comprobando la revisión de la página.
//!
//! # Intervención editorial (§4.4, caso 3)
//!
//! Una región tiene intervención editorial ([`Intervention`]) si cumple
//! alguna de estas condiciones:
//!
//! * **Edición o descarte de campo** ([`Intervention::HumanField`]): algún
//!   campo contiene una decisión humana protegida, es decir, un valor
//!   `Human` no liberado o un `ClearedByHuman`. Incluye la geometría
//!   corregida o confirmada por el editor y el tipo `Ignore`. Un valor humano
//!   liberado con «reactivar propuestas» no cuenta: el editor ya aceptó que
//!   una propuesta lo reemplace.
//! * **Posición fijada** ([`Intervention::FixedPosition`]): la región está en
//!   la secuencia manual de su página. La geometría fijada por el editor ya
//!   cuenta como edición.
//! * **Aprobación** ([`Intervention::Review`]): su revisión no es `Pending`.
//!   También cuenta `Reviewed`, y una aprobación de una revisión anterior
//!   sigue contando, porque registra trabajo del editor.
//! * **Nota editada** ([`Intervention::EditedNote`]): una nota activa que la
//!   tiene como origen o como anclaje contiene una decisión humana protegida
//!   o una revisión distinta de `Pending`.
//!
//! Una viñeta tiene intervención si su geometría es una decisión humana
//! protegida, si está en la secuencia manual de viñetas o si una región
//! activa la referencia con un `panel_id` humano protegido
//! ([`Intervention::HumanAssociation`]). Un `panel_id` humano liberado no
//! cuenta, igual que cualquier otro valor liberado. `Panel` no tiene
//! `Review` ni `Issue` en §4.3: se mantiene este criterio, geometría humana,
//! secuencia fijada y asociación humana de región, y no se añade aprobación
//! ni incidencia a las viñetas. Esta definición es una decisión del usuario
//! del 2026-12-18 (§4.4).
//!
//! # Fases
//!
//! Las detecciones se ordenan antes de nada en un orden canónico: de arriba
//! abajo y de izquierda a derecha por su caja, y después por el resto de sus
//! datos. Los elementos existentes se recorren por ID. Así el resultado no
//! depende del orden de entrada.
//!
//! Se usan dos medidas:
//!
//! * **IoU**: área de la intersección dividida por el área de la unión, con
//!   el umbral inclusivo [`IOU_THRESHOLD`] = 0.5 de §4.4 (IoU ≥ 0.5).
//! * **Cobertura** de una caja por otra: fracción de su área que cae dentro
//!   de la otra. Dos cajas **solapan** si la cobertura de una por la otra
//!   alcanza [`CONTAINMENT_THRESHOLD`] = 0.5. §4.4 fija el umbral de
//!   cobertura en 0.5 inclusivo, provisional hasta la calibración del Sprint
//!   3 con el corpus anotado (decisión del usuario del 2026-12-18).
//!
//! 1. **Regiones descartadas** (caso 4). Una región `Ignore` coincide con
//!    una detección de forma inequívoca si su IoU es ≥ 0.5 o si al menos la
//!    mitad del área de la detección cae dentro de ella. La detección
//!    **abarca** otra región si al menos la mitad del área de esa región cae
//!    dentro de la detección o si su IoU es ≥ 0.5. Si una región `Ignore`
//!    coincide y la detección abarca también otra región, sea `Ignore` o no,
//!    es un conflicto [`ConflictReason::IgnoreOverlap`] entre todas las
//!    regiones implicadas y la detección queda pendiente. No hay excepción
//!    para una región que tenga su propia detección. Si no abarca otra, la
//!    absorbe la región `Ignore` coincidente de mayor IoU (a igualdad, la de
//!    menor ID). La absorción no crea región ni cambia la descartada. Una
//!    detección que envuelve una región `Ignore` pequeña y la desborda no se
//!    absorbe; si abarca además otra región no `Ignore` que no empareja por
//!    IoU con ninguna detección propia, es un conflicto `IgnoreOverlap`; si
//!    no, se empareja o se crea como cualquier otra. Una región `Ignore` se
//!    conserva siempre, aunque deje de detectarse, y no participa en el
//!    emparejamiento por IoU.
//!
//!    Una región cuyo tipo visible sea `Ignore` sigue comportándose como
//!    descarte aunque su valor humano se haya liberado para aceptar
//!    propuestas; el descarte solo deja de aplicarse si una propuesta o el
//!    editor cambian el tipo.
//!
//!    Una viñeta o una región archivada por el editor está descartada (la
//!    región, si su página ya se ha detectado y el detector no la había
//!    dividido). No está activa: no figura entre los elementos del plan ni en
//!    los conflictos. Coincide con una detección con los mismos umbrales que
//!    una región `Ignore`, pero compite por IoU con los elementos activos que
//!    no son `Ignore` (decisiones del usuario del 2026-12-22, para las
//!    viñetas, y del 2026-12-31, para las regiones):
//!
//!    * Una activa se impone si su IoU alcanza [`IOU_THRESHOLD`] y supera al
//!      de la descartada. Esta no interviene y siguen las fases ordinarias.
//!    * Si alcanza el umbral y el empate es exacto, es un conflicto
//!      `IgnoreOverlap` de las activas que empatan y de las que abarca la
//!      detección.
//!    * En los demás casos la descartada absorbe la detección sin conflicto,
//!      también si la activa tiene más IoU pero no podría emparejarse. Así,
//!      repetir las mismas detecciones no la recupera. Un elemento
//!      intervenido y sin pareja que solapa una detección así absorbida se
//!      conserva ([`ExistingOutcome::Kept`]): el detector ha repetido lo que el
//!      editor ya rechazó en ese sitio, no ha dejado de verlo. Si además lo
//!      solapa otra detección sin pareja, se trata como en la fase 5.
//!
//!    Una descartada que no coincide con la detección no interviene en ella.
//! 2. **Divisiones** (caso 5). Si dos o más detecciones tienen al menos la
//!    mitad de su área dentro de una región intervenida, esta se conserva en
//!    conflicto [`ConflictReason::Split`]. No hay excepción por IoU: con dos
//!    mitades exactas (IoU 0.5) también hay división.
//! 3. **Fusiones** (caso 5). Si una detección cubre al menos la mitad del
//!    área de dos o más regiones, y alguna está intervenida, todas se
//!    conservan en conflicto [`ConflictReason::Merge`]. Tampoco hay excepción
//!    por IoU. Sin intervención, la fusión o la división se resuelven en la
//!    fase 4 como cualquier otra detección. Una detección que ya forma parte
//!    de una división se considera también en la fusión para no perder un
//!    conflicto concurrente: el agrupador une ambos motivos.
//! 4. **Emparejamiento por IoU** (caso 1). Entre los elementos y detecciones
//!    libres con IoU de al menos 0.5, uno a uno, de mayor a menor IoU. Los
//!    empates se deshacen por el ID del elemento existente y después por la
//!    posición canónica de la detección. El elemento emparejado conserva su
//!    ID y solo recibe propuestas, que nunca cambian un campo humano.
//! 5. **Sin pareja.** Un elemento sin intervención se archiva con su ID
//!    (caso 3a). Uno intervenido se conserva en conflicto
//!    [`ConflictReason::Disappeared`] (caso 3b). Una detección libre que
//!    solapa un elemento conservado en conflicto o una detección pendiente de
//!    un conflicto se une a ese conflicto como propuesta pendiente en lugar
//!    de crear un duplicado o un elemento dentro del área del conflicto; no
//!    aporta un motivo propio y, al agruparse con el conflicto con el que
//!    comparte elemento o detección, hereda sus motivos. Se deriva de §4.4
//!    (criterio 5): las detecciones nuevas de una fusión o división quedan
//!    como propuestas de reconciliación hasta que el editor resuelva el
//!    conflicto. Cualquier otra detección libre crea un elemento con un ULID
//!    nuevo (caso 2).
//!
//! Las detecciones de un conflicto no crean elementos: quedan como
//! propuestas de reconciliación ([`PendingProposal`]) con un ID reservado
//! hasta que el editor resuelva el conflicto. Los conflictos que comparten un
//! elemento o una detección se agrupan en uno solo. Las regiones en conflicto
//! reciben la incidencia `RegionConflict`, y las emparejadas o conservadas
//! sin conflicto la pierden. Las viñetas no tienen incidencias: su conflicto
//! queda en el registro de conflictos de la página.
//!
//! Los IDs nuevos se piden al [`crate::IdGenerator`] en el orden canónico de
//! las detecciones, tanto para los elementos creados como para las propuestas
//! nuevas. Si una detección pendiente coincide con una propuesta de los
//! conflictos persistidos que recibe la reconciliación, conserva su ID
//! reservado: así reprocesar las mismas detecciones sobre el mismo estado
//! produce exactamente el mismo conflicto y no crea una revisión nueva.
//!
//! La reconciliación no toca la aprobación de una región emparejada aunque
//! cambie su geometría automática: su vigencia la decide la invalidación de
//! S1.4.
//!
//! # Alcance del plan
//!
//! [`ReconciliationPlan::required_pages`] devuelve las páginas cuyo estado
//! cambia al aplicar el plan: la página reconciliada y, para regiones, las
//! páginas de origen y de anclaje de las notas que se archivan con sus
//! regiones. Quien confirma el plan debe comprobar la revisión de todas.

mod matching;
mod panel;
mod region;
mod resolve;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::geometry::{Polygon, Rect, RegionGeometry};
use crate::id::PageId;
use crate::tracked::Proposal;

use matching::{CoreDetection, CoreOutcome};

pub use panel::{
    PanelChanges, PanelConflictRecord, PanelDetection, PanelPlan, panel_absorbs,
    panel_intervention, reconcile_panels,
};
pub use region::{
    PageNote, RegionChanges, RegionConflictRecord, RegionDetection, RegionPlan,
    note_has_intervention, reconcile_regions, region_absorbs, region_intervention,
};
pub use resolve::{ConflictResolution, restore_conflicts};

/// Umbral de IoU del emparejamiento ordinario (§4.4).
pub const IOU_THRESHOLD: f64 = 0.5;

/// Cobertura mínima para considerar que una caja está dentro de otra al
/// identificar fusiones, divisiones, absorciones y solapamientos. §4.4 fija
/// el 0.5 inclusivo, provisional hasta la calibración del Sprint 3 con el
/// corpus anotado (decisión del usuario del 2026-12-18).
pub const CONTAINMENT_THRESHOLD: f64 = 0.5;

/// Motivo por el que un elemento cuenta como intervenido por el editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Intervention {
    /// Valor humano protegido o descarte en algún campo.
    HumanField,
    /// Está en la secuencia manual de su página.
    FixedPosition,
    /// Revisada o aprobada por el editor.
    Review,
    /// Una nota que la origina o la ancla tiene intervención editorial.
    EditedNote,
    /// Viñeta referenciada por una asociación humana de una región.
    HumanAssociation,
}

/// Motivo de un conflicto de reconciliación.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConflictReason {
    /// Una detección cubre varios elementos y alguno está intervenido.
    Merge,
    /// Varias detecciones caen dentro de un elemento intervenido.
    Split,
    /// Una detección solapa una región `Ignore` y otra región, o tiene el
    /// mismo IoU, de al menos [`IOU_THRESHOLD`], con un elemento descartado y
    /// con uno activo.
    IgnoreOverlap,
    /// Un elemento intervenido no tiene pareja en la nueva detección.
    Disappeared,
}

/// Resultado de un elemento existente.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExistingOutcome {
    /// Emparejado por IoU: conserva su ID y recibe propuestas.
    Matched { iou: f64 },
    /// Se conserva sin cambios y sin conflicto: una región `Ignore`, haya
    /// absorbido detecciones o no, o un elemento intervenido que solapa una
    /// detección absorbida por uno descartado.
    Kept,
    /// Propuesta sin intervención editorial que se archiva con su ID.
    Archived,
    /// Se conserva sin cambios, salvo la incidencia `RegionConflict`.
    Conflict,
}

/// Resultado de una detección.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectionOutcome<Id> {
    /// Actualiza el elemento existente con ese ID.
    Matched(Id),
    /// Absorbida por la región `Ignore` o el elemento descartado con ese ID.
    Absorbed(Id),
    /// Crea un elemento con ese ID nuevo.
    Created(Id),
    /// Queda como propuesta de reconciliación con ese ID reservado.
    Pending(Id),
}

/// Detección del plan, en orden canónico, con su resultado.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedDetection<Id, D> {
    pub detection: D,
    pub outcome: DetectionOutcome<Id>,
}

/// Detección que espera la decisión del editor. Si la acepta, el elemento
/// se crea con el ID reservado.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingProposal<Id, D> {
    pub id: Id,
    pub detection: D,
}

/// Conflicto de reconciliación persistido para que el editor lo resuelva.
#[derive(Debug, Clone, PartialEq)]
pub struct ReconciliationConflict<Id, D> {
    pub reasons: BTreeSet<ConflictReason>,
    /// Elementos conservados, por ID.
    pub existing: Vec<Id>,
    /// Detecciones pendientes, en orden canónico.
    pub proposals: Vec<PendingProposal<Id, D>>,
}

/// Error al calcular o aplicar una reconciliación.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReconcileError {
    #[error("una detección propone un tipo que solo fija el editor")]
    EditorOnlyKind,
    #[error("una detección sale de la página")]
    DetectionOutsidePage,
    #[error("el plan pertenece a otra página")]
    WrongPage,
    #[error("el plan se calculó sobre otro estado de la página")]
    StalePlan,
    #[error("una detección no forma una región o viñeta válida")]
    InvalidDetection,
    #[error("una nota no corresponde a las regiones de la página")]
    InconsistentNote,
}

/// Plan determinista de una reconciliación.
///
/// Solo lo construyen [`reconcile_regions`] y [`reconcile_panels`]. Cada
/// elemento existente tiene exactamente un [`ExistingOutcome`] y cada
/// detección un [`DetectionOutcome`].
#[derive(Debug, Clone, PartialEq)]
pub struct ReconciliationPlan<Id, D> {
    page_id: PageId,
    /// Páginas que cambian al aplicar el plan, incluida `page_id`.
    required_pages: BTreeSet<PageId>,
    existing: BTreeMap<Id, ExistingOutcome>,
    detections: Vec<PlannedDetection<Id, D>>,
    conflicts: Vec<ReconciliationConflict<Id, D>>,
}

impl<Id: Copy + Ord, D: Clone + PartialEq> ReconciliationPlan<Id, D> {
    /// Asigna IDs nuevos en el orden canónico de las detecciones.
    ///
    /// Si una detección queda pendiente y coincide con una propuesta de
    /// `previous` (los conflictos persistidos de la página), reutiliza su ID
    /// reservado en lugar de pedir otro. Así reprocesar las mismas
    /// detecciones sobre el mismo estado produce el mismo conflicto y el
    /// almacén no reescribe nada. Las detecciones nuevas o cambiadas piden
    /// su ID al generador inyectado en el orden canónico.
    fn assemble(
        page_id: PageId,
        required_pages: BTreeSet<PageId>,
        core: CoreOutcome<Id>,
        detections: Vec<D>,
        previous: &[ReconciliationConflict<Id, D>],
        mut generate: impl FnMut() -> Id,
    ) -> Self {
        let CoreOutcome {
            existing,
            detections: core_detections,
            conflicts: core_conflicts,
        } = core;
        assert_eq!(
            core_detections.len(),
            detections.len(),
            "el núcleo y el plan deben tener el mismo número de detecciones"
        );
        let mut used: BTreeSet<Id> = existing.keys().copied().collect();
        let mut previous_pool: Vec<(Id, D)> = previous
            .iter()
            .flat_map(|conflict| {
                conflict
                    .proposals
                    .iter()
                    .map(|proposal| (proposal.id, proposal.detection.clone()))
            })
            .collect();
        let mut planned: Vec<PlannedDetection<Id, D>> = Vec::with_capacity(detections.len());
        let mut reserved: Vec<Option<Id>> = Vec::with_capacity(detections.len());
        for (index, outcome) in core_detections.into_iter().enumerate() {
            let detection = detections[index].clone();
            let outcome = match outcome {
                CoreDetection::Matched(id) => DetectionOutcome::Matched(id),
                CoreDetection::Absorbed(id) => DetectionOutcome::Absorbed(id),
                CoreDetection::Created => {
                    let id = loop {
                        let id = generate();
                        if used.insert(id) {
                            break id;
                        }
                    };
                    DetectionOutcome::Created(id)
                }
                CoreDetection::Pending => {
                    let reused = previous_pool
                        .iter()
                        .position(|(id, candidate)| *candidate == detection && !used.contains(id))
                        .map(|position| previous_pool.remove(position).0);
                    let id = match reused {
                        Some(id) => {
                            used.insert(id);
                            id
                        }
                        None => loop {
                            let id = generate();
                            if used.insert(id) {
                                break id;
                            }
                        },
                    };
                    DetectionOutcome::Pending(id)
                }
            };
            reserved.push(match outcome {
                DetectionOutcome::Pending(id) => Some(id),
                _ => None,
            });
            planned.push(PlannedDetection { detection, outcome });
        }
        let conflicts = core_conflicts
            .into_iter()
            .map(|conflict| ReconciliationConflict {
                reasons: conflict.reasons,
                existing: conflict.existing.into_iter().collect(),
                proposals: conflict
                    .detections
                    .into_iter()
                    .map(|index| {
                        let id = reserved[index].expect(
                            "toda detección de un conflicto queda pendiente con ID reservado",
                        );
                        let detection = planned[index].detection.clone();
                        PendingProposal { id, detection }
                    })
                    .collect(),
            })
            .collect();
        Self {
            page_id,
            required_pages,
            existing,
            detections: planned,
            conflicts,
        }
    }

    pub const fn page_id(&self) -> PageId {
        self.page_id
    }

    /// Páginas cuyo estado cambia al aplicar el plan (véase el módulo).
    pub fn required_pages(&self) -> &BTreeSet<PageId> {
        &self.required_pages
    }

    /// Resultado de cada elemento existente, por ID.
    pub fn existing(&self) -> &BTreeMap<Id, ExistingOutcome> {
        &self.existing
    }

    pub fn outcome(&self, id: Id) -> Option<ExistingOutcome> {
        self.existing.get(&id).copied()
    }

    /// Detecciones en orden canónico con su resultado.
    pub fn detections(&self) -> &[PlannedDetection<Id, D>] {
        &self.detections
    }

    /// Elementos emparejados y la detección que les corresponde.
    pub fn matched(&self) -> impl Iterator<Item = (Id, &D)> {
        self.detections
            .iter()
            .filter_map(|planned| match planned.outcome {
                DetectionOutcome::Matched(id) => Some((id, &planned.detection)),
                _ => None,
            })
    }

    /// IDs nuevos y sus detecciones.
    pub fn created(&self) -> impl Iterator<Item = (Id, &D)> {
        self.detections
            .iter()
            .filter_map(|planned| match planned.outcome {
                DetectionOutcome::Created(id) => Some((id, &planned.detection)),
                _ => None,
            })
    }

    /// Detecciones absorbidas y la región `Ignore` que las absorbe.
    pub fn absorbed(&self) -> impl Iterator<Item = (Id, &D)> {
        self.detections
            .iter()
            .filter_map(|planned| match planned.outcome {
                DetectionOutcome::Absorbed(id) => Some((id, &planned.detection)),
                _ => None,
            })
    }

    /// Elementos que se archivan.
    pub fn archived(&self) -> impl Iterator<Item = Id> {
        self.ids_with(|outcome| matches!(outcome, ExistingOutcome::Archived))
    }

    /// Elementos conservados en conflicto.
    pub fn in_conflict(&self) -> impl Iterator<Item = Id> {
        self.ids_with(|outcome| matches!(outcome, ExistingOutcome::Conflict))
    }

    pub fn conflicts(&self) -> &[ReconciliationConflict<Id, D>] {
        &self.conflicts
    }

    fn ids_with(&self, keep: impl Fn(&ExistingOutcome) -> bool) -> impl Iterator<Item = Id> {
        self.existing
            .iter()
            .filter(move |(_, outcome)| keep(outcome))
            .map(|(id, _)| *id)
    }

    /// Detección emparejada con cada elemento, por ID.
    fn matched_by_id(&self) -> BTreeMap<Id, &D> {
        self.matched().collect()
    }
}

// ---------------------------------------------------------------------------
// Orden canónico de las detecciones

fn cmp_rect(a: Rect, b: Rect) -> Ordering {
    a.y()
        .total_cmp(&b.y())
        .then_with(|| a.x().total_cmp(&b.x()))
        .then_with(|| a.width().total_cmp(&b.width()))
        .then_with(|| a.height().total_cmp(&b.height()))
}

fn cmp_polygon(a: Option<&Polygon>, b: Option<&Polygon>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(a), Some(b)) => {
            let points = a.points().iter().zip(b.points()).map(|(p, q)| {
                p.x()
                    .total_cmp(&q.x())
                    .then_with(|| p.y().total_cmp(&q.y()))
            });
            points
                .fold(Ordering::Equal, Ordering::then)
                .then_with(|| a.points().len().cmp(&b.points().len()))
        }
    }
}

fn cmp_geometry(a: &RegionGeometry, b: &RegionGeometry) -> Ordering {
    cmp_rect(a.bbox(), b.bbox()).then_with(|| cmp_polygon(a.polygon(), b.polygon()))
}

/// Procedencia, confianza y huella de una propuesta.
fn cmp_proposal_meta<T>(a: &Proposal<T>, b: &Proposal<T>) -> Ordering {
    let confidence = |proposal: &Proposal<T>| proposal.confidence.map(|value| value.value());
    a.provenance
        .cmp(&b.provenance)
        .then_with(|| match (confidence(a), confidence(b)) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(a), Some(b)) => a.total_cmp(&b),
        })
        .then_with(|| a.input_hash.cmp(&b.input_hash))
}

fn cmp_geometry_proposal(a: &Proposal<RegionGeometry>, b: &Proposal<RegionGeometry>) -> Ordering {
    cmp_geometry(&a.value, &b.value).then_with(|| cmp_proposal_meta(a, b))
}
