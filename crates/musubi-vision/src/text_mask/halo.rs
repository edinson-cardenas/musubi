//! Contorno de las letras: la banda de otro color que las separa del dibujo o de
//! la trama (§6.4).
//!
//! Alrededor de las letras se miran anillos de un píxel, cada vez más lejos. Si hay
//! contorno, los primeros son todos de su color y a partir de una distancia
//! aparece lo demás: esa distancia es su grosor. Un texto sin contorno tiene el
//! dibujo o la trama pegados, y uno sobre fondo liso no tiene nada más.
//!
//! El contorno puede ser más claro que el fondo de la caja o del mismo color que
//! él, como el blanco de las letras sobre una trama. En ese caso solo se ve donde
//! interrumpe algo.
//!
//! **Grosor.** No pasa de una vez y media el trazo ni de un cuarto de la letra: lo
//! que sigue del mismo color es dibujo.

use std::cmp::Reverse;
use std::ops::RangeInclusive;

use super::MIN_CONTRAST;
use crate::raster::components::Pieces;
use crate::raster::flood::neighbors;
use crate::raster::window::window_sums;

/// Grosor máximo, en píxeles.
const MAX_THICKNESS: usize = 24;
/// Parte de los anillos siguientes que tiene que ocupar lo demás, en tanto por mil.
/// Una trama clara ocupa un 10 %.
const MIN_BEYOND: usize = 80;
/// En el contorno puede haber, como mucho, lo de fuera entre este número.
const MAX_INSIDE: usize = 16;
/// Las letras son al menos la tinta de la caja entre este número. Si no, están unidas
/// al dibujo: no hay nada que las separe de él.
const MIN_LETTERS: usize = 4;
/// Celdas por lado en las que se reparte la caja. Lo demás tiene que verse en tres
/// de cada cuatro: una línea cercana solo se ve en un lado.
const CELLS: usize = 3;
/// Lo que rodea a un contorno seguro y lo que puede haber en él, en tanto por mil.
const CLEAR_BEYOND: usize = 900;
const CLEAR_INSIDE: usize = 20;
/// Dibujo que puede haber junto a un contorno seguro, en porcentaje de su área.
const MAX_STRAY: usize = 2;
/// Unidad de las distancias: cinco por píxel, con siete en diagonal y once en el
/// salto del caballo.
const UNIT: u8 = 5;

pub(super) struct Halo {
    /// Contorno, sin las letras.
    pub(super) mask: Vec<bool>,
    /// Tinta que está detrás del contorno: no es del texto.
    pub(super) drawing: Vec<bool>,
    /// Se delimita con seguridad.
    pub(super) is_clear: bool,
}

/// Qué es cada píxel.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Letter,
    /// Del color del contorno.
    Band,
    /// Fondo, dibujo o trama.
    Other,
    /// Tinta que puede ser de una letra o del dibujo.
    Unknown,
}

/// Contorno de las letras de `ink`, que son más oscuras que `background`.
/// `largest_dot` es el lado del mayor punto de trama que se ha quitado, o 0.
pub(super) fn find_halo(
    levels: &[u8],
    ink: &[bool],
    background: u8,
    largest_dot: usize,
    size: (usize, usize),
) -> Option<Halo> {
    let pieces = Pieces::new(ink, size.0);
    let mut letters = Letters::new(&pieces, largest_dot, size)?;
    let mut rings = rings(&letters.kinds, size);
    let color = band_color(levels, &letters.kinds, &rings)?;
    let is_lighter = color.saturating_sub(background) >= MIN_CONTRAST;
    let lowest = if is_lighter {
        (u16::from(color) + u16::from(background)).div_ceil(2) as u8
    } else if color.abs_diff(background) < MIN_CONTRAST {
        background.saturating_sub(MIN_CONTRAST) + 1
    } else {
        return None;
    };
    for (kind, &level) in letters.kinds.iter_mut().zip(levels) {
        if *kind == Kind::Other && level >= lowest {
            *kind = Kind::Band;
        }
    }
    if is_lighter && letters.remove_drawing(&pieces, size) {
        rings = self::rings(&letters.kinds, size);
    }
    drop(pieces);
    let kinds = &letters.kinds;
    let count = |kind: Kind| kinds.iter().filter(|&&other| other == kind).count();
    if !is_lighter && MIN_LETTERS * count(Kind::Letter) < ink.iter().filter(|&&ink| ink).count() {
        return None;
    }
    // El trazo y el lado son los de antes de quitar el dibujo: solo acotan el grosor, y
    // recalcularlos no ha cambiado ninguna máscara de la batería de contornos.
    let limit = (3 * letters.stroke / 2 + 1)
        .min(letters.size / 4)
        .clamp(1, MAX_THICKNESS);
    let profile = Profile::new(kinds, &rings, *beyond(limit).end());
    let (thickness, inside, beyond) = profile.edge(limit, is_lighter)?;
    if !surrounds(kinds, &rings, thickness, size) {
        return None;
    }

    // Donde el contorno es más claro que el fondo, su color acaba de delimitarlo.
    let reach = thickness + usize::from(is_lighter);
    let mut mask: Vec<bool> = kinds
        .iter()
        .zip(&rings)
        .map(|(&kind, &ring)| match kind {
            Kind::Band => (1..=reach).contains(&usize::from(ring)),
            // El borde suavizado entre la letra y su contorno.
            Kind::Other => ring == 1 && thickness > 1,
            Kind::Letter | Kind::Unknown => false,
        })
        .collect();
    if !is_lighter {
        // Lejos de todo lo que interrumpe, se confunde con el fondo.
        let other = |index: usize| (kinds[index] == Kind::Other).then_some(1);
        window_sums(size, letters.size, other, |i, _, count| {
            mask[i] &= count > 0
        });
    }

    let drawing: Vec<bool> = ink
        .iter()
        .zip(kinds)
        .map(|(&ink, &kind)| ink && matches!(kind, Kind::Other | Kind::Band))
        .collect();
    let is_border = |index: usize| neighbors(index, size).contains(&None);
    let touches = |index: usize| is_border(index) && mask[index];
    let area = mask.iter().filter(|&&band| band).count();
    let is_stray = |index: &usize| {
        usize::from(rings[*index]) > reach && levels[*index].abs_diff(background) >= MIN_CONTRAST
    };
    let is_clear = is_lighter
        && largest_dot == 0
        && thickness > 1
        && beyond >= CLEAR_BEYOND
        && inside <= CLEAR_INSIDE
        && !kinds.contains(&Kind::Unknown)
        && !drawing.contains(&true)
        && !(0..mask.len()).any(touches)
        && 100 * (0..mask.len()).filter(is_stray).count() <= MAX_STRAY * area;
    Some(Halo {
        mask,
        drawing,
        is_clear,
    })
}

struct Letters {
    /// Lo que no es tinta de la caja es, al principio, [`Kind::Other`].
    kinds: Vec<Kind>,
    /// Lado de la pieza más grande.
    size: usize,
    /// Anchura del trazo.
    stroke: usize,
}

impl Letters {
    /// No son letras las piezas que tocan el borde de la caja, y no se sabe si lo son
    /// las del tamaño de un punto de trama y las de trazo mucho más fino.
    fn new(pieces: &Pieces, largest_dot: usize, size: (usize, usize)) -> Option<Self> {
        let mut kinds = vec![Kind::Other; size.0 * size.1];
        for run in &pieces.runs {
            kinds[run.pixels(size.0)].fill(Kind::Letter);
        }
        let mut edges = vec![0; pieces.components.len()];
        for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
            let is_edge = |&index: &usize| {
                let mut near = neighbors(index, size).into_iter().flatten();
                near.any(|near| kinds[near] == Kind::Other)
            };
            edges[component as usize] += run.pixels(size.0).filter(is_edge).count();
        }
        let is_candidate = |index: usize| {
            let piece = &pieces.components[index];
            piece.is_inside(size) && (largest_dot == 0 || piece.extent() > largest_dot + 1)
        };
        // El trazo de la mitad de la tinta, sin contar las piezas finas del dibujo.
        let mut strokes: Vec<(usize, usize)> = (0..edges.len())
            .filter(|&index| is_candidate(index))
            .map(|index| {
                let area = pieces.components[index].area();
                (2 * area / edges[index].max(1), area)
            })
            .collect();
        strokes.sort_unstable();
        let half = strokes.iter().map(|&(_, area)| area).sum::<usize>() / 2;
        let mut seen = 0;
        let &(stroke, _) = strokes.iter().find(|&&(_, area)| {
            seen += area;
            seen > half
        })?;

        let kind_of = |index: usize| {
            let piece = &pieces.components[index];
            let is_thin = 4 * piece.area() <= edges[index] * stroke;
            match is_candidate(index) {
                true if !is_thin => Kind::Letter,
                false if !piece.is_inside(size) => Kind::Other,
                _ => Kind::Unknown,
            }
        };
        let mut letter = 0;
        for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
            let kind = kind_of(component as usize);
            kinds[run.pixels(size.0)].fill(kind);
            if kind == Kind::Letter {
                letter = letter.max(pieces.components[component as usize].extent());
            }
        }
        Some(Self {
            kinds,
            size: letter,
            stroke,
        })
    }

    /// Deja como dibujo las piezas que no tienen contorno, si casi toda la tinta lo
    /// tiene, y como letras las finas que sí. Devuelve si ha cambiado algo.
    fn remove_drawing(&mut self, pieces: &Pieces, size: (usize, usize)) -> bool {
        // A dos píxeles ya no llega el suavizado de la letra.
        let around = |index: usize| {
            let (x, y) = (index % size.0, index / size.0);
            [
                (x >= 2).then(|| index - 2),
                (x + 2 < size.0).then_some(index + 2),
                (y >= 2).then(|| index - 2 * size.0),
                (y + 2 < size.1).then_some(index + 2 * size.0),
            ]
        };
        let mut counts = vec![(0_usize, 0_usize); pieces.components.len()];
        for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
            let count = &mut counts[component as usize];
            for near in run.pixels(size.0).flat_map(around).flatten() {
                count.0 += usize::from(self.kinds[near] == Kind::Band);
                count.1 += usize::from(self.kinds[near] == Kind::Other);
            }
        }
        let is_clean = |index: usize| counts[index].0 > counts[index].1;
        let inside = |index: &usize| pieces.components[*index].is_inside(size);
        let area = |indices: &mut dyn Iterator<Item = usize>| -> usize {
            indices.map(|index| pieces.components[index].area()).sum()
        };
        let total = area(&mut (0..counts.len()).filter(inside));
        let clean = area(
            &mut (0..counts.len())
                .filter(inside)
                .filter(|&index| is_clean(index)),
        );
        if 2 * clean <= total {
            return false;
        }
        let mut has_changed = false;
        for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
            let index = component as usize;
            let kind = match is_clean(index) && inside(&index) {
                true => Kind::Letter,
                false => Kind::Other,
            };
            let pixels = &mut self.kinds[run.pixels(size.0)];
            has_changed |= pixels[0] != kind;
            pixels.fill(kind);
        }
        has_changed
    }
}

/// Distancia de cada píxel a la letra más cercana, redondeada a píxeles. No pasa de
/// 51.
fn rings(kinds: &[Kind], (width, height): (usize, usize)) -> Vec<u8> {
    let mut far: Vec<u8> = kinds
        .iter()
        .map(|&kind| if kind == Kind::Letter { 0 } else { u8::MAX })
        .collect();
    const STEPS: [(isize, usize, u8); 8] = [
        (-1, 0, 5),
        (0, 1, 5),
        (-1, 1, 7),
        (1, 1, 7),
        (-2, 1, 11),
        (2, 1, 11),
        (-1, 2, 11),
        (1, 2, 11),
    ];
    // La segunda pasada recorre la caja al revés.
    let last = far.len() - 1;
    for is_reverse in [false, true] {
        let at = |x: usize, y: usize| {
            let index = y * width + x;
            if is_reverse { last - index } else { index }
        };
        for y in 0..height {
            for x in 0..width {
                let mut nearest = far[at(x, y)];
                for (dx, dy, cost) in STEPS {
                    let near_x = x.checked_add_signed(dx).filter(|&x| x < width);
                    if let (Some(x), Some(y)) = (near_x, y.checked_sub(dy)) {
                        nearest = nearest.min(far[at(x, y)].saturating_add(cost));
                    }
                }
                far[at(x, y)] = nearest;
            }
        }
    }
    for far in &mut far {
        *far = far.saturating_add(UNIT / 2) / UNIT;
    }
    far
}

/// Nivel de lo más claro que toca las letras: el tercer cuartil, para no contar
/// los bordes suavizados.
fn band_color(levels: &[u8], kinds: &[Kind], rings: &[u8]) -> Option<u8> {
    let mut counts = [0_usize; 256];
    for ((&level, &kind), &ring) in levels.iter().zip(kinds).zip(rings) {
        counts[usize::from(level)] += usize::from(kind == Kind::Other && (1..=2).contains(&ring));
    }
    let quarter = counts.iter().sum::<usize>().div_ceil(4);
    let mut seen = 0;
    let level = counts.iter().rposition(|count| {
        seen += count;
        seen >= quarter
    });
    level.filter(|_| quarter > 0).map(|level| level as u8)
}

/// Los anillos en los que se mira qué hay detrás de un contorno.
fn beyond(thickness: usize) -> RangeInclusive<usize> {
    thickness + 1..=(2 * thickness).max(thickness + 3)
}

/// Cuántos píxeles de cada anillo no son del color del contorno, y cuántos hay.
struct Profile(Vec<(usize, usize)>);

impl Profile {
    fn new(kinds: &[Kind], rings: &[u8], last: usize) -> Self {
        let mut counts = vec![(0, 0); last + 1];
        for (&kind, &ring) in kinds.iter().zip(rings) {
            if let Some(count) = counts.get_mut(usize::from(ring)) {
                count.0 += usize::from(kind == Kind::Other);
                count.1 += usize::from(matches!(kind, Kind::Other | Kind::Band));
            }
        }
        Self(counts)
    }

    /// Parte de unos anillos que no es del contorno, en tanto por mil.
    fn share(&self, rings: RangeInclusive<usize>) -> Option<usize> {
        let sum = |sum: (usize, usize), count: &(usize, usize)| (sum.0 + count.0, sum.1 + count.1);
        let (other, total) = self.0[rings].iter().fold((0, 0), sum);
        (1000 * other).checked_div(total)
    }

    /// El grosor que mejor separa el contorno de lo demás, con la parte de lo demás
    /// que hay en él y después.
    fn edge(&self, limit: usize, is_lighter: bool) -> Option<(usize, usize, usize)> {
        let edges = (1..=limit).filter_map(|thickness| {
            let beyond = self.share(beyond(thickness))?;
            // En el primer anillo están los bordes suavizados de las letras y en el
            // último, los del contorno.
            let last = self.share(thickness..=thickness)?;
            let inside = match thickness {
                1 => 0,
                2 if is_lighter => 0,
                _ => (2..=(thickness - 1).max(2))
                    .filter_map(|ring| self.share(ring..=ring))
                    .max()?,
            };
            // Al otro lado, lo demás aparece de golpe.
            let first = self.share(thickness + 1..=thickness + 1)?;
            let is_edge = beyond >= MIN_BEYOND
                && 5 * first >= 3 * beyond
                && MAX_INSIDE * inside <= beyond
                && 5 * last <= 3 * beyond
                && (thickness > 1 || is_lighter);
            let mean = self.share(thickness.min(2)..=thickness)?;
            is_edge.then_some((thickness, inside, beyond, mean))
        });
        let best = edges.max_by_key(|&(thickness, _, beyond, mean)| {
            (beyond.saturating_sub(mean), Reverse(thickness))
        });
        best.map(|(thickness, inside, beyond, _)| (thickness, inside, beyond))
    }
}

/// Lo que hay detrás del contorno se ve por toda la caja.
fn surrounds(kinds: &[Kind], rings: &[u8], thickness: usize, size: (usize, usize)) -> bool {
    let mut cells = [(false, false); CELLS * CELLS];
    let next = beyond(thickness);
    for (index, (&kind, &ring)) in kinds.iter().zip(rings).enumerate() {
        if next.contains(&usize::from(ring)) {
            let (x, y) = (index % size.0, index / size.0);
            let cell = &mut cells[y * CELLS / size.1 * CELLS + x * CELLS / size.0];
            cell.0 |= kind == Kind::Other;
            cell.1 = true;
        }
    }
    let count = |is_counted: fn(&&(bool, bool)) -> bool| cells.iter().filter(is_counted).count();
    4 * count(|cell| cell.0) >= 3 * count(|cell| cell.1)
}
