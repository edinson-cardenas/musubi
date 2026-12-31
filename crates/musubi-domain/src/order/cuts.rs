//! Orden de lectura del manga por cortes recursivos (§6.4).
//!
//! Un grupo de cajas se divide por las franjas horizontales que separan filas,
//! de arriba abajo; si no hay ninguna, por las verticales que separan
//! columnas, de derecha a izquierda. Cada parte se vuelve a dividir igual. Así
//! una viñeta alta a la derecha va antes que las dos apiladas a su izquierda,
//! y dos apiladas a la derecha van antes que la alta de la izquierda.
//!
//! **Tolerancia.** Un medianil inclinado o una caja algo grande hace que dos
//! cajas vecinas se solapen un poco. El corte vale si cada caja de un lado
//! solapa a cada una del otro, en la dirección del corte, como mucho
//! un 15 % de la menor de las dos. Se mide con la menor para que una
//! caja pequeña junto al borde de una grande no parezca de otra fila.
//!
//! **Sin corte posible** (superpuestas, anidadas o en molinete), se saca una
//! caja y se vuelve a intentar con las demás. Sale la que empieza más arriba;
//! entre las que empiezan casi a su altura, con la misma tolerancia, la de más
//! a la derecha. Una caja que contiene a otras suele salir antes que ellas.
//!
//! **Empates.** Posición, tamaño (antes la mayor) y, por último, ID. El
//! resultado no depende del orden de entrada.
//!
//! **Coste.** No es recursivo, así que no puede desbordar la pila. Ordena una
//! vez y recorre cada grupo una vez por nivel: `O(n log n)` más `O(n)` por
//! nivel. Una página normal tiene pocos niveles; el peor caso es `O(n²)`.

use crate::geometry::Rect;

/// Parte de la menor de dos cajas vecinas que pueden solaparse sin impedir un
/// corte entre ellas. Provisional: se calibra en S3.6.
const CUT_OVERLAP: f64 = 0.15;

/// Extremos de una caja en la dirección en que avanza la lectura.
#[derive(Clone, Copy)]
struct Span {
    start: f64,
    end: f64,
}

impl Span {
    fn tolerance(self) -> f64 {
        (self.end - self.start) * CUT_OVERLAP
    }
}

struct Item<Id> {
    id: Id,
    /// De arriba abajo.
    down: Span,
    /// De derecha a izquierda, con el signo cambiado para que avance.
    leftward: Span,
}

impl<Id> Item<Id> {
    fn new(id: Id, rect: Rect) -> Self {
        // En `f64` para no depender del redondeo de `x + width`. Sumar cero
        // quita el signo de un cero negativo.
        let (x, y) = (f64::from(rect.x()), f64::from(rect.y()));
        Self {
            id,
            down: Span {
                start: y + 0.0,
                end: y + f64::from(rect.height()) + 0.0,
            },
            leftward: Span {
                start: -(x + f64::from(rect.width())) + 0.0,
                end: -x + 0.0,
            },
        }
    }
}

/// Cajas que quedan por ordenar entre sí, como índices en los dos órdenes.
#[derive(Default)]
struct Group {
    by_top: Vec<usize>,
    by_right: Vec<usize>,
}

/// Ordena las cajas como se leen en un manga (véase el módulo). Los IDs no
/// deben repetirse.
pub fn reading_order<Id: Copy + Ord>(items: impl IntoIterator<Item = (Id, Rect)>) -> Vec<Id> {
    let mut items: Vec<Item<Id>> = items
        .into_iter()
        .map(|(id, rect)| Item::new(id, rect))
        .collect();
    // El índice en este orden es también el desempate de todo lo demás.
    items.sort_by(|a, b| {
        a.down
            .start
            .total_cmp(&b.down.start)
            .then_with(|| a.leftward.start.total_cmp(&b.leftward.start))
            .then_with(|| b.down.end.total_cmp(&a.down.end))
            .then_with(|| b.leftward.end.total_cmp(&a.leftward.end))
            .then_with(|| a.id.cmp(&b.id))
    });
    let down = |index: usize| items[index].down;
    let leftward = |index: usize| items[index].leftward;

    let by_top: Vec<usize> = (0..items.len()).collect();
    let mut by_right = by_top.clone();
    by_right.sort_by(|a, b| leftward(*a).start.total_cmp(&leftward(*b).start));

    let mut order = Vec::with_capacity(items.len());
    let mut part_of = vec![0; items.len()];
    let mut pending = vec![Group { by_top, by_right }];
    while let Some(mut group) = pending.pop() {
        if group.by_top.len() <= 1 {
            order.extend(group.by_top.iter().map(|index| items[*index].id));
            continue;
        }
        let rows = cuts(&group.by_top, down);
        if !rows.is_empty() {
            let parts = split(&group.by_top, &group.by_right, &rows, &mut part_of);
            pending.extend(
                parts
                    .into_iter()
                    .rev()
                    .map(|(by_top, by_right)| Group { by_top, by_right }),
            );
            continue;
        }
        let columns = cuts(&group.by_right, leftward);
        if !columns.is_empty() {
            let parts = split(&group.by_right, &group.by_top, &columns, &mut part_of);
            pending.extend(
                parts
                    .into_iter()
                    .rev()
                    .map(|(by_right, by_top)| Group { by_top, by_right }),
            );
            continue;
        }
        let first = first_without_cut(&group.by_top, down, leftward);
        order.push(items[first].id);
        group.by_top.retain(|index| *index != first);
        group.by_right.retain(|index| *index != first);
        pending.push(group);
    }
    order
}

/// Posiciones de `sorted`, ordenado por el inicio de `span`, en las que se
/// puede cortar: cada una separa lo anterior de lo que empieza en ella.
///
/// `a` y `b` se pueden separar si `a.end - b.start` no pasa de la tolerancia de
/// ninguna de las dos. Son dos condiciones independientes, así que basta el
/// extremo de cada lado. Quien va antes empieza antes, de modo que ningún corte
/// posible queda fuera de este orden.
fn cuts(sorted: &[usize], span: impl Fn(usize) -> Span) -> Vec<usize> {
    let mut earliest = vec![f64::INFINITY; sorted.len()];
    let mut minimum = f64::INFINITY;
    for (position, index) in sorted.iter().enumerate().rev() {
        let next = span(*index);
        minimum = minimum.min(next.start + next.tolerance());
        earliest[position] = minimum;
    }
    let (mut end, mut tolerated_end) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut found = Vec::new();
    for (position, index) in sorted.iter().enumerate() {
        let next = span(*index);
        if position > 0 && tolerated_end <= next.start && end <= earliest[position] {
            found.push(position);
        }
        end = end.max(next.end);
        tolerated_end = tolerated_end.max(next.end - next.tolerance());
    }
    found
}

/// Divide un grupo por `cuts`, posiciones de `along`, y reparte `across` en las
/// mismas partes sin cambiar su orden. `part_of` es memoria de trabajo.
fn split(
    along: &[usize],
    across: &[usize],
    cuts: &[usize],
    part_of: &mut [usize],
) -> Vec<(Vec<usize>, Vec<usize>)> {
    let starts = std::iter::once(0).chain(cuts.iter().copied());
    let ends = cuts.iter().copied().chain([along.len()]);
    let mut parts: Vec<(Vec<usize>, Vec<usize>)> = starts
        .zip(ends)
        .map(|(start, end)| (along[start..end].to_vec(), Vec::with_capacity(end - start)))
        .collect();
    for (part, (members, _)) in parts.iter().enumerate() {
        for index in members {
            part_of[*index] = part;
        }
    }
    for index in across {
        parts[part_of[*index]].1.push(*index);
    }
    parts
}

/// Caja que se lee primero en un grupo sin cortes (véase el módulo).
fn first_without_cut(
    by_top: &[usize],
    down: impl Fn(usize) -> Span,
    leftward: impl Fn(usize) -> Span,
) -> usize {
    let mut first = by_top[0];
    let top = down(first);
    for index in &by_top[1..] {
        let next = down(*index);
        let tolerance = top.tolerance().min(next.tolerance());
        if next.start - top.start <= tolerance && leftward(*index).start < leftward(first).start {
            first = *index;
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(boxes: &[(char, [f32; 4])]) -> String {
        let items: Vec<(char, Rect)> = boxes
            .iter()
            .map(|(id, [x, y, width, height])| (*id, Rect::new(*x, *y, *width, *height).unwrap()))
            .collect();
        let expected: String = reading_order(items.iter().copied()).into_iter().collect();
        let reversed: String = reading_order(items.into_iter().rev()).into_iter().collect();
        assert_eq!(expected, reversed);
        expected
    }

    #[test]
    fn a_grid_and_a_strip_read_by_rows_from_the_right() {
        let grid = [
            ('a', [510.0, 0.0, 490.0, 700.0]),
            ('b', [0.0, 0.0, 490.0, 700.0]),
            ('c', [510.0, 720.0, 490.0, 700.0]),
            ('d', [0.0, 720.0, 490.0, 700.0]),
        ];
        assert_eq!(order(&grid), "abcd");
        let strip = [
            ('a', [0.0, 0.0, 1000.0, 200.0]),
            ('b', [0.0, 220.0, 1000.0, 200.0]),
            ('c', [0.0, 440.0, 1000.0, 200.0]),
            ('d', [0.0, 660.0, 1000.0, 200.0]),
        ];
        assert_eq!(order(&strip), "abcd");
    }

    #[test]
    fn a_tall_panel_is_read_with_its_column() {
        let tall_right = [
            ('a', [510.0, 0.0, 490.0, 1000.0]),
            ('b', [0.0, 0.0, 490.0, 490.0]),
            ('c', [0.0, 510.0, 490.0, 490.0]),
        ];
        assert_eq!(order(&tall_right), "abc");
        let tall_left = [
            ('a', [510.0, 0.0, 490.0, 490.0]),
            ('b', [510.0, 510.0, 490.0, 490.0]),
            ('c', [0.0, 0.0, 490.0, 1000.0]),
        ];
        assert_eq!(order(&tall_left), "abc");
        // Una franja baja junto a un borde de la alta sigue en su columna.
        let thin = [
            ('a', [510.0, 0.0, 490.0, 1000.0]),
            ('b', [0.0, 0.0, 490.0, 60.0]),
            ('c', [0.0, 80.0, 490.0, 920.0]),
        ];
        assert_eq!(order(&thin), "abc");
        let thin_below = [
            ('a', [510.0, 0.0, 490.0, 920.0]),
            ('b', [510.0, 940.0, 490.0, 60.0]),
            ('c', [0.0, 0.0, 490.0, 1000.0]),
        ];
        assert_eq!(order(&thin_below), "abc");
    }

    #[test]
    fn a_slanted_gutter_still_separates_rows_and_columns() {
        // Las cajas de cada lado se solapan 80 de 700 y 60 de 520 píxeles.
        let slanted = [
            ('a', [470.0, 0.0, 530.0, 700.0]),
            ('b', [0.0, 0.0, 530.0, 640.0]),
            ('c', [470.0, 620.0, 530.0, 700.0]),
            ('d', [0.0, 600.0, 530.0, 720.0]),
        ];
        assert_eq!(order(&slanted), "abcd");
        // Con más solape que la tolerancia ya no son dos filas.
        let stacked = |overlap: f32| {
            [
                ('a', [0.0, 0.0, 500.0, 100.0]),
                ('b', [400.0, 100.0 - overlap, 600.0, 100.0]),
            ]
        };
        assert_eq!(order(&stacked(15.0)), "ab");
        assert_eq!(order(&stacked(16.0)), "ab");
        let beside = |overlap: f32| {
            [
                ('a', [0.0, 0.0, 500.0, 100.0]),
                ('b', [510.0, 100.0 - overlap, 490.0, 100.0]),
            ]
        };
        assert_eq!(order(&beside(15.0)), "ab");
        assert_eq!(order(&beside(16.0)), "ba");
    }

    #[test]
    fn boxes_without_a_cut_have_a_stable_order_and_do_not_affect_the_rest() {
        // La grande contiene a las otras dos, que sí se separan.
        let nested = [
            ('a', [0.0, 0.0, 1000.0, 1000.0]),
            ('b', [600.0, 300.0, 300.0, 300.0]),
            ('c', [100.0, 300.0, 300.0, 300.0]),
        ];
        assert_eq!(order(&nested), "abc");
        // Comparten la esquina superior derecha: antes la mayor.
        let corner = [
            ('b', [0.0, 0.0, 1000.0, 1000.0]),
            ('a', [700.0, 0.0, 300.0, 300.0]),
        ];
        assert_eq!(order(&corner), "ba");
        // Superpuestas en diagonal.
        let overlapping = [
            ('b', [300.0, 300.0, 500.0, 500.0]),
            ('a', [0.0, 0.0, 500.0, 500.0]),
        ];
        assert_eq!(order(&overlapping), "ab");
        // Molinete: empiezan casi a la misma altura, gana la de la derecha.
        let pinwheel = [
            ('a', [620.0, 10.0, 380.0, 600.0]),
            ('b', [0.0, 0.0, 600.0, 390.0]),
            ('c', [400.0, 410.0, 200.0, 200.0]),
            ('d', [0.0, 410.0, 380.0, 590.0]),
            ('e', [400.0, 630.0, 600.0, 370.0]),
        ];
        assert_eq!(order(&pinwheel), "abced");
    }

    #[test]
    fn identical_boxes_fall_back_to_the_id() {
        let same = [0.0, 0.0, 10.0, 10.0];
        assert_eq!(order(&[('c', same), ('a', same), ('b', same)]), "abc");
        assert_eq!(order(&[('a', same)]), "a");
        assert_eq!(order(&[]), "");
    }

    /// Dos peores casos: ninguna caja se puede separar, y una espiral en la
    /// que cada nivel separa solo una. Con recursión desbordaría la pila.
    #[test]
    fn thousands_of_hostile_boxes_are_ordered() {
        let count: u16 = 3000;
        let rect = |x, y, width, height| Rect::new(x, y, width, height).unwrap();
        let nested = (0..count).map(|index| {
            let inset = f32::from(index);
            (
                index,
                rect(inset, inset, 20_000.0 - 2.0 * inset, 20_000.0 - 2.0 * inset),
            )
        });
        assert_eq!(reading_order(nested).len(), usize::from(count));

        // Alterna una fila entera y una columna entera de lo que queda.
        let (mut top, mut right) = (0.0, 20_000.0);
        let spiral: Vec<(u16, Rect)> = (0..count)
            .map(|index| {
                if index % 2 == 0 {
                    top += 2.0;
                    (index, rect(0.0, top - 2.0, right, 1.0))
                } else {
                    right -= 2.0;
                    (index, rect(right, top, 1.0, 20_000.0 - top))
                }
            })
            .collect();
        let expected: Vec<u16> = (0..count).collect();
        assert_eq!(reading_order(spiral.into_iter().rev()), expected);
    }
}
