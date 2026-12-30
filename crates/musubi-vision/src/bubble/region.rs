//! Región de fondo que contiene el texto.

use musubi_domain::image::ImageView;

use super::shape::closed;
use super::{Area, Window, pixel_rect};
use crate::raster::components::Pieces;
use crate::raster::flood::{flood, neighbors};
use crate::raster::window::window_sums;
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
}

impl Region {
    pub(super) fn find(
        image: &ImageView<'_>,
        window: &Window,
        others: &[Area],
        ink: Option<&[bool]>,
    ) -> Option<Self> {
        let size = window.size();
        let difference = difference(image, window);
        let is_open = |index: usize| difference[index] < WALL;
        let start = largest_start(is_open, window)?;
        let mut mask = flood(size, [start].into_iter(), is_open);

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
        fill_holes(&mut mask, size, |index| in_text[index], is_filled);
        if let Some(ink) = ink {
            join_letters(&mut mask, ink, size);
        }
        Some(Self {
            mask,
            in_text,
            has_dots: dots >= MIN_DOTS,
            is_rough: is_rough(image, window, &difference),
        })
    }
}

/// Lo que se aparta cada píxel del fondo del texto, en el canal que más.
fn difference(image: &ImageView<'_>, window: &Window) -> Vec<u8> {
    let (text, origin) = (window.text, window.rect.origin());
    let text_rect = pixel_rect(
        origin.x + text.left as u32,
        origin.y + text.top as u32,
        text.width() as u32,
        text.height() as u32,
    );
    let mut difference = Vec::new();
    for channel in 0..image.format().channels() {
        let level = |pixel: &[u8]| pixel[channel];
        let background = background_level(
            &plane(image, text_rect, level),
            (text.width(), text.height()),
        );
        let levels = plane(image, window.rect, |pixel| {
            pixel[channel].abs_diff(background)
        });
        if difference.is_empty() {
            difference = levels;
        } else {
            for (difference, level) in difference.iter_mut().zip(levels) {
                *difference = level.max(*difference);
            }
        }
    }
    difference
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
fn join_letters(mask: &mut [bool], ink: &[bool], size: (usize, usize)) {
    let closed = closed(mask, size, STROKE);
    for (index, set) in mask.iter_mut().enumerate() {
        *set |= closed[index] && ink[index];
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
