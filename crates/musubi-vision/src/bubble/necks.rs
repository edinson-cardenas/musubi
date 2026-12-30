//! Estrechamientos de una región.
//!
//! La distancia de cada píxel a la pared más cercana forma un relieve: cada globo
//! es un monte y el paso entre dos, un collado cuya altura es la mitad de la
//! anchura del cuello. Al llenar el relieve desde las cimas, los montes se
//! encuentran primero en el punto más ancho de cada paso, en cualquier dirección.
//! La altura del collado respecto a la cima más baja decide:
//!
//! - **Cuello claro:** no se unen, y la frontera es el corte.
//! - **Casi tan ancho como el globo:** es un solo globo con dos bloques de texto.
//! - **Entre los dos:** entre dos textos se corta, pero es dudoso.
//!
//! Lo que llega al borde de la ventana es el exterior, el monte más alto. Si el
//! texto se une a él por un paso que no es claro, el globo está abierto.

use std::collections::VecDeque;

use super::region::Region;
use super::{Area, Window};
use crate::raster::flood::neighbors;

/// Anchura de un cuello claro, en porcentaje de la del globo más estrecho. Es la del
/// ensayo de S0.5.
const CLEAR_NECK: u32 = 30;
/// Anchura desde la que dos textos comparten globo, en porcentaje.
const SAME_BALLOON: u32 = 80;
/// Por debajo de esta anchura, un hueco sin texto unido al globo es dudoso.
const DOUBTFUL_LOBE: u32 = 60;
/// Altura del paso hacia el exterior, o hacia un hueco sin texto, que cierra un defecto
/// de la línea: unos cuatro píxeles.
const SMALL_GAP: u16 = 6;
/// Un monte más bajo que la cima del globo entre este número es una irregularidad.
const MINOR_LOBE: u32 = 10;

/// Parte de la región que corresponde al texto.
pub(super) struct Part {
    pub(super) mask: Vec<bool>,
    /// Se une al exterior por un paso ancho. La máscara no vale.
    pub(super) is_open: bool,
    /// Contiene otros textos.
    pub(super) is_shared: bool,
    pub(super) is_doubtful: bool,
    /// Algún corte cierra un paso ancho que no lleva a otro texto: un hueco del
    /// contorno o el cuello de un globo que no se ve entero.
    pub(super) has_gap: bool,
}

/// `page_is_open` indica que el borde de la página no cierra el globo.
pub(super) fn own_part(
    region: &Region,
    window: &Window,
    others: &[Area],
    page_is_open: bool,
) -> Part {
    let size = window.size();
    let walls = window.page_sides.map(|is_page| is_page && !page_is_open);
    let is_exit = |index: usize| {
        let mut sides = sides(index, size).into_iter().zip(walls);
        sides.any(|(touches, is_wall)| touches && !is_wall)
    };
    let heights = heights(&region.mask, size, walls);
    let texts: Vec<usize> = [&window.text]
        .into_iter()
        .chain(others)
        .map(|text| summit(text, &heights, size.0))
        .collect();
    // El fondo toca la caja del texto, así que tiene cima.
    let own_summit = texts[0];
    let mut hills = Hills::new(&heights, size, &texts);
    hills.fill(is_exit);

    let own = hills.root_at(own_summit);
    let is_open = hills.hills[own as usize].is_outside;
    let is_doubtful = hills.hills[own as usize].is_doubtful;
    let shares = |&summit: &usize| heights[summit] > 0 && hills.root_at(summit) == own;
    let is_shared = texts[1..].iter().any(shares);
    if is_open || !hills.cuts_text(own, &region.in_text) {
        let mask = (0..heights.len()).map(|index| hills.root_at(index) == own);
        return Part {
            mask: mask.collect(),
            is_open,
            is_shared,
            is_doubtful,
            has_gap: hills.has_gap(own),
        };
    }
    // El corte atraviesa un texto: no vale ninguno.
    Part {
        mask: region.mask.clone(),
        is_open: (0..heights.len()).any(|index| region.mask[index] && is_exit(index)),
        is_shared: true,
        is_doubtful: true,
        has_gap: false,
    }
}

/// Qué lados de la ventana toca un píxel: izquierda, arriba, derecha y abajo.
fn sides(index: usize, (width, height): (usize, usize)) -> [bool; 4] {
    let (x, y) = (index % width, index / width);
    [x == 0, y == 0, x + 1 == width, y + 1 == height]
}

/// Tres veces la distancia de cada píxel de la región a la pared más cercana, con
/// las diagonales a cuatro. Fuera de la región es cero. `walls` dice qué lados de la
/// ventana son pared; más allá de los otros no se sabe qué hay y no cuenta.
fn heights(mask: &[bool], size: (usize, usize), walls: [bool; 4]) -> Vec<u16> {
    let width = size.0;
    let mut heights: Vec<u16> = mask
        .iter()
        .enumerate()
        .map(|(index, &set)| {
            let mut sides = sides(index, size).into_iter().zip(walls);
            match set {
                false => 0,
                true if sides.any(|(touches, is_wall)| touches && is_wall) => 3,
                true => u16::MAX,
            }
        })
        .collect();
    // Dos pasadas: la segunda recorre la imagen al revés.
    for is_reverse in [false, true] {
        for step in 0..heights.len() {
            let index = if is_reverse {
                heights.len() - 1 - step
            } else {
                step
            };
            if heights[index] == 0 {
                continue;
            }
            // En la segunda pasada, girada media vuelta.
            let at = |step: usize| {
                heights[if is_reverse {
                    heights.len() - 1 - step
                } else {
                    step
                }]
            };
            let x = step % width;
            let mut nearest = heights[index];
            let mut look = |is_there: bool, back: usize, cost: u16| {
                if is_there {
                    nearest = nearest.min(at(step - back).saturating_add(cost));
                }
            };
            let has_above = step >= width;
            look(x > 0, 1, 3);
            look(has_above, width, 3);
            look(has_above && x > 0, width + 1, 4);
            look(has_above && x + 1 < width, width.saturating_sub(1), 4);
            heights[index] = nearest;
        }
    }
    heights
}

/// El píxel más alto de la caja y, si hay varios, el más cercano a su centro.
fn summit(text: &Area, heights: &[u16], width: usize) -> usize {
    let center = (text.left + text.right, text.top + text.bottom);
    let from_center = |index: usize| {
        let (x, y) = (2 * (index % width) + 1, 2 * (index / width) + 1);
        x.abs_diff(center.0).pow(2) + y.abs_diff(center.1).pow(2)
    };
    let mut best = text.top * width + text.left;
    for index in text.rows(width).flatten() {
        let (height, highest) = (heights[index], heights[best]);
        if height > highest || (height == highest && from_center(index) < from_center(best)) {
            best = index;
        }
    }
    best
}

struct Hill {
    parent: u32,
    /// Montes que se le han unido, para que los caminos hasta la raíz sean cortos.
    joined: u32,
    peak: u16,
    has_text: bool,
    is_outside: bool,
    is_doubtful: bool,
}

struct Hills<'a> {
    heights: &'a [u16],
    size: (usize, usize),
    /// Dónde está la cima de cada texto, en orden.
    texts: Vec<usize>,
    /// Monte de cada píxel, o `NONE`.
    of_pixel: Vec<u32>,
    hills: Vec<Hill>,
    /// Píxeles por llenar y el monte que llega a ellos.
    pending: VecDeque<(u32, u32)>,
}

const NONE: u32 = u32::MAX;

impl<'a> Hills<'a> {
    fn new(heights: &'a [u16], size: (usize, usize), texts: &[usize]) -> Self {
        let mut texts = texts.to_vec();
        texts.sort_unstable();
        Self {
            heights,
            size,
            texts,
            of_pixel: vec![NONE; heights.len()],
            hills: Vec::new(),
            pending: VecDeque::new(),
        }
    }

    fn root(&self, mut hill: u32) -> u32 {
        while self.hills[hill as usize].parent != hill {
            hill = self.hills[hill as usize].parent;
        }
        hill
    }

    /// Monte de un píxel, o `NONE` si no es de la región.
    fn root_at(&self, index: usize) -> u32 {
        match self.of_pixel[index] {
            NONE => NONE,
            hill => self.root(hill),
        }
    }

    /// Llena el relieve de arriba abajo.
    fn fill(&mut self, is_exit: impl Fn(usize) -> bool) {
        let order = by_height(self.heights);
        let heights = self.heights;
        for level in order.chunk_by(|&a, &b| heights[a as usize] == heights[b as usize]) {
            // El exterior avanza primero: un paso de anchura constante se corta donde
            // empieza el globo.
            for &index in level.iter().filter(|&&index| is_exit(index as usize)) {
                self.start(index, true);
            }
            for outside_only in [true, false] {
                for &index in level {
                    if self.of_pixel[index as usize] == NONE {
                        self.approach(index, outside_only);
                    }
                }
                self.spread(outside_only);
            }
            for &index in level {
                if self.of_pixel[index as usize] == NONE {
                    self.start(index, false);
                    self.spread(false);
                }
            }
        }
    }

    /// Pone en espera un píxel si un monte llega a él.
    fn approach(&mut self, index: u32, outside_only: bool) {
        for near in neighbors(index as usize, self.size).into_iter().flatten() {
            let hill = self.root_at(near);
            if hill != NONE && (!outside_only || self.hills[hill as usize].is_outside) {
                self.pending.push_back((index, hill));
                return;
            }
        }
    }

    /// Un monte nuevo con la cima en `index`.
    fn start(&mut self, index: u32, is_outside: bool) {
        let hill = self.hills.len() as u32;
        self.hills.push(Hill {
            parent: hill,
            joined: 0,
            peak: self.heights[index as usize],
            has_text: false,
            is_outside,
            is_doubtful: false,
        });
        self.take(index as usize, hill);
    }

    /// Extiende los montes en espera por los píxeles de su misma altura, a la vez. El
    /// exterior, cuando va solo, no toma los que ya toca un globo.
    fn spread(&mut self, outside_only: bool) {
        while let Some((index, hill)) = self.pending.pop_front() {
            let index = index as usize;
            let mut near = neighbors(index, self.size).into_iter().flatten();
            let is_contested = outside_only
                && near.any(|near| {
                    let hill = self.root_at(near);
                    hill != NONE && !self.hills[hill as usize].is_outside
                });
            if self.of_pixel[index] == NONE && !is_contested {
                self.take(index, hill);
            }
        }
    }

    fn take(&mut self, index: usize, hill: u32) {
        let mut hill = self.root(hill);
        self.of_pixel[index] = hill;
        self.hills[hill as usize].has_text |= self.texts.binary_search(&index).is_ok();
        let level = self.heights[index];
        for near in neighbors(index, self.size).into_iter().flatten() {
            let other = self.root_at(near);
            if other == NONE {
                if self.heights[near] == level {
                    self.pending.push_back((near as u32, hill));
                }
            } else if other != hill {
                hill = self.meet(hill, other, level);
            }
        }
    }

    /// Dos montes se encuentran a la altura `level`. Devuelve el de `hill`.
    fn meet(&mut self, hill: u32, other: u32, level: u16) -> u32 {
        let (a, b) = (&self.hills[hill as usize], &self.hills[other as usize]);
        let any_outside = a.is_outside || b.is_outside;
        let lowest = match (a.is_outside, b.is_outside) {
            (true, true) => return self.join(hill, other, false),
            (true, false) => b.peak,
            (false, true) => a.peak,
            (false, false) => a.peak.min(b.peak),
        };
        let width = 100 * u32::from(level) / u32::from(lowest);
        if width <= CLEAR_NECK {
            return hill;
        }
        let have_texts = a.has_text && b.has_text;
        if !any_outside && have_texts && width < SAME_BALLOON {
            self.hills[hill as usize].is_doubtful = true;
            self.hills[other as usize].is_doubtful = true;
            return hill;
        }
        let is_minor = u32::from(lowest) * MINOR_LOBE < u32::from(a.peak.max(b.peak));
        let is_doubtful = !have_texts && !is_minor && width < DOUBTFUL_LOBE;
        self.join(hill, other, is_doubtful)
    }

    fn join(&mut self, a: u32, b: u32, is_doubtful: bool) -> u32 {
        let is_larger = self.hills[a as usize].joined >= self.hills[b as usize].joined;
        let (root, child) = if is_larger { (a, b) } else { (b, a) };
        let Hill {
            joined,
            peak,
            has_text,
            is_outside,
            is_doubtful: was_doubtful,
            ..
        } = self.hills[child as usize];
        self.hills[child as usize].parent = root;
        let hill = &mut self.hills[root as usize];
        hill.joined += joined + 1;
        hill.peak = hill.peak.max(peak);
        hill.has_text |= has_text;
        hill.is_outside |= is_outside;
        hill.is_doubtful |= is_doubtful || was_doubtful;
        root
    }

    /// Véase [`Part::has_gap`].
    fn has_gap(&self, own: u32) -> bool {
        let is_wide = |index: usize| self.heights[index] > SMALL_GAP;
        (0..self.heights.len())
            .filter(|&index| is_wide(index) && self.root_at(index) == own)
            .any(|index| {
                let mut near = neighbors(index, self.size).into_iter().flatten();
                near.any(|near| {
                    let other = self.root_at(near);
                    let is_other = is_wide(near) && other != NONE && other != own;
                    is_other && {
                        let hill = &self.hills[other as usize];
                        hill.is_outside || !hill.has_text
                    }
                })
            })
    }

    /// Algún corte de `own` pasa por la caja de un texto. Los de las
    /// irregularidades no cuentan.
    fn cuts_text(&self, own: u32, in_text: &[bool]) -> bool {
        let peak = u32::from(self.hills[own as usize].peak);
        let is_cut = |other: u32| {
            let hill = &self.hills[other as usize];
            hill.is_outside || hill.has_text || u32::from(hill.peak) * MINOR_LOBE >= peak
        };
        (0..in_text.len())
            .filter(|&index| in_text[index] && self.of_pixel[index] != NONE)
            .any(|index| {
                let hill = self.root_at(index);
                let mut near = neighbors(index, self.size).into_iter().flatten();
                near.any(|near| {
                    let other = self.root_at(near);
                    other != NONE
                        && other != hill
                        && ((hill == own && is_cut(other)) || (other == own && is_cut(hill)))
                })
            })
    }
}

/// Los píxeles de la región, del más alto al más bajo. Con la misma altura, por
/// filas.
fn by_height(heights: &[u16]) -> Vec<u32> {
    let mut starts = vec![0_u32; usize::from(u16::MAX) + 1];
    for &height in heights {
        starts[usize::from(height)] += 1;
    }
    let mut total = 0;
    for start in starts[1..].iter_mut().rev() {
        total += std::mem::replace(start, total);
    }
    let mut order = vec![0; total as usize];
    for (index, &height) in heights
        .iter()
        .enumerate()
        .filter(|&(_, &height)| height > 0)
    {
        let next = &mut starts[usize::from(height)];
        order[*next as usize] = index as u32;
        *next += 1;
    }
    order
}
