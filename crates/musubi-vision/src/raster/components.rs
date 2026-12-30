//! Componentes conexas de una máscara.
//!
//! Las posiciones y los índices se guardan en `u32`: puede haber una componente por
//! cada cuatro píxeles, y el área máxima de las etapas cabe de sobra.

use std::ops::Range;

/// Tramo horizontal de tinta, con el final excluido.
pub(crate) struct Run {
    pub(crate) y: u32,
    pub(crate) start: u32,
    pub(crate) end: u32,
}

impl Run {
    /// Índices de sus píxeles.
    pub(crate) fn pixels(&self, width: usize) -> Range<usize> {
        let row = self.y as usize * width;
        row + self.start as usize..row + self.end as usize
    }
}

/// Componente con vecindad de 8. Los extremos están excluidos.
#[derive(Clone, Default)]
pub(crate) struct Component {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
    area: u32,
    first: u32,
}

impl Component {
    pub(crate) fn left(&self) -> usize {
        self.left as usize
    }

    pub(crate) fn top(&self) -> usize {
        self.top as usize
    }

    pub(crate) fn right(&self) -> usize {
        self.right as usize
    }

    pub(crate) fn bottom(&self) -> usize {
        self.bottom as usize
    }

    pub(crate) fn area(&self) -> usize {
        self.area as usize
    }

    /// Índice de su primer píxel.
    pub(crate) fn first(&self) -> usize {
        self.first as usize
    }

    pub(crate) fn width(&self) -> usize {
        self.right() - self.left()
    }

    pub(crate) fn height(&self) -> usize {
        self.bottom() - self.top()
    }

    pub(crate) fn extent(&self) -> usize {
        self.width().max(self.height())
    }

    /// No llega al borde de una imagen de `size`.
    pub(crate) fn is_inside(&self, size: (usize, usize)) -> bool {
        self.left > 0 && self.top > 0 && self.right() < size.0 && self.bottom() < size.1
    }

    /// Doble del centro, para no salir de los enteros.
    pub(crate) fn center(&self) -> (usize, usize) {
        (self.left() + self.right(), self.top() + self.bottom())
    }

    /// Un punto, no un trazo: casi igual de ancho que de alto y sin huecos.
    pub(crate) fn is_solid(&self) -> bool {
        let (width, height) = (self.width(), self.height());
        let fill = 100 * self.area() / (width * height);
        width.max(height) <= width.min(height) * 5 / 4 + 1
            // Un disco ocupa el 78 % de su caja; uno de 3 píxeles, desde el 55 %.
            && fill >= if self.extent() <= 4 { 50 } else { 65 }
    }

    /// Amplía el rectángulo y la tinta con los de `other`.
    pub(crate) fn join(&mut self, other: &Self) {
        self.left = self.left.min(other.left);
        self.top = self.top.min(other.top);
        self.right = self.right.max(other.right);
        self.bottom = self.bottom.max(other.bottom);
        self.area += other.area;
    }
}

/// La tinta de una caja, repartida en componentes.
#[derive(Default)]
pub(crate) struct Pieces {
    pub(crate) runs: Vec<Run>,
    /// Componente de cada tramo.
    pub(crate) of_run: Vec<u32>,
    pub(crate) components: Vec<Component>,
}

impl Pieces {
    pub(crate) fn new(ink: &[bool], width: usize) -> Self {
        let runs = runs(ink, width);
        let (components, of_run) = components(&runs, width);
        Self {
            runs,
            of_run,
            components,
        }
    }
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
