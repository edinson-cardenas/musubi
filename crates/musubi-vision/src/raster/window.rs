//! Sumas en una ventana cuadrada alrededor de cada píxel.

/// Llama a `each` con el índice de cada píxel, por filas, y con la suma y el
/// número de los valores que da `value` en la ventana de lado `2·radius + 1`,
/// recortada a la imagen. `value` da `None` en los píxeles que no cuentan.
///
/// Mantiene la suma de cada columna, así que el coste es el del área, con cualquier
/// radio, y la memoria es la de una fila.
pub(crate) fn window_sums(
    (width, height): (usize, usize),
    radius: usize,
    value: impl Fn(usize) -> Option<u8>,
    mut each: impl FnMut(usize, u64, u64),
) {
    // Desde aquí, la ventana ya cubre todo el eje.
    let (across, down) = (radius.min(width), radius.min(height));
    let mut columns = vec![(0_u32, 0_u32); width];
    for y in 0..height + down {
        if y < height {
            for (x, column) in columns.iter_mut().enumerate() {
                if let Some(value) = value(y * width + x) {
                    column.0 += u32::from(value);
                    column.1 += 1;
                }
            }
        }
        if y > 2 * down {
            for (x, column) in columns.iter_mut().enumerate() {
                if let Some(value) = value((y - 2 * down - 1) * width + x) {
                    column.0 -= u32::from(value);
                    column.1 -= 1;
                }
            }
        }
        let Some(row) = y.checked_sub(down) else {
            continue;
        };
        let (mut sum, mut count) = (0_u64, 0_u64);
        for x in 0..width + across {
            if let Some(column) = columns.get(x) {
                sum += u64::from(column.0);
                count += u64::from(column.1);
            }
            if let Some(column) = x.checked_sub(2 * across + 1).map(|left| columns[left]) {
                sum -= u64::from(column.0);
                count -= u64::from(column.1);
            }
            if let Some(center) = x.checked_sub(across) {
                each(row * width + center, sum, count);
            }
        }
    }
}

/// La máscara, con los huecos y entrantes de hasta `2·radius` píxeles.
pub(crate) fn closed(mask: &[bool], size: (usize, usize), radius: usize) -> Vec<bool> {
    shrunk(grown(mask.to_vec(), size, radius), size, radius)
}

/// La máscara, sin los salientes de hasta `2·radius` píxeles.
pub(crate) fn opened(mask: Vec<bool>, size: (usize, usize), radius: usize) -> Vec<bool> {
    grown(shrunk(mask, size, radius), size, radius)
}

/// Los píxeles con alguno de la máscara en la ventana de lado `2·radius + 1`.
///
/// Crece primero en cada fila y después entre filas. Cada paso llega al doble de lejos
/// que el anterior, así que el radio apenas cambia el coste.
pub(crate) fn grown(mask: Vec<bool>, (width, height): (usize, usize), radius: usize) -> Vec<bool> {
    let (mut from, mut grown) = (mask.clone(), mask);
    for (line, step, side) in [(width, 1, width), (width * height, width, height)] {
        let radius = radius.min(side);
        let mut reach = 0;
        while reach < radius {
            let distance = (reach + 1).min(radius - reach);
            for (to, from) in grown.chunks_exact_mut(line).zip(from.chunks_exact(line)) {
                add_shifted(to, from, distance * step);
            }
            from.copy_from_slice(&grown);
            reach += distance;
        }
    }
    grown
}

/// Añade a cada píxel los que hay a `distance`, antes y después.
fn add_shifted(to: &mut [bool], from: &[bool], distance: usize) {
    let Some(rest) = from.len().checked_sub(distance) else {
        return;
    };
    // Sin saltos, el compilador mira varios píxeles a la vez.
    for (to, &from) in to[distance..].iter_mut().zip(from) {
        *to |= from;
    }
    for (to, &from) in to[..rest].iter_mut().zip(&from[distance..]) {
        *to |= from;
    }
}

/// Los píxeles que tienen toda la ventana en la máscara. Lo de fuera de la imagen no
/// cuenta.
fn shrunk(mut mask: Vec<bool>, size: (usize, usize), radius: usize) -> Vec<bool> {
    mask.iter_mut().for_each(|set| *set = !*set);
    let mut shrunk = grown(mask, size, radius);
    shrunk.iter_mut().for_each(|set| *set = !*set);
    shrunk
}
