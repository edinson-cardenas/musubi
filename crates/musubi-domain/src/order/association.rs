//! Viñeta a la que pertenece una región según la geometría (§6.4).
//!
//! Los umbrales son provisionales y se calibran en S3.6 con el corpus anotado.

use crate::geometry::Rect;

/// Parte de la región que debe quedar dentro de una viñeta para que decida lo
/// que contiene y no la distancia.
const PANEL_MAJORITY: f64 = 0.5;

/// Parte de una caja que debe quedar dentro de otra para darla por contenida.
/// Se aplica a una región en una viñeta y a una viñeta en otra.
const PANEL_CONTAINED: f64 = 0.9;

/// Una viñeta anidada gana a la que la contiene si llega a esta parte de lo
/// que contiene aquella de la región.
const PANEL_NESTED_SHARE: f64 = 0.9;

/// Cuántas veces lo que contiene otra viñeta debe contener la elegida, si no
/// contiene la región entera. Si no llega, la región está repartida.
const PANEL_CLEAR_RATIO: f64 = 2.0;

/// Distancia máxima a la viñeta más cercana, en lados mayores de la región.
const PANEL_REACH: f64 = 0.5;

/// Cuánto más lejos debe estar la segunda viñeta, en lados mayores de la
/// región.
const PANEL_REACH_MARGIN: f64 = 0.25;

/// Bordes en `f64`, para que el resultado no dependa del redondeo de
/// `x + width`.
#[derive(Clone, Copy)]
struct Edges {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Edges {
    fn new(rect: Rect) -> Self {
        let (left, top) = (f64::from(rect.x()), f64::from(rect.y()));
        Self {
            left,
            top,
            right: left + f64::from(rect.width()),
            bottom: top + f64::from(rect.height()),
        }
    }

    fn intersection(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    fn area(self) -> f64 {
        (self.right - self.left).max(0.0) * (self.bottom - self.top).max(0.0)
    }

    fn distance(self, other: Self) -> f64 {
        let x = (other.left - self.right).max(self.left - other.right);
        let y = (other.top - self.bottom).max(self.top - other.bottom);
        x.max(0.0).hypot(y.max(0.0))
    }
}

/// Si la menor de dos viñetas está dentro de la otra, y no solo superpuesta.
fn are_nested(a: Edges, b: Edges) -> bool {
    a.intersection(b).area() >= a.area().min(b.area()) * PANEL_CONTAINED
}

/// Viñeta de una región, o `None` si no hay una clara.
///
/// 1. Si alguna contiene al menos la mitad de la región, la que más contiene.
///    Si dentro de esa hay otra que la contiene casi igual de bien, la menor.
///    Frente a cada viñeta que solo se superpone o está aparte, la elegida
///    debe ser la única que contiene la región entera o casi, o contener el
///    doble que ella. Si no, ninguna.
/// 2. Si no, la más cercana, solo si está a una distancia razonable y la
///    segunda está claramente más lejos. Una que toca la región está a
///    distancia cero.
///
/// No depende del orden de `panels`. El coste es lineal en su número.
pub fn associate_panel<Id: Copy + Ord>(region: Rect, panels: &[(Id, Rect)]) -> Option<Id> {
    let region_edges = Edges::new(region);
    let inside = |panel: Rect| region_edges.intersection(Edges::new(panel)).area();
    let smallest = |(a_id, a): &(Id, Rect), (b_id, b): &(Id, Rect)| {
        a.area()
            .total_cmp(&b.area())
            .then_with(|| inside(*b).total_cmp(&inside(*a)))
            .then_with(|| a_id.cmp(b_id))
    };
    let area = region_edges.area();
    let (_, outer) = panels.iter().min_by(|a, b| {
        inside(b.1)
            .total_cmp(&inside(a.1))
            .then_with(|| smallest(a, b))
    })?;
    let best = inside(*outer);
    if area > 0.0 && best >= area * PANEL_MAJORITY {
        let outer = Edges::new(*outer);
        let (id, chosen) = panels
            .iter()
            .filter(|(_, panel)| {
                inside(*panel) >= best * PANEL_NESTED_SHARE && are_nested(outer, Edges::new(*panel))
            })
            .min_by(|a, b| smallest(a, b))?;
        let own = inside(*chosen);
        let contained = area * PANEL_CONTAINED;
        let is_clear = panels.iter().all(|(other_id, panel)| {
            let other = inside(*panel);
            other_id == id
                || own >= other * PANEL_CLEAR_RATIO
                || (own >= contained && other < contained)
                || are_nested(Edges::new(*chosen), Edges::new(*panel))
        });
        return is_clear.then_some(*id);
    }

    let side = f64::from(region.width().max(region.height()));
    let mut nearest: Option<(f64, Id)> = None;
    let mut second = f64::INFINITY;
    for (id, panel) in panels {
        let distance = region_edges.distance(Edges::new(*panel));
        match nearest {
            Some((best, _)) if distance >= best => second = second.min(distance),
            _ => {
                second = nearest.map_or(second, |(best, _)| best);
                nearest = Some((distance, *id));
            }
        }
    }
    nearest
        .filter(|(distance, _)| {
            *distance <= side * PANEL_REACH && second - distance >= side * PANEL_REACH_MARGIN
        })
        .map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect([x, y, width, height]: [f32; 4]) -> Rect {
        Rect::new(x, y, width, height).unwrap()
    }

    fn associate(region: [f32; 4], panels: &[(char, [f32; 4])]) -> Option<char> {
        let mut panels: Vec<(char, Rect)> = panels
            .iter()
            .map(|(id, edges)| (*id, rect(*edges)))
            .collect();
        let found = associate_panel(rect(region), &panels);
        panels.reverse();
        assert_eq!(associate_panel(rect(region), &panels), found);
        found
    }

    const PAIR: [(char, [f32; 4]); 2] = [
        ('l', [0.0, 0.0, 490.0, 700.0]),
        ('r', [510.0, 0.0, 490.0, 700.0]),
    ];

    #[test]
    fn the_panel_with_most_of_the_region_wins_only_if_it_is_clear() {
        assert_eq!(associate([600.0, 100.0, 100.0, 100.0], &PAIR), Some('r'));
        // 130 de 200 píxeles en la derecha y 50 en la izquierda.
        assert_eq!(associate([440.0, 100.0, 200.0, 100.0], &PAIR), Some('r'));
        // 110 frente a 70: repartida.
        assert_eq!(associate([420.0, 100.0, 200.0, 100.0], &PAIR), None);
        assert_eq!(associate([400.0, 100.0, 200.0, 100.0], &PAIR), None);
        assert_eq!(associate([600.0, 100.0, 100.0, 100.0], &[]), None);
    }

    #[test]
    fn a_nested_panel_wins_if_it_contains_the_region() {
        let nested = [
            ('o', [0.0, 0.0, 1000.0, 1000.0]),
            ('i', [600.0, 100.0, 300.0, 300.0]),
        ];
        assert_eq!(associate([650.0, 150.0, 100.0, 100.0], &nested), Some('i'));
        // Asoma un 5 % de la interior; la mitad ya es de la exterior.
        assert_eq!(associate([595.0, 150.0, 100.0, 100.0], &nested), Some('i'));
        assert_eq!(associate([550.0, 150.0, 100.0, 100.0], &nested), Some('o'));
        assert_eq!(associate([100.0, 600.0, 100.0, 100.0], &nested), Some('o'));
    }

    #[test]
    fn overlapping_panels_share_a_region_unless_only_one_contains_it() {
        // Se solapan 81 píxeles, como las cajas de un medianil inclinado. La
        // izquierda es la menor.
        let slanted = [
            ('l', [0.0, 0.0, 481.0, 700.0]),
            ('r', [400.0, 0.0, 600.0, 700.0]),
        ];
        // Entera en una y un 70 % en la otra.
        assert_eq!(associate([411.0, 100.0, 100.0, 100.0], &slanted), Some('r'));
        assert_eq!(associate([370.0, 100.0, 100.0, 100.0], &slanted), Some('l'));
        // Un 94 % en la derecha y un 87 % en la izquierda, que es la menor.
        assert_eq!(associate([394.0, 100.0, 100.0, 100.0], &slanted), Some('r'));
        // Las dos la contienen, o un 70 % cada una.
        assert_eq!(associate([410.0, 100.0, 60.0, 100.0], &slanted), None);
        assert_eq!(associate([340.0, 100.0, 200.0, 100.0], &slanted), None);

        // 83 % en la mayor y 75 % en la menor.
        let shared = [
            ('b', [0.0, 0.0, 483.0, 700.0]),
            ('s', [425.0, 0.0, 400.0, 700.0]),
        ];
        assert_eq!(associate([400.0, 100.0, 100.0, 100.0], &shared), None);
        // Al revés, con la menor por delante.
        let shared = [
            ('b', [417.0, 0.0, 500.0, 700.0]),
            ('s', [100.0, 0.0, 375.0, 700.0]),
        ];
        assert_eq!(associate([400.0, 100.0, 100.0, 100.0], &shared), None);
    }

    #[test]
    fn a_nested_panel_does_not_hide_an_overlapping_one() {
        let boxes = [
            ('o', [0.0, 0.0, 600.0, 700.0]),
            ('i', [300.0, 100.0, 250.0, 300.0]),
            ('n', [400.0, 0.0, 600.0, 700.0]),
        ];
        // Entera en la interior, en la exterior y en la vecina superpuesta.
        assert_eq!(associate([430.0, 200.0, 100.0, 100.0], &boxes), None);
        assert_eq!(associate([330.0, 200.0, 100.0, 100.0], &boxes), Some('i'));
        assert_eq!(associate([700.0, 200.0, 100.0, 100.0], &boxes), Some('n'));
    }

    #[test]
    fn a_region_outside_every_panel_takes_the_nearest_only_if_unambiguous() {
        let single = [('p', [0.0, 200.0, 490.0, 500.0])];
        // Lado mayor de 100: llega hasta 50 píxeles.
        assert_eq!(associate([100.0, 60.0, 100.0, 90.0], &single), Some('p'));
        assert_eq!(associate([100.0, 59.0, 100.0, 90.0], &single), None);
        // Sale de su viñeta más de la mitad, sin otra cerca.
        assert_eq!(associate([100.0, 130.0, 100.0, 100.0], &single), Some('p'));
        // En un medianil, a 5 de una y a 15 de la otra.
        let gutter = [
            ('l', [0.0, 0.0, 440.0, 700.0]),
            ('r', [560.0, 0.0, 440.0, 700.0]),
        ];
        assert_eq!(associate([455.0, 100.0, 100.0, 100.0], &gutter), None);
        // A 20 y a 45 píxeles: justo el margen de 25.
        let wide = [
            ('l', [0.0, 0.0, 435.0, 700.0]),
            ('r', [600.0, 0.0, 400.0, 700.0]),
        ];
        assert_eq!(associate([480.0, 100.0, 100.0, 100.0], &wide), Some('r'));
        assert_eq!(associate([479.0, 100.0, 100.0, 100.0], &wide), None);
    }

    #[test]
    fn extreme_boxes_do_not_panic() {
        let max = f32::MAX;
        let tiny = f32::from_bits(1);
        let boxes = [
            [0.0, 0.0, max, max],
            [-max, -max, max, max],
            [1e30, 1e30, 1.0, 1.0],
            [0.0, 0.0, tiny, tiny],
            [0.0, 0.0, tiny, max],
        ];
        let panels: Vec<(usize, Rect)> = boxes.into_iter().map(rect).enumerate().collect();
        for region in boxes {
            let _ = associate_panel(rect(region), &panels);
        }
    }
}
