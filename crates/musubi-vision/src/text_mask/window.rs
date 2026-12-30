//! Sumas en una ventana cuadrada alrededor de cada píxel.

/// Llama a `each` con el índice de cada píxel, por filas, y con la suma y el
/// número de los valores que da `value` en la ventana de lado `2·radius + 1`,
/// recortada a la imagen. `value` da `None` en los píxeles que no cuentan.
///
/// Mantiene la suma de cada columna, así que el coste no depende del radio y la
/// memoria es la de una fila.
pub(super) fn window_sums(
    (width, height): (usize, usize),
    radius: usize,
    value: impl Fn(usize) -> Option<u8>,
    mut each: impl FnMut(usize, u64, u64),
) {
    let mut columns = vec![(0_u32, 0_u32); width];
    for y in 0..height + radius {
        if y < height {
            for (x, column) in columns.iter_mut().enumerate() {
                if let Some(value) = value(y * width + x) {
                    column.0 += u32::from(value);
                    column.1 += 1;
                }
            }
        }
        if y > 2 * radius {
            for (x, column) in columns.iter_mut().enumerate() {
                if let Some(value) = value((y - 2 * radius - 1) * width + x) {
                    column.0 -= u32::from(value);
                    column.1 -= 1;
                }
            }
        }
        let Some(row) = y.checked_sub(radius) else {
            continue;
        };
        let (mut sum, mut count) = (0_u64, 0_u64);
        for x in 0..width + radius {
            if let Some(column) = columns.get(x) {
                sum += u64::from(column.0);
                count += u64::from(column.1);
            }
            if let Some(column) = x.checked_sub(2 * radius + 1).map(|left| columns[left]) {
                sum -= u64::from(column.0);
                count -= u64::from(column.1);
            }
            if let Some(center) = x.checked_sub(radius) {
                each(row * width + center, sum, count);
            }
        }
    }
}
