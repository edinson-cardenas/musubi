//! Corte de una zona por el medianil que la cruza de lado a lado.
//!
//! Un medianil deja una muesca en el contorno de las viñetas que separa. Desde cada
//! muesca se prueban líneas con distinta inclinación. Vale la que apenas encuentra
//! dibujo y tiene a los lados bordes paralelos: es lo que distingue un medianil de un
//! hueco en el dibujo. Un globo que lo cruza solo interrumpe una parte.

use super::grid::Grid;
use super::{MIN_SIDE, Region};

/// Fondo mínimo de una muesca, como parte de la zona, en porcentaje.
const MIN_NOTCH: usize = 12;
/// Muescas que se prueban por lado, de mayor a menor.
const MAX_NOTCHES: usize = 24;
/// Puntos que se miran en cada línea.
const SAMPLES: usize = 128;
/// Inclinación máxima, en 1/1024: unos 19 grados.
const MAX_SLOPE: i64 = 352;
/// Líneas que se miden a cada lado de la central de las que pasan por un hueco.
const NEARBY: usize = 3;
/// Parte de la línea que puede cruzar dibujo y la que puede tapar un texto, en
/// porcentaje.
const MAX_BLOCKED: usize = 15;
const MAX_TEXT: usize = 50;
/// Parte de la línea que tiene que estar libre y entre los dos bordes por cada extremo: una
/// de cada tantas.
const FREE_END: usize = 40;
/// Parte de cada extremo que no cierra nada en una banda entre rayas: una de cada tantas.
const HATCH_END: usize = 10;
/// Distancia a la que se buscan otras bandas, en milésimas del lado corto, y las que hacen
/// falta.
const HATCH_REACH: usize = 240;
const HATCH_BANDS: usize = 2;
/// Distancia a la que se buscan los bordes, en milésimas del lado corto.
const REACH: usize = 60;
/// Parte de la línea que tiene el borde a la misma distancia, en porcentaje: en los dos
/// lados o, si está del todo libre, en uno.
const TWO_WALLS: usize = 55;
const ONE_WALL: usize = 80;
/// Anchura mínima en celdas, y la de un medianil con un solo borde, en milésimas del lado
/// corto.
const MIN_WIDTH: usize = 2;
const MIN_OPEN_WIDTH: usize = 10;

/// Lo que hay en un extremo de una línea.
enum End {
    /// Los dos bordes, sin nada en medio.
    Open,
    /// Un globo.
    Hidden,
    /// Dibujo, como el marco de la viñeta.
    Closed,
}

/// Línea que cruza la zona a lo ancho o, si `is_vertical`, a lo alto.
#[derive(Clone, Copy)]
struct Line {
    is_vertical: bool,
    start: i64,
    /// En 1/1024.
    slope: i64,
}

impl Line {
    /// Posición en el eje que corta.
    fn at(self, along: usize) -> i64 {
        self.start + ((self.slope * along as i64 + 512) >> 10)
    }
}

/// La zona vista a lo largo de la línea.
struct View<'a> {
    grid: &'a Grid,
    region: &'a Region,
    is_vertical: bool,
    is_single: bool,
    along: usize,
    across: usize,
}

impl View<'_> {
    fn position(&self, along: usize, across: usize) -> (usize, usize) {
        if self.is_vertical {
            (across, along)
        } else {
            (along, across)
        }
    }

    fn is_ink(&self, along: usize, across: usize) -> bool {
        let (x, y) = self.position(along, across);
        self.region.ink[y * self.region.area.width() + x]
    }

    fn is_near_text(&self, along: usize, across: usize) -> bool {
        let (x, y) = self.position(along, across);
        let area = self.region.area;
        self.grid.near_text[(area.top + y) * self.grid.size.0 + area.left + x]
    }

    fn across(&self, line: Line, along: usize) -> Option<usize> {
        let across = usize::try_from(line.at(along)).ok()?;
        (across < self.across).then_some(across)
    }

    fn samples(&self) -> usize {
        self.along.min(SAMPLES)
    }

    fn sample(&self, index: usize) -> usize {
        (2 * index + 1) * self.along / (2 * self.samples())
    }

    /// Puntos de la línea con dibujo, fuera y cerca de un texto. `None` si son demasiados o
    /// si la línea sale por un lado.
    fn obstacles(&self, line: Line) -> Option<(usize, usize)> {
        let samples = self.samples();
        let (mut blocked, mut hidden) = (0, 0);
        for along in (0..samples).map(|index| self.sample(index)) {
            let across = self.across(line, along)?;
            if self.is_ink(along, across) {
                if self.is_near_text(along, across) {
                    hidden += 1;
                } else {
                    blocked += 1;
                }
                if 100 * blocked > MAX_BLOCKED * samples || 100 * hidden > MAX_TEXT * samples {
                    return None;
                }
            }
        }
        Some((blocked, hidden))
    }

    /// Distancia al dibujo más cercano por encima (`side` 0) o por debajo.
    fn wall(&self, along: usize, across: usize, side: usize, reach: usize) -> Option<usize> {
        (1..=reach).find(|&distance| {
            let near = if side == 0 {
                across.checked_sub(distance)
            } else {
                Some(across + distance).filter(|&near| near < self.across)
            };
            near.is_some_and(|near| self.is_ink(along, near))
        })
    }

    /// Desde los extremos, la línea pasa entre los bordes antes de encontrar dibujo. Si es
    /// un hueco dentro de una viñeta, antes cruza su marco. Un globo puede tapar uno de los
    /// dos extremos.
    fn is_open(&self, line: Line, walls: [Option<usize>; 2]) -> bool {
        let start = self.end(line, walls, &mut (0..self.along));
        let end = self.end(line, walls, &mut (0..self.along).rev());
        matches!(
            (start, end),
            (End::Open, End::Open | End::Hidden) | (End::Hidden, End::Open)
        )
    }

    fn end(
        &self,
        line: Line,
        walls: [Option<usize>; 2],
        alongs: &mut dyn Iterator<Item = usize>,
    ) -> End {
        let enough = (self.along / FREE_END).max(3);
        let is_between = |along: usize, across: usize| {
            walls.iter().enumerate().all(|(side, wall)| {
                wall.is_none_or(|wall| {
                    let found = self.wall(along, across, side, wall + 2);
                    found.is_some_and(|found| found + 2 >= wall)
                })
            })
        };
        let mut count = 0;
        for along in alongs {
            let Some(across) = self.across(line, along) else {
                return End::Closed;
            };
            if self.is_ink(along, across) {
                return if self.is_near_text(along, across) {
                    End::Hidden
                } else {
                    End::Closed
                };
            }
            count += usize::from(is_between(along, across));
            if count >= enough {
                return End::Open;
            }
        }
        End::Closed
    }

    /// Cerca hay otras bandas libres por los dos extremos, sin un marco que las cierre: son
    /// rayas, ladrillos o una trama. Entre dos medianiles cabe una viñeta.
    fn is_hatch(&self, line: Line) -> bool {
        let end = self.along.div_ceil(HATCH_END);
        // Las bandas más estrechas se tuercen una celda respecto a la línea.
        let is_free = |offset: i64, slack: usize| {
            let start = line.start + offset;
            let line = Line { start, ..line };
            let mut ends = (0..end).chain(self.along - end..self.along);
            ends.all(|along| {
                let across = self.across(line, along);
                across.is_some_and(|across| {
                    let near = across.saturating_sub(slack)..=(across + slack).min(self.across - 1);
                    near.into_iter().any(|across| !self.is_ink(along, across))
                })
            })
        };
        let reach = self.grid.share(HATCH_REACH) as i64;
        let bands = |side: i64, slack: usize| {
            let frees: Vec<bool> = (0..=reach)
                .map(|offset| is_free(side * offset, slack))
                .collect();
            frees.windows(2).filter(|pair| !pair[0] && pair[1]).count()
        };
        [0, 1]
            .iter()
            .any(|&slack| bands(-1, slack) + bands(1, slack) >= HATCH_BANDS)
    }
}

/// Las dos partes de la zona a los lados del mejor medianil, si lo hay. En una sola pieza
/// (`is_single`) solo vale con un borde a cada lado: puede ser el dibujo de una viñeta.
pub(super) fn split(grid: &Grid, region: &Region, is_single: bool) -> Option<[Region; 2]> {
    let mut found = Vec::new();
    for is_vertical in [false, true] {
        let (width, height) = (region.area.width(), region.area.height());
        let (along, across) = if is_vertical {
            (height, width)
        } else {
            (width, height)
        };
        let view = View {
            grid,
            region,
            is_vertical,
            is_single,
            along,
            across,
        };
        for is_end in [false, true] {
            for (start, end) in notches(&view, is_end) {
                found.extend(best_line(&view, is_end, start, end));
            }
        }
    }
    // El orden de la búsqueda deshace los empates.
    found.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
    found
        .into_iter()
        .find_map(|(_, line)| cut(grid, region, line))
}

/// Intervalos en los que el dibujo empieza más lejos del lado que en sus vecinos.
fn notches(view: &View<'_>, is_end: bool) -> Vec<(usize, usize)> {
    let depth = |across: usize| {
        let mut along = 0..view.along;
        let is_ink = |&along: &usize| view.is_ink(along, across);
        let first = if is_end {
            along.rfind(is_ink).map(|last| view.along - 1 - last)
        } else {
            along.find(is_ink)
        };
        first.unwrap_or(view.along)
    };
    let mut depths: Vec<usize> = (0..view.across).map(depth).collect();
    let mut found = Vec::new();
    while found.len() < MAX_NOTCHES {
        let first = depths.iter().enumerate().rev();
        let Some((peak, &deepest)) = first.max_by_key(|&(_, &depth)| depth) else {
            break;
        };
        if 100 * deepest < MIN_NOTCH * view.along || deepest == 0 {
            break;
        }
        let is_shallow = |&depth: &usize| 2 * depth < deepest;
        let start = depths[..peak].iter().rposition(is_shallow);
        let start = start.map_or(0, |before| before + 1);
        let end = depths[peak..].iter().position(is_shallow);
        let end = end.map_or(view.across, |after| peak + after);
        depths[start..end].fill(0);
        found.push((start, end));
    }
    found
}

/// La mejor línea que sale de una muesca, con su puntuación.
fn best_line(view: &View<'_>, is_end: bool, start: usize, end: usize) -> Option<(usize, Line)> {
    let length = view.along as i64;
    // Un paso separa las líneas una celda y media en el otro extremo.
    let step = (1536 / length).max(2);
    let steps = MAX_SLOPE / step;
    let mut best: Option<(usize, Line)> = None;
    // La del centro, primero.
    for quarter in [2, 1, 3] {
        let from = (start + (end - start) * quarter / 4) as i64;
        let line = |index: usize| {
            let slope = (index as i64 - steps) * step;
            let shift = if is_end {
                (slope * (length - 1) + 512) >> 10
            } else {
                0
            };
            Line {
                is_vertical: view.is_vertical,
                start: from - shift,
                slope,
            }
        };
        let count = 2 * steps as usize + 1;
        let obstacles = |index: usize| {
            let (blocked, hidden) = view.obstacles(line(index))?;
            Some(blocked + hidden)
        };
        let blocked: Vec<Option<usize>> = (0..count).map(obstacles).collect();
        // La que va paralela a los bordes está en el centro de las que pasan.
        let mut index = 0;
        while index < count {
            let run = blocked[index..].iter().take_while(|line| line.is_some());
            let run = index..index + run.count();
            index = run.end + 1;
            let Some(fewest) = blocked[run.clone()].iter().flatten().min() else {
                continue;
            };
            let is_free = |&index: &usize| blocked[index] == Some(*fewest);
            let first = run.clone().find(is_free).unwrap_or(run.start);
            let last = run.clone().rfind(is_free).unwrap_or(run.start);
            let center = usize::midpoint(first, last);
            for index in center.saturating_sub(NEARBY)..=(center + NEARBY).min(count - 1) {
                let line = line(index);
                if let Some(score) = score(view, line)
                    && best.is_none_or(|(top, _)| score > top)
                {
                    best = Some((score, line));
                }
            }
        }
    }
    best
}

/// Lo que se parece una línea a un medianil, de 0 a 100. `None` si no puede serlo.
fn score(view: &View<'_>, line: Line) -> Option<usize> {
    let (blocked, hidden) = view.obstacles(line)?;
    let samples = view.samples();
    let reach = view.grid.share(REACH).max(4);
    let mut walls = [vec![0_usize; reach + 1], vec![0_usize; reach + 1]];
    let mut nearest = [reach; 2];
    let mut rays = 0;
    for along in (0..samples).map(|index| view.sample(index)) {
        let across = view.across(line, along)?;
        if view.is_ink(along, across) || view.is_near_text(along, across) {
            continue;
        }
        rays += 1;
        for (side, wall) in walls.iter_mut().enumerate() {
            if let Some(distance) = view.wall(along, across, side, reach) {
                wall[distance] += 1;
                nearest[side] = nearest[side].min(distance);
            }
        }
    }
    if rays == 0 {
        return None;
    }
    // Un borde algo torcido respecto a la línea ocupa varias distancias seguidas.
    let common = |wall: &[usize]| {
        let shares = wall.windows(3).map(|near| near.iter().sum::<usize>());
        let (distance, count) = shares.enumerate().fold((0, 0), |best, (distance, count)| {
            if count > best.1 {
                (distance, count)
            } else {
                best
            }
        });
        (distance + 1, 100 * count / rays)
    };
    let [above, below] = walls.each_ref().map(|wall| common(wall));
    let has_two = above.1.min(below.1) >= TWO_WALLS && above.0 + below.0 > MIN_WIDTH;
    let open_width = view.grid.share(MIN_OPEN_WIDTH).max(MIN_WIDTH);
    let has_one = !view.is_single
        && above.1.max(below.1) >= ONE_WALL
        && blocked + hidden == 0
        && nearest[0] + nearest[1] > open_width;
    let is_gutter = if has_two {
        view.is_open(line, [Some(above.0), Some(below.0)])
    } else {
        let wall = |wall: (usize, usize)| (wall.1 >= ONE_WALL).then_some(wall.0);
        has_one && view.is_open(line, [wall(above), wall(below)])
    };
    if !is_gutter || view.is_hatch(line) {
        return None;
    }
    // Con un solo borde, menos que cualquiera con dos.
    Some(if has_two {
        above.1.min(below.1) * (samples - blocked) / samples
    } else {
        TWO_WALLS / 2
    })
}

/// Reparte el dibujo a los dos lados de la línea. `None` si una parte es demasiado
/// pequeña para ser una viñeta.
fn cut(grid: &Grid, region: &Region, line: Line) -> Option<[Region; 2]> {
    let width = region.area.width();
    let part = |is_first: bool| {
        let mut ink = region.ink.clone();
        // Lo que se aleja de la línea el dibujo más cercano y el más lejano.
        let mut span: Option<(u64, u64)> = None;
        for (index, ink) in ink.iter_mut().enumerate().filter(|(_, ink)| **ink) {
            let (x, y) = (index % width, index / width);
            let (along, across) = if line.is_vertical { (y, x) } else { (x, y) };
            let offset = across as i64 - line.at(along);
            *ink = (offset < 0) == is_first;
            if *ink {
                let offset = offset.unsigned_abs();
                let (near, far) = span.unwrap_or((offset, offset));
                span = Some((near.min(offset), far.max(offset)));
            }
        }
        // La línea inclinada de un marco tiene una caja grande, pero no grosor.
        let (near, far) = span?;
        let is_thick = far - near >= grid.share(MIN_SIDE) as u64;
        let part = Region {
            area: region.area,
            ink,
        };
        part.trimmed()
            .filter(|part| is_thick && part.is_large(grid))
    };
    Some([part(true)?, part(false)?])
}
