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
    let mut near = vec![false; mask.len()];
    let set = |index: usize| mask[index].then_some(1);
    window_sums(size, radius, set, |i, _, count| near[i] = count > 0);
    let mut closed = vec![false; mask.len()];
    let missing = |index: usize| (!near[index]).then_some(1);
    window_sums(size, radius, missing, |i, _, count| closed[i] = count == 0);
    closed
}
