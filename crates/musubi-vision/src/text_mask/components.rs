//! Componentes conexas de la tinta y puntos de trama.
//!
//! Las posiciones y los índices se guardan en `u32`: puede haber una componente por
//! cada cuatro píxeles, y [`super::MAX_TEXT_MASK_AREA`] cabe de sobra.

use std::ops::Range;

/// Tramo horizontal de tinta, con el final excluido.
pub(super) struct Run {
    pub(super) y: u32,
    pub(super) start: u32,
    pub(super) end: u32,
}

impl Run {
    /// Índices de sus píxeles.
    pub(super) fn pixels(&self, width: usize) -> Range<usize> {
        let row = self.y as usize * width;
        row + self.start as usize..row + self.end as usize
    }
}

/// Componente con vecindad de 8. Los extremos están excluidos.
#[derive(Clone, Default)]
pub(super) struct Component {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
    area: u32,
    first: u32,
}

impl Component {
    pub(super) fn left(&self) -> usize {
        self.left as usize
    }

    pub(super) fn top(&self) -> usize {
        self.top as usize
    }

    pub(super) fn right(&self) -> usize {
        self.right as usize
    }

    pub(super) fn bottom(&self) -> usize {
        self.bottom as usize
    }

    pub(super) fn area(&self) -> usize {
        self.area as usize
    }

    /// Índice de su primer píxel.
    pub(super) fn first(&self) -> usize {
        self.first as usize
    }

    pub(super) fn width(&self) -> usize {
        self.right() - self.left()
    }

    pub(super) fn height(&self) -> usize {
        self.bottom() - self.top()
    }

    pub(super) fn extent(&self) -> usize {
        self.width().max(self.height())
    }

    /// Doble del centro, para no salir de los enteros.
    fn center(&self) -> (usize, usize) {
        (self.left() + self.right(), self.top() + self.bottom())
    }

    /// Un punto, no un trazo: casi igual de ancho que de alto y sin huecos.
    pub(super) fn is_solid(&self) -> bool {
        let (width, height) = (self.width(), self.height());
        let fill = 100 * self.area() / (width * height);
        width.max(height) <= width.min(height) * 5 / 4 + 1
            // Un disco ocupa el 78 % de su caja; uno de 3 píxeles, desde el 55 %.
            && fill >= if self.extent() <= 4 { 50 } else { 65 }
    }

    /// Amplía el rectángulo y la tinta con los de `other`.
    pub(super) fn join(&mut self, other: &Self) {
        self.left = self.left.min(other.left);
        self.top = self.top.min(other.top);
        self.right = self.right.max(other.right);
        self.bottom = self.bottom.max(other.bottom);
        self.area += other.area;
    }
}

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

/// La tinta de una caja, repartida en componentes.
#[derive(Default)]
pub(super) struct Pieces {
    pub(super) runs: Vec<Run>,
    /// Componente de cada tramo.
    pub(super) of_run: Vec<u32>,
    pub(super) components: Vec<Component>,
}

impl Pieces {
    pub(super) fn new(ink: &[bool], width: usize) -> Self {
        let runs = runs(ink, width);
        let (components, of_run) = components(&runs, width);
        Self {
            runs,
            of_run,
            components,
        }
    }
}

/// Quita de `ink` los puntos de trama y devuelve un píxel de cada uno.
///
/// Un punto de trama es pequeño y macizo y está en una rejilla de puntos iguales.
pub(super) fn remove_screentone(ink: &mut [bool], pieces: &mut Pieces, width: usize) -> Vec<u32> {
    let Some(removed) = screentone(&pieces.components) else {
        return Vec::new();
    };
    for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
        if removed[component as usize] {
            ink[run.pixels(width)].fill(false);
        }
    }
    let dots = pieces.components.iter().zip(&removed);
    let dots = dots.filter(|&(_, &removed)| removed);
    let dots = dots.map(|(dot, _)| dot.first).collect();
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

fn runs(ink: &[bool], width: usize) -> Vec<Run> {
    // Hasta uno por cada dos píxeles: se cuentan para reservar lo justo.
    let starts = |row: &[bool]| {
        let inner = row.windows(2).filter(|pair| !pair[0] && pair[1]).count();
        inner + usize::from(row[0])
    };
    let count = ink.chunks_exact(width).map(starts).sum();
    let mut runs = Vec::with_capacity(count);
    for (y, row) in ink.chunks_exact(width).enumerate() {
        let mut x = 0;
        while let Some(offset) = row[x..].iter().position(|&ink| ink) {
            let start = x + offset;
            let length = row[start..].iter().position(|&ink| !ink);
            let end = length.map_or(width, |length| start + length);
            runs.push(Run {
                y: y as u32,
                start: start as u32,
                end: end as u32,
            });
            x = end;
        }
    }
    runs
}

/// Une los tramos que se tocan, también en diagonal. Devuelve las componentes y
/// la de cada tramo.
fn components(runs: &[Run], width: usize) -> (Vec<Component>, Vec<u32>) {
    fn root(parents: &mut [u32], index: usize) -> u32 {
        let mut index = index as u32;
        while parents[index as usize] != index {
            let parent = parents[index as usize];
            parents[index as usize] = parents[parent as usize];
            index = parents[index as usize];
        }
        index
    }

    let mut parents: Vec<u32> = (0..runs.len() as u32).collect();
    // Primer tramo de la fila anterior que aún puede tocar a los que faltan.
    let mut above = 0;
    for (index, run) in runs.iter().enumerate() {
        while runs[above].y + 1 < run.y
            || (runs[above].y + 1 == run.y && runs[above].end < run.start)
        {
            above += 1;
        }
        let touching = runs[above..index]
            .iter()
            .take_while(|other| other.y < run.y && other.start <= run.end)
            .count();
        for other in above..above + touching {
            let (a, b) = (root(&mut parents, index), root(&mut parents, other));
            // La raíz es siempre el primer tramo.
            parents[a.max(b) as usize] = a.min(b);
        }
    }

    let is_root = |&(index, &parent): &(usize, &u32)| index == parent as usize;
    let count = parents.iter().enumerate().filter(is_root).count();
    let mut components: Vec<Component> = Vec::with_capacity(count);
    // Cambia cada padre por su componente. El de un tramo es anterior, así que ya
    // está cambiado.
    let mut of_run = parents;
    for (index, run) in runs.iter().enumerate() {
        let parent = of_run[index] as usize;
        let component = if parent == index {
            components.push(Component {
                left: run.start,
                top: run.y,
                right: run.end,
                bottom: run.y + 1,
                area: 0,
                first: run.y * width as u32 + run.start,
            });
            components.len() as u32 - 1
        } else {
            of_run[parent]
        };
        let entry = &mut components[component as usize];
        entry.left = entry.left.min(run.start);
        entry.right = entry.right.max(run.end);
        entry.bottom = run.y + 1;
        entry.area += run.end - run.start;
        of_run[index] = component;
    }
    (components, of_run)
}
