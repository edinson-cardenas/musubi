//! Envolvente convexa de una máscara.

use super::area::ends;

/// Vértice de una envolvente, en esquinas de píxel.
pub(crate) type Corner = (i64, i64);

/// Vértices de la envolvente convexa de los píxeles, en orden. Vacía si no hay ninguno.
pub(crate) fn hull(mask: &[bool], width: usize) -> Vec<Corner> {
    let mut lefts: Vec<Corner> = Vec::new();
    let mut rights: Vec<Corner> = Vec::new();
    // Por filas, cada lado ya está ordenado: basta con quitar los entrantes.
    let push = |side: &mut Vec<Corner>, point: Corner, turn: i64| {
        while let [.., a, b] = side[..] {
            if cross(a, b, point) * turn > 0 {
                break;
            }
            side.pop();
        }
        side.push(point);
    };
    for (y, row) in mask.chunks_exact(width).enumerate() {
        if let Some((left, right)) = ends(row) {
            for y in [y as i64, y as i64 + 1] {
                push(&mut lefts, (left as i64, y), -1);
                push(&mut rights, (right as i64, y), 1);
            }
        }
    }
    lefts.into_iter().chain(rights.into_iter().rev()).collect()
}

/// Doble del área del triángulo `abc`, con el signo de su giro.
pub(crate) fn cross(a: Corner, b: Corner, c: Corner) -> i64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

/// Doble del área de un polígono.
pub(crate) fn doubled_area(outline: &[Corner]) -> u64 {
    let next = outline.iter().cycle().skip(1);
    let sides = outline.iter().zip(next);
    let twice: i64 = sides.map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
    twice.unsigned_abs()
}

/// Área de un polígono.
pub(crate) fn polygon_area(outline: &[Corner]) -> usize {
    (doubled_area(outline) / 2) as usize
}

/// Área de la envolvente convexa de los píxeles.
pub(crate) fn hull_area(mask: &[bool], (width, _): (usize, usize)) -> usize {
    polygon_area(&hull(mask, width))
}
