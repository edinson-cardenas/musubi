//! Píxeles que se alcanzan desde otros.

use std::ops::Range;

/// Píxeles a los que se llega desde `starts` pasando de lado por los que cumplen
/// `is_open`.
pub(crate) fn flood(
    size: (usize, usize),
    starts: impl Iterator<Item = usize>,
    is_open: impl Fn(usize) -> bool,
) -> Vec<bool> {
    let is_open = |x: usize, y: usize| is_open(y * size.0 + x);
    let reached = flood_while(size, starts, is_open, |_, _, _| true);
    reached.expect("nada lo interrumpe")
}

/// Lo mismo con `is_open` por columna y fila. `visit` recibe lo alcanzado hasta ahora y la
/// fila y las columnas del último tramo; si devuelve `false`, se deja y no hay resultado.
///
/// Avanza por tramos de fila: solo están pendientes los que tocan a los ya llenos, y
/// cada píxel se mira unas tres veces.
pub(crate) fn flood_while(
    (width, height): (usize, usize),
    starts: impl Iterator<Item = usize>,
    mut is_open: impl FnMut(usize, usize) -> bool,
    mut visit: impl FnMut(&[bool], usize, Range<usize>) -> bool,
) -> Option<Vec<bool>> {
    let mut reached = vec![false; width * height];
    let mut pending = Vec::new();
    for start in starts {
        pending.push(start as u32);
        while let Some(index) = pending.pop() {
            let (x, y) = (index as usize % width, index as usize / width);
            let first = y * width;
            if reached[first + x] || !is_open(x, y) {
                continue;
            }
            let before = (0..x).rev().take_while(|&x| is_open(x, y));
            let left = x - before.count();
            let after = (x + 1..width).take_while(|&x| is_open(x, y));
            let right = x + 1 + after.count();
            reached[first + left..first + right].fill(true);
            if !visit(&reached, y, left..right) {
                return None;
            }
            let above = y.checked_sub(1);
            let below = Some(y + 1).filter(|&below| below < height);
            for near in [above, below].into_iter().flatten() {
                let first = near * width;
                let mut was_open = false;
                for x in left..right {
                    let is_open = !reached[first + x] && is_open(x, near);
                    if is_open && !was_open {
                        pending.push((first + x) as u32);
                    }
                    was_open = is_open;
                }
            }
        }
    }
    Some(reached)
}

/// Los píxeles a la izquierda, a la derecha, encima y debajo.
pub(crate) fn neighbors(index: usize, (width, height): (usize, usize)) -> [Option<usize>; 4] {
    let x = index % width;
    [
        (x > 0).then(|| index - 1),
        (x + 1 < width).then_some(index + 1),
        index.checked_sub(width),
        Some(index + width).filter(|&below| below < width * height),
    ]
}

/// El borde de la caja, en el sentido de las agujas del reloj desde arriba a la
/// izquierda. Las esquinas salen una vez si la caja mide más de un píxel de lado.
pub(crate) fn border((width, height): (usize, usize)) -> impl Iterator<Item = usize> {
    let top = 0..width;
    let right = (1..height).map(move |y| y * width + width - 1);
    let bottom = (0..width - 1).rev();
    let bottom = bottom.map(move |x| (height - 1) * width + x);
    let left = (1..height.max(2) - 1).rev().map(move |y| y * width);
    top.chain(right).chain(bottom).chain(left)
}
