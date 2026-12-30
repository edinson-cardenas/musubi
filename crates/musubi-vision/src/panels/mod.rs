//! Viñetas con visión clásica (§6.4).
//!
//! La página se reduce a celdas de unos pocos píxeles, así que el tiempo y la memoria
//! apenas dependen de su resolución. El resultado tiene esa precisión.
//!
//! 1. **Papel.** El nivel claro más alto con un peso apreciable. Lo demás es dibujo.
//! 2. **Componentes.** Cada parte unida del dibujo con lados rectos y largos es una
//!    viñeta o varias unidas (véase [`frame`]).
//! 3. **Medianiles.** Una componente se corta por la banda libre que la cruza con un borde
//!    recto a cada lado, aunque la interrumpa un globo o una figura (véase [`gutter`]).
//! 4. **Medianiles negros.** Dentro de una zona rodeada de negro se repite todo con la
//!    tinta y el papel cambiados. Solo vale si las viñetas la cubren casi entera.
//! 5. **Sin marco.** El dibujo suelto que queda es una viñeta si es grande y compacto.
//!
//! 6. **Dibujo repetido.** Los ladrillos o las ventanas que los cortes separaron se unen en
//!    una viñeta (véase [`repeated`]).
//!
//! Ante la duda hay menos viñetas: lo que no se separa con seguridad queda en una. No se
//! buscan viñetas dentro de otra: apenas se distinguen de un cuadro o una ventana.
//!
//! **Confianza.** Orientativa y sin calibrar; se mide en S3.6. Solo distingue la forma
//! de encontrar la viñeta.

mod frame;
mod grid;
mod gutter;
mod repeated;

use musubi_domain::IOU_THRESHOLD;
use musubi_domain::geometry::{PixelSize, Rect, RegionGeometry};
use musubi_domain::stages::vision::{
    InvalidVisionInput, PanelCandidate, PanelDetector, PanelInput, VisionError,
};
use musubi_domain::tracked::Confidence;

use crate::detector::{MAX_PAGE_SIDE, check_format};
use crate::raster::area::{self, Area};
use crate::raster::components::{Component, Pieces};
use crate::raster::flood::{border, flood};
use crate::raster::window::closed;
use grid::Grid;

/// Versión del algoritmo, con todas sus constantes. Sube si cambia alguna viñeta.
pub const PANELS_VERSION: &str = "1";

/// Lado corto mínimo de una página con viñetas, en celdas.
const MIN_PAGE_SIDE: usize = 32;
/// Lado mínimo de una viñeta, en milésimas del lado corto de la página, y área mínima, en
/// milésimas de la página.
const MIN_SIDE: usize = 60;
const MIN_AREA: usize = 10;
/// Contorno recto que tiene como poco una viñeta con marco, en porcentaje.
const MIN_STRAIGHTNESS: usize = 65;
/// Parte de una componente que cae en la caja de una viñeta para ser suya, en porcentaje.
const MIN_INSIDE: usize = 80;
/// Componentes que se comprueban en cada zona, de mayor a menor.
const MAX_CANDIDATES: usize = 64;
/// Rayas sueltas tan largas como una viñeta que la hacen una de ellas, y distancia entre sus
/// extremos, en milésimas del lado corto.
const MIN_STROKES: usize = 3;
const STROKE_END: usize = 10;
/// Parte de una viñeta que pueden ocupar los textos, en porcentaje. Un globo o un recuadro
/// suelto se llenan más. Desde un tamaño, en milésimas de la página, ya no lo son.
const MAX_TEXT: usize = 40;
const LARGE: usize = 80;
/// Cortes seguidos de una zona.
const MAX_DEPTH: usize = 16;
/// Veces que se pueden mirar, en total, las celdas de la página: cada zona cuenta una vez,
/// aunque se recorra una por cada componente y cada corte que se prueba. Una página normal
/// no llega a 10.
const MAX_WORK: usize = 40;

/// Dibujo sin marco: separación que se une, lado mínimo de una pieza y área mínima, en
/// milésimas; parte de la caja que ocupan las piezas y la mayor, en porcentaje.
const LOOSE_GAP: usize = 8;
const LOOSE_PIECE: usize = 30;
const LOOSE_AREA: usize = 40;
const LOOSE_FILL: usize = 40;
const LOOSE_LARGEST: usize = 35;

/// Medianiles negros: parte del contorno de la zona que es negra o borde de la página y
/// parte de la zona que cubren las viñetas, en porcentaje.
const BLACK_BORDER: usize = 60;
const BLACK_COVER: usize = 55;
/// Contorno negro desde el que se busca así antes que con medianiles blancos, en porcentaje.
const BLACK_PAGE: usize = 40;
/// Contorno negro que admite una sola viñeta en la zona, en porcentaje.
const BLACK_FRAME: usize = 90;
/// Parte de la página, en milésimas, que tiene dibujo si no está en negro.
const BLACK_BLANK: usize = 5;

/// Confianza según cómo se encontró la viñeta.
const FRAMED: f32 = 0.9;
const BLACK: f32 = 0.7;
const LOOSE: f32 = 0.4;

/// Segmentador de viñetas sin modelo ni estado.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClassicPanelDetector;

impl PanelDetector for ClassicPanelDetector {
    fn panels(&self, input: &PanelInput<'_>) -> Result<Vec<PanelCandidate>, VisionError> {
        check_format(&input.image)?;
        let page = input.image.size();
        if page.width().max(page.height()) > MAX_PAGE_SIDE {
            return Err(VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge));
        }
        let Some(grid) = Grid::new(&input.image, input.text_boxes) else {
            return Ok(Vec::new());
        };
        if grid.short_side() < MIN_PAGE_SIDE {
            return Ok(Vec::new());
        }
        let found = find(&grid);
        Ok(candidates(found, &grid, page))
    }
}

/// Parte del dibujo de la página.
#[derive(Clone)]
struct Region {
    /// En celdas de la página.
    area: Area,
    /// Una por celda de `area`.
    ink: Vec<bool>,
}

impl Region {
    /// Lo que cae en `area`, que está dentro de la de esta.
    fn part(&self, area: Area) -> Self {
        let local = Area {
            left: area.left - self.area.left,
            top: area.top - self.area.top,
            right: area.right - self.area.left,
            bottom: area.bottom - self.area.top,
        };
        let rows = local.rows(self.area.width());
        Self {
            area,
            ink: rows.flat_map(|row| &self.ink[row]).copied().collect(),
        }
    }

    /// Sin los lados vacíos. `None` si no tiene nada.
    fn trimmed(&self) -> Option<Self> {
        let (left, top) = (self.area.left, self.area.top);
        let bounds = area::bounds(&self.ink, (self.area.width(), self.area.height()))?;
        Some(self.part(Area {
            left: left + bounds.left,
            top: top + bounds.top,
            right: left + bounds.right,
            bottom: top + bounds.bottom,
        }))
    }

    /// Tiene el tamaño de una viñeta.
    fn is_large(&self, grid: &Grid) -> bool {
        is_large(grid, self.area.width(), self.area.height())
    }
}

fn is_large(grid: &Grid, width: usize, height: usize) -> bool {
    width.min(height) >= grid.share(MIN_SIDE).max(4)
        && 1000 * width * height >= MIN_AREA * grid.ink.len()
}

struct Panel {
    area: Area,
    confidence: f32,
}

fn find(grid: &Grid) -> Vec<Panel> {
    let page = Area {
        left: 0,
        top: 0,
        right: grid.size.0,
        bottom: grid.size.1,
    };
    // En una página de márgenes negros, el papel solo está dentro de las viñetas.
    let zone = Zone::new(grid, page);
    if zone.dark >= BLACK_PAGE
        && let Some(panels) = zone.panels(grid)
    {
        return panels;
    }
    let whole = Region {
        area: page,
        ink: grid.ink.clone(),
    };
    let mut panels = Vec::new();
    for panel in Search::run(grid, &whole, FRAMED) {
        match Zone::new(grid, panel.area).panels(grid) {
            Some(inside) => panels.extend(inside),
            None => panels.push(panel),
        }
    }
    panels
}

/// Búsqueda en una zona, que se parte en otras más pequeñas.
struct Search<'a> {
    grid: &'a Grid,
    /// La de las viñetas con marco.
    confidence: f32,
    /// Celdas que se pueden mirar todavía. Sin ellas no se corta más.
    budget: usize,
    found: Vec<Panel>,
}

impl<'a> Search<'a> {
    fn run(grid: &'a Grid, region: &Region, confidence: f32) -> Vec<Panel> {
        let mut search = Self {
            grid,
            confidence,
            budget: MAX_WORK * region.area.area(),
            found: Vec::new(),
        };
        search.solve(region, 0);
        repeated::merged(grid, search.found)
    }

    fn solve(&mut self, region: &Region, depth: usize) {
        let grid = self.grid;
        let Some(region) = region.trimmed().filter(|region| region.is_large(grid)) else {
            return;
        };
        let can_split = depth < MAX_DEPTH && self.budget >= region.area.area();
        self.budget = self.budget.saturating_sub(region.area.area());
        let (framed, rest) = framed_parts(grid, &region);
        let is_whole = matches!(&framed[..], [only] if only.area == region.area);
        if can_split && !framed.is_empty() && !is_whole {
            for part in framed.iter().chain([&rest]) {
                self.solve(part, depth + 1);
            }
        } else if can_split && let Some(parts) = gutter::split(grid, &region, is_whole) {
            for part in &parts {
                self.solve(part, depth + 1);
            }
        } else if framed.is_empty() {
            self.found.extend(loose(grid, &region));
        } else {
            self.found.push(Panel {
                area: frame::without_overhangs(grid, &region).area,
                confidence: self.confidence,
            });
        }
    }
}

/// Las componentes con forma de viñeta, cada una con lo que hay en su caja, y el resto.
fn framed_parts(grid: &Grid, region: &Region) -> (Vec<Region>, Region) {
    let width = region.area.width();
    let pieces = Pieces::new(&region.ink, width);
    let part = |is_included: &dyn Fn(usize) -> bool| {
        let mut ink = vec![false; region.ink.len()];
        for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
            if is_included(component as usize) {
                ink[run.pixels(width)].fill(true);
            }
        }
        Region {
            area: region.area,
            ink,
        }
    };

    let mut candidates: Vec<usize> = (0..pieces.components.len())
        .filter(|&index| {
            let piece = &pieces.components[index];
            is_large(grid, piece.width(), piece.height())
        })
        .collect();
    let size = |index: usize| pieces.components[index].width() * pieces.components[index].height();
    candidates.sort_by_key(|&index| (std::cmp::Reverse(size(index)), index));
    candidates.truncate(MAX_CANDIDATES);
    let mut framed: Vec<usize> = Vec::new();
    for index in candidates {
        let piece = &pieces.components[index];
        let is_inside = |&other: &usize| is_inside(piece, &pieces.components[other]);
        if framed.iter().any(is_inside) {
            continue;
        }
        let Some(alone) = part(&|component| component == index).trimmed() else {
            continue;
        };
        if frame::straightness(grid, &alone) >= MIN_STRAIGHTNESS && !is_text(grid, alone.area) {
            framed.push(index);
        }
    }
    // Unas rayas sueltas de su misma longitud no la rodean: es otra de ellas, unida por una
    // figura.
    let is_hatch = |index: usize| {
        let piece = &pieces.components[index];
        let is_near = |a: usize, b: usize| a.abs_diff(b) <= grid.share(STROKE_END);
        let is_stroke = |&(other, stroke): &(usize, &Component)| {
            !framed.contains(&other)
                && (is_near(piece.left(), stroke.left()) && is_near(piece.right(), stroke.right())
                    || is_near(piece.top(), stroke.top())
                        && is_near(piece.bottom(), stroke.bottom()))
        };
        let strokes = pieces.components.iter().enumerate().filter(is_stroke);
        strokes.count() >= MIN_STROKES
    };
    let hatch: Vec<usize> = framed
        .iter()
        .copied()
        .filter(|&index| is_hatch(index))
        .collect();
    framed.retain(|index| !hatch.contains(index));
    // De la menor a la mayor: lo que cabe en dos es de la más ajustada.
    let owners: Vec<Option<usize>> = (0..pieces.components.len())
        .map(|index| {
            let position = framed.iter().position(|&frame| frame == index);
            position.or_else(|| {
                let piece = &pieces.components[index];
                framed
                    .iter()
                    .rposition(|&frame| is_inside(piece, &pieces.components[frame]))
            })
        })
        .collect();
    let parts = (0..framed.len()).map(|frame| part(&|component| owners[component] == Some(frame)));
    let parts = parts.filter_map(|part| part.trimmed()).collect();
    (parts, part(&|component| owners[component].is_none()))
}

/// La mayor parte de la caja de `piece` está en la de `other`.
fn is_inside(piece: &Component, other: &Component) -> bool {
    let side = |start: usize, end: usize, from: usize, to: usize| {
        end.min(to).saturating_sub(start.max(from))
    };
    let width = side(piece.left(), piece.right(), other.left(), other.right());
    let height = side(piece.top(), piece.bottom(), other.top(), other.bottom());
    100 * width * height >= MIN_INSIDE * piece.width() * piece.height()
}

/// Un texto con su globo o su recuadro, no una viñeta.
fn is_text(grid: &Grid, area: Area) -> bool {
    1000 * area.area() < LARGE * grid.ink.len() && is_filled_with_text(grid, area)
}

fn is_filled_with_text(grid: &Grid, area: Area) -> bool {
    100 * area.count(&grid.text, grid.size.0) > MAX_TEXT * area.area()
}

/// Una viñeta con todo el dibujo de la zona, si es grande y compacto.
fn loose(grid: &Grid, region: &Region) -> Option<Panel> {
    let (width, height) = (region.area.width(), region.area.height());
    // Une los puntos de una trama y los trazos de una figura.
    let radius = (grid.share(LOOSE_GAP) / 2).max(1);
    let ink = closed(&region.ink, (width, height), radius);
    let mut whole: Option<Component> = None;
    let (mut total, mut largest) = (0, 0);
    for piece in &Pieces::new(&ink, width).components {
        let area = Area {
            left: region.area.left + piece.left(),
            top: region.area.top + piece.top(),
            right: region.area.left + piece.right(),
            bottom: region.area.top + piece.bottom(),
        };
        let is_piece = piece.width().min(piece.height()) >= grid.share(LOOSE_PIECE)
            && 2 * area.count(&grid.near_text, grid.size.0) < area.area();
        if !is_piece {
            continue;
        }
        total += area.area();
        largest = largest.max(area.area());
        match &mut whole {
            Some(whole) => whole.join(piece),
            None => whole = Some(piece.clone()),
        }
    }
    let whole = whole?;
    let area = Area {
        left: region.area.left + whole.left(),
        top: region.area.top + whole.top(),
        right: region.area.left + whole.right(),
        bottom: region.area.top + whole.bottom(),
    };
    let is_panel = is_large(grid, area.width(), area.height())
        && 1000 * area.area() >= LOOSE_AREA * grid.ink.len()
        && 100 * total >= LOOSE_FILL * area.area()
        && 100 * largest >= LOOSE_LARGEST * area.area();
    is_panel.then_some(Panel {
        area,
        confidence: LOOSE,
    })
}

/// Zona en la que se buscan medianiles negros.
struct Zone {
    area: Area,
    is_page: bool,
    /// Celdas que no son de un medianil negro ni del papel de alrededor.
    light: Vec<bool>,
    /// Parte del contorno que es negra y parte que, además, es borde de la página, en
    /// porcentaje.
    dark: usize,
    closed: usize,
}

impl Zone {
    fn new(grid: &Grid, area: Area) -> Self {
        let (width, height) = (area.width(), area.height());
        let part = |cells: &[bool]| -> Vec<bool> {
            let rows = area.rows(grid.size.0);
            rows.flat_map(|row| &cells[row]).copied().collect()
        };
        let (ink, black) = (part(&grid.ink), part(&grid.black));
        let is_page = area.area() == grid.ink.len();
        // El papel de alrededor no es de ninguna viñeta. En el borde de la página puede
        // serlo.
        let edge = border((width, height)).take(if is_page { 0 } else { usize::MAX });
        let outside = flood((width, height), edge, |index| !ink[index]);
        let cells = outside.iter().zip(&black);
        let light = cells.map(|(&outside, &black)| !outside && !black).collect();

        let (mut dark, mut closed) = (0, 0);
        let depth = (grid.short_side() / 100).max(3);
        let sides = [
            (height, width, area.left == 0, false, false),
            (height, width, area.right == grid.size.0, false, true),
            (width, height, area.top == 0, true, false),
            (width, height, area.bottom == grid.size.1, true, true),
        ];
        for (along, across, is_edge, is_row, is_end) in sides {
            for position in 0..along {
                let is_dark = (0..depth.min(across)).any(|depth| {
                    let depth = if is_end { across - 1 - depth } else { depth };
                    let (x, y) = if is_row {
                        (position, depth)
                    } else {
                        (depth, position)
                    };
                    black[y * width + x]
                });
                dark += usize::from(is_dark);
                closed += usize::from(is_dark || is_edge);
            }
        }
        let total = 2 * (width + height);
        Self {
            area,
            is_page,
            light,
            dark: 100 * dark / total,
            closed: 100 * closed / total,
        }
    }

    /// Las viñetas que separan medianiles negros, ninguna si la página está en negro, o
    /// `None` si no los hay.
    fn panels(self, grid: &Grid) -> Option<Vec<Panel>> {
        // Un marco grueso no basta: fuera de la página entera, el negro la rodea.
        let border = if self.is_page { self.closed } else { self.dark };
        if border < BLACK_BORDER {
            return None;
        }
        let is_framed = self.dark >= BLACK_FRAME;
        let area = self.area;
        let count = self.light.iter().filter(|&&light| light).count();
        if is_framed && self.is_page && 1000 * count < BLACK_BLANK * area.area() {
            return Some(Vec::new());
        }
        let region = Region {
            area,
            ink: self.light,
        };
        let mut found = Search::run(grid, &region, BLACK);
        found.retain(|panel| panel.confidence == BLACK);
        let covered: usize = found.iter().map(|panel| panel.area.area()).sum();
        let is_enough = match found.len() {
            0 => false,
            // Lo de dentro de un marco grueso ya es una viñeta.
            1 => self.is_page && is_framed && 100 * covered >= BLACK_COVER / 2 * area.area(),
            _ => 100 * covered >= BLACK_COVER * area.area(),
        };
        is_enough.then_some(found)
    }
}

/// Cajas en píxeles, sin las que se confunden con otra más segura.
fn candidates(mut found: Vec<Panel>, grid: &Grid, page: PixelSize) -> Vec<PanelCandidate> {
    found.sort_by(|a, b| {
        let position = |area: Area| [area.top, area.left, area.bottom, area.right];
        let by_confidence = b.confidence.total_cmp(&a.confidence);
        by_confidence
            .then_with(|| b.area.area().cmp(&a.area.area()))
            .then_with(|| position(a.area).cmp(&position(b.area)))
    });
    let bbox = |area: Area| {
        let side = |start: usize, end: usize, limit: u32| {
            let end = (end * grid.step).min(limit as usize);
            let start = start * grid.step;
            (start as f32, (end - start) as f32)
        };
        let (x, width) = side(area.left, area.right, page.width());
        let (y, height) = side(area.top, area.bottom, page.height());
        Rect::new(x, y, width, height).ok()
    };
    let mut kept: Vec<(Rect, f32)> = Vec::new();
    for panel in found {
        let Some(rect) = bbox(panel.area) else {
            continue;
        };
        let is_repeated = kept.iter().any(|&(other, _)| {
            let shared = rect.intersection_area(other);
            // Un dibujo suelto entre viñetas no es otra.
            let is_covered = 100.0 * shared >= MIN_INSIDE as f64 * rect.area()
                || (panel.confidence == LOOSE && 10.0 * shared >= rect.area());
            is_covered || rect.iou(other) >= IOU_THRESHOLD
        });
        if !is_repeated {
            kept.push((rect, panel.confidence));
        }
    }
    // Un marco dentro de un dibujo sin marco es parte de él.
    let all = kept.clone();
    kept.retain(|&(rect, _)| {
        let is_part = |&(other, _): &(Rect, f32)| {
            other.area() > rect.area()
                && 100.0 * rect.intersection_area(other) >= MIN_INSIDE as f64 * rect.area()
        };
        !all.iter().any(is_part)
    });
    kept.sort_by(|(a, _), (b, _)| {
        let position = |rect: &Rect| [rect.y(), rect.x(), rect.height(), rect.width()];
        let sides = position(a).into_iter().zip(position(b));
        sides
            .map(|(a, b)| a.total_cmp(&b))
            .find(|order| order.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    kept.into_iter()
        .map(|(rect, confidence)| PanelCandidate {
            geometry: RegionGeometry::from_bbox(rect),
            confidence: Confidence::new(confidence).ok(),
        })
        .collect()
}
