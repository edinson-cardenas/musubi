//! Píxeles que se alcanzan desde otros.

use std::collections::VecDeque;

/// Píxeles a los que se llega desde `starts` pasando de lado por los que cumplen
/// `is_open`. Avanza en anchura: así solo está pendiente el frente, no una parte
/// del área.
pub(crate) fn flood(
    size: (usize, usize),
    starts: impl Iterator<Item = usize>,
    is_open: impl Fn(usize) -> bool,
) -> Vec<bool> {
    let mut reached = vec![false; size.0 * size.1];
    let mut pending = VecDeque::new();
    let mut reach = |index: usize, pending: &mut VecDeque<u32>| {
        if !reached[index] && is_open(index) {
            reached[index] = true;
            pending.push_back(index as u32);
        }
    };
    for start in starts {
        reach(start, &mut pending);
        while let Some(index) = pending.pop_front() {
            for near in neighbors(index as usize, size).into_iter().flatten() {
                reach(near, &mut pending);
            }
        }
    }
    reached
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
