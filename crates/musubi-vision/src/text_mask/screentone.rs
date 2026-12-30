//! Puntos de trama.

use crate::raster::components::{Component, Pieces};

/// Lado máximo de un punto de trama, en píxeles.
const MAX_DOT: usize = 16;
/// Distancia a la que se busca el punto más cercano, en lados del punto: con el
/// 5 % de tinta, los puntos se separan cuatro veces su diámetro.
const DOT_REACH: usize = 4;
/// Puntos iguales alrededor de uno de trama, casi a la distancia del más cercano.
/// En una rejilla son de 6 a 8, y 5 en el borde. Las letras de una línea y los
/// puntos suspensivos solo tienen 2: la línea siguiente queda más lejos.
const DOT_NEIGHBORS: usize = 5;
/// Parte de la tinta que tienen que sumar los puntos para que haya trama, en
/// porcentaje.
const MIN_TONE: usize = 5;
/// Lado de las celdas en las que se reparten los centros duplicados.
const CELL: usize = 64;

/// Puntos de trama quitados de una caja.
#[derive(Default)]
pub(super) struct Dots {
    /// Un píxel de cada uno.
    pub(super) firsts: Vec<u32>,
    /// Lado del mayor, o 0 si no hay ninguno.
    pub(super) largest: usize,
}

/// Quita de `ink` los puntos de trama.
///
/// Un punto de trama es pequeño y macizo y está en una rejilla de puntos iguales.
pub(super) fn remove_screentone(ink: &mut [bool], pieces: &mut Pieces, width: usize) -> Dots {
    let Some(removed) = screentone(&pieces.components) else {
        return Dots::default();
    };
    for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
        if removed[component as usize] {
            ink[run.pixels(width)].fill(false);
        }
    }
    let mut dots = Dots::default();
    for (dot, _) in pieces
        .components
        .iter()
        .zip(&removed)
        .filter(|&(_, &removed)| removed)
    {
        dots.firsts.push(dot.first() as u32);
        dots.largest = dots.largest.max(dot.extent());
    }
    // Libera las piezas antes de volver a repartir la tinta.
    *pieces = Pieces::default();
    *pieces = Pieces::new(ink, width);
    dots
}

/// Las componentes pequeñas, por la celda de su centro.
struct Cells {
    /// Celdas a lo ancho y a lo alto.
    size: (usize, usize),
    /// Dónde acaban en `members` las de cada celda.
    ends: Vec<u32>,
    members: Vec<u32>,
}

impl Cells {
    fn new(components: &[Component]) -> Self {
        // Con algo de margen, para que una letra vea a las que tiene al lado.
        let small = || {
            let components = components.iter().enumerate();
            components.filter(|(_, component)| component.extent() <= 2 * MAX_DOT)
        };
        let cell = |component: &Component| {
            let (x, y) = component.center();
            (x / CELL, y / CELL)
        };
        let size = small().fold((0, 0), |(columns, rows), (_, component)| {
            let (x, y) = cell(component);
            (columns.max(x + 1), rows.max(y + 1))
        });
        let index = |component: &Component| {
            let (x, y) = cell(component);
            y * size.0 + x
        };
        let mut ends = vec![0; size.0 * size.1];
        for (_, component) in small() {
            ends[index(component)] += 1;
        }
        let mut total = 0;
        for end in &mut ends {
            // Por ahora, dónde empieza la celda.
            total += std::mem::replace(end, total);
        }
        let mut members = vec![0; total as usize];
        for (member, component) in small() {
            let end = &mut ends[index(component)];
            members[*end as usize] = member as u32;
            *end += 1;
        }
        Self {
            size,
            ends,
            members,
        }
    }

    fn members(&self, x: usize, y: usize) -> &[u32] {
        if x >= self.size.0 || y >= self.size.1 {
            return &[];
        }
        let index = y * self.size.0 + x;
        let start = index.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.members[start as usize..self.ends[index] as usize]
    }
}

/// Qué componentes son puntos de trama, si los hay.
fn screentone(components: &[Component]) -> Option<Vec<bool>> {
    let cells = Cells::new(components);
    // Llama a `visit` con las componentes pequeñas cercanas y el cuadrado de su
    // distancia.
    let neighbors = |index: usize, visit: &mut dyn FnMut(usize, usize)| {
        let (x, y) = components[index].center();
        let reach = 2 * DOT_REACH * components[index].extent();
        for cell_y in y.saturating_sub(reach) / CELL..=(y + reach) / CELL {
            for cell_x in x.saturating_sub(reach) / CELL..=(x + reach) / CELL {
                for &other in cells.members(cell_x, cell_y) {
                    let other = other as usize;
                    let (other_x, other_y) = components[other].center();
                    let distance = x.abs_diff(other_x).pow(2) + y.abs_diff(other_y).pow(2);
                    if other != index && distance <= reach * reach {
                        visit(other, distance);
                    }
                }
            }
        }
    };

    // Distancia al cuadrado hasta la que llega la rejilla de cada punto.
    let mut pending: Vec<(u32, u32)> = Vec::new();
    let mut distances = Vec::new();
    for index in (0..components.len()).filter(|&index| is_solid_dot(&components[index])) {
        distances.clear();
        let mut nearest = usize::MAX;
        neighbors(index, &mut |other, distance| {
            nearest = nearest.min(distance);
            if similar_dots(&components[index], &components[other]) {
                distances.push(distance);
            }
        });
        // El cuadrado de 1,73: entra la diagonal de una rejilla.
        let reach = nearest.saturating_mul(3);
        if distances.iter().filter(|&&other| other <= reach).count() >= DOT_NEIGHBORS {
            pending.push((index as u32, reach as u32));
        }
    }

    // Los de las orillas y los que corta el borde de la caja tienen menos vecinos
    // o son más pequeños: basta con que sigan la rejilla de otro.
    let mut removed = vec![false; components.len()];
    for &(index, _) in &pending {
        removed[index as usize] = true;
    }
    while let Some((index, reach)) = pending.pop() {
        let index = index as usize;
        neighbors(index, &mut |other, distance| {
            let small = components[other].extent() <= components[index].extent() + 1;
            if small && distance <= reach as usize && !removed[other] {
                removed[other] = true;
                if similar_dots(&components[index], &components[other]) {
                    pending.push((other as u32, reach));
                }
            }
        });
    }

    let area = |indices: &mut dyn Iterator<Item = usize>| -> usize {
        indices.map(|index| components[index].area()).sum()
    };
    let total = area(&mut (0..components.len()));
    let dots = area(&mut (0..components.len()).filter(|&index| removed[index]));
    (dots > 0 && 100 * dots >= MIN_TONE * total).then_some(removed)
}

fn is_solid_dot(component: &Component) -> bool {
    component.extent() <= MAX_DOT && component.is_solid()
}

/// Los píxeles del borde cambian con la posición del punto en la rejilla.
fn similar_dots(a: &Component, b: &Component) -> bool {
    let edge = a.extent().max(b.extent());
    is_solid_dot(a)
        && is_solid_dot(b)
        && a.extent().abs_diff(b.extent()) <= 1
        && a.area().abs_diff(b.area()) <= edge
}
