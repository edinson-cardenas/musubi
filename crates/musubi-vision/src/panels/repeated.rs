//! Dibujo repetido, como ladrillos, ventanas o azulejos, que el corte tomó por viñetas.
//!
//! Pieza a pieza no se distingue: una ventana también tiene un marco y un borde libre
//! alrededor. Se mira el conjunto. Las viñetas de una rejilla miden lo mismo, pero cada una
//! tiene su dibujo; las piezas de un dibujo repetido son iguales por dentro, o son demasiadas.

use super::grid::Grid;
use super::{LOOSE, MIN_INSIDE, Panel, is_large};
use crate::raster::area::Area;

/// Piezas iguales desde las que se repite un dibujo, si en total hay unas cuantas.
const MIN_EQUAL: usize = 3;
const MIN_PIECES: usize = 6;
/// Viñetas que caben en una página del doble de alta que de ancha. En una más larga, más.
const MAX_PANELS: usize = 24;
/// Hileras de borde a borde de la página desde las que basta con que midan lo mismo, y parte
/// de la página que cruzan, en porcentaje: los estantes de una librería no son iguales.
const MIN_ROWS: usize = 5;
const ROW: usize = 95;
/// Diferencia de tamaño entre dos iguales: una parte de cada tantas.
const SAME_SIZE: usize = 25;
/// Cuadros por lado en los que se compara el dibujo, y diferencia media entre dos iguales, en
/// niveles, sin contar la del tono. Un ladrillo es algo más oscuro que otro.
const SQUARES: usize = 8;
const SAME_LEVELS: usize = 6;
const SAME_TONE: usize = 48;
/// Diferencia entre los cuadros de una mancha lisa, en niveles.
const PLAIN: usize = 12;
/// Parte de las piezas del conjunto que son iguales, en porcentaje. En una rejilla de viñetas
/// también puede haber varias en blanco.
const MIN_SHARE: usize = 50;
/// Área mínima de la viñeta que forman las piezas, en milésimas del cuadrado del lado corto.
/// Una de una rejilla de 4 × 5 tiene unas 55.
const MIN_WHOLE: usize = 35;
/// Parte que las piezas ocupan de la caja que forman para ser una viñeta, en porcentaje.
const MIN_COVER: usize = 50;
/// Parte de otra viñeta que puede tapar esa caja, en porcentaje.
const MAX_SHARED: usize = 10;

/// Cambia cada dibujo repetido por una sola viñeta, o por ninguna si tapa otras.
pub(super) fn merged(grid: &Grid, mut found: Vec<Panel>) -> Vec<Panel> {
    let (short, long) = (grid.short_side(), grid.size.0.max(grid.size.1));
    let is_crowded = found.len() > MAX_PANELS * long.div_ceil(2 * short);
    let can_repeat = found.len() >= MIN_PIECES;
    let mut joined = Vec::new();
    if is_crowded {
        let all: Vec<usize> = (0..found.len()).collect();
        let (inside, rest) = take(found, &all);
        found = rest;
        joined.push(inside);
    }
    while can_repeat && let Some(group) = equal(grid, &found) {
        let (inside, rest) = take(found, &group);
        found = rest;
        joined.push(inside);
    }
    for (whole, covered) in joined {
        let is_free = found.iter().all(|panel| {
            let least = panel.area.area().min(whole.area());
            100 * shared(panel.area, whole) <= MAX_SHARED * least
        });
        let is_panel = is_large(grid, whole.width(), whole.height())
            && 1000 * whole.area() >= MIN_WHOLE * short.pow(2)
            && 100 * covered >= MIN_COVER * whole.area();
        if is_free && is_panel {
            // Lo que falta de una hilera del borde es parte del mismo dibujo.
            found.retain(|panel| {
                let area = panel.area;
                4 * area.area() > whole.area() || !is_aligned(area, whole)
            });
            found.push(Panel {
                area: whole,
                confidence: LOOSE,
            });
        }
    }
    found
}

/// El grupo más numeroso de piezas iguales que no es una rejilla de viñetas, con las que el
/// borde del dibujo cortó.
fn equal(grid: &Grid, found: &[Panel]) -> Option<Vec<usize>> {
    let prints: Vec<Print> = found.iter().map(|panel| print(grid, panel.area)).collect();
    let groups = (0..found.len()).filter_map(|seed| {
        let same_size = |&other: &usize| is_same_size(found[seed].area, found[other].area);
        let same_size: Vec<usize> = (0..found.len()).filter(same_size).collect();
        if same_size.len() >= MIN_ROWS && is_row(grid, found[seed].area) {
            return Some((seed, same_size));
        }
        let is_same = |other: &usize| is_same_drawing(&prints[seed], &prints[*other]);
        let group: Vec<usize> = same_size.into_iter().filter(is_same).collect();
        (group.len() >= MIN_EQUAL).then_some((seed, group))
    });
    let groups = groups.filter_map(|(seed, mut group)| {
        let size = (found[seed].area.width(), found[seed].area.height());
        let count = group.len();
        // Las cortadas siguen la fila o la columna de otra y no son mayores.
        let mut next = 0;
        while next < group.len() {
            let along = found[group[next]].area;
            for (index, panel) in found.iter().enumerate() {
                if !group.contains(&index) && is_cut(panel.area, along, size) {
                    group.push(index);
                }
            }
            next += 1;
        }
        let is_at_edge = |&index: &usize| {
            let area = found[index].area;
            area.left == 0
                || area.top == 0
                || area.right == grid.size.0
                || area.bottom == grid.size.1
        };
        // Una rejilla de viñetas con el mismo encuadre tiene margen y ninguna cortada.
        let is_smaller = |&index: &usize| !is_same_size(found[seed].area, found[index].area);
        let is_drawing =
            is_plain(&prints[seed]) || group.iter().any(is_smaller) || group.iter().any(is_at_edge);
        (is_drawing && 100 * count >= MIN_SHARE * group.len()).then_some(group)
    });
    groups.max_by_key(|group| (group.len(), std::cmp::Reverse(group[0])))
}

/// Nivel medio de cada cuadro.
type Print = [usize; SQUARES * SQUARES];

fn print(grid: &Grid, area: Area) -> Print {
    std::array::from_fn(|index| {
        let (column, row) = (index % SQUARES, index / SQUARES);
        let side = |start: usize, length: usize, part: usize| start + length * part / SQUARES;
        let square = Area {
            left: side(area.left, area.width(), column),
            top: side(area.top, area.height(), row),
            right: side(area.left, area.width(), column + 1),
            bottom: side(area.top, area.height(), row + 1),
        };
        let cells = square.rows(grid.size.0).flat_map(|row| &grid.level[row]);
        cells.map(|&level| usize::from(level)).sum::<usize>() / square.area().max(1)
    })
}

/// Una mancha lisa. La línea de un marco oscurece los cuadros de fuera; el borde de una
/// mancha solo los aclara.
fn is_plain(print: &Print) -> bool {
    let inner = print.iter().enumerate().filter(|(index, _)| {
        let is_inner = |position: usize| (1..SQUARES - 1).contains(&position);
        is_inner(index % SQUARES) && is_inner(index / SQUARES)
    });
    let levels = inner.map(|(_, &level)| level);
    let (darkest, lightest) = levels.fold((255, 0), |(darkest, lightest), level| {
        (level.min(darkest), level.max(lightest))
    });
    lightest <= darkest + PLAIN && print.iter().all(|&level| level + PLAIN / 2 >= darkest)
}

fn is_same_drawing(a: &Print, b: &Print) -> bool {
    if is_plain(a) && is_plain(b) {
        return true;
    }
    let mean = |print: &Print| print.iter().sum::<usize>() / print.len();
    let (tone, other) = (mean(a), mean(b));
    let pairs = a.iter().zip(b);
    let difference: usize = pairs.map(|(a, b)| (a + other).abs_diff(b + tone)).sum();
    tone.abs_diff(other) <= SAME_TONE && difference <= SAME_LEVELS * a.len()
}

fn is_row(grid: &Grid, area: Area) -> bool {
    100 * area.width() >= ROW * grid.size.0 || 100 * area.height() >= ROW * grid.size.1
}

/// Con los mismos extremos en un sentido.
fn is_aligned(a: Area, b: Area) -> bool {
    let is_near = |from: usize, to: usize| is_near(from, to, 0);
    is_near(a.left, b.left) && is_near(a.right, b.right)
        || is_near(a.top, b.top) && is_near(a.bottom, b.bottom)
}

fn is_near(a: usize, b: usize, length: usize) -> bool {
    a.abs_diff(b) <= (length / SAME_SIZE).max(3)
}

fn is_same_size(a: Area, b: Area) -> bool {
    is_near(a.width(), b.width(), a.width()) && is_near(a.height(), b.height(), a.height())
}

fn is_cut(piece: Area, along: Area, (width, height): (usize, usize)) -> bool {
    let is_row =
        is_near(piece.top, along.top, height) && is_near(piece.bottom, along.bottom, height);
    let is_column =
        is_near(piece.left, along.left, width) && is_near(piece.right, along.right, width);
    let limit = |size: usize| size + (size / SAME_SIZE).max(3);
    (is_row && piece.width() <= limit(width)) || (is_column && piece.height() <= limit(height))
}

fn shared(a: Area, b: Area) -> usize {
    let side = |start: usize, end: usize, from: usize, to: usize| {
        end.min(to).saturating_sub(start.max(from))
    };
    side(a.left, a.right, b.left, b.right) * side(a.top, a.bottom, b.top, b.bottom)
}

/// La caja del grupo con el área que cubren sus piezas, y lo que queda fuera de ella.
fn take(found: Vec<Panel>, group: &[usize]) -> ((Area, usize), Vec<Panel>) {
    let mut whole = found[group[0]].area;
    for &index in group {
        let area = found[index].area;
        whole = Area {
            left: whole.left.min(area.left),
            top: whole.top.min(area.top),
            right: whole.right.max(area.right),
            bottom: whole.bottom.max(area.bottom),
        };
    }
    let covered = group.iter().map(|&index| found[index].area.area()).sum();
    let is_outside =
        |panel: &Panel| 100 * shared(panel.area, whole) < MIN_INSIDE * panel.area.area();
    let rest = found.into_iter().filter(is_outside).collect();
    ((whole, covered), rest)
}
