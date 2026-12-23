//! Resolución editorial de los conflictos de reconciliación (§4.4).
//!
//! Dentro de una página, un elemento pertenece como mucho a un conflicto: los
//! que comparten un elemento o una detección se agrupan al reconciliar. Por
//! eso cualquiera de sus elementos identifica el conflicto.

use std::collections::BTreeSet;

use super::ReconciliationConflict;

/// Decisión del editor sobre un conflicto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConflictResolution {
    /// Conserva los elementos existentes y descarta las detecciones.
    KeepExisting,
    /// Archiva los elementos en conflicto y crea los detectados.
    AcceptDetections,
}

/// Dos conflictos se refieren a los mismos elementos o propuestas.
fn overlap<Id: Copy + Ord, D>(
    a: &ReconciliationConflict<Id, D>,
    b: &ReconciliationConflict<Id, D>,
) -> bool {
    let ids: BTreeSet<Id> = members(a).collect();
    members(b).any(|id| ids.contains(&id))
}

fn members<Id: Copy + Ord, D>(
    conflict: &ReconciliationConflict<Id, D>,
) -> impl Iterator<Item = Id> {
    conflict
        .existing
        .iter()
        .copied()
        .chain(conflict.proposals.iter().map(|proposal| proposal.id))
}

/// Restaura en `current` los conflictos que cambian de `from` a `to` y
/// conserva los demás.
///
/// Un conflicto es siempre un valor automático: si se volvió a detectar sobre
/// los mismos elementos, se sustituye por el que hay que recuperar. Devuelve
/// `None`, sin cambiar nada, si el conflicto actual afecta además a otros
/// elementos: sustituirlo ocultaría el conflicto de estos.
pub fn restore_conflicts<Id: Copy + Ord, D: Clone + PartialEq>(
    current: &[ReconciliationConflict<Id, D>],
    from: &[ReconciliationConflict<Id, D>],
    to: &[ReconciliationConflict<Id, D>],
) -> Option<Vec<ReconciliationConflict<Id, D>>> {
    if current == from {
        return Some(to.to_vec());
    }
    let changed: Vec<_> = from
        .iter()
        .filter(|conflict| !to.contains(conflict))
        .chain(to.iter().filter(|conflict| !from.contains(conflict)))
        .collect();
    let known: BTreeSet<Id> = changed
        .iter()
        .flat_map(|conflict| conflict.existing.iter().copied())
        .collect();
    let mut restored = Vec::with_capacity(current.len());
    for conflict in current {
        if !changed.iter().any(|other| overlap(conflict, other)) {
            restored.push(conflict.clone());
        } else if !conflict.existing.iter().all(|id| known.contains(id)) {
            return None;
        }
    }
    restored.extend(
        to.iter()
            .filter(|conflict| !from.contains(conflict))
            .cloned(),
    );
    Some(restored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reconcile::{ConflictReason, PendingProposal};

    fn conflict(existing: &[u8], proposals: &[(u8, u8)]) -> ReconciliationConflict<u8, u8> {
        ReconciliationConflict {
            reasons: BTreeSet::from([ConflictReason::Split]),
            existing: existing.to_vec(),
            proposals: proposals
                .iter()
                .map(|(id, detection)| PendingProposal {
                    id: *id,
                    detection: *detection,
                })
                .collect(),
        }
    }

    #[test]
    fn a_resolved_conflict_returns_next_to_the_current_ones() {
        let resolved = conflict(&[1], &[(10, 0), (11, 1)]);
        let other = conflict(&[2], &[]);
        let before = [resolved.clone(), other.clone()];
        let after = [other.clone()];
        assert_eq!(
            restore_conflicts(&after, &after, &before),
            Some(before.to_vec())
        );
        // Entretanto apareció otro conflicto y se resolvió el que no cambió.
        let newer = conflict(&[3], &[]);
        assert_eq!(
            restore_conflicts(std::slice::from_ref(&newer), &after, &before),
            Some(vec![newer, resolved])
        );
    }

    #[test]
    fn a_redetected_conflict_is_replaced_only_on_the_same_elements() {
        let resolved = conflict(&[1, 2], &[(10, 0)]);
        let redetected = conflict(&[1], &[(12, 5)]);
        let before = [resolved.clone()];
        assert_eq!(
            restore_conflicts(std::slice::from_ref(&redetected), &[], &before),
            Some(vec![resolved])
        );
        // Rehacer la resolución retira también el conflicto redetectado.
        assert_eq!(restore_conflicts(&[redetected], &before, &[]), Some(vec![]));
        // El conflicto actual incluye otro elemento.
        assert_eq!(
            restore_conflicts(&[conflict(&[1, 9], &[])], &[], &before),
            None
        );
    }
}
