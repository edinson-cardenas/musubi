//! Forma del contorno de un globo o un recuadro.

use musubi_domain::image::MaskBitmap;

use crate::raster::area::bounds;
use crate::raster::components::Pieces;
use crate::raster::hull::{Corner, cross, doubled_area, hull, polygon_area};

/// Lado máximo en el que se mide la forma. Una máscara mayor se reduce.
const MAX_SIDE: usize = 512;
/// Fondo mínimo de un entrante, como parte del lado de un cuadrado de la misma área, en
/// milésimas, y en píxeles: los de menos son del trazo o de la máscara.
const MIN_DEPTH: f64 = 15.0;
const MIN_DEPTH_PIXELS: f64 = 2.0;

pub(super) struct Shape {
    /// Parte que ocupa del menor rectángulo que lo contiene, en porcentaje.
    pub(super) rectangle: usize,
    /// Inclinación de ese rectángulo, en milésimas (su tangente).
    pub(super) tilt: usize,
    /// Entrantes del contorno.
    pub(super) notches: usize,
    /// Parte que ocupan los entrantes de su anchura por su fondo, en porcentaje. Entre dos
    /// bultos de una nube, el entrante acaba en punta y ocupa del 24 al 30 %. Entre dos picos
    /// de un grito ocupa más: cerca de la mitad, y del 31 % si son pocos y anchos.
    pub(super) notch_fill: usize,
}

impl Shape {
    /// `None` si la máscara está vacía o es tan fina que desaparece al reducirla.
    pub(super) fn new(mask: &MaskBitmap) -> Option<Self> {
        let (cells, size) = reduced(mask)?;
        let width = size.0;
        let pieces = Pieces::new(&cells, width);
        let sizes = pieces.components.iter().map(|piece| piece.area());
        let area = sizes.clone().max()?;
        let largest = sizes.clone().position(|size| size == area)?;
        let mut cells = vec![false; cells.len()];
        for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
            if component as usize == largest {
                cells[run.pixels(width)].fill(true);
            }
        }

        let outline = hull(&cells, width);
        let rectangle = Enclosing::new(&outline);
        let min_depth = (MIN_DEPTH * (area as f64).sqrt() / 1000.0).max(MIN_DEPTH_PIXELS);
        let contour = contour(&cells, size, pieces.components[largest].first());
        // Con los huecos del interior, para que el texto que falte no cambie la forma.
        let filled = polygon_area(&contour);
        let (mut notches, mut used, mut whole) = (0, 0.0, 0.0);
        for part in between(&contour, &outline, size) {
            let (Some(&a), Some(&b)) = (part.first(), part.last()) else {
                continue;
            };
            let chord = (((b.0 - a.0).pow(2) + (b.1 - a.1).pow(2)) as f64).sqrt();
            let deepest = part.iter().map(|&point| cross(a, b, point).abs()).max();
            let depth = deepest.unwrap_or(0) as f64 / chord.max(1.0);
            if depth >= min_depth {
                notches += 1;
                used += doubled_area(&part) as f64 / 2.0;
                whole += chord * depth;
            }
        }
        Some(Self {
            rectangle: (100.0 * filled as f64 / rectangle.area) as usize,
            tilt: rectangle.tilt,
            notches,
            notch_fill: (100.0 * used / f64::max(whole, 1.0)) as usize,
        })
    }
}

/// El menor rectángulo, girado o no, que contiene un polígono convexo.
pub(super) struct Enclosing {
    pub(super) area: f64,
    /// Tangente de su inclinación respecto a los ejes, en milésimas.
    pub(super) tilt: usize,
    /// Lado mayor entre el menor, en porcentaje.
    pub(super) aspect: usize,
}

impl Enclosing {
    pub(super) fn new(outline: &[Corner]) -> Self {
        let mut best = Self {
            area: f64::MAX,
            tilt: 0,
            aspect: 100,
        };
        for (a, b) in outline.iter().zip(outline.iter().cycle().skip(1)) {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            if (dx, dy) == (0, 0) {
                continue;
            }
            // Uno de sus lados está siempre sobre un lado del polígono.
            let span = |x: i64, y: i64| {
                let along = outline.iter().map(|point| point.0 * x + point.1 * y);
                let (least, most) = (along.clone().min(), along.max());
                (most.unwrap_or(0) - least.unwrap_or(0)) as f64
            };
            let (along, across) = (span(dx, dy), span(-dy, dx));
            let area = along * across / (dx * dx + dy * dy) as f64;
            if area < best.area {
                let (short, long) = (dx.abs().min(dy.abs()), dx.abs().max(dy.abs()));
                best = Self {
                    area,
                    tilt: (1000 * short / long) as usize,
                    aspect: (100.0 * along.max(across) / along.min(across).max(1.0)) as usize,
                };
            }
        }
        best
    }
}

/// La máscara recortada a lo que ocupa y reducida a celdas, si hace falta.
fn reduced(mask: &MaskBitmap) -> Option<(Vec<bool>, (usize, usize))> {
    let size = mask.size();
    let (width, height) = (size.width() as usize, size.height() as usize);
    let area = bounds(mask.bits(), (width, height))?;
    let step = area.width().max(area.height()).div_ceil(MAX_SIDE);
    let size = (area.width().div_ceil(step), area.height().div_ceil(step));
    let mut counts = vec![0_usize; size.0 * size.1];
    for (y, row) in area.rows(width).enumerate() {
        let cells = &mut counts[y / step * size.0..][..size.0];
        for (count, bits) in cells.iter_mut().zip(mask.bits()[row].chunks(step)) {
            *count += bits.iter().filter(|&&bit| bit).count();
        }
    }
    let half = (step * step).div_ceil(2);
    let cells: Vec<bool> = counts.iter().map(|&count| count >= half).collect();
    cells.contains(&true).then_some((cells, size))
}

/// Contorno exterior de la pieza que empieza en `first`, por las esquinas de sus celdas y
/// con la pieza a la derecha.
fn contour(cells: &[bool], (width, height): (usize, usize), first: usize) -> Vec<Corner> {
    const STEPS: [Corner; 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let is_set = |x: i64, y: i64| {
        (0..width as i64).contains(&x)
            && (0..height as i64).contains(&y)
            && cells[y as usize * width + x as usize]
    };
    // Las celdas de delante a la izquierda y a la derecha de una esquina.
    let ahead = |(x, y): Corner, direction: usize| match direction {
        0 => (is_set(x, y - 1), is_set(x, y)),
        1 => (is_set(x, y), is_set(x - 1, y)),
        2 => (is_set(x - 1, y), is_set(x - 1, y - 1)),
        _ => (is_set(x - 1, y - 1), is_set(x, y - 1)),
    };
    let start = ((first % width) as i64, (first / width) as i64);
    let (mut point, mut direction) = (start, 0);
    let mut found = Vec::new();
    loop {
        found.push(point);
        point = (point.0 + STEPS[direction].0, point.1 + STEPS[direction].1);
        direction = match ahead(point, direction) {
            (true, _) => (direction + 3) % 4,
            (false, true) => direction,
            (false, false) => (direction + 1) % 4,
        };
        if (point, direction) == (start, 0) {
            return found;
        }
    }
}

/// Los tramos del contorno entre vértices seguidos de su envolvente.
fn between(contour: &[Corner], outline: &[Corner], size: (usize, usize)) -> Vec<Vec<Corner>> {
    let index = |point: Corner| point.1 as usize * (size.0 + 1) + point.0 as usize;
    let mut is_vertex = vec![false; (size.0 + 1) * (size.1 + 1)];
    for &point in outline {
        is_vertex[index(point)] = true;
    }
    let Some(first) = contour.iter().position(|&point| is_vertex[index(point)]) else {
        return Vec::new();
    };
    let mut parts = vec![vec![contour[first]]];
    for &point in contour[first + 1..].iter().chain(&contour[..=first]) {
        if let Some(part) = parts.last_mut() {
            part.push(point);
        }
        if is_vertex[index(point)] {
            parts.push(vec![point]);
        }
    }
    parts
}
