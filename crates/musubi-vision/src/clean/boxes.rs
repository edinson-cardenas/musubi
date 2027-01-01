//! Píxeles que cubre un conjunto de cajas.

use std::ops::Range;

use crate::raster::area::Area;

/// Llama a `each` con cada fila que tocan las cajas y los tramos de columnas que cubren
/// entre todas, separados y en orden.
///
/// Recorre las filas con el número de cajas que empiezan y acaban en cada columna, así que
/// el coste es el de ordenar las cajas más el área que abarcan, y no el producto. La
/// memoria es la de una fila y la de las cajas.
pub(crate) fn cover_boxes(
    boxes: impl Iterator<Item = Area>,
    mut each: impl FnMut(usize, Range<usize>),
) {
    // Cada caja cambia dos veces la fila: donde empieza y donde acaba.
    let mut changes: Vec<(usize, Range<usize>, i64)> = boxes
        .flat_map(|area| {
            let columns = area.left..area.right;
            [(area.top, columns.clone(), 1), (area.bottom, columns, -1)]
        })
        .collect();
    changes.sort_unstable_by_key(|change| change.0);
    let left = changes.iter().map(|change| change.1.start).min();
    let right = changes.iter().map(|change| change.1.end).max();
    let (Some(left), Some(right)) = (left, right) else {
        return;
    };
    // Por columna desde `left`, cuántas cajas empiezan menos cuántas acaban.
    let mut steps = vec![0_i64; right - left + 1];
    let mut runs = Vec::new();
    for (index, (y, columns, step)) in changes.iter().enumerate() {
        steps[columns.start - left] += step;
        steps[columns.end - left] -= step;
        // Hasta la fila del siguiente cambio, todas son iguales.
        let next = changes.get(index + 1).map_or(*y, |change| change.0);
        if next == *y {
            continue;
        }
        find_runs(&steps, &mut runs);
        for y in *y..next {
            for run in &runs {
                each(y, left + run.start..left + run.end);
            }
        }
    }
}

/// Tramos con alguna caja abierta.
fn find_runs(steps: &[i64], runs: &mut Vec<Range<usize>>) {
    runs.clear();
    let (mut open, mut start) = (0, 0);
    for (x, step) in steps.iter().enumerate() {
        let before = open;
        open += step;
        if before == 0 && open > 0 {
            start = x;
        } else if before > 0 && open == 0 {
            runs.push(start..x);
        }
    }
}
