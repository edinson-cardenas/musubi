//! Núcleo común del emparejamiento de regiones y viñetas (§4.4).
//!
//! Trabaja con cajas, IDs y las marcas de intervención y `Ignore`; no conoce
//! los campos de cada entidad. Las fases se describen en el módulo padre.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::geometry::Rect;

use super::{CONTAINMENT_THRESHOLD, ConflictReason, ExistingOutcome, IOU_THRESHOLD};

/// Elemento existente tal como lo ve el núcleo.
#[derive(Debug, Clone, Copy)]
pub(super) struct Candidate<Id> {
    pub id: Id,
    pub bbox: Rect,
    pub intervened: bool,
    pub ignore: bool,
}

/// Una detección coincide de forma inequívoca con un elemento descartado:
/// IoU de al menos [`IOU_THRESHOLD`] o al menos [`CONTAINMENT_THRESHOLD`] de
/// su área dentro de él.
pub(super) fn coincides(ignored: Rect, detection: Rect) -> bool {
    ignored.iou(detection) >= IOU_THRESHOLD || coverage(detection, ignored) >= CONTAINMENT_THRESHOLD
}

/// Efecto de los elementos descartados que ya no están activos (los que
/// archivó el editor) sobre una detección.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dismissal<Id> {
    /// Ninguno coincide con la detección, o un elemento activo podría
    /// emparejarse con ella (IoU de al menos [`IOU_THRESHOLD`]) y supera a
    /// los descartados: se aplica la reconciliación ordinaria.
    None,
    /// El descartado con ese ID se impone a los activos.
    Absorbs(Id),
    /// El descartado y algún activo empatan, con IoU de al menos
    /// [`IOU_THRESHOLD`].
    Ties,
}

/// Compara el IoU de la detección con los descartados que [coinciden](coincides)
/// con ella y con los elementos activos. Entre los descartados cuenta el de
/// mayor IoU y, a igualdad, el de menor ID. Los que no coinciden no
/// intervienen. Un activo por debajo de [`IOU_THRESHOLD`] no compite: si se
/// impusiera, una detección absorbida se crearía al repetirla, en cuanto una
/// vecina nueva la solapase un poco.
pub(super) fn dismissal<Id: Copy + Ord>(
    dismissed: &[(Id, Rect)],
    active: impl IntoIterator<Item = Rect>,
    detection: Rect,
) -> Dismissal<Id> {
    let best = dismissed
        .iter()
        .filter(|(_, bbox)| coincides(*bbox, detection))
        .map(|(id, bbox)| (*id, bbox.iou(detection)))
        .max_by(|(a_id, a), (b_id, b)| a.total_cmp(b).then_with(|| b_id.cmp(a_id)));
    let Some((id, best)) = best else {
        return Dismissal::None;
    };
    let rival = active
        .into_iter()
        .map(|bbox| bbox.iou(detection))
        .fold(0.0, f64::max);
    if rival < IOU_THRESHOLD {
        return Dismissal::Absorbs(id);
    }
    match best.total_cmp(&rival) {
        Ordering::Greater => Dismissal::Absorbs(id),
        Ordering::Equal => Dismissal::Ties,
        Ordering::Less => Dismissal::None,
    }
}

/// Resultado de una detección en el núcleo, antes de asignar IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CoreDetection<Id> {
    Matched(Id),
    Absorbed(Id),
    Created,
    Pending,
}

/// Conflicto con los elementos existentes conservados y los índices de las
/// detecciones que quedan como propuestas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CoreConflict<Id> {
    pub reasons: BTreeSet<ConflictReason>,
    pub existing: BTreeSet<Id>,
    pub detections: BTreeSet<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct CoreOutcome<Id> {
    pub existing: BTreeMap<Id, ExistingOutcome>,
    pub detections: Vec<CoreDetection<Id>>,
    pub conflicts: Vec<CoreConflict<Id>>,
}

/// Fracción del área de `part` que cae dentro de `whole`.
pub(super) fn coverage(part: Rect, whole: Rect) -> f64 {
    let area = part.area();
    if area <= 0.0 {
        0.0
    } else {
        (part.intersection_area(whole) / area).clamp(0.0, 1.0)
    }
}

/// Solapamiento significativo: la cobertura de una caja por la otra
/// **alcanza** [`CONTAINMENT_THRESHOLD`] (es inclusiva). Como el umbral no
/// supera [`IOU_THRESHOLD`], todo par con IoU suficiente también solapa.
pub(super) fn overlaps(a: Rect, b: Rect) -> bool {
    coverage(a, b).max(coverage(b, a)) >= CONTAINMENT_THRESHOLD
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ExistingState {
    Free,
    Matched {
        iou: f64,
    },
    /// Intervenido sin pareja que explica una detección absorbida por un
    /// elemento descartado.
    Kept,
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectionState<Id> {
    Free,
    Matched(Id),
    Absorbed(Id),
    /// Absorbida por un elemento descartado que no está activo.
    Dismissed(Id),
    Pending,
}

struct Matcher<'a, Id> {
    existing: &'a [Candidate<Id>],
    detections: &'a [Rect],
    existing_state: Vec<ExistingState>,
    detection_state: Vec<DetectionState<Id>>,
    raw_conflicts: Vec<CoreConflict<Id>>,
    /// Regiones y detecciones que la fase de divisiones ya dejó en conflicto.
    /// La fase de fusiones las vuelve a considerar para no perder una fusión
    /// concurrente (el agrupador unirá ambos motivos).
    split_regions: BTreeSet<usize>,
    split_detections: BTreeSet<usize>,
}

/// Reconciliación de `existing` con `detections`. `dismissed` son los
/// elementos descartados que no están activos: no figuran en el resultado
/// salvo como quien absorbe una detección.
///
/// `existing` debe estar ordenado por ID y `detections` en el orden canónico
/// de quien llama; el resultado solo depende de esos órdenes.
pub(super) fn reconcile<Id: Copy + Ord>(
    existing: &[Candidate<Id>],
    dismissed: &[(Id, Rect)],
    detections: &[Rect],
) -> CoreOutcome<Id> {
    let mut matcher = Matcher {
        existing,
        detections,
        existing_state: vec![ExistingState::Free; existing.len()],
        detection_state: vec![DetectionState::Free; detections.len()],
        raw_conflicts: Vec::new(),
        split_regions: BTreeSet::new(),
        split_detections: BTreeSet::new(),
    };
    matcher.dismissed_elements(dismissed);
    matcher.ignored_regions();
    matcher.splits();
    matcher.merges();
    matcher.match_by_iou();
    matcher.finish()
}

impl<Id: Copy + Ord> Matcher<'_, Id> {
    fn conflict(
        &mut self,
        reason: Option<ConflictReason>,
        existing: &[usize],
        detections: &[usize],
    ) {
        for &index in existing {
            self.existing_state[index] = ExistingState::Conflict;
        }
        for &index in detections {
            self.detection_state[index] = DetectionState::Pending;
        }
        self.raw_conflicts.push(CoreConflict {
            reasons: reason.into_iter().collect(),
            existing: existing
                .iter()
                .map(|&index| self.existing[index].id)
                .collect(),
            detections: detections.iter().copied().collect(),
        });
    }

    /// Fase previa: elementos archivados por el editor (§4.4), que compiten
    /// por IoU con los activos. Una detección que absorbe un descartado, o
    /// que empata, ya no participa en las fases siguientes. El empate es un
    /// conflicto de los activos que empatan y de los que la detección abarca.
    /// Una región `Ignore` no compite: también es un descarte del editor.
    fn dismissed_elements(&mut self, dismissed: &[(Id, Rect)]) {
        for detection in 0..self.detections.len() {
            let bbox = self.detections[detection];
            let active = self
                .existing
                .iter()
                .filter(|candidate| !candidate.ignore)
                .map(|candidate| candidate.bbox);
            match dismissal(dismissed, active.clone(), bbox) {
                Dismissal::None => {}
                Dismissal::Absorbs(id) => {
                    self.detection_state[detection] = DetectionState::Dismissed(id);
                }
                Dismissal::Ties => {
                    let rival = active.map(|other| other.iou(bbox)).fold(0.0, f64::max);
                    let involved: Vec<usize> = (0..self.existing.len())
                        .filter(|&index| {
                            let other = self.existing[index].bbox;
                            other.iou(bbox) >= rival
                                || coverage(other, bbox) >= CONTAINMENT_THRESHOLD
                        })
                        .collect();
                    self.conflict(Some(ConflictReason::IgnoreOverlap), &involved, &[detection]);
                }
            }
        }
    }

    /// Un elemento intervenido sin pareja no ha desaparecido si lo solapa
    /// una detección que absorbió un descartado: el detector repite lo que
    /// el editor ya rechazó en ese sitio. Si lo solapa además otra detección
    /// libre o pendiente, sí hay algo que resolver.
    fn explained_by_dismissal(&self, index: usize) -> bool {
        let bbox = self.existing[index].bbox;
        let mut explained = false;
        for (state, detection) in self.detection_state.iter().zip(self.detections) {
            if !overlaps(*detection, bbox) {
                continue;
            }
            match state {
                DetectionState::Dismissed(_) => explained = true,
                DetectionState::Free | DetectionState::Pending => return false,
                DetectionState::Matched(_) | DetectionState::Absorbed(_) => {}
            }
        }
        explained
    }

    /// Fase 1a: regiones `Ignore` (caso 4 de §4.4).
    ///
    /// Una región `Ignore` coincide con una detección si la coincidencia es
    /// inequívoca: IoU de al menos [`IOU_THRESHOLD`] o al menos
    /// [`CONTAINMENT_THRESHOLD`] del área de la detección dentro de la
    /// región.
    ///
    /// La detección **abarca** otra región si al menos
    /// [`CONTAINMENT_THRESHOLD`] del área de esa región cae dentro de la
    /// detección o si su IoU alcanza [`IOU_THRESHOLD`]. Los umbrales son
    /// inclusivos.
    ///
    /// * Si alguna región `Ignore` coincide y la detección abarca también
    ///   otra región, sea `Ignore` o no, es un conflicto `IgnoreOverlap` con
    ///   todas las regiones implicadas y la detección pendiente. No hay
    ///   excepción para una región que tenga su propia detección: la
    ///   coincidencia que abarca otra región siempre se presenta como
    ///   conflicto.
    /// * Si no abarca otra región, la absorbe la región `Ignore` coincidente
    ///   de mayor IoU y, a igualdad, la de menor ID.
    /// * Si ninguna coincide, la detección envuelve regiones `Ignore`
    ///   pequeñas y las desborda: no se absorbe. Si envuelve alguna y abarca
    ///   además otra región no `Ignore` que no empareja por IoU con ninguna
    ///   detección propia, es un conflicto `IgnoreOverlap`; si no, sigue
    ///   libre y se empareja o se crea en las fases siguientes. Así una
    ///   región creada a partir de una detección propia no entra después en
    ///   un conflicto que antes no existía. Una región `Ignore` no participa
    ///   en el emparejamiento ordinario ni en las fases de fusión o división.
    fn ignored_regions(&mut self) {
        for detection in 0..self.detections.len() {
            if self.detection_state[detection] != DetectionState::Free {
                continue;
            }
            let bbox = self.detections[detection];
            let iou = |index: usize| self.existing[index].bbox.iou(bbox);
            let abarca = |index: usize| {
                iou(index) >= IOU_THRESHOLD
                    || coverage(self.existing[index].bbox, bbox) >= CONTAINMENT_THRESHOLD
            };
            let coinciding_ignored: Vec<usize> = (0..self.existing.len())
                .filter(|&index| {
                    self.existing[index].ignore && coincides(self.existing[index].bbox, bbox)
                })
                .collect();
            let best = coinciding_ignored.iter().copied().max_by(|&a, &b| {
                iou(a)
                    .total_cmp(&iou(b))
                    .then_with(|| self.existing[b].id.cmp(&self.existing[a].id))
            });
            if let Some(best) = best {
                let others: Vec<usize> = (0..self.existing.len())
                    .filter(|&index| index != best && abarca(index))
                    .collect();
                if others.is_empty() {
                    self.detection_state[detection] =
                        DetectionState::Absorbed(self.existing[best].id);
                } else {
                    let mut involved = coinciding_ignored;
                    involved.extend(others);
                    involved.sort_unstable();
                    involved.dedup();
                    self.conflict(Some(ConflictReason::IgnoreOverlap), &involved, &[detection]);
                }
            } else {
                let wrapped_ignored: Vec<usize> = (0..self.existing.len())
                    .filter(|&index| {
                        self.existing[index].ignore && overlaps(bbox, self.existing[index].bbox)
                    })
                    .collect();
                if wrapped_ignored.is_empty() {
                    continue;
                }
                let others: Vec<usize> = (0..self.existing.len())
                    .filter(|&index| {
                        !self.existing[index].ignore
                            && iou(index) < IOU_THRESHOLD
                            && coverage(self.existing[index].bbox, bbox) >= CONTAINMENT_THRESHOLD
                            && !(0..self.detections.len()).any(|other| {
                                other != detection
                                    && self.existing[index].bbox.iou(self.detections[other])
                                        >= IOU_THRESHOLD
                            })
                    })
                    .collect();
                if !others.is_empty() {
                    let mut involved = wrapped_ignored;
                    involved.extend(others);
                    involved.sort_unstable();
                    involved.dedup();
                    self.conflict(Some(ConflictReason::IgnoreOverlap), &involved, &[detection]);
                }
            }
        }
    }

    /// De mayor a menor IoU, después por ID del elemento y por posición
    /// canónica de la detección.
    fn sort_pairs(&self, pairs: &mut [(f64, usize, usize)]) {
        pairs.sort_by(
            |(a_iou, a_index, a_detection), (b_iou, b_index, b_detection)| {
                b_iou
                    .total_cmp(a_iou)
                    .then_with(|| self.existing[*a_index].id.cmp(&self.existing[*b_index].id))
                    .then_with(|| a_detection.cmp(b_detection))
            },
        );
    }

    /// Fase 1b: varias detecciones dentro de una región intervenida. No hay
    /// excepción por IoU: dos detecciones exactas (IoU 0.5) también dividen.
    fn splits(&mut self) {
        for index in 0..self.existing.len() {
            let candidate = self.existing[index];
            if candidate.ignore
                || !candidate.intervened
                || self.existing_state[index] != ExistingState::Free
            {
                continue;
            }
            let parts: Vec<usize> = (0..self.detections.len())
                .filter(|&detection| {
                    self.detection_state[detection] == DetectionState::Free
                        && coverage(self.detections[detection], candidate.bbox)
                            >= CONTAINMENT_THRESHOLD
                })
                .collect();
            if parts.len() >= 2 {
                self.conflict(Some(ConflictReason::Split), &[index], &parts);
                self.split_regions.insert(index);
                self.split_detections.extend(parts);
            }
        }
    }

    /// Fase 1c: una detección que cubre varias regiones, alguna intervenida.
    /// No hay excepción por IoU. Una detección o región que la fase de
    /// divisiones dejó en conflicto también se considera aquí para no perder
    /// una fusión concurrente: el agrupador unirá ambos motivos en un solo
    /// conflicto en lugar de consumir la detección.
    fn merges(&mut self) {
        for detection in 0..self.detections.len() {
            let available = self.detection_state[detection] == DetectionState::Free
                || self.split_detections.contains(&detection);
            if !available {
                continue;
            }
            let bbox = self.detections[detection];
            let parts: Vec<usize> = (0..self.existing.len())
                .filter(|&index| {
                    let candidate = self.existing[index];
                    let state_free = self.existing_state[index] == ExistingState::Free
                        || (self.existing_state[index] == ExistingState::Conflict
                            && self.split_regions.contains(&index));
                    !candidate.ignore
                        && state_free
                        && coverage(candidate.bbox, bbox) >= CONTAINMENT_THRESHOLD
                })
                .collect();
            if parts.len() >= 2 && parts.iter().any(|&index| self.existing[index].intervened) {
                self.conflict(Some(ConflictReason::Merge), &parts, &[detection]);
            }
        }
    }

    /// Fase 2: emparejamiento uno a uno por IoU, de mayor a menor, con
    /// desempate por ID del elemento existente y por posición canónica de la
    /// detección.
    fn match_by_iou(&mut self) {
        let mut pairs = Vec::new();
        for index in 0..self.existing.len() {
            let candidate = self.existing[index];
            if candidate.ignore || self.existing_state[index] != ExistingState::Free {
                continue;
            }
            for detection in 0..self.detections.len() {
                if self.detection_state[detection] != DetectionState::Free {
                    continue;
                }
                let iou = candidate.bbox.iou(self.detections[detection]);
                if iou >= IOU_THRESHOLD {
                    pairs.push((iou, index, detection));
                }
            }
        }
        self.sort_pairs(&mut pairs);
        for (iou, index, detection) in pairs {
            if self.existing_state[index] == ExistingState::Free
                && self.detection_state[detection] == DetectionState::Free
            {
                self.existing_state[index] = ExistingState::Matched { iou };
                self.detection_state[detection] = DetectionState::Matched(self.existing[index].id);
            }
        }
    }

    /// Fase 3: elementos sin pareja, detecciones nuevas y agrupación de
    /// conflictos.
    fn finish(mut self) -> CoreOutcome<Id> {
        for index in 0..self.existing.len() {
            let candidate = self.existing[index];
            if !candidate.ignore
                && candidate.intervened
                && self.existing_state[index] == ExistingState::Free
            {
                if self.explained_by_dismissal(index) {
                    self.existing_state[index] = ExistingState::Kept;
                } else {
                    self.conflict(Some(ConflictReason::Disappeared), &[index], &[]);
                }
            }
        }
        // §4.4 (criterio 5): las detecciones nuevas de una fusión o división
        // con intervención quedan como propuestas de reconciliación hasta que
        // el editor resuelva el conflicto. Por eso una detección libre que
        // solapa una región conservada en conflicto o una detección pendiente
        // de un conflicto no se crea: duplicaría ese elemento o quedaría
        // dentro del área del conflicto. Queda como propuesta del mismo
        // conflicto, sin aportar un motivo propio.
        for detection in 0..self.detections.len() {
            if self.detection_state[detection] != DetectionState::Free {
                continue;
            }
            let bbox = self.detections[detection];
            let conflicting: Vec<usize> = (0..self.existing.len())
                .filter(|&index| {
                    self.existing_state[index] == ExistingState::Conflict
                        && overlaps(bbox, self.existing[index].bbox)
                })
                .collect();
            let pending_conflicts: Vec<usize> = self
                .raw_conflicts
                .iter()
                .enumerate()
                .filter(|(_, conflict)| {
                    conflict
                        .detections
                        .iter()
                        .any(|&other| overlaps(bbox, self.detections[other]))
                })
                .map(|(index, _)| index)
                .collect();
            if conflicting.is_empty() && pending_conflicts.is_empty() {
                continue;
            }
            if conflicting.is_empty() {
                self.detection_state[detection] = DetectionState::Pending;
            } else {
                self.conflict(None, &conflicting, &[detection]);
            }
            for index in pending_conflicts {
                self.raw_conflicts[index].detections.insert(detection);
            }
        }

        let existing = self
            .existing
            .iter()
            .zip(&self.existing_state)
            .map(|(candidate, state)| {
                let outcome = match *state {
                    ExistingState::Matched { iou } => ExistingOutcome::Matched { iou },
                    ExistingState::Kept => ExistingOutcome::Kept,
                    ExistingState::Conflict => ExistingOutcome::Conflict,
                    ExistingState::Free if candidate.ignore => ExistingOutcome::Kept,
                    ExistingState::Free => ExistingOutcome::Archived,
                };
                (candidate.id, outcome)
            })
            .collect();
        let detections = self
            .detection_state
            .iter()
            .map(|state| match *state {
                DetectionState::Free => CoreDetection::Created,
                DetectionState::Matched(id) => CoreDetection::Matched(id),
                DetectionState::Absorbed(id) | DetectionState::Dismissed(id) => {
                    CoreDetection::Absorbed(id)
                }
                DetectionState::Pending => CoreDetection::Pending,
            })
            .collect();
        CoreOutcome {
            existing,
            detections,
            conflicts: group(self.raw_conflicts),
        }
    }
}

/// Une los conflictos que comparten un elemento existente o una detección y
/// los ordena por su menor ID existente.
fn group<Id: Copy + Ord>(raw: Vec<CoreConflict<Id>>) -> Vec<CoreConflict<Id>> {
    let mut groups: Vec<CoreConflict<Id>> = Vec::new();
    for conflict in raw {
        let mut merged = conflict;
        let mut index = 0;
        while index < groups.len() {
            let shares = !groups[index].existing.is_disjoint(&merged.existing)
                || !groups[index].detections.is_disjoint(&merged.detections);
            if shares {
                let other = groups.swap_remove(index);
                merged.reasons.extend(other.reasons);
                merged.existing.extend(other.existing);
                merged.detections.extend(other.detections);
                // Tras unir, se vuelve a comprobar desde el principio.
                index = 0;
            } else {
                index += 1;
            }
        }
        groups.push(merged);
    }
    groups.sort_by(|a, b| {
        a.existing
            .first()
            .cmp(&b.existing.first())
            .then_with(|| a.detections.first().cmp(&b.detections.first()))
    });
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect::new(x, y, width, height).unwrap()
    }

    fn candidate(id: u32, bbox: Rect, intervened: bool) -> Candidate<u32> {
        Candidate {
            id,
            bbox,
            intervened,
            ignore: false,
        }
    }

    #[test]
    fn coverage_and_overlap_are_measured_against_the_smaller_box() {
        let big = rect(0.0, 0.0, 100.0, 100.0);
        let inner = rect(10.0, 10.0, 20.0, 20.0);
        assert_eq!(coverage(inner, big), 1.0);
        assert!((coverage(big, inner) - 0.04).abs() < 1e-9);
        assert!(overlaps(big, inner) && overlaps(inner, big));
        assert!(!overlaps(big, rect(200.0, 0.0, 10.0, 10.0)));
    }

    #[test]
    fn conflicts_sharing_elements_are_grouped() {
        let raw = vec![
            CoreConflict {
                reasons: BTreeSet::from([ConflictReason::Split]),
                existing: BTreeSet::from([5]),
                detections: BTreeSet::from([0, 1]),
            },
            CoreConflict {
                reasons: BTreeSet::from([ConflictReason::Disappeared]),
                existing: BTreeSet::from([2]),
                detections: BTreeSet::new(),
            },
            CoreConflict {
                reasons: BTreeSet::new(),
                existing: BTreeSet::from([5, 2]),
                detections: BTreeSet::from([3]),
            },
            CoreConflict {
                reasons: BTreeSet::from([ConflictReason::Disappeared]),
                existing: BTreeSet::from([9]),
                detections: BTreeSet::new(),
            },
        ];
        let groups = group(raw);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].existing, BTreeSet::from([2, 5]));
        assert_eq!(groups[0].detections, BTreeSet::from([0, 1, 3]));
        assert_eq!(
            groups[0].reasons,
            BTreeSet::from([ConflictReason::Split, ConflictReason::Disappeared])
        );
        assert_eq!(groups[1].existing, BTreeSet::from([9]));
    }

    #[test]
    fn an_iou_tie_prefers_the_lower_id_and_then_the_earlier_detection() {
        let bbox = rect(0.0, 0.0, 100.0, 100.0);
        let existing = [candidate(7, bbox, false), candidate(3, bbox, false)];
        let mut sorted = existing;
        sorted.sort_by_key(|candidate| candidate.id);
        let outcome = reconcile(&sorted, &[], &[bbox, bbox]);
        assert_eq!(
            outcome.detections,
            [CoreDetection::Matched(3), CoreDetection::Matched(7)]
        );
    }
}
