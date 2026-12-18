//! Orden editorial: secuencias manuales y ordinales derivados (§4.3).
//!
//! Cada página guarda las secuencias de IDs de regiones y de viñetas que fijó
//! el editor ([`crate::Page::region_sequence`] y
//! [`crate::Page::panel_sequence`]). Una secuencia manual puede cubrir solo
//! una parte de los elementos. El ordinal (`reading_order`) se deriva de esa
//! secuencia y de un orden automático, y se puede renumerar al insertar
//! elementos sin alterar el orden relativo fijado.
//!
//! **Inserción.** [`merge_order`] conserva la secuencia manual tal cual. Cada
//! elemento sin posición fijada se coloca justo después del elemento fijado
//! que lo precede en el orden automático. Si ningún elemento fijado lo
//! precede, se coloca al principio. Varios elementos con el mismo ancla
//! conservan entre sí el orden automático.
//!
//! Por ejemplo, con el orden automático `[A, N, B, C]` y la secuencia manual
//! `[C, A, B]`, la región nueva `N` sigue a `A`, que es el elemento fijado
//! anterior en el orden automático: `[C, A, N, B]`.
//!
//! **Orden automático provisional.** Hasta que S3.4 calcule el orden de
//! lectura con viñetas, [`provisional_order`] ordena por la parte superior de
//! la caja, de arriba abajo; a igual altura, de derecha a izquierda por el
//! borde derecho, como se lee el manga; y por último por ID. S3.4 sustituye
//! ese orden automático y sigue usando [`merge_order`].

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::geometry::Rect;
use crate::page::{PageContent, Panel};
use crate::region::TextRegion;

/// Une la secuencia manual con el orden automático.
///
/// El resultado contiene cada elemento de `automatic` una sola vez. Los IDs
/// de `manual` que no estén en `automatic` se ignoran, y si `automatic`
/// repite un ID cuenta su primera aparición. La secuencia manual mantiene su
/// orden relativo y los demás elementos se insertan como se describe en el
/// módulo.
pub fn merge_order<Id: Copy + Ord>(manual: &[Id], automatic: &[Id]) -> Vec<Id> {
    let mut present = BTreeSet::new();
    let automatic: Vec<Id> = automatic
        .iter()
        .copied()
        .filter(|id| present.insert(*id))
        .collect();
    let mut fixed_seen = BTreeSet::new();
    let fixed: Vec<Id> = manual
        .iter()
        .copied()
        .filter(|id| present.contains(id) && fixed_seen.insert(*id))
        .collect();

    // Elementos libres agrupados por el elemento fijado que los precede en
    // el orden automático (`None`: ninguno los precede).
    let mut followers: BTreeMap<Option<Id>, Vec<Id>> = BTreeMap::new();
    let mut anchor = None;
    for id in automatic {
        if fixed_seen.contains(&id) {
            anchor = Some(id);
        } else {
            followers.entry(anchor).or_default().push(id);
        }
    }

    let mut merged = followers.remove(&None).unwrap_or_default();
    for id in fixed {
        merged.push(id);
        merged.extend(followers.remove(&Some(id)).unwrap_or_default());
    }
    merged
}

/// Orden automático provisional de S1.3: de arriba abajo por la parte
/// superior de la caja, de derecha a izquierda por el borde derecho y, a
/// igualdad, por ID.
pub fn provisional_order<Id: Copy + Ord>(items: impl IntoIterator<Item = (Id, Rect)>) -> Vec<Id> {
    let mut items: Vec<(Id, Rect)> = items.into_iter().collect();
    items.sort_by(|(a_id, a), (b_id, b)| {
        a.y()
            .total_cmp(&b.y())
            .then_with(|| b.right().total_cmp(&a.right()))
            .then_with(|| a_id.cmp(b_id))
    });
    items.into_iter().map(|(id, _)| id).collect()
}

/// Ordinal de cada elemento según su posición en `order`. Un índice que no
/// cabe en `u32` se satura; una página nunca tiene tantos elementos.
pub fn ordinals<Id: Copy + Ord>(order: &[Id]) -> BTreeMap<Id, u32> {
    order
        .iter()
        .enumerate()
        .map(|(index, id)| (*id, u32::try_from(index).unwrap_or(u32::MAX)))
        .collect()
}

/// Deriva el ordinal de cada elemento a partir de la secuencia manual y del
/// orden automático provisional. Es la derivación común de regiones y
/// viñetas al reconciliar, restaurar o renumerar una página.
pub fn derive_ordinals<Id: Copy + Ord>(
    manual: &[Id],
    items: impl IntoIterator<Item = (Id, Rect)>,
) -> BTreeMap<Id, u32> {
    let automatic = provisional_order(items);
    ordinals(&merge_order(manual, &automatic))
}

/// Comprueba que `order` conserva el orden relativo de `manual` para los
/// elementos presentes en ambos.
pub fn preserves_sequence<Id: Copy + Ord>(manual: &[Id], order: &[Id]) -> bool {
    let positions = ordinals(order);
    let fixed: Vec<u32> = manual
        .iter()
        .filter_map(|id| positions.get(id).copied())
        .collect();
    fixed
        .windows(2)
        .all(|pair| pair[0].cmp(&pair[1]) == Ordering::Less)
}

/// Vuelve a derivar los ordinales de las regiones y viñetas de una página a
/// partir de sus secuencias manuales y de [`provisional_order`], por ejemplo
/// al restaurar un elemento archivado.
pub fn renumber(content: &mut PageContent) {
    let regions = derive_ordinals(
        content.page.region_sequence(),
        content
            .regions
            .iter()
            .map(|region| (region.id(), region.geometry().value().bbox())),
    );
    for region in &mut content.regions {
        if let Some(ordinal) = regions.get(&TextRegion::id(region)) {
            region.set_reading_order(*ordinal);
        }
    }
    let panels = derive_ordinals(
        content.page.panel_sequence(),
        content
            .panels
            .iter()
            .map(|panel| (panel.id(), panel.geometry().value().bbox())),
    );
    for panel in &mut content.panels {
        if let Some(ordinal) = panels.get(&Panel::id(panel)) {
            panel.set_reading_order(*ordinal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_element_follows_its_fixed_predecessor() {
        let order = merge_order(&['C', 'A', 'B'], &['A', 'N', 'B', 'C']);
        assert_eq!(order, ['C', 'A', 'N', 'B']);
        assert!(preserves_sequence(&['C', 'A', 'B'], &order));
    }

    #[test]
    fn elements_without_a_fixed_predecessor_go_first() {
        assert_eq!(merge_order(&['B', 'A'], &['N', 'A', 'B']), ['N', 'B', 'A']);
        assert_eq!(merge_order::<char>(&[], &['X', 'Y']), ['X', 'Y']);
        assert_eq!(merge_order(&['Y'], &['X', 'Y', 'Z']), ['X', 'Y', 'Z']);
    }

    #[test]
    fn unknown_and_repeated_ids_are_ignored() {
        assert_eq!(
            merge_order(&['Q', 'B', 'B', 'A'], &['A', 'B', 'A', 'C']),
            ['B', 'C', 'A']
        );
    }

    #[test]
    fn the_provisional_order_reads_top_down_and_right_to_left() {
        let rect = |x, y| Rect::new(x, y, 10.0, 10.0).unwrap();
        let order = provisional_order([
            (1, rect(0.0, 100.0)),
            (2, rect(50.0, 100.0)),
            (3, rect(0.0, 0.0)),
            (4, rect(0.0, 0.0)),
        ]);
        assert_eq!(order, [3, 4, 2, 1]);
    }
}
