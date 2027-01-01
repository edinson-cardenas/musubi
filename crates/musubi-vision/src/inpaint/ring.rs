//! Anillo de fondo que rodea el área autorizada.

use super::{HALO, RING, grow};
use crate::clean::Plane;
use crate::raster::area::Area;
use crate::raster::window::grown;

/// Píxeles de la página a [`RING`] o menos del área, sin los que están a [`HALO`] o menos
/// de una letra o de lo que hay fuera del globo. `occupied` es lo que ocupa el área.
pub(super) fn ring(
    area: Plane<'_>,
    occupied: Area,
    text: Plane<'_>,
    bubble: Option<Plane<'_>>,
    page: Area,
) -> Vec<(u32, u32)> {
    let around = grow(occupied, RING + HALO, page);
    let size = (around.width(), around.height());
    let mut excluded = text.within(around);
    if let Some(bubble) = bubble {
        for (excluded, inside) in excluded.iter_mut().zip(bubble.within(around)) {
            *excluded |= !inside;
        }
    }
    let excluded = grown(excluded, size, HALO.into());
    let own = area.within(around);
    let near = grown(own.clone(), size, RING.into());
    (0..near.len())
        .filter(|&i| near[i] && !own[i] && !excluded[i])
        .map(|i| {
            let (x, y) = (around.left + i % size.0, around.top + i / size.0);
            (x as u32, y as u32)
        })
        .collect()
}
