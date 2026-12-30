//! Trazos del dibujo que entran en la caja: el contorno del globo o una línea de
//! viñeta.
//!
//! El detector da cajas holgadas, y sus esquinas cortan el contorno del globo. Un
//! trazo así separa el texto de una o más esquinas de la caja. Se quita solo si se
//! cumple todo esto:
//!
//! - **Separa.** Sin las piezas que tocan el borde, el texto queda en una sola
//!   zona. Cada tramo del borde que no es de esa zona empieza y acaba en el mismo
//!   trazo y contiene una esquina.
//! - **La caja es holgada** donde entra el trazo: el texto no llega cerca de ese
//!   lado. Si la caja corta una letra, las de al lado quedan junto al borde.
//! - **Es solo un trazo.** No se curva hacia el texto y no tiene nada pegado. Una
//!   mancha que solo tapa la esquina se acepta si hay otro trazo.
//! - **No es de una letra.** El texto mide al menos dos letras y no son solo puntos
//!   («…»), que no dicen cuánto mide una. Si el trazo pasa de
//!   lado a lado o rodea el texto, es más largo que una raya («ー», «一») o que el
//!   marco de una letra («国», «同»), y al otro lado no hay nada más.
//!
//! Si algo que toca el borde no cumple, no se quita nada y la máscara es dudosa.

use crate::raster::components::{Component, Pieces};
use crate::raster::flood::{border, flood, neighbors};

/// Letras que mide el texto, como poco. La letra es la pieza más grande: una letra
/// de varias piezas mide menos de dos.
const MIN_TEXT: usize = 2;
/// Letras que mide un trazo que pasa de lado a lado o rodea el texto. Una raya
/// larga ocupa dos.
const MIN_CROSSING: usize = 3;
/// El texto se separa de un lado holgado una letra entre este número.
const LOOSE_MARGIN: usize = 4;
/// La tinta suelta al otro lado de un trazo no pasa de la del texto entre este
/// número.
const MAX_BEYOND: usize = 8;
/// Contornos cerrados que se buscan, uno dentro de otro.
const MAX_RINGS: usize = 3;

pub(super) enum Outline {
    /// Toda la tinta es del texto.
    Absent,
    /// Hay un trazo del dibujo o una letra cortada y no se distingue.
    Unclear,
    /// Píxeles de la zona del texto, que no incluye los trazos.
    Found(Vec<bool>),
}

/// Busca los trazos del dibujo en la tinta de una caja de `size`.
pub(super) fn find_outline(pieces: &Pieces, size: (usize, usize)) -> Outline {
    let (width, height) = size;
    let components = &pieces.components;
    let touches: Vec<bool> = components
        .iter()
        .map(|piece| {
            piece.left() == 0
                || piece.top() == 0
                || piece.right() == width
                || piece.bottom() == height
        })
        .collect();

    let Frames { rings, is_open } = frames(components, &touches);
    if !rings.is_empty() {
        let mut strokes = touches.clone();
        for ring in rings {
            strokes[ring] = true;
        }
        let zone = Zone::new(pieces, &strokes, size);
        if zone.is_enclosed() {
            return zone.outline();
        }
    }
    if is_open {
        return Outline::Unclear;
    }
    if !touches.contains(&true) {
        return Outline::Absent;
    }
    Zone::new(pieces, &touches, size).outline()
}

/// Contornos que caben enteros en la caja.
struct Frames {
    /// Piezas con casi todas las demás en su rectángulo, de fuera hacia dentro.
    rings: Vec<usize>,
    /// Hay una que rodea la mayor parte y es mucho más grande que una letra. Si no
    /// la encierra, porque tiene un hueco o la cruza una letra, no se puede quitar.
    is_open: bool,
}

fn frames(components: &[Component], touches: &[bool]) -> Frames {
    let mut found = Frames {
        rings: Vec::new(),
        is_open: false,
    };
    let mut others: Vec<usize> = (0..components.len())
        .filter(|&index| !touches[index])
        .collect();
    while found.rings.len() < MAX_RINGS {
        let area = |&index: &usize| components[index].width() * components[index].height();
        let Some(largest) = others.iter().copied().max_by_key(area) else {
            break;
        };
        others.retain(|&index| index != largest);
        let ring = &components[largest];
        let (mut inside, mut outside, mut letter) = (0, 0, 0);
        for piece in others.iter().map(|&index| &components[index]) {
            let is_inside = piece.left() > ring.left()
                && piece.top() > ring.top()
                && piece.right() < ring.right()
                && piece.bottom() < ring.bottom();
            *(if is_inside { &mut inside } else { &mut outside }) += piece.area();
            letter = letter.max(piece.extent());
        }
        found.is_open |= inside > outside && ring.extent() >= MIN_CROSSING * letter;
        if inside == 0 || outside * MAX_BEYOND > inside {
            break;
        }
        found.rings.push(largest);
    }
    found
}

/// Píxeles que se alcanzan desde el texto sin cruzar un posible trazo.
struct Zone<'a> {
    pieces: &'a Pieces,
    size: (usize, usize),
    /// Pieza de cada píxel, o `NONE` si no es de un posible trazo.
    owner: Vec<u32>,
    inside: Vec<bool>,
    /// Rectángulo y tinta del texto de la zona.
    text: Component,
    /// Lado de su pieza más grande.
    letter: usize,
    /// Alguna de sus piezas no es un punto.
    has_letters: bool,
    /// Tinta de las demás piezas que no son posibles trazos.
    beyond: usize,
}

const NONE: u32 = u32::MAX;

/// Trazo que separa el texto de una parte del borde.
#[derive(Clone, Copy)]
struct Bound {
    stroke: u32,
    /// Lo que ocupa en el borde, o 0 si no lo toca.
    contact: usize,
}

impl<'a> Zone<'a> {
    fn new(pieces: &'a Pieces, strokes: &[bool], size: (usize, usize)) -> Self {
        let width = size.0;
        let mut owner = vec![NONE; width * size.1];
        for (run, &component) in pieces.runs.iter().zip(&pieces.of_run) {
            if strokes[component as usize] {
                owner[run.pixels(width)].fill(component);
            }
        }
        let texts = || {
            let pieces = pieces.components.iter().zip(strokes);
            pieces
                .filter(|&(_, &stroke)| !stroke)
                .map(|(piece, _)| piece)
        };
        let largest = texts().max_by_key(|piece| piece.area());
        let start = largest.map(|piece| piece.first());
        let inside = flood(size, start.into_iter(), |index| owner[index] == NONE);

        let mut text: Option<Component> = None;
        let (mut letter, mut has_letters, mut beyond) = (0, false, 0);
        for piece in texts() {
            if !inside[piece.first()] {
                beyond += piece.area();
                continue;
            }
            letter = letter.max(piece.extent());
            has_letters |= !piece.is_solid();
            match &mut text {
                Some(text) => text.join(piece),
                None => text = Some(piece.clone()),
            }
        }
        Self {
            pieces,
            size,
            owner,
            inside,
            text: text.unwrap_or_default(),
            letter,
            has_letters,
            beyond,
        }
    }

    fn is_enclosed(&self) -> bool {
        !border(self.size).any(|index| self.inside[index])
    }

    fn has_enough_text(&self) -> bool {
        self.has_letters && self.text.extent() >= MIN_TEXT * self.letter
    }

    fn is_crossing(&self, stroke: &Component) -> bool {
        stroke.extent() >= MIN_CROSSING * self.letter
    }

    fn outline(self) -> Outline {
        let bounds = self.bounds();
        if bounds.is_some_and(|bounds| self.are_plain(&bounds)) {
            Outline::Found(self.inside)
        } else {
            Outline::Unclear
        }
    }

    /// Los trazos que limitan la zona, si todos separan el texto de una esquina y
    /// ninguno puede ser de una letra.
    fn bounds(&self) -> Option<Vec<Bound>> {
        let (width, height) = self.size;
        let enough = self.has_enough_text() && self.beyond * MAX_BEYOND <= self.text.area();
        if width < 3 || height < 3 || !enough {
            return None;
        }
        let mut adjacent: Vec<u32> = (0..self.owner.len())
            .filter(|&index| self.owner[index] != NONE)
            .filter(|&index| {
                let mut near = neighbors(index, self.size).into_iter().flatten();
                near.any(|near| self.inside[near])
            })
            .map(|index| self.owner[index])
            .collect();
        adjacent.sort_unstable();
        adjacent.dedup();

        // El borde empieza en la zona, para no partir ningún tramo.
        let mut border: Vec<usize> = border(self.size).collect();
        let first = border.iter().position(|&index| self.inside[index]);
        border.rotate_left(first.unwrap_or(0));
        let mut bounds = Vec::new();
        let mut separates = false;
        for gap in border.chunk_by(|&a, &b| self.inside[a] == self.inside[b]) {
            if self.inside[gap[0]] {
                continue;
            }
            let stroke = if first.is_some() {
                self.gap_stroke(gap)?
            } else {
                // La zona no llega al borde: un solo trazo la rodea.
                *adjacent.first().filter(|_| adjacent.len() == 1)?
            };
            if self.corners(gap) > 1 && !self.crosses(stroke, gap) {
                return None;
            }
            separates |= gap.iter().any(|&index| self.owner[index] != stroke);
            bounds.push(Bound {
                stroke,
                contact: if first.is_some() {
                    let start = self.contact(stroke, gap.iter());
                    start.min(self.contact(stroke, gap.iter().rev()))
                } else {
                    0
                },
            });
        }
        let is_bound = |&stroke: &u32| bounds.iter().any(|bound| bound.stroke == stroke);
        // Una mancha que tapa una esquina no separa nada, y puede ser la punta de una
        // letra. Si hay otro trazo, es del mismo contorno.
        separates |= bounds.len() > 1;
        (separates && adjacent.iter().all(is_bound)).then_some(bounds)
    }

    /// El trazo que separa del texto un tramo del borde.
    fn gap_stroke(&self, gap: &[usize]) -> Option<u32> {
        let (start, end) = (gap[0], gap[gap.len() - 1]);
        let stroke = self.owner[start];
        let loose = self.is_loose(start) && self.is_loose(end);
        let found = stroke == self.owner[end]
            && self.corners(gap) > 0
            && loose
            && !self.bends_inwards(stroke, start, end);
        found.then_some(stroke)
    }

    /// Lo que ocupa el trazo en el borde desde el principio de `gap` hasta una
    /// esquina. Como lo corta de través, no es menos que su anchura.
    fn contact<'b>(&self, stroke: u32, gap: impl Iterator<Item = &'b usize>) -> usize {
        gap.take_while(|&&index| self.owner[index] == stroke && !self.is_corner(index))
            .count()
    }

    fn is_corner(&self, index: usize) -> bool {
        let (width, area) = (self.size.0, self.owner.len());
        [0, width - 1, area - width, area - 1].contains(&index)
    }

    fn corners(&self, gap: &[usize]) -> usize {
        gap.iter().filter(|&&index| self.is_corner(index)).count()
    }

    /// El texto no llega cerca del lado de la caja en el que está `index`.
    fn is_loose(&self, index: usize) -> bool {
        let (width, height) = self.size;
        let (x, y) = (index % width, index / width);
        let text = &self.text;
        [
            (x == 0, text.left()),
            (y == 0, text.top()),
            (x + 1 == width, width - text.right()),
            (y + 1 == height, height - text.bottom()),
        ]
        .iter()
        .all(|&(touches, margin)| !touches || margin * LOOSE_MARGIN >= self.letter)
    }

    /// El trazo pasa hacia el texto la recta que une sus extremos. El contorno de
    /// un globo se curva hacia fuera; una letra cortada, como «つ», puede hacerlo
    /// hacia dentro.
    fn bends_inwards(&self, stroke: u32, start: usize, end: usize) -> bool {
        let width = self.size.0;
        let point = |index: usize| ((index % width) as i64, (index / width) as i64);
        let ((ax, ay), (bx, by)) = (point(start), point(end));
        let (dx, dy) = (bx - ax, by - ay);
        let square = dx * dx + dy * dy;
        // Un octavo de la distancia entre los extremos, y un píxel. Un cuarto de
        // círculo se aparta un quinto.
        let limit = square / 8 + square.isqrt();
        let runs = self.pieces.runs.iter().zip(&self.pieces.of_run);
        runs.filter(|&(_, &component)| component == stroke)
            .flat_map(|(run, _)| [(run.start, run.y), (run.end - 1, run.y)])
            .any(|(x, y)| dx * (i64::from(y) - ay) - dy * (i64::from(x) - ax) > limit)
    }

    /// `stroke` pasa de lado a lado o rodea el texto. Al otro lado solo hay trazos
    /// como él.
    fn crosses(&self, stroke: u32, gap: &[usize]) -> bool {
        let contacts = gap.iter().map(|&index| self.owner[index]).enumerate();
        let mut contacts: Vec<(u32, usize)> = contacts
            .filter(|&(_, owner)| owner != NONE)
            .map(|(position, owner)| (owner, position))
            .collect();
        contacts.sort_unstable();
        self.beyond == 0
            && self.is_crossing(&self.pieces.components[stroke as usize])
            && contacts.chunk_by(|a, b| a.0 == b.0).all(|contacts| {
                let (first, last) = (contacts[0].1, contacts[contacts.len() - 1].1);
                self.corners(&gap[first..=last]) > 0
            })
    }

    /// Ningún trazo tiene una letra o una mancha pegada: sus píxeles están todos
    /// cerca del otro lado.
    fn are_plain(&self, bounds: &[Bound]) -> bool {
        let (width, height) = self.size;
        let is_bound = |index: usize| bounds.iter().any(|bound| bound.stroke == self.owner[index]);
        // El otro lado llega al borde: un hueco cerrado es de una letra.
        let is_open = |index: usize| !self.inside[index] && !is_bound(index);
        let across = flood(self.size, border(self.size), is_open);
        // Distancia al otro lado, contando diagonales. Fuera de la caja sigue lo que
        // haya en el borde.
        let mut distance: Vec<u32> = across
            .iter()
            .map(|&far| if far { 0 } else { NONE })
            .collect();
        let shorten = |distance: &mut [u32], x: usize, y: usize, near: [(isize, isize); 4]| {
            let nearest = near.map(|(dx, dy)| {
                let (near_x, near_y) = (x.checked_add_signed(dx), y.checked_add_signed(dy));
                let near_x = near_x.filter(|&x| x < width);
                let near_y = near_y.filter(|&y| y < height);
                if let (Some(x), Some(y)) = (near_x, near_y) {
                    return distance[y * width + x];
                }
                let border = near_y.unwrap_or(y) * width + near_x.unwrap_or(x);
                if self.inside[border] { NONE } else { 0 }
            });
            let nearest = nearest.into_iter().fold(NONE - 1, u32::min);
            let current = &mut distance[y * width + x];
            *current = (*current).min(nearest + 1);
        };
        for y in 0..height {
            for x in 0..width {
                shorten(&mut distance, x, y, [(-1, 0), (-1, -1), (0, -1), (1, -1)]);
            }
        }
        for y in (0..height).rev() {
            for x in (0..width).rev() {
                shorten(&mut distance, x, y, [(1, 0), (1, 1), (0, 1), (-1, 1)]);
            }
        }
        bounds.iter().all(|&Bound { stroke, contact }| {
            let of_stroke = self.owner.iter().zip(&distance);
            let of_stroke = of_stroke.filter(|&(&owner, _)| owner == stroke);
            // Reserva lo justo: puede ser casi toda la caja.
            let area = self.pieces.components[stroke as usize].area();
            let mut distances = Vec::with_capacity(area);
            distances.extend(of_stroke.map(|(_, &distance)| distance));
            let middle = distances.len() / 2;
            let (_, &mut median, further) = distances.select_nth_unstable(middle);
            // La mediana es la mitad de la anchura. Es menor si el borde recorta el
            // trazo a lo largo; entonces la anchura la da el contacto.
            let contact = contact.min(self.letter / 2) as u32;
            let limit = (2 * median).max(contact.min(3 * median));
            further.iter().all(|&distance| distance <= limit)
        })
    }
}
