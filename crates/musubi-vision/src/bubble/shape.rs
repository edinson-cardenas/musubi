//! Forma de la máscara: acabado, medidas y elipse de vista previa.

use super::region::{MAX_SPECK, Region, fill_holes, largest_start};
use super::{Area, MAX_DRAWING, Window};
use crate::raster::components::Pieces;
use crate::raster::flood::flood;
use crate::raster::window::window_sums;

/// Mitad de la anchura del contorno más grueso que se reconoce con el globo a los
/// dos lados, en píxeles.
const SEAM: usize = 4;

/// Mitad de la anchura de las líneas de contorno, en píxeles. Solo se reconocen las de
/// hasta ocho: el extremo de una más gruesa no cuenta como contorno roto.
const LINES: [usize; 2] = [2, 4];
/// Veces la mitad de su anchura que puede medir el pico de un entrante. Solo depende de
/// su ángulo: en los globos de grito no llega a tres. Más largo, es una línea.
const MAX_PEAK: usize = 3;

/// Recorta la máscara a la caja del globo, quita los salientes de uno o dos
/// píxeles y rellena los dibujos sueltos si juntos ocupan poco. Devuelve también su
/// área. `None` si no queda nada en la caja del texto.
pub(super) fn finish(mut mask: Vec<bool>, window: &Window) -> Option<(Vec<bool>, usize)> {
    let size = window.size();
    let limit = window.limit;
    for (index, set) in mask.iter_mut().enumerate() {
        let (x, y) = (index % size.0, index / size.0);
        let inside =
            (limit.left..limit.right).contains(&x) && (limit.top..limit.bottom).contains(&y);
        *set &= inside;
    }
    let mut solid = vec![false; mask.len()];
    let missing = |index: usize| (!mask[index]).then_some(1);
    window_sums(size, 1, missing, |i, _, count| solid[i] = count == 0);
    let kept = |index: usize| solid[index].then_some(1);
    window_sums(size, 1, kept, |i, _, count| mask[i] = count > 0);
    drop(solid);

    // Sin los salientes, algún trozo puede haberse quedado suelto.
    let start = largest_start(|index| mask[index], window)?;
    let mut mask = flood(size, [start].into_iter(), |index| mask[index]);
    let drawing = fill_holes(&mut mask, size, |_| false, |_| false);
    let area = mask.iter().filter(|&&set| set).count();
    if drawing > 0 && 100 * drawing <= MAX_DRAWING * area {
        fill_holes(&mut mask, size, |_| false, |_| true);
    }
    Some((mask, drawing))
}

/// Píxeles de paredes finas con la máscara a los dos lados. Los puntos de trama
/// pegados al borde no cuentan.
pub(super) fn seam(mask: &[bool], window: &Window) -> usize {
    let pieces = Pieces::new(&thin_lines(mask, window, SEAM), window.size().0).components;
    let walls = pieces.iter().filter(|piece| piece.extent() > MAX_SPECK);
    walls.map(|piece| piece.area()).sum()
}

/// El contorno está roto: el extremo de su línea tiene a los dos lados la máscara o,
/// si `has_gap`, también lo que hay al otro lado del hueco. `mask` es la parte de
/// `region` que corresponde al texto. Los dibujos sueltos no son contorno.
///
/// Con trama, los puntos pegados al borde parecen lo mismo si no son más largos.
/// Límite conocido: con otras líneas muy cerca del hueco, el extremo no se distingue y
/// puede entrar algo de fondo.
pub(super) fn is_broken(mask: &[bool], region: &Region, has_gap: bool, window: &Window) -> bool {
    let size = window.size();
    let mut solid = mask.to_vec();
    fill_holes(&mut solid, size, |_| false, |_| true);
    for (solid, set) in solid.iter_mut().zip(&region.mask) {
        *solid |= set;
    }
    let sides = if has_gap { &solid } else { mask };
    LINES.into_iter().any(|radius| {
        let mut lines = thin_lines(sides, window, radius);
        for (line, solid) in lines.iter_mut().zip(&solid) {
            *line &= !solid;
        }
        let longest = if region.has_dots {
            MAX_SPECK + 2 * radius
        } else {
            MAX_PEAK * radius
        };
        let pieces = Pieces::new(&lines, size.0).components;
        pieces.iter().any(|piece| piece.extent() > longest)
    })
}

/// Lo que hay entre dos partes de la máscara separadas `2·radius` píxeles como mucho.
/// Más allá de la página no hay globo: una línea pegada a su borde solo lo tiene a un
/// lado. En los otros lados de la ventana no se sabe y no cuenta.
fn thin_lines(mask: &[bool], window: &Window, radius: usize) -> Vec<bool> {
    let (width, height) = window.size();
    let [left, top, right, bottom] = window
        .page_sides
        .map(|is_page| usize::from(is_page) * radius);
    let wide = (left + width + right, top + height + bottom);
    let row = |y: usize| {
        let start = (top + y) * wide.0 + left;
        start..start + width
    };
    let mut padded = vec![false; wide.0 * wide.1];
    for (y, from) in mask.chunks_exact(width).enumerate() {
        padded[row(y)].copy_from_slice(from);
    }
    let padded = closed(&padded, wide, radius);
    let mut lines: Vec<bool> = (0..height).flat_map(|y| &padded[row(y)]).copied().collect();
    for (line, set) in lines.iter_mut().zip(mask) {
        *line &= !set;
    }
    lines
}

/// La máscara, con los huecos y entrantes de hasta `2·radius` píxeles.
pub(super) fn closed(mask: &[bool], size: (usize, usize), radius: usize) -> Vec<bool> {
    let mut near = vec![false; mask.len()];
    let set = |index: usize| mask[index].then_some(1);
    window_sums(size, radius, set, |i, _, count| near[i] = count > 0);
    let mut closed = vec![false; mask.len()];
    let missing = |index: usize| (!near[index]).then_some(1);
    window_sums(size, radius, missing, |i, _, count| closed[i] = count == 0);
    closed
}

/// Rectángulo que ocupa la máscara. `None` si está vacía.
pub(super) fn bounds(mask: &[bool], (width, _): (usize, usize)) -> Option<Area> {
    let mut found: Option<Area> = None;
    for (y, row) in mask.chunks_exact(width).enumerate() {
        let Some((left, right)) = ends(row) else {
            continue;
        };
        let area = found.get_or_insert(Area {
            left,
            top: y,
            right,
            bottom: y + 1,
        });
        area.left = area.left.min(left);
        area.right = area.right.max(right);
        area.bottom = y + 1;
    }
    found
}

/// Principio y final de lo que ocupa la máscara en una fila.
fn ends(row: &[bool]) -> Option<(usize, usize)> {
    let left = row.iter().position(|&set| set)?;
    let right = row.iter().rposition(|&set| set)? + 1;
    Some((left, right))
}

/// Área de la envolvente convexa de los píxeles.
pub(super) fn hull_area(mask: &[bool], (width, _): (usize, usize)) -> usize {
    let mut lefts: Vec<(i64, i64)> = Vec::new();
    let mut rights: Vec<(i64, i64)> = Vec::new();
    // Por filas, cada lado ya está ordenado: basta con quitar los entrantes.
    let push = |side: &mut Vec<(i64, i64)>, point: (i64, i64), turn: i64| {
        while let [.., a, b] = side[..] {
            let cross = (b.0 - a.0) * (point.1 - a.1) - (b.1 - a.1) * (point.0 - a.0);
            if cross * turn > 0 {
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
    let outline: Vec<_> = lefts.into_iter().chain(rights.into_iter().rev()).collect();
    let next = outline.iter().cycle().skip(1);
    let twice: i64 = outline
        .iter()
        .zip(next)
        .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
        .sum();
    (twice.unsigned_abs() / 2) as usize
}

/// Elipse que ocupa la caja del globo o, si la comparten varios textos, la que
/// rodea la caja de este.
pub(super) fn preview(window: &Window, is_crowded: bool) -> Vec<bool> {
    let (width, height) = window.size();
    let limit = window.limit;
    // La que pasa por las esquinas de un rectángulo mide √2 veces sus lados.
    let (area, scale) = if is_crowded {
        (window.text, 2)
    } else {
        (limit, 1)
    };
    let square = |side: usize| (side as u128).pow(2);
    let (wide, high) = (square(area.width()), square(area.height()));
    let mut mask = vec![false; width * height];
    for y in limit.top..limit.bottom {
        for x in limit.left..limit.right {
            let dx = square((2 * x + 1).abs_diff(area.left + area.right));
            let dy = square((2 * y + 1).abs_diff(area.top + area.bottom));
            mask[y * width + x] = dx * high + dy * wide <= scale * wide * high;
        }
    }
    mask
}
