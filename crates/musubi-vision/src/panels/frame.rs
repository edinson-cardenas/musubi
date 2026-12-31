//! Forma de una viñeta: si su contorno es un marco y dónde están sus lados.

use super::grid::Grid;
use super::{Region, is_large};
use crate::raster::hull::{Corner, cross, hull, polygon_area};

/// Distancia, como parte del lado mayor, que se perdona a un lado que no es del todo recto:
/// una de cada tantas.
const TOLERANCE: usize = 70;
/// Parte del perímetro que mide como poco un lado, en porcentaje. Los de una curva son más
/// cortos.
const MIN_EDGE: f64 = 0.1;
/// Parte de su caja que abarca como poco el contorno, en porcentaje. Una línea inclinada
/// también es recta.
const MIN_FILL: usize = 45;
/// Puntos que se miran en cada lado.
const SAMPLES: usize = 48;
/// Parte de un lado que ocupa una línea del marco, y la que ocupa como mucho lo que
/// sobresale de él, en porcentaje.
const FRAME_LINE: usize = 75;
const MAX_OVERHANG: usize = 45;
/// Parte de la viñeta que puede sobresalir por un lado, en porcentaje.
const OVERHANG: usize = 20;
/// Parte de los extremos de un lado en la que se buscan los lados vecinos: una de cada
/// tantas.
const CORNER: usize = 30;
/// Grosor en el que se busca la línea, en celdas.
const LINE: usize = 3;

/// Parte del contorno, en porcentaje, que son lados rectos y largos con dibujo a lo largo.
/// Un rectángulo tiene 100, y una curva o una figura suelta, poco. El borde de la página
/// cuenta como lado: una viñeta a sangre no tiene línea ahí.
pub(super) fn straightness(grid: &Grid, region: &Region) -> usize {
    let (width, height) = (region.area.width(), region.area.height());
    let is_edge = [
        region.area.left == 0,
        region.area.top == 0,
        region.area.right == grid.size.0,
        region.area.bottom == grid.size.1,
    ];
    let mut ink = region.ink.clone();
    // Entre dos lados de la página, la esquina también es de la viñeta.
    for (x, side) in [(0, 0), (width - 1, 2)] {
        for (y, other) in [(0, 1), (height - 1, 3)] {
            ink[y * width + x] |= is_edge[side] && is_edge[other];
        }
    }
    let tolerance = (width.max(height) / TOLERANCE).max(2);
    let outline = simplified(hull(&ink, width), tolerance as i64);
    if outline.len() < 3 || 100 * polygon_area(&outline) < MIN_FILL * width * height {
        return 0;
    }
    let edges = outline.iter().zip(outline.iter().cycle().skip(1));
    let length = |a: Corner, b: Corner| (((b.0 - a.0).pow(2) + (b.1 - a.1).pow(2)) as f64).sqrt();
    let perimeter: f64 = edges.clone().map(|(&a, &b)| length(a, b)).sum();
    let turn = cross(outline[0], outline[1], outline[2]).signum() as f64;
    let mut straight = 0.0;
    for (&a, &b) in edges {
        let length = length(a, b);
        if length < MIN_EDGE * perimeter {
            continue;
        }
        let (dx, dy) = ((b.0 - a.0) as f64 / length, (b.1 - a.1) as f64 / length);
        let is_drawn = |sample: &usize| {
            let along = length * (*sample as f64 + 0.5) / SAMPLES as f64;
            let (x, y) = (a.0 as f64 + dx * along, a.1 as f64 + dy * along);
            let reach = tolerance as f64;
            let near = [
                x <= reach,
                y <= reach,
                x + reach >= width as f64,
                y + reach >= height as f64,
            ];
            if near.iter().zip(is_edge).any(|(&near, edge)| near && edge) {
                return true;
            }
            (0..=tolerance).any(|depth| {
                let depth = (depth as f64 + 0.5) * turn;
                let (x, y) = ((x - dy * depth).floor(), (y + dx * depth).floor());
                (0.0..width as f64).contains(&x)
                    && (0.0..height as f64).contains(&y)
                    && region.ink[y as usize * width + x as usize]
            })
        };
        let drawn = (0..SAMPLES).filter(is_drawn).count();
        straight += length * drawn as f64 / SAMPLES as f64;
    }
    (100.0 * straight / perimeter) as usize
}

/// Quita del polígono, de menor a mayor, los vértices que apenas se apartan de la línea
/// entre sus vecinos.
fn simplified(mut outline: Vec<Corner>, tolerance: i64) -> Vec<Corner> {
    while outline.len() > 3 {
        let count = outline.len();
        let offset = |index: usize| {
            let (a, b) = (
                outline[(index + count - 1) % count],
                outline[(index + 1) % count],
            );
            let square = (b.0 - a.0).pow(2) + (b.1 - a.1).pow(2);
            // Distancia al cuadrado por 256, para compararla con enteros.
            i128::from(cross(a, outline[index], b)).pow(2) * 256 / i128::from(square.max(1))
        };
        let flattest = (0..count).map(|index| (offset(index), index)).min();
        match flattest {
            Some((offset, index)) if offset <= i128::from(tolerance).pow(2) * 256 => {
                outline.remove(index);
            }
            _ => break,
        }
    }
    outline
}

/// Quita lo que sobresale del marco, como un globo o un pie: ocupa menos que el lado, y la
/// línea del marco aparece de golpe. En un lado inclinado no hay esa línea y queda igual. Lo
/// que queda sigue teniendo el tamaño de una viñeta.
pub(super) fn without_overhangs(grid: &Grid, region: &Region) -> Region {
    let (width, height) = (region.area.width(), region.area.height());
    let mut area = region.area;
    for (is_vertical, is_end) in [(false, false), (false, true), (true, false), (true, true)] {
        let (along, across) = if is_vertical {
            (height, width)
        } else {
            (width, height)
        };
        let is_ink = |along: usize, depth: usize| {
            let across = if is_end { across - 1 - depth } else { depth };
            let (x, y) = if is_vertical {
                (across, along)
            } else {
                (along, across)
            };
            region.ink[y * width + x]
        };
        // Parte del lado con dibujo entre dos profundidades.
        let drawn = |from: usize, to: usize| {
            let cells = (0..along).filter(|&along| (from..to).any(|depth| is_ink(along, depth)));
            100 * cells.count() / along
        };
        let limit = (across * OVERHANG / 100).min(across.saturating_sub(LINE));
        if drawn(0, LINE.min(across)) >= FRAME_LINE {
            continue;
        }
        let line = (1..=limit).find(|&depth| drawn(depth, depth + LINE) >= FRAME_LINE);
        let Some(line) = line else { continue };
        // La línea entra por el final de la ventana.
        let line = line + LINE - 1;
        if drawn(line.saturating_sub(LINE + 1), line - 1) > MAX_OVERHANG {
            continue;
        }
        // Si los otros dos lados siguen, es parte de la viñeta.
        let corner = (along / CORNER).max(1);
        let is_drawn = |mut alongs: std::ops::Range<usize>| {
            alongs.any(|along| (0..line / 2).any(|depth| is_ink(along, depth)))
        };
        if is_drawn(0..corner) && is_drawn(along - corner..along) {
            continue;
        }
        let (width, height) = if is_vertical {
            (area.width().saturating_sub(line), area.height())
        } else {
            (area.width(), area.height().saturating_sub(line))
        };
        if !is_large(grid, width, height) {
            continue;
        }
        match (is_vertical, is_end) {
            (false, false) => area.top += line,
            (false, true) => area.bottom -= line,
            (true, false) => area.left += line,
            (true, true) => area.right -= line,
        }
    }
    region.part(area)
}
