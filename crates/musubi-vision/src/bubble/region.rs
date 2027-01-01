//! Región de fondo que contiene el texto.

use musubi_domain::geometry::{PixelPoint, PixelRect};
use musubi_domain::image::ImageView;

use super::{Area, Window, pixel_rect};
use crate::raster::area;
use crate::raster::components::Pieces;
use crate::raster::flood::{flood, neighbors};
use crate::raster::window::{closed, window_sums};
use crate::raster::{background_level, luma, plane};

/// Diferencia con el fondo, en algún canal, desde la que un píxel es pared. Es la
/// de la tinta en la máscara de texto.
const WALL: u8 = 48;
/// Lado máximo de una mota o de un punto de trama, en píxeles.
pub(super) const MAX_SPECK: usize = 16;
/// Motas desde las que se da por hecho que el globo tiene trama.
const MIN_DOTS: usize = 16;
/// Hueco entre el globo y una letra pegada a su borde que se rellena: la mitad de
/// la anchura de su trazo, en píxeles.
const STROKE: usize = 4;
/// Diferencia con la media cercana que admite un fondo sin textura.
const TEXTURE: u8 = 12;
/// Parte del fondo sin textura que exige un globo apto, en porcentaje.
const PLAIN: usize = 92;
/// Parte de la caja del texto que basta para medir la textura: una de cada tantas.
const MIN_SAMPLE: usize = 64;

pub(super) struct Region {
    /// Píxeles de la ventana, con los huecos del texto y de la trama rellenos.
    pub(super) mask: Vec<bool>,
    /// Píxeles de las cajas de texto.
    pub(super) in_text: Vec<bool>,
    /// Hay puntos de trama fuera de los textos.
    pub(super) has_dots: bool,
    /// El fondo del texto tiene textura.
    pub(super) is_rough: bool,
    /// Área de los huecos que no se han rellenado: dibujo o lo que rodean los globos.
    pub(super) drawing: usize,
}

impl Region {
    /// La región y el píxel del fondo del texto del que sale.
    pub(super) fn find(
        image: &ImageView<'_>,
        background: &Background,
        window: &Window,
        others: &[Area],
        ink: Option<&[bool]>,
    ) -> Option<(Self, usize)> {
        let difference = background.difference(image, window.rect);
        let is_open = |index: usize| difference[index] < WALL;
        let start = largest_start(is_open, window)?;
        let mask = flood(window.size(), [start].into_iter(), is_open);
        let mut region = Self::fill(mask, window, others, ink);
        region.is_rough = is_rough(image, window, &difference);
        Some((region, start))
    }

    /// Rellena los huecos del texto y de la trama en `mask`, el fondo unido al del
    /// texto. No mira si tiene textura.
    pub(super) fn fill(
        mut mask: Vec<bool>,
        window: &Window,
        others: &[Area],
        ink: Option<&[bool]>,
    ) -> Self {
        let size = window.size();
        let mut in_text = vec![false; mask.len()];
        for area in others.iter().chain([&window.text]) {
            for row in area.rows(size.0) {
                in_text[row].fill(true);
            }
        }
        // Un hueco mayor es un dibujo o el contorno de un globo abierto.
        let mut dots = 0;
        let is_filled = |hole: &Hole| {
            let (is_text, is_speck) = (2 * hole.marked >= hole.area, hole.extent <= MAX_SPECK);
            dots += usize::from(is_speck && !is_text);
            is_text || is_speck
        };
        let drawing = fill_holes(&mut mask, size, |index| in_text[index], is_filled);
        if let Some(ink) = ink {
            join_letters(&mut mask, ink, size);
        }
        Self {
            mask,
            in_text,
            has_dots: dots >= MIN_DOTS,
            is_rough: false,
            drawing,
        }
    }
}

/// Fondo de un texto: el nivel más común de su caja en cada canal. En gris solo cuenta
/// el primero.
pub(crate) struct Background([u8; 3]);

impl Background {
    pub(crate) fn new(image: &ImageView<'_>, text: PixelRect) -> Self {
        let size = (text.size().width() as usize, text.size().height() as usize);
        let mut levels = [0; 3];
        let channels = levels.iter_mut().take(image.format().channels());
        for (channel, background) in channels.enumerate() {
            *background = background_level(&plane(image, text, |pixel| pixel[channel]), size);
        }
        Self(levels)
    }

    /// Lo que se aparta de él cada píxel de `rect`, en el canal que más.
    fn difference(&self, image: &ImageView<'_>, rect: PixelRect) -> Vec<u8> {
        let width = rect.size().width() as usize;
        let mut difference = vec![0; width * rect.size().height() as usize];
        for (y, row) in difference.chunks_exact_mut(width).enumerate() {
            let start = PixelPoint {
                x: rect.origin().x,
                y: rect.origin().y + y as u32,
            };
            self.measure(image, start, row);
        }
        difference
    }

    /// Lo mismo en los píxeles seguidos desde `start`, que están en la misma fila.
    fn measure(&self, image: &ImageView<'_>, start: PixelPoint, difference: &mut [u8]) {
        let channels = image.format().channels();
        let start = start.y as usize * image.size().width() as usize + start.x as usize;
        let pixels = &image.data()[start * channels..(start + difference.len()) * channels];
        let [first, second, third] = self.0;
        // Con tres canales fijos, el compilador mide varios píxeles a la vez.
        match pixels.as_chunks::<3>() {
            (pixels, []) if channels == 3 => {
                for (difference, &[red, green, blue]) in difference.iter_mut().zip(pixels) {
                    let others = green.abs_diff(second).max(blue.abs_diff(third));
                    *difference = red.abs_diff(first).max(others);
                }
            }
            _ => {
                for (difference, &level) in difference.iter_mut().zip(pixels) {
                    *difference = level.abs_diff(first);
                }
            }
        }
    }
}

/// Qué píxeles de una parte de la página son fondo. Solo mira los que se piden y los de
/// su lado.
pub(crate) struct OpenPixels<'a> {
    image: &'a ImageView<'a>,
    background: &'a Background,
    origin: PixelPoint,
    width: usize,
    /// [`UNSEEN`], [`OPEN`] o pared.
    seen: Vec<u8>,
}

const UNSEEN: u8 = 0;
const OPEN: u8 = 1;
/// Píxeles que se miran a la vez.
const BLOCK: usize = 64;

impl<'a> OpenPixels<'a> {
    pub(crate) fn new(
        image: &'a ImageView<'a>,
        background: &'a Background,
        rect: PixelRect,
    ) -> Self {
        let width = rect.size().width() as usize;
        Self {
            image,
            background,
            origin: rect.origin(),
            width,
            seen: vec![UNSEEN; width * rect.size().height() as usize],
        }
    }

    #[inline]
    pub(crate) fn is_open(&mut self, x: usize, y: usize) -> bool {
        let index = y * self.width + x;
        if self.seen[index] == UNSEEN {
            self.look(x, y);
        }
        self.seen[index] == OPEN
    }

    fn look(&mut self, x: usize, y: usize) {
        let left = x / BLOCK * BLOCK;
        let right = (left + BLOCK).min(self.width);
        let start = PixelPoint {
            x: self.origin.x + left as u32,
            y: self.origin.y + y as u32,
        };
        let block = &mut self.seen[y * self.width + left..y * self.width + right];
        self.background.measure(self.image, start, block);
        for difference in block {
            *difference = if *difference < WALL { OPEN } else { OPEN + 1 };
        }
    }
}

/// Un píxel de la zona abierta que más ocupa en la caja del texto. En las esquinas
/// de la caja puede haber fondo de fuera del globo.
pub(super) fn largest_start(is_open: impl Fn(usize) -> bool, window: &Window) -> Option<usize> {
    let width = window.size().0;
    let text = window.text;
    let mut reached = vec![false; width * window.size().1];
    let mut pending = Vec::new();
    let mut best = (0, None);
    for start in text.rows(width).flatten() {
        if reached[start] || !is_open(start) {
            continue;
        }
        reached[start] = true;
        pending.push(start as u32);
        let mut count = 0_usize;
        // Dentro de la caja basta: lo que se une por fuera se une al llenar.
        while let Some(index) = pending.pop() {
            count += 1;
            let index = index as usize;
            for near in neighbors(index, window.size()).into_iter().flatten() {
                let (x, y) = (near % width, near / width);
                let inside =
                    (text.left..text.right).contains(&x) && (text.top..text.bottom).contains(&y);
                if inside && !reached[near] && is_open(near) {
                    reached[near] = true;
                    pending.push(near as u32);
                }
            }
        }
        if count > best.0 {
            best = (count, Some(start));
        }
    }
    best.1
}

/// Lo que rodea la región sin ser parte de ella.
pub(super) struct Hole {
    pub(super) extent: usize,
    pub(super) area: usize,
    /// Píxeles que cumplen la condición de quien los busca.
    pub(super) marked: usize,
}

/// Rellena los huecos que elija `is_filled` y devuelve el área de los demás. Un
/// hueco no llega al borde de la ventana.
pub(super) fn fill_holes(
    mask: &mut [bool],
    size: (usize, usize),
    is_marked: impl Fn(usize) -> bool,
    mut is_filled: impl FnMut(&Hole) -> bool,
) -> usize {
    let outside: Vec<bool> = mask.iter().map(|&set| !set).collect();
    let pieces = Pieces::new(&outside, size.0);
    drop(outside);
    let mut marked = vec![0_u32; pieces.components.len()];
    for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
        let count = run.pixels(size.0).filter(|&index| is_marked(index)).count();
        marked[component as usize] += count as u32;
    }
    let mut kept = 0;
    let filled: Vec<bool> = pieces
        .components
        .iter()
        .zip(marked)
        .map(|(piece, marked)| {
            let is_hole = piece.is_inside(size);
            let hole = Hole {
                extent: piece.extent(),
                area: piece.area(),
                marked: marked as usize,
            };
            let is_filled = is_hole && is_filled(&hole);
            kept += if is_hole && !is_filled { hole.area } else { 0 };
            is_filled
        })
        .collect();
    for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
        if filled[component as usize] {
            mask[run.pixels(size.0)].fill(true);
        }
    }
    kept
}

/// Añade las letras pegadas al borde del globo, que no son un hueco. Solo entra la
/// tinta entre dos partes cercanas de la región: el contorno del globo la tiene a
/// un solo lado.
pub(crate) fn join_letters(mask: &mut [bool], ink: &[bool], size: (usize, usize)) {
    let Some(letters) = area::bounds(ink, size) else {
        return;
    };
    // Lo que queda más lejos de la tinta no cambia el resultado.
    let margin = 2 * STROKE;
    let near = Area {
        left: letters.left.saturating_sub(margin),
        top: letters.top.saturating_sub(margin),
        right: (letters.right + margin).min(size.0),
        bottom: (letters.bottom + margin).min(size.1),
    };
    let rows = || near.rows(size.0);
    let around: Vec<bool> = rows().flat_map(|row| &mask[row]).copied().collect();
    let closed = closed(&around, (near.width(), near.height()), STROKE);
    for (row, closed) in rows().zip(closed.chunks_exact(near.width())) {
        for ((set, &ink), &closed) in mask[row.clone()].iter_mut().zip(&ink[row]).zip(closed) {
            *set |= closed && ink;
        }
    }
}

/// Hay textura en el fondo de la caja del texto, lejos de la tinta.
fn is_rough(image: &ImageView<'_>, window: &Window, difference: &[u8]) -> bool {
    let (text, width) = (window.text, window.size().0);
    let size = (text.width(), text.height());
    let origin = window.rect.origin();
    let levels = plane(
        image,
        pixel_rect(
            origin.x + text.left as u32,
            origin.y + text.top as u32,
            size.0 as u32,
            size.1 as u32,
        ),
        luma,
    );
    let is_wall = |index: usize| {
        difference[(text.top + index / size.0) * width + text.left + index % size.0] >= WALL
    };
    let mut near_wall = vec![false; levels.len()];
    let wall = |index: usize| is_wall(index).then_some(1);
    window_sums(size, 2, wall, |i, _, count| near_wall[i] = count > 0);
    let (mut total, mut plain) = (0, 0);
    let level = |index: usize| (!is_wall(index)).then_some(levels[index]);
    window_sums(size, 3, level, |index, sum, count| {
        if let Some(mean) = sum.checked_div(count).filter(|_| !near_wall[index]) {
            total += 1;
            plain += usize::from(u64::from(levels[index]).abs_diff(mean) <= u64::from(TEXTURE));
        }
    });
    // Entre los puntos de una trama no queda fondo que mirar.
    total * MIN_SAMPLE >= levels.len() && 100 * plain < PLAIN * total
}
