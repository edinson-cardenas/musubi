//! Líneas de un recorte, a partir del mapa de probabilidad de
//! [`LINE_DETECTOR`](crate::paddle_ocr::LINE_DETECTOR).

use super::picture::{Picture, Tilt};
use crate::paddle_ocr::{self, SIDE_STEP};
use crate::raster::area::Area;
use crate::raster::components::Pieces;

/// Marco que se añade al recorte: el detector pierde las letras que tocan el borde.
const FRAME: usize = 16;
/// Lado menor de la entrada. Un recorte más pequeño se amplía.
const MIN_SIDE: f64 = 96.0;
/// Lado mayor de la entrada. Un recorte de [`super::MAX_SIDE`] entra sin reducirse.
pub(crate) const MAX_INPUT_SIDE: usize = super::MAX_SIDE + 2 * FRAME;

/// Umbrales de `inference.yml` en la revisión del modelo que fija el manifiesto.
const PIXEL_THRESHOLD: f32 = 0.2;
const BOX_THRESHOLD: f64 = 0.4;
const UNCLIP_RATIO: f64 = 1.4;

/// Píxeles del mapa que ocupa un trozo como poco.
const MIN_PIECE: usize = 12;
/// Trozos que se tienen en cuenta como mucho, los de más superficie: acota el tiempo de
/// unirlos con un recorte lleno de puntos.
const MAX_PIECES: usize = 256;
/// Líneas que se leen como mucho, las de más superficie. Un texto no tiene tantas.
pub(crate) const MAX_LINES: usize = 64;

/// Una componente solo dice su inclinación si su varianza a lo largo es este número de
/// veces mayor que a lo ancho.
const ELONGATED: f64 = 6.0;
/// Seno de 1,5°: con menos, girar no mejora la lectura y la imagen pierde nitidez.
const MIN_SINE: f64 = 0.026_177;
/// Seno de 30°: con más, no es un texto inclinado.
const MAX_SINE: f64 = 0.5;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub(crate) area: Area,
    /// Probabilidad media de su mejor trozo.
    pub(crate) score: f64,
    /// Alto de su trozo más alto sin ampliar. No depende del largo de la línea, como el de
    /// [`area`](Self::area).
    pub(crate) height: f64,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Found {
    /// De arriba abajo.
    pub(crate) lines: Vec<Line>,
    /// `None` si el texto está recto o no se sabe.
    pub(crate) tilt: Option<Tilt>,
}

/// Entrada del detector y su tamaño.
pub(crate) struct Prepared {
    pub(crate) planes: Vec<f32>,
    pub(crate) width: usize,
    pub(crate) height: usize,
}

pub(crate) fn prepare(picture: &Picture, paper: [u8; 3]) -> Prepared {
    let framed = picture.framed(FRAME, paper);
    let (width, height) = input_size(framed.width, framed.height);
    Prepared {
        planes: paddle_ocr::detector_planes(&framed.resized((width, height))),
        width,
        height,
    }
}

/// Tamaño de entrada para un recorte con su marco.
pub(crate) fn input_size(width: usize, height: usize) -> (usize, usize) {
    let (short, long) = (width.min(height) as f64, width.max(height) as f64);
    let scale = (MIN_SIDE / short)
        .max(1.0)
        .min(MAX_INPUT_SIDE as f64 / long);
    let side = |side: usize| {
        let steps = (side as f64 * scale / SIDE_STEP as f64).round_ties_even();
        (steps as usize * SIDE_STEP).clamp(SIDE_STEP, MAX_INPUT_SIDE)
    };
    (side(width), side(height))
}

/// Trozo de línea ya ampliado, en píxeles del recorte.
#[derive(Clone)]
struct Piece {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    score: f64,
    height: f64,
}

impl Piece {
    /// Los dos trozos comparten más de la mitad del alto del menor.
    fn is_beside(&self, other: &Self) -> bool {
        let shared = self.bottom.min(other.bottom) - self.top.max(other.top);
        shared > 0.5 * (self.bottom - self.top).min(other.bottom - other.top)
    }

    fn join(&mut self, other: &Self) {
        self.left = self.left.min(other.left);
        self.top = self.top.min(other.top);
        self.right = self.right.max(other.right);
        self.bottom = self.bottom.max(other.bottom);
        self.score = self.score.max(other.score);
        self.height = self.height.max(other.height);
    }

    /// Píxeles que cubre dentro del recorte, aunque sea en parte.
    fn area(&self, (width, height): (usize, usize)) -> Option<Area> {
        let area = Area {
            left: self.left.max(0.0) as usize,
            top: self.top.max(0.0) as usize,
            right: (self.right.ceil().max(0.0) as usize).min(width),
            bottom: (self.bottom.ceil().max(0.0) as usize).min(height),
        };
        (area.left < area.right && area.top < area.bottom).then_some(area)
    }
}

/// Sumas de las posiciones de los píxeles de una componente.
#[derive(Clone, Default)]
struct Moments {
    probability: f64,
    x: f64,
    y: f64,
    xx: f64,
    yy: f64,
    xy: f64,
}

/// `map` mide `width` × `height` y cubre el recorte de tamaño `size` con su marco.
pub(crate) fn find(map: &[f32], (width, height): (usize, usize), size: (usize, usize)) -> Found {
    let ink: Vec<bool> = map.iter().map(|&value| value > PIXEL_THRESHOLD).collect();
    let pieces = Pieces::new(&ink, width);
    let scale_x = (size.0 + 2 * FRAME) as f64 / width as f64;
    let scale_y = (size.1 + 2 * FRAME) as f64 / height as f64;

    let mut moments = vec![Moments::default(); pieces.components.len()];
    for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
        let sums = &mut moments[component as usize];
        let y = f64::from(run.y) * scale_y;
        for (x, &value) in (run.start..run.end).zip(&map[run.pixels(width)]) {
            let x = f64::from(x) * scale_x;
            sums.probability += f64::from(value);
            sums.x += x;
            sums.y += y;
            sums.xx += x * x;
            sums.yy += y * y;
            sums.xy += x * y;
        }
    }

    let mut kept: Vec<usize> = (0..pieces.components.len())
        .filter(|&index| {
            let area = pieces.components[index].area();
            area >= MIN_PIECE && moments[index].probability / area as f64 >= BOX_THRESHOLD
        })
        .collect();
    keep_largest(&mut kept, MAX_PIECES, |&index| {
        pieces.components[index].area()
    });

    let mut found = Vec::with_capacity(kept.len());
    let mut slopes = Vec::new();
    for index in kept {
        let (component, sums) = (&pieces.components[index], &moments[index]);
        let area = component.area() as f64;
        slopes.extend(slope(sums, area));
        // El mapa marca el centro de la línea: se amplía como en PaddleOCR.
        let (across, down) = (component.width() as f64, component.height() as f64);
        let grow = across * down * UNCLIP_RATIO / (2.0 * (across + down));
        let place =
            |side: usize, grow: f64, scale: f64| (side as f64 + grow) * scale - FRAME as f64;
        found.push(Piece {
            left: place(component.left(), -grow, scale_x),
            top: place(component.top(), -grow, scale_y),
            right: place(component.right(), grow, scale_x),
            bottom: place(component.bottom(), grow, scale_y),
            score: sums.probability / area,
            height: down * scale_y,
        });
    }
    let rows = rows(found).into_iter();
    let mut lines: Vec<Line> = rows
        .filter_map(|row| {
            let area = row.area(size)?;
            Some(Line {
                area,
                score: row.score,
                height: row.height,
            })
        })
        .collect();
    keep_largest(&mut lines, MAX_LINES, |line| line.area.area());
    Found {
        lines,
        tilt: tilt(slopes),
    }
}

/// Deja los `limit` elementos mayores, en el orden que tenían.
fn keep_largest<T>(items: &mut Vec<T>, limit: usize, size: impl Fn(&T) -> usize) {
    if items.len() <= limit {
        return;
    }
    let mut order: Vec<_> = items.iter().map(size).enumerate().collect();
    order.sort_by_key(|&(index, size)| (std::cmp::Reverse(size), index));
    let mut kept = vec![false; items.len()];
    order[..limit]
        .iter()
        .for_each(|&(index, _)| kept[index] = true);
    let mut kept = kept.into_iter();
    items.retain(|_| kept.next().unwrap_or(false));
}

/// Une los trozos de una misma línea y las ordena de arriba abajo.
fn rows(mut pieces: Vec<Piece>) -> Vec<Piece> {
    let middle = |piece: &Piece| piece.top + piece.bottom;
    pieces.sort_by(|a, b| {
        let by_row = middle(a).total_cmp(&middle(b));
        by_row.then(a.left.total_cmp(&b.left))
    });
    let mut rows: Vec<Piece> = Vec::new();
    for piece in pieces {
        match rows.iter_mut().find(|row| row.is_beside(&piece)) {
            Some(row) => row.join(&piece),
            None => rows.push(piece),
        }
    }
    rows
}

/// Seno de la inclinación de una componente alargada y su peso, que es su longitud.
fn slope(sums: &Moments, count: f64) -> Option<(f64, f64)> {
    let (x, y) = (sums.x / count, sums.y / count);
    let var_x = sums.xx / count - x * x;
    let var_y = sums.yy / count - y * y;
    let shared = sums.xy / count - x * y;
    // Ejes de la elipse equivalente. Solo raíces: el resultado es el mismo en todas las
    // plataformas, y con senos y arcotangentes no.
    let difference = var_x - var_y;
    let spread = (difference * difference + 4.0 * shared * shared).sqrt();
    let long = (var_x + var_y + spread) / 2.0;
    let short = (var_x + var_y - spread) / 2.0;
    if spread <= 0.0 || long <= ELONGATED * short.max(1e-6) {
        return None;
    }
    let cos = ((1.0 + difference / spread) / 2.0).max(0.0).sqrt();
    let sin = if cos > 0.5 {
        shared / (spread * cos)
    } else {
        1.0_f64.copysign(shared)
    };
    Some((sin, long.sqrt()))
}

/// Mediana ponderada de las inclinaciones, si hay que corregirla.
fn tilt(mut slopes: Vec<(f64, f64)>) -> Option<Tilt> {
    slopes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = slopes.iter().map(|(_, weight)| weight).sum::<f64>() / 2.0;
    let mut below = 0.0;
    let (sin, _) = slopes.into_iter().find(|(_, weight)| {
        below += weight;
        below >= half
    })?;
    let is_tilted = sin.abs() > MIN_SINE && sin.abs() < MAX_SINE;
    is_tilted.then(|| Tilt {
        cos: (1.0 - sin * sin).sqrt(),
        sin,
    })
}
