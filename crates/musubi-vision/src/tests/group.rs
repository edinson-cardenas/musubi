//! Cuándo unos globos unidos son un grupo, con recuadros de medidas exactas.

use musubi_domain::asset::MaskQuality::{Provisional, Usable};
use musubi_domain::geometry::{PixelPoint, PixelSize, Rect};
use musubi_domain::image::{ImageView, PixelFormat};
use musubi_domain::stages::vision::{BubbleSegmentInput, BubbleSegmenter, MaskProposal};

use super::bubble::{input, rect};
use crate::ClassicBubbleSegmenter;
use crate::bubble::MAX_BUBBLE_AREA;

/// Esquina, anchura y altura.
type Block = [u32; 4];

const LINE: u32 = 3;
const PAPER: u8 = 250;
const DRAWING: u8 = 120;

fn contains([left, top, width, height]: Block, (x, y): (u32, u32)) -> bool {
    (left..left + width).contains(&x) && (top..top + height).contains(&y)
}

/// Un bloque con `margin` píxeles más por cada lado.
fn around([x, y, width, height]: Block, margin: u32) -> Block {
    [
        x - margin,
        y - margin,
        width + 2 * margin,
        height + 2 * margin,
    ]
}

/// Página en gris o en color.
struct Page {
    size: (u32, u32),
    format: PixelFormat,
    data: Vec<u8>,
}

impl Page {
    /// Recuadros de papel con su línea, abiertos entre sí donde se tocan. Lo demás es
    /// dibujo.
    fn new(size: (u32, u32), format: PixelFormat, rooms: &[Block]) -> Self {
        let pixels = (size.0 * size.1) as usize;
        let mut page = Self {
            size,
            format,
            data: vec![DRAWING; pixels * format.channels()],
        };
        for &room in rooms {
            page.paint(around(room, LINE), 0);
        }
        for &room in rooms {
            page.paint(room, PAPER);
        }
        page
    }

    fn gray(size: (u32, u32), rooms: &[Block]) -> Self {
        Self::new(size, PixelFormat::Gray8, rooms)
    }

    /// En color, la línea solo se aparta del papel en el azul.
    fn paint(&mut self, [x, y, width, height]: Block, level: u8) {
        let channels = self.format.channels();
        let color = [
            if level == 0 { PAPER } else { level },
            level / 2 + 100,
            level,
        ];
        let color = if channels == 1 { &[level][..] } else { &color };
        for y in y..y + height {
            let start = (y * self.size.0 + x) as usize * channels;
            let row = &mut self.data[start..start + width as usize * channels];
            for pixel in row.chunks_exact_mut(channels) {
                pixel.copy_from_slice(color);
            }
        }
    }

    fn found(&self, text: Block, container: Option<Block>, others: &[Block]) -> MaskProposal {
        let found = self.search(text, container, others);
        found.expect("hay máscara")
    }

    fn search(
        &self,
        text: Block,
        container: Option<Block>,
        others: &[Block],
    ) -> Option<MaskProposal> {
        let size = PixelSize::new(self.size.0, self.size.1).unwrap();
        let image = ImageView::new(size, self.format, &self.data).unwrap();
        let sides = |block: Block| block.map(|side| side as f32);
        let others: Vec<Rect> = others.iter().map(|&other| rect(sides(other))).collect();
        let input = BubbleSegmentInput {
            other_text_boxes: &others,
            ..input(image, sides(text), container.map(sides))
        };
        ClassicBubbleSegmenter.segment(&input).unwrap()
    }
}

/// Los píxeles de la página en la máscara.
fn pixels(page: &Page, found: &MaskProposal) -> Vec<(u32, u32)> {
    let all = (0..page.size.0 * page.size.1).map(|i| (i % page.size.0, i / page.size.0));
    all.filter(|&(x, y)| found.mask.is_set_at_page(PixelPoint { x, y }))
        .collect()
}

/// Dos recuadros y un paso de la mitad de su altura. El segundo no cabe en la ventana
/// del primero.
const ROOMS: [Block; 3] = [[40, 40, 200, 200], [250, 40, 200, 200], [240, 90, 10, 100]];
const SIZE: (u32, u32) = (700, 300);
const TEXTS: [Block; 2] = [[100, 100, 80, 80], [310, 100, 80, 80]];
/// Caja del primero, y la de los dos.
const OWN: Block = [37, 37, 206, 206];
const BOTH: Block = [37, 37, 416, 206];

/// Un recuadro que se sale de su caja, para que sin grupo sea dudoso.
const SHORT: Block = [37, 37, 180, 206];

/// Sin caja de globo no hay grupo, aunque los dos recuadros se vean enteros.
#[test]
fn a_group_needs_the_box_of_the_balloon() {
    let rooms = [
        [200, 100, 70, 110],
        [280, 100, 70, 110],
        // El 45 % de la anchura de un recuadro.
        [270, 140, 10, 31],
    ];
    let texts = [[205, 110, 60, 90], [285, 110, 60, 90]];
    let page = Page::gray((550, 310), &rooms);
    for index in [0, 1] {
        let (text, other) = (texts[index], texts[1 - index]);
        let found = page.search(text, None, &[other]);
        let found = found.map(|found| found.quality);
        assert_ne!(found, Some(Usable), "texto {index}");
        let container = Some(around(rooms[index], LINE));
        let found = page.found(text, container, &[other]);
        assert_eq!(found.quality, Usable, "texto {index}");
    }
}

/// Solo la primera búsqueda mide la textura del papel.
#[test]
fn a_group_on_rough_paper_is_never_usable() {
    let grain = |x: u32, y: u32| (205 + (11 * x + 7 * y + (x ^ y)) % 40) as u8;
    let mut page = Page::gray(SIZE, &ROOMS);
    for container in [OWN, BOTH] {
        let found = page.found(TEXTS[0], Some(container), &TEXTS[1..]);
        assert_eq!(found.quality, Usable, "liso, {container:?}");
    }
    for (i, level) in page.data.iter_mut().enumerate() {
        if *level == PAPER {
            *level = grain(i as u32 % SIZE.0, i as u32 / SIZE.0);
        }
    }
    for container in [OWN, BOTH] {
        let found = page.search(TEXTS[0], Some(container), &TEXTS[1..]);
        let found = found.map(|found| found.quality);
        assert_ne!(found, Some(Usable), "desigual, {container:?}");
    }
}

/// Un grupo tiene hasta dieciséis textos más. Cuentan los que tienen media caja en él, sea
/// cual sea el color de sus esquinas, y se vea o no entero en la primera ventana.
#[test]
fn the_texts_of_a_group_are_counted_the_same_in_both_windows() {
    // El primero, en el centro del recuadro: ahí está la cima de su relieve.
    let text = |i: u32| {
        let place = (i + 12) % 20;
        [262 + place % 5 * 36, 50 + place / 5 * 40, 28, 30]
    };
    // Sobre la línea de abajo: dentro, una tercera parte.
    let crossing = |i: u32| [256 + i * 32, 230, 28, 30];
    let others = |held: u32, crossed: u32| -> Vec<Block> {
        let crossed = (0..crossed).map(crossing);
        (0..held).map(text).chain(crossed).collect()
    };
    let plain = Page::gray(SIZE, &ROOMS);
    let mut marked = Page::gray(SIZE, &ROOMS);
    for [x, y, width, height] in others(17, 0) {
        let (right, bottom) = (x + width - 4, y + height - 4);
        let center = (x + width / 2 - 2, y + height / 2 - 2);
        for (x, y) in [(x, y), (right, y), (x, bottom), (right, bottom), center] {
            marked.paint([x, y, 4, 4], 0);
        }
    }
    for (name, page) in [("papel", &plain), ("tinta", &marked)] {
        for (held, crossed, quality) in [
            (1, 0, Usable),
            (16, 0, Usable),
            (17, 0, Provisional),
            (16, 6, Usable),
        ] {
            for container in [OWN, BOTH] {
                let found = page.found(TEXTS[0], Some(container), &others(held, crossed));
                let name = format!("{held} y {crossed} sobre {name}, {container:?}");
                assert_eq!(found.quality, quality, "{name}");
            }
        }
    }
}

/// Un recuadro con una casilla vacía unida por un paso casi tan ancho como él, que entra
/// en parte en la ventana. Solo es un grupo si hay otro texto de verdad.
#[test]
fn the_same_text_twice_is_not_a_group() {
    let wide = [ROOMS[0], ROOMS[1], [240, 70, 10, 140]];
    let apart = Page::gray(SIZE, &wide);
    let alone = Page::gray(SIZE, &ROOMS[..1]);
    let [x, y, width, height] = TEXTS[0];
    for (name, other, quality) in [
        ("el mismo", TEXTS[0], Provisional),
        ("contenido", [x + 20, y + 20, 30, 30], Provisional),
        ("que lo contiene", [x - 30, y - 30, 140, 140], Provisional),
        ("fuera de los globos", [100, 260, 40, 30], Provisional),
        // Comparten el 60 % y el 40 % del menor.
        ("solapado", [x + 32, y, width, height], Provisional),
        ("casi aparte", [x + 48, y, width, height], Usable),
        ("menor y solapado", [x + 64, y, 40, 40], Usable),
        ("menor y más solapado", [x + 56, y, 40, 40], Provisional),
    ] {
        let found = apart.found(TEXTS[0], Some(OWN), &[other]);
        assert_eq!(found.quality, quality, "{name}, con casilla");
        let found = alone.found(TEXTS[0], Some(SHORT), &[other]);
        assert_eq!(found.quality, quality, "{name}, en un solo recuadro");
    }
    let found = apart.found(TEXTS[0], Some(OWN), &TEXTS[1..]);
    assert_eq!(found.quality, Usable, "con texto en la casilla");
}

/// A cada lado de los límites del dibujo (5 %) y del texto que queda dentro (50 %).
#[test]
fn the_limits_of_a_group_decide() {
    let area: u32 = ROOMS.iter().map(|room| room[2] * room[3]).sum();
    for (per_mille, quality) in [(45, Usable), (55, Provisional)] {
        // El dibujo se compara con el papel que queda.
        let drawn = area * per_mille / (1000 + per_mille);
        let mut page = Page::gray(SIZE, &ROOMS);
        page.paint([270, 190, drawn / 40, 40], DRAWING);
        for container in [OWN, BOTH] {
            let found = page.found(TEXTS[0], Some(container), &TEXTS[1..]);
            let name = format!("dibujo de {per_mille} por mil, {container:?}");
            assert_eq!(found.quality, quality, "{name}");
        }
    }
    let page = Page::gray(SIZE, &ROOMS);
    for (width, quality) in [(275, Provisional), (183, Usable)] {
        // Desde el centro del segundo. Dentro tiene 110 columnas.
        let other = [340, 120, width, 40];
        for container in [OWN, BOTH] {
            let found = page.found(TEXTS[0], Some(container), &[other]);
            let name = format!("110 columnas de {width}, {container:?}");
            assert_eq!(found.quality, quality, "{name}");
        }
    }
}

/// Las dos ventanas juntas no pasan del área máxima, aunque el grupo quepa en la zona.
#[test]
fn both_windows_share_the_largest_area() {
    let size = (3900, 4102);
    let text = [70, 70, 80, 80];
    let (container, own_side) = ([6, 6, 206, 206], 246);
    for (height, quality) in [(4074, Usable), (4075, Provisional)] {
        let rooms = [[9, 9, 200, 200], [219, 9, 3671, height], [209, 59, 10, 100]];
        // Con ocho píxeles de margen por cada lado.
        let group = (3890 - 9 + 16) * (u64::from(height) + 16);
        assert!(group < MAX_BUBBLE_AREA);
        let fits = group + own_side * own_side <= MAX_BUBBLE_AREA;
        assert_eq!(fits, quality == Usable);
        let page = Page::gray(size, &rooms);
        let found = page.found(text, Some(container), &[[300, 70, 80, 80]]);
        assert_eq!(found.quality, quality, "altura {height}");
    }
}

/// La máscara no depende de dónde esté el grupo en la página ni de cuánto mida esta.
#[test]
fn a_group_far_from_the_corner_has_the_same_mask() {
    let others = &TEXTS[1..];
    let expected = Page::gray(SIZE, &ROOMS).found(TEXTS[0], Some(OWN), others);
    assert_eq!(expected.quality, Usable);
    let size = (4500, 4500);
    assert!(u64::from(size.0 * size.1) > MAX_BUBBLE_AREA);
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        for (x, y) in [(2301, 2305), (3990, 4190)] {
            let moved = |[left, top, width, height]: Block| [left + x, top + y, width, height];
            let page = Page::new(size, format, &ROOMS.map(moved));
            let found = page.found(moved(TEXTS[0]), Some(moved(OWN)), &[moved(TEXTS[1])]);
            let name = format!("{format:?} en {x}, {y}");
            assert_eq!(found.quality, Usable, "{name}");
            assert_eq!(found.mask.bits(), expected.mask.bits(), "{name}");
            let [left, top, width, height] = super::text_mask::extent(&expected);
            let expected = [left + x, top + y, width, height];
            assert_eq!(super::text_mask::extent(&found), expected, "{name}");
        }
    }
}

/// Alcance decidido por el usuario el 2027-01-01. En un grupo, por la línea rota de uno de
/// los globos puede entrar el papel de una casilla cerrada y vacía: la máscara es apta,
/// no pasa de la caja y nunca tiene dibujo ni línea.
#[test]
fn a_broken_balloon_in_a_group_can_take_white_paper_from_a_cell() {
    // Una casilla encima del primero, y el hueco en la línea entre los dos.
    let moved = |[x, y, width, height]: Block| [x, y + 100, width, height];
    let cell = [60, 60, 160, 77];
    let gap = [70, 137, 140, 3];
    let mut rooms = ROOMS.map(moved).to_vec();
    rooms.extend([cell, gap]);
    let page = Page::gray((500, 400), &rooms);
    // La caja, doce píxeles más alta que el globo.
    let container = [37, 128, 206, 215];
    let found = page.found(moved(TEXTS[0]), Some(container), &[moved(TEXTS[1])]);
    assert_eq!(found.quality, Usable);
    let found = pixels(&page, &found);
    for &point in &found {
        let is_paper = rooms.iter().any(|&room| contains(room, point));
        assert!(is_paper && contains(container, point), "{point:?}");
    }
    let leaked = found.iter().filter(|&&point| contains(cell, point)).count();
    assert!((1..=160 * 9).contains(&leaked), "{leaked}");
    // Sin otro texto, es una duda.
    let found = page.found(moved(TEXTS[0]), Some(container), &[]);
    assert_eq!(found.quality, Provisional);
}
