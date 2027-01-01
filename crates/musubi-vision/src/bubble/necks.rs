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
//! - **Entre los dos:** entre dos textos se corta, pero es un corte ancho. Solo es
//!   apto en un grupo de globos cerrado y sin dibujo, donde cae sobre fondo liso.
//!
//! Lo que llega al borde de la ventana es el exterior, el monte más alto. Si el
//! texto se une a él por un paso que no es claro, el globo está abierto.

use std::cmp::Reverse;
use std::collections::VecDeque;

use super::region::Region;
use super::{Area, Window};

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
    /// Contiene otros textos.
    pub(super) is_shared: bool,
    pub(super) is_doubtful: bool,
    /// Algún corte con otro texto pasa por un cuello que no es claro.
    pub(super) has_wide_cut: bool,
    /// Algún corte cierra un paso ancho que no lleva a otro texto: un hueco del
    /// contorno o el cuello de un globo que no se ve entero.
    pub(super) has_gap: bool,
}

/// `None` si se une al exterior por un paso ancho: el globo está abierto. `page_is_open`
/// indica que el borde de la página no lo cierra.
pub(super) fn own_part(
    region: &Region,
    window: &Window,
    others: &[Area],
    page_is_open: bool,
) -> Option<Part> {
    let walls = window.page_sides.map(|is_page| is_page && !page_is_open);
    let relief = Relief::new(&region.mask, window.size(), walls);
    let texts: Vec<usize> = [&window.text]
        .into_iter()
        .chain(others)
        .map(|text| relief.summit(text))
        .collect();
    // El fondo toca la caja del texto, así que tiene cima.
    let own_summit = texts[0];
    let exits = relief.exits(walls);
    let mut hills = Hills::new(&relief, &texts);
    hills.fill(&exits);

    let own = hills.root_at(own_summit);
    let Hill {
        is_outside,
        is_doubtful,
        has_wide_cut,
        ..
    } = hills.hills[own as usize];
    if is_outside {
        return None;
    }
    let shares = |&summit: &usize| relief.heights[summit] > 0 && hills.root_at(summit) == own;
    let is_shared = texts[1..].iter().any(shares);
    if hills.cuts_text(own, &region.in_text) {
        // El corte atraviesa un texto: no vale ninguno.
        return exits.is_empty().then(|| Part {
            mask: region.mask.clone(),
            is_shared: true,
            is_doubtful: true,
            has_wide_cut: false,
            has_gap: false,
        });
    }
    let mask = relief.pixels().map(|index| hills.root_at(index) == own);
    Some(Part {
        mask: mask.collect(),
        is_shared,
        is_doubtful,
        has_wide_cut,
        has_gap: hills.has_gap(own),
    })
}

/// Altura de cada píxel de la región: tres veces su distancia a la pared más cercana,
/// con las diagonales a cuatro. Fuera de la región es cero.
///
/// Tiene un píxel de más en cada lado, también a cero, para que todos los de la ventana
/// tengan cuatro vecinos y no haya que buscar los bordes.
pub(crate) struct Relief {
    pub(crate) heights: Vec<u16>,
    /// Lados de la ventana.
    size: (usize, usize),
}

impl Relief {
    /// `walls` dice qué lados de la ventana son pared, a la izquierda, arriba, a la
    /// derecha y abajo; más allá de los otros no se sabe qué hay y no cuenta.
    pub(crate) fn new(mask: &[bool], size: (usize, usize), walls: [bool; 4]) -> Self {
        let (width, height) = size;
        let wide = width + 2;
        let mut heights = vec![0; wide * (height + 2)];
        for (row, mask) in mask.chunks_exact(width).enumerate() {
            let start = (row + 1) * wide + 1;
            for (height, &set) in heights[start..start + width].iter_mut().zip(mask) {
                *height = if set { u16::MAX } else { 0 };
            }
        }
        let mut relief = Self { heights, size };
        relief.set_sides(walls.map(|is_wall| if is_wall { 0 } else { u16::MAX }));
        // Dos pasadas: la segunda recorre la ventana al revés.
        for row in 1..=height {
            let (above, below) = relief.heights.split_at_mut(row * wide);
            let (above, row) = (&above[(row - 1) * wide..], &mut below[..wide]);
            let mut last = row[0];
            for (height, above) in row[1..].iter_mut().zip(above.windows(3)) {
                last = lowered(*height, last, above);
                *height = last;
            }
        }
        for row in (1..=height).rev() {
            let (above, below) = relief.heights.split_at_mut((row + 1) * wide);
            let (row, below) = (&mut above[row * wide..], &below[..wide]);
            let mut last = row[wide - 1];
            let pixels = row[1..=width].iter_mut().zip(below.windows(3));
            for (height, below) in pixels.rev() {
                last = lowered(*height, last, below);
                *height = last;
            }
        }
        relief.set_sides([0; 4]);
        relief
    }

    /// Altura de lo que hay más allá de cada lado de la ventana.
    fn set_sides(&mut self, [left, top, right, bottom]: [u16; 4]) {
        let wide = self.size.0 + 2;
        for row in self.heights.chunks_exact_mut(wide) {
            (row[0], row[wide - 1]) = (left, right);
        }
        let last = self.heights.len() - wide;
        self.heights[1..wide - 1].fill(top);
        self.heights[last + 1..last + wide - 1].fill(bottom);
    }

    fn neighbors(&self, index: usize) -> [usize; 4] {
        let wide = self.size.0 + 2;
        [index - 1, index + 1, index - wide, index + wide]
    }

    /// Los píxeles de la ventana, por filas.
    fn pixels(&self) -> impl Iterator<Item = usize> + use<> {
        let (width, height) = self.size;
        (1..=height).flat_map(move |row| {
            let start = row * (width + 2) + 1;
            start..start + width
        })
    }

    /// Los píxeles de la región en los lados de la ventana que no son pared, del más
    /// alto al más bajo. Con la misma altura, por filas.
    pub(crate) fn exits(&self, walls: [bool; 4]) -> Vec<usize> {
        let (width, height) = self.size;
        let wide = width + 2;
        let [left, top, right, bottom] = walls.map(|is_wall| !is_wall);
        let row = |row: usize| row * wide + 1..=row * wide + width;
        let column = |column: usize| (1..=height).map(move |row| row * wide + column);
        let mut exits: Vec<usize> = Vec::new();
        exits.extend(top.then(|| row(1)).into_iter().flatten());
        exits.extend(bottom.then(|| row(height)).into_iter().flatten());
        exits.extend(left.then(|| column(1)).into_iter().flatten());
        exits.extend(right.then(|| column(width)).into_iter().flatten());
        exits.retain(|&index| self.heights[index] > 0);
        exits.sort_unstable_by_key(|&index| (Reverse(self.heights[index]), index));
        exits.dedup();
        exits
    }

    /// El píxel más alto de la caja y, si hay varios, el más cercano a su centro.
    fn summit(&self, text: &Area) -> usize {
        let wide = self.size.0 + 2;
        let center = (text.left + text.right, text.top + text.bottom);
        let from_center = |x: usize, y: usize| {
            (2 * x + 1).abs_diff(center.0).pow(2) + (2 * y + 1).abs_diff(center.1).pow(2)
        };
        let mut best = (0, 0, 0);
        for y in text.top..text.bottom {
            for x in text.left..text.right {
                let index = (y + 1) * wide + x + 1;
                let height = self.heights[index];
                if height > best.0 || (height == best.0 && from_center(x, y) < best.1) {
                    best = (height, from_center(x, y), index);
                }
            }
        }
        best.2
    }

    /// Los píxeles de la región, del más alto al más bajo. Con la misma altura, por
    /// filas.
    pub(crate) fn by_height(&self) -> Vec<u32> {
        let highest = self.heights.iter().copied().max().unwrap_or(0);
        let mut starts = vec![0_u32; usize::from(highest) + 1];
        for &height in &self.heights {
            starts[usize::from(height)] += 1;
        }
        let mut total = 0;
        for start in starts[1..].iter_mut().rev() {
            total += std::mem::replace(start, total);
        }
        let mut order = vec![0; total as usize];
        let heights = self.heights.iter().enumerate();
        for (index, &height) in heights.filter(|&(_, &height)| height > 0) {
            let next = &mut starts[usize::from(height)];
            order[*next as usize] = index as u32;
            *next += 1;
        }
        order
    }
}

/// La altura de un píxel, sin pasar de lo que permiten `last`, el anterior de su fila, y
/// los tres más cercanos de la fila ya recorrida.
fn lowered(height: u16, last: u16, near: &[u16]) -> u16 {
    if height == 0 {
        return 0;
    }
    let side = last.min(near[1]).saturating_add(3);
    let corner = near[0].min(near[2]).saturating_add(4);
    height.min(side).min(corner)
}

struct Hill {
    parent: u32,
    /// Montes que se le han unido, para que los caminos hasta la raíz sean cortos.
    joined: u32,
    peak: u16,
    has_text: bool,
    is_outside: bool,
    is_doubtful: bool,
    has_wide_cut: bool,
}

struct Hills<'a> {
    relief: &'a Relief,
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
    fn new(relief: &'a Relief, texts: &[usize]) -> Self {
        let mut texts = texts.to_vec();
        texts.sort_unstable();
        Self {
            relief,
            texts,
            of_pixel: vec![NONE; relief.heights.len()],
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

    /// Llena el relieve de arriba abajo. `exits` son las salidas al exterior, en el orden
    /// de [`Relief::exits`].
    fn fill(&mut self, exits: &[usize]) {
        let order = self.relief.by_height();
        let heights = &self.relief.heights;
        let has_outside = !exits.is_empty();
        let mut exits = exits.iter().copied().peekable();
        for level in order.chunk_by(|&a, &b| heights[a as usize] == heights[b as usize]) {
            // El exterior avanza primero: un paso de anchura constante se corta donde
            // empieza el globo.
            let height = heights[level[0] as usize];
            while let Some(index) = exits.next_if(|&index| heights[index] == height) {
                self.start(index as u32, true);
            }
            for outside_only in [true, false] {
                if outside_only && !has_outside {
                    continue;
                }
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
        for near in self.relief.neighbors(index as usize) {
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
            peak: self.relief.heights[index as usize],
            has_text: false,
            is_outside,
            is_doubtful: false,
            has_wide_cut: false,
        });
        self.take(index as usize, hill);
    }

    /// Extiende los montes en espera por los píxeles de su misma altura, a la vez. El
    /// exterior, cuando va solo, no toma los que ya toca un globo.
    fn spread(&mut self, outside_only: bool) {
        while let Some((index, hill)) = self.pending.pop_front() {
            let index = index as usize;
            let mut near = self.relief.neighbors(index).into_iter();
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
        let level = self.relief.heights[index];
        for near in self.relief.neighbors(index) {
            let other = self.of_pixel[near];
            if other == NONE {
                if self.relief.heights[near] == level {
                    self.pending.push_back((near as u32, hill));
                }
            } else if other != hill {
                let other = self.root(other);
                if other != hill {
                    hill = self.meet(hill, other, level);
                }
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
            self.hills[hill as usize].has_wide_cut = true;
            self.hills[other as usize].has_wide_cut = true;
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
            has_wide_cut,
            ..
        } = self.hills[child as usize];
        self.hills[child as usize].parent = root;
        let hill = &mut self.hills[root as usize];
        hill.joined += joined + 1;
        hill.peak = hill.peak.max(peak);
        hill.has_text |= has_text;
        hill.is_outside |= is_outside;
        hill.is_doubtful |= is_doubtful || was_doubtful;
        hill.has_wide_cut |= has_wide_cut;
        root
    }

    /// Véase [`Part::has_gap`].
    fn has_gap(&self, own: u32) -> bool {
        let is_gap = |hill: &Hill| hill.is_outside || !hill.has_text;
        let mut others = self.hills.iter().zip(0..);
        if !others.any(|(hill, index)| hill.parent == index && index != own && is_gap(hill)) {
            return false;
        }
        let is_wide = |index: usize| self.relief.heights[index] > SMALL_GAP;
        (0..self.relief.heights.len())
            .filter(|&index| is_wide(index) && self.root_at(index) == own)
            .any(|index| {
                let mut near = self.relief.neighbors(index).into_iter();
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
        let texts = self.relief.pixels().zip(in_text);
        texts
            .filter(|&(index, &in_text)| in_text && self.of_pixel[index] != NONE)
            .map(|(index, _)| index)
            .any(|index| {
                let hill = self.root_at(index);
                let mut near = self.relief.neighbors(index).into_iter();
                near.any(|near| {
                    let other = self.root_at(near);
                    other != NONE
                        && other != hill
                        && ((hill == own && is_cut(other)) || (other == own && is_cut(hill)))
                })
            })
    }
}
