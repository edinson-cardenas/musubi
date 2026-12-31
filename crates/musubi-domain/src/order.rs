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
//! **Orden automático.** Lo calcula [`page_order`] con [`reading_order`]:
//!
//! 1. Las viñetas se ordenan entre sí y se les aplica su secuencia manual.
//! 2. Cada región va con su viñeta, y dentro de ella con el mismo criterio.
//! 3. Una región sin viñeta entra en el orden de la página como un elemento
//!    más, detrás de la viñeta que la precede, sin cambiar el de las viñetas.
//! 4. Se aplica la secuencia manual de regiones.
//!
//! La viñeta de una región es la que fijó el editor, también si la liberó y
//! ninguna propuesta la ha reemplazado; si la despejó, ninguna; en otro caso,
//! la que dé [`associate_panel`] con la geometría de ese momento. No se usa el
//! `panel_id` automático guardado, que puede estar obsoleto. Así el orden solo
//! depende de geometrías y valores humanos, y es el mismo al detectar, editar,
//! deshacer o anotar sin ejecutar etapas.

mod association;
mod cuts;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::geometry::Rect;
use crate::id::{PanelId, RegionId};
use crate::page::{Page, PageContent, Panel};
use crate::region::TextRegion;
use crate::tracked::{FieldState, OptionalField};

pub use association::associate_panel;
pub use cuts::reading_order;

/// Versión de las reglas de orden y asociación. Se sube al cambiar una regla o
/// un umbral de [`page_order`], [`reading_order`] o [`associate_panel`], para
/// que se recalcule lo guardado: forma parte de la huella de `panels_order`.
pub const READING_ORDER_VERSION: &str = "1";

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

/// Ordinal de cada elemento según su posición en `order`. Un índice que no
/// cabe en `u32` se satura; una página nunca tiene tantos elementos.
pub fn ordinals<Id: Copy + Ord>(order: &[Id]) -> BTreeMap<Id, u32> {
    order
        .iter()
        .enumerate()
        .map(|(index, id)| (*id, u32::try_from(index).unwrap_or(u32::MAX)))
        .collect()
}

/// Orden final de una página, con las secuencias manuales aplicadas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageOrder {
    pub panels: Vec<PanelId>,
    pub regions: Vec<RegionId>,
}

impl PageOrder {
    /// Fija el ordinal de cada elemento del orden.
    pub fn number<'a>(
        &self,
        panels: impl IntoIterator<Item = &'a mut Panel>,
        regions: impl IntoIterator<Item = &'a mut TextRegion>,
    ) {
        let ordinal = ordinals(&self.panels);
        for panel in panels {
            if let Some(ordinal) = ordinal.get(&panel.id()) {
                panel.set_reading_order(*ordinal);
            }
        }
        let ordinal = ordinals(&self.regions);
        for region in regions {
            if let Some(ordinal) = ordinal.get(&region.id()) {
                region.set_reading_order(*ordinal);
            }
        }
    }
}

/// Elemento de una página que se lee como una unidad.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Element {
    Panel(PanelId),
    /// Región sin viñeta.
    Region(RegionId),
}

/// Orden de lectura de una página (véase el módulo). Es la única derivación
/// del orden: la usan las reconciliaciones y [`renumber`].
///
/// El coste es el de [`reading_order`] más el de asociar cada región, que
/// recorre todas las viñetas.
pub fn page_order<'a>(
    page: &Page,
    panels: impl IntoIterator<Item = &'a Panel>,
    regions: impl IntoIterator<Item = &'a TextRegion>,
) -> PageOrder {
    let panels = panel_boxes(panels);
    let panel_order = merge_order(
        page.panel_sequence(),
        &reading_order(panels.iter().copied()),
    );

    let mut inside: BTreeMap<PanelId, Vec<(RegionId, Rect)>> =
        panels.iter().map(|(id, _)| (*id, Vec::new())).collect();
    let mut elements: Vec<(Element, Rect)> = panels
        .iter()
        .map(|(id, bbox)| (Element::Panel(*id), *bbox))
        .collect();
    for region in regions {
        let bbox = region.geometry().value().bbox();
        let panel = panel_for_order(region.panel_id(), bbox, &panels);
        match panel.and_then(|panel| inside.get_mut(&panel)) {
            Some(members) => members.push((region.id(), bbox)),
            None => elements.push((Element::Region(region.id()), bbox)),
        }
    }

    // El orden de las viñetas ya es definitivo: las regiones sueltas se
    // insertan entre ellas como en una secuencia manual.
    let fixed: Vec<Element> = panel_order.iter().copied().map(Element::Panel).collect();
    let mut automatic = Vec::new();
    for element in merge_order(&fixed, &reading_order(elements)) {
        match element {
            Element::Panel(id) => {
                automatic.extend(reading_order(inside.remove(&id).unwrap_or_default()));
            }
            Element::Region(id) => automatic.push(id),
        }
    }
    PageOrder {
        panels: panel_order,
        regions: merge_order(page.region_sequence(), &automatic),
    }
}

/// ID y caja de cada viñeta.
pub(crate) fn panel_boxes<'a>(panels: impl IntoIterator<Item = &'a Panel>) -> Vec<(PanelId, Rect)> {
    panels
        .into_iter()
        .map(|panel| (panel.id(), panel.geometry().value().bbox()))
        .collect()
}

/// Viñeta con la que se ordena una región (véase el módulo).
fn panel_for_order(
    field: &OptionalField<PanelId>,
    region: Rect,
    panels: &[(PanelId, Rect)],
) -> Option<PanelId> {
    match field.state() {
        FieldState::ClearedByHuman { .. } => None,
        FieldState::Set(tracked) if tracked.has_human_provenance() => Some(*tracked.value()),
        FieldState::Set(_) | FieldState::Unset => associate_panel(region, panels),
    }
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

/// Vuelve a derivar los ordinales de las regiones y viñetas de una página con
/// [`page_order`], por ejemplo al editar una geometría o al restaurar un
/// elemento archivado.
pub fn renumber(content: &mut PageContent) {
    let order = page_order(&content.page, &content.panels, &content.regions);
    order.number(&mut content.panels, &mut content.regions);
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
}
