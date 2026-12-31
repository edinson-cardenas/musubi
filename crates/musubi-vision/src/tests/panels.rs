//! Viñetas sobre páginas dibujadas con sus cajas de referencia (§6.4, §4.4).
//!
//! Son muestras sintéticas: comprueban cada situación y no dicen qué calidad tiene el
//! algoritmo en páginas reales, que mide S3.6.

use musubi_domain::IOU_THRESHOLD;
use musubi_domain::geometry::{PixelSize, Rect};
use musubi_domain::id::{PageId, RawUlid};
use musubi_domain::image::{ImageView, PixelFormat};
use musubi_domain::stages::vision::{
    InvalidVisionInput, PanelCandidate, PanelDetector, PanelInput, VisionError,
};
use sha2::{Digest, Sha256};

use super::bubble::rect;
use crate::detector::MAX_PAGE_SIDE;
use crate::{ClassicPanelDetector, PANELS_VERSION};

const SIZE: (usize, usize) = (440, 620);
/// Izquierda, arriba, derecha y abajo, con el final excluido.
type Sides = [usize; 4];

/// Página gris en construcción, con niveles enteros.
#[derive(Clone)]
struct Page {
    size: (usize, usize),
    levels: Vec<u8>,
    texts: Vec<[f32; 4]>,
}

impl Page {
    fn new(level: u8) -> Self {
        Self::sized(SIZE, level)
    }

    fn sized(size: (usize, usize), level: u8) -> Self {
        Self {
            size,
            levels: vec![level; size.0 * size.1],
            texts: Vec::new(),
        }
    }

    /// Cambia los píxeles en los que `level` da un valor.
    fn paint(mut self, level: impl Fn(usize, usize) -> Option<u8>) -> Self {
        for (index, pixel) in self.levels.iter_mut().enumerate() {
            if let Some(level) = level(index % self.size.0, index / self.size.0) {
                *pixel = level;
            }
        }
        self
    }

    fn fill(self, sides: Sides, level: impl Fn(usize, usize) -> u8) -> Self {
        self.paint(|x, y| is_inside(sides, x, y).then(|| level(x, y)))
    }

    /// Viñeta con una línea de 2 píxeles y un dibujo sencillo sobre papel.
    fn framed(self, sides: Sides) -> Self {
        let inside = shrunk(sides, 2);
        self.fill(sides, |_, _| 0)
            .fill(inside, |_, _| 255)
            .figure(inside)
    }

    /// Figura gris con contorno en la mitad de abajo.
    fn figure(self, [left, top, right, bottom]: Sides) -> Self {
        let (width, height) = (right - left, bottom - top);
        let center = (left + width / 3, top + 2 * height / 3);
        self.disc(center, width.min(height) / 5, 150, 0)
    }

    fn disc(self, center: (usize, usize), radius: usize, fill: u8, line: u8) -> Self {
        self.paint(|x, y| {
            let square = x.abs_diff(center.0).pow(2) + y.abs_diff(center.1).pow(2);
            if square <= radius.saturating_sub(2).pow(2) {
                Some(fill)
            } else {
                (square <= radius.pow(2)).then_some(line)
            }
        })
    }

    /// Globo redondo con su texto y la caja de este.
    fn balloon(mut self, center: (usize, usize), radius: usize) -> Self {
        let half = radius * 6 / 10;
        let text = [
            center.0 - half,
            center.1 - half,
            center.0 + half,
            center.1 + half,
        ];
        self.texts.push(bbox(text));
        self.disc(center, radius, 255, 0).letters(text)
    }

    fn letters(self, sides: Sides) -> Self {
        self.paint(|x, y| {
            let is_ink = (x - sides[0].min(x)) % 11 < 7 && (y - sides[1].min(y)) % 5 < 2;
            (is_inside(sides, x, y) && is_ink).then_some(0)
        })
    }

    /// Suma a cada píxel un ruido que se repite siempre igual.
    fn noisy(self, amount: u32) -> Self {
        let levels = self.levels.clone();
        let width = self.size.0;
        self.paint(|x, y| {
            let index = (y * width + x) as u32;
            let noise = index.wrapping_mul(2_654_435_761).rotate_left(13) % (2 * amount + 1);
            let level = u32::from(levels[y * width + x]) + noise;
            Some(level.saturating_sub(amount).min(255) as u8)
        })
    }

    fn panels(&self) -> Vec<PanelCandidate> {
        let page = PixelSize::new(self.size.0 as u32, self.size.1 as u32).unwrap();
        let image = ImageView::new(page, PixelFormat::Gray8, &self.levels).unwrap();
        let texts: Vec<Rect> = self.texts.iter().copied().map(rect).collect();
        find(image, &texts)
    }

    fn boxes(&self) -> Vec<Rect> {
        let panels = self.panels();
        panels.iter().map(|panel| panel.geometry.bbox()).collect()
    }

    /// Cada viñeta esperada tiene la suya y no sobra ninguna.
    #[track_caller]
    fn check(&self, name: &str, expected: &[Sides]) {
        let found = self.boxes();
        assert_eq!(found.len(), expected.len(), "{name}: {found:?}");
        for &sides in expected {
            let best = found.iter().map(|other| other.iou(rect(bbox(sides))));
            let best = best.fold(0.0, f64::max);
            assert!(best >= 0.93, "{name}: {sides:?} con {best:.3} en {found:?}");
        }
    }
}

fn is_inside([left, top, right, bottom]: Sides, x: usize, y: usize) -> bool {
    (left..right).contains(&x) && (top..bottom).contains(&y)
}

fn shrunk([left, top, right, bottom]: Sides, by: usize) -> Sides {
    [left + by, top + by, right - by, bottom - by]
}

fn bbox([left, top, right, bottom]: Sides) -> [f32; 4] {
    [left, top, right - left, bottom - top].map(|side| side as f32)
}

fn find(image: ImageView<'_>, text_boxes: &[Rect]) -> Vec<PanelCandidate> {
    let input = PanelInput {
        page_id: PageId::from_raw(RawUlid::from_u128(1)),
        image,
        text_boxes,
    };
    let found = ClassicPanelDetector.panels(&input).unwrap();
    assert_valid(image.size(), &found);
    found
}

/// Lo que promete el contrato con cualquier página.
#[track_caller]
fn assert_valid(page: PixelSize, found: &[PanelCandidate]) {
    let boxes: Vec<Rect> = found.iter().map(|panel| panel.geometry.bbox()).collect();
    for (index, bbox) in boxes.iter().enumerate() {
        assert!(bbox.x() >= 0.0 && bbox.y() >= 0.0);
        assert!(bbox.right() <= page.width() as f32 && bbox.bottom() <= page.height() as f32);
        for other in &boxes[index + 1..] {
            assert!(bbox.iou(*other) < IOU_THRESHOLD, "{bbox:?} y {other:?}");
        }
    }
}

const GRID: [Sides; 4] = [
    [30, 30, 210, 300],
    [225, 30, 410, 300],
    [30, 315, 210, 590],
    [225, 315, 410, 590],
];

fn grid() -> Page {
    GRID.into_iter().fold(Page::new(255), Page::framed)
}

fn drawn(name: &str, expected: &[Sides]) -> Page {
    let page = expected.iter().copied().fold(Page::new(255), Page::framed);
    page.check(name, expected);
    page
}

#[test]
fn regular_and_uneven_layouts() {
    drawn("rejilla", &GRID);
    drawn(
        "filas de una, tres y dos",
        &[
            [30, 30, 410, 200],
            [30, 214, 145, 400],
            [159, 214, 280, 400],
            [294, 214, 410, 400],
            [30, 414, 240, 590],
            [254, 414, 410, 590],
        ],
    );
    drawn(
        "alta junto a dos",
        &[
            [30, 30, 200, 590],
            [214, 30, 410, 300],
            [214, 314, 410, 590],
        ],
    );
    // Ningún medianil cruza la página de lado a lado.
    drawn(
        "en espiral",
        &[
            [30, 30, 270, 200],
            [284, 30, 410, 420],
            [30, 214, 150, 590],
            [164, 434, 410, 590],
            [164, 214, 270, 420],
        ],
    );
    drawn("una sola", &[[30, 30, 410, 590]]);
    // El grosor de la línea es parte de la viñeta.
    let whole = [30, 30, 410, 590];
    let thick = Page::new(255).fill(whole, |_, _| 0);
    let thick = thick.fill(shrunk(whole, 9), |_, _| 255).figure(whole);
    assert_eq!(thick.boxes(), [rect(bbox(whole))]);
}

/// Cuatro viñetas con el corte vertical y el horizontal inclinados.
fn sloped(shift: usize, fill: impl Fn(usize, usize) -> u8) -> (Page, Vec<Sides>) {
    let across = move |y: usize| 200 + shift * y / 600;
    let down = move |x: usize| 280 + shift * x / 440;
    let page = Page::new(255).paint(|x, y| {
        if !is_inside([30, 30, 410, 590], x, y) {
            return None;
        }
        let (dx, dy) = (x.abs_diff(across(y)), y.abs_diff(down(x)));
        let is_edge = !is_inside([33, 33, 407, 587], x, y);
        if dx < 7 || dy < 7 {
            None
        } else if dx < 10 || dy < 10 || is_edge {
            Some(0)
        } else {
            Some(fill(x, y))
        }
    });
    let (left, right) = (|y| across(y) - 6, |y| across(y) + 7);
    let (above, below) = (|x| down(x) - 6, |x| down(x) + 7);
    let expected = vec![
        [30, 30, left(down(200)), above(200 + shift / 2)],
        [right(30), 30, 410, above(410)],
        [30, below(30), left(590), 590],
        [right(below(220)), below(220), 410, 590],
    ];
    (page, expected)
}

#[test]
fn sloped_gutters() {
    for shift in [0, 20, 60] {
        let (page, expected) = sloped(shift, |_, _| 255);
        page.check(&format!("corte inclinado {shift}"), &expected);
        // El globo está a mitad del corte vertical de arriba.
        let page = page.balloon((200 + shift / 4, 150), 45);
        page.check(&format!("con un globo, {shift}"), &expected);
    }
}

#[test]
fn black_gutters() {
    let page = |line: Option<u8>| {
        GRID.into_iter().fold(Page::new(12), |page, sides| {
            let page = page.fill(sides, |x, y| 110 + ((x + 2 * y) % 90) as u8);
            match line {
                Some(line) => page
                    .fill(sides, |_, _| line)
                    .fill(shrunk(sides, 3), |_, _| 40)
                    .figure(sides),
                None => page.figure(sides),
            }
        })
    };
    page(None).check("negro sin línea", &GRID);
    page(Some(255)).check("noche con línea blanca", &GRID);
    // El negro solo entre las viñetas y a su alrededor, con margen blanco.
    let block = [16, 16, 424, 604];
    let framed = Page::new(255).fill(block, |_, _| 0);
    let inner = GRID.into_iter().fold(framed, |page, sides| {
        page.fill(sides, |_, _| 255).figure(sides)
    });
    inner.check("bloque negro", &GRID);
    // A sangre, el papel de las viñetas llega al borde de la página.
    let bled = [
        [0, 30, 210, 300],
        [225, 30, 440, 300],
        [0, 315, 210, 590],
        [225, 315, 440, 590],
    ];
    let page = bled.into_iter().fold(Page::new(0), |page, sides| {
        page.fill(sides, |_, _| 255).figure(sides)
    });
    page.check("negro a sangre", &bled);
    // Una ocupa todo un lado de la página.
    let bled = [[0, 0, 210, 620], GRID[1], GRID[3]];
    let page = bled.into_iter().fold(Page::new(0), |page, sides| {
        page.fill(sides, |_, _| 255).figure(sides)
    });
    page.check("negro con un lado a sangre", &bled);
}

#[test]
fn panels_that_bleed_off_the_page() {
    // Sin línea en el borde de la página, que es donde se cortan.
    let cells = [
        [0, 0, 210, 300],
        [225, 0, 440, 300],
        [0, 315, 210, 620],
        [225, 315, 440, 620],
    ];
    let page = Page::new(255).paint(|x, y| {
        let is_line = |x: usize, y: usize| {
            (207..210).contains(&x)
                || (225..228).contains(&x)
                || (297..300).contains(&y)
                || (315..318).contains(&y)
        };
        let is_gutter = (210..225).contains(&x) || (300..315).contains(&y);
        (is_line(x, y) && !is_gutter).then_some(0)
    });
    let page = cells.into_iter().fold(page, Page::figure);
    page.check("sangre", &cells);

    // A celdas de dos píxeles, la última de cada lado está incompleta.
    let (width, height) = (3 * SIZE.0 + 1, 3 * SIZE.1 + 1);
    let large = Page::sized((width, height), 0).paint(|x, y| {
        let (x, y) = ((x / 3).min(SIZE.0 - 1), (y / 3).min(SIZE.1 - 1));
        Some(page.levels[y * SIZE.0 + x])
    });
    let cells = cells.map(|[left, top, right, bottom]| {
        let end =
            |side: usize, last: usize, size: usize| if side == last { size } else { 3 * side };
        [
            3 * left,
            3 * top,
            end(right, SIZE.0, width),
            end(bottom, SIZE.1, height),
        ]
    });
    large.check("sangre en una página impar", &cells);
    let found = large.boxes();
    let last = |end: fn(&Rect) -> f64| found.iter().map(end).fold(0.0, f64::max);
    assert_eq!(last(|bbox| f64::from(bbox.right())), width as f64);
    assert_eq!(last(|bbox| f64::from(bbox.bottom())), height as f64);
}

#[test]
fn a_panel_without_a_frame_or_open_to_the_page() {
    let framed = &GRID[1..];
    let page = framed.iter().copied().fold(Page::new(255), Page::framed);
    // Una figura grande en el sitio de la primera, sin marco.
    let open = [40, 85, 200, 245];
    let figure = page.clone().disc((120, 165), 80, 180, 0);
    figure.check("sin marco", &[&[open], framed].concat());
    let confidence = |page: &Page, sides: Sides| {
        let near = |panel: &PanelCandidate| panel.geometry.bbox().iou(rect(bbox(sides))) > 0.9;
        let found = page.panels().into_iter().find(near).unwrap();
        found.confidence.unwrap().value()
    };
    assert!(confidence(&figure, open) < confidence(&figure, GRID[1]));

    // Con el lado de fuera sin línea.
    let open = GRID[0];
    let sides = page.framed(open).fill([30, 33, 33, 297], |_, _| 255);
    sides.check("abierta", &GRID);
}

#[test]
fn balloons_that_cross_a_gutter() {
    let name = "globo sobre el medianil";
    grid().balloon((217, 160), 50).check(name, &GRID);
    let name = "globo entre filas";
    grid().balloon((120, 307), 45).check(name, &GRID);
    // Une las cuatro y sigue habiendo dos medianiles con los dos extremos libres.
    grid().balloon((217, 307), 50).check("en el cruce", &GRID);
    // Sin la caja del texto solo estorba el contorno del globo.
    let mut unseen = grid().balloon((217, 160), 50);
    unseen.texts.clear();
    unseen.check("globo sin detectar", &GRID);
    // Uno que sale del marco no lo agranda.
    grid().balloon((380, 150), 45).check("saliente", &GRID);
    let name = "saliente por abajo";
    grid().balloon((120, 570), 45).check(name, &GRID);
}

/// Un globo puede tapar un extremo del medianil. Si no se sabe que es un globo, o si tapa los
/// dos, no se distingue de un hueco del dibujo.
#[test]
fn a_covered_gutter_joins_the_panels() {
    let mut page = grid().balloon((217, 45), 40);
    page.check("un extremo tapado", &GRID);
    let joined = [[30, 30, 410, 300], GRID[2], GRID[3]];
    let both = page.clone().balloon((217, 285), 30);
    both.check("los dos tapados", &joined);
    page.texts.clear();
    page.check("globo sin detectar", &joined);
}

#[test]
fn overlapping_panels_and_frames_inside_a_panel() {
    // La segunda tapa una esquina de la primera, con su medianil.
    let (large, small) = ([30, 30, 330, 420], [230, 330, 410, 590]);
    let page = Page::new(255).framed(large);
    let page = page.fill([218, 318, 422, 602], |_, _| 255).framed(small);
    page.check("superpuestas", &[large, small]);

    let outer = [30, 30, 410, 590];
    let inner = [80, 80, 230, 260];
    let gray = Page::new(255)
        .framed(outer)
        .fill(shrunk(outer, 3), |_, _| 170);
    let page = gray.clone().fill([72, 72, 238, 268], |_, _| 255);
    // Con medianil propio o sin él, puede ser un cuadro del dibujo. Con texto, un recuadro.
    page.framed(inner).check("anidada", &[outer]);
    gray.clone().framed(inner).check("cuadro", &[outer]);
    let window = Page::new(255).framed(outer).framed(inner);
    window.check("ventana en una pared blanca", &[outer]);
    let mut page = gray.fill([72, 72, 238, 268], |_, _| 255);
    page = page.framed(inner).fill(shrunk(inner, 3), |_, _| 255);
    page = page.letters(shrunk(inner, 20));
    page.texts.push(bbox(shrunk(inner, 20)));
    page.check("recuadro", &[outer]);
}

#[test]
fn a_page_with_one_image_is_one_panel() {
    let whole = [0, 0, SIZE.0, SIZE.1];
    let art = Page::new(255).paint(|x, y| Some(70 + ((x * x / 900 + y * 7 / 5) % 130) as u8));
    art.check("ilustración", &[whole]);
    let night = Page::new(20).paint(|x, y| (x % 60 < 4 && y % 50 < 4).then_some(240));
    assert!(night.boxes().len() <= 1);
}

#[test]
fn a_blank_page_has_no_panels() {
    for level in [0, 30, 100, 170, 230, 255] {
        Page::new(level).check("lisa", &[]);
        Page::new(level).noisy(8).check("con ruido", &[]);
    }
    let number = [205, 596, 235, 610];
    Page::new(255).letters(number).check("solo el número", &[]);
    let number = Page::new(0).fill([210, 600, 225, 610], |_, _| 255);
    number.check("número sobre negro", &[]);
    let number = Page::new(0).fill([200, 580, 232, 608], |_, _| 255);
    number.check("número grande sobre negro", &[]);
    // En 31 píxeles no se distingue una viñeta.
    let half = |size| Page::sized(size, 255).paint(|_, y| (y < 40).then_some(90));
    assert_eq!(half((31, 90)).boxes(), []);
    assert_eq!(half((32, 90)).boxes().len(), 1);
}

/// Un dibujo suelto que se mete en la caja de una viñeta inclinada no es otra.
#[test]
fn art_beside_a_sloped_panel_is_not_a_panel() {
    let page = Page::new(255).paint(|x, y| {
        let bottom = 250 + x / 4;
        let is_edge = !is_inside([32, 32, 408, bottom.max(2) - 2], x, y);
        (is_inside([30, 30, 410, bottom], x, y) && is_edge).then_some(0)
    });
    let page = page.figure([30, 30, 410, 250]);
    let panel = [30, 30, 410, 352];
    page.check("sola", &[panel]);
    let page = page.disc((110, 370), 60, 170, 0);
    page.check("con un dibujo", &[panel]);
}

/// Ni el número de la página ni un texto suelto son viñetas ni agrandan una.
#[test]
fn text_in_the_margins_is_not_a_panel() {
    let mut page = grid().letters([205, 600, 235, 612]);
    page.check("número de página", &GRID);
    // Un texto grande en el sitio de una viñeta, detectado o no.
    let free = [60, 60, 180, 270];
    let framed = &GRID[1..];
    page = framed.iter().copied().fold(Page::new(255), Page::framed);
    page = page.letters(free);
    page.check("texto sin detectar", framed);
    page.texts.push(bbox(free));
    page.check("texto detectado", framed);
    // Con su globo.
    let page = framed.iter().copied().fold(Page::new(255), Page::framed);
    page.clone()
        .balloon((120, 160), 70)
        .check("globo suelto", framed);
    // Con un recuadro, que tiene la misma forma que una viñeta.
    let caption = [60, 90, 180, 230];
    let mut page = page.fill(caption, |_, _| 0);
    page = page.fill(shrunk(caption, 2), |_, _| 255);
    page = page.letters(shrunk(caption, 12));
    page.texts.push(bbox(shrunk(caption, 12)));
    page.check("recuadro suelto", framed);
}

#[test]
fn screentones_hatching_and_noise() {
    type Fill = fn(usize, usize) -> u8;
    let fills: [(&str, Fill); 5] = [
        (
            "puntos",
            |x, y| if x % 6 < 2 && y % 6 < 2 { 0 } else { 255 },
        ),
        ("rayas", |_, y| if y % 12 < 3 { 0 } else { 255 }),
        ("rayas verticales", |x, _| if x % 17 < 4 { 0 } else { 255 }),
        ("degradado", |_, y| (y * 255 / SIZE.1) as u8),
        (
            "ventanas",
            |x, y| {
                if x % 45 < 25 && y % 60 < 35 { 0 } else { 255 }
            },
        ),
    ];
    for (name, fill) in fills {
        let page = GRID.into_iter().fold(Page::new(255), |page, sides| {
            page.framed(sides).fill(shrunk(sides, 3), fill)
        });
        page.check(name, &GRID);
        page.balloon((217, 160), 50).check(name, &GRID);
    }
    // Papel gris de un escaneo, con ruido.
    let gray = |page: Page| {
        let levels = page.levels.clone();
        page.paint(|x, y| Some((u32::from(levels[y * SIZE.0 + x]) * 215 / 255 + 10) as u8))
    };
    gray(grid()).noisy(14).check("escaneo", &GRID);
    let page = gray(grid().balloon((217, 160), 50)).noisy(14);
    page.check("escaneo con globo", &GRID);
}

/// Las rayas de un dibujo sin marco no son medianiles: ninguna viñeta es solo una raya.
#[test]
fn hatching_without_a_frame_is_not_cut() {
    for period in [18, 30, 52] {
        let page = GRID.into_iter().fold(Page::new(255), |page, sides| {
            page.fill(sides, |x, y| {
                let is_line = y % period < 3 || x % 90 < 3;
                if is_line { 0 } else { 255 }
            })
        });
        let found = page.boxes();
        assert!(found.len() <= GRID.len(), "{period}: {found:?}");
        for bbox in found {
            assert!(
                bbox.width().min(bbox.height()) >= 90.0,
                "{period}: {bbox:?}"
            );
        }
    }
}

#[test]
fn color_and_resolution_do_not_matter() {
    // Papel crema y un dibujo que solo se distingue en el azul.
    let page = PixelSize::new(SIZE.0 as u32, SIZE.1 as u32).unwrap();
    let is_panel = |x, y| GRID.iter().any(|&sides| is_inside(sides, x, y));
    let color = |index: usize| {
        if is_panel(index % SIZE.0, index / SIZE.0) {
            [250, 236, 40]
        } else {
            [250, 236, 205]
        }
    };
    let data: Vec<u8> = (0..SIZE.0 * SIZE.1).flat_map(color).collect();
    let image = ImageView::new(page, PixelFormat::Rgb8, &data).unwrap();
    let found = find(image, &[]);
    assert_eq!(found.len(), 4);
    for sides in GRID {
        let is_same = |panel: &PanelCandidate| panel.geometry.bbox().iou(rect(bbox(sides))) >= 0.93;
        assert!(found.iter().any(is_same), "{sides:?} en {found:?}");
    }

    // El triple de grande, reducida a celdas de dos píxeles.
    let small = grid().balloon((217, 160), 50);
    let mut large = Page::sized((3 * SIZE.0, 3 * SIZE.1), 0);
    large.texts = small
        .texts
        .iter()
        .map(|text| text.map(|side| 3.0 * side))
        .collect();
    let large = large.paint(|x, y| Some(small.levels[y / 3 * SIZE.0 + x / 3]));
    large.check("triple", &GRID.map(|sides| sides.map(|side| 3 * side)));
}

#[test]
fn the_order_of_the_texts_does_not_matter() {
    let mut page = grid().balloon((217, 160), 50).balloon((120, 307), 45);
    let expected = page.panels();
    assert_eq!(page.panels(), expected);
    page.texts.reverse();
    page.texts.extend(page.texts.clone());
    assert_eq!(page.panels(), expected);
}

/// Tono de cada píxel de un dibujo.
type Drawing = fn(usize, usize) -> u8;

/// Dibujos que se repiten, con líneas o huecos que parecen medianiles.
const REPEATED: [(&str, Drawing); 7] = [
    ("ladrillos", |x, y| {
        let x = x + y / 40 % 2 * 45;
        if y % 40 < 3 || x % 90 < 3 { 0 } else { 255 }
    }),
    ("ladrillos grises", |x, y| {
        let (row, x) = (y / 60, x + y / 60 % 2 * 60);
        let is_gap = y % 60 < 7 || x % 120 < 7;
        let tone = 100 + (row * 3 + x / 120 * 5) % 4 * 8;
        if is_gap { 255 } else { tone as u8 }
    }),
    (
        "reja",
        |x, y| {
            if x % 80 < 8 || y % 95 < 8 { 40 } else { 255 }
        },
    ),
    ("ventanas", |x, y| {
        // El borde de la página las corta: enteras y con margen serían una rejilla.
        let (x, y) = ((x + 50) % 110, (y + 40) % 125);
        let is_pane = (12..98).contains(&x) && (14..111).contains(&y);
        let is_frame = !(15..95).contains(&x) || !(17..108).contains(&y);
        match (is_pane, is_frame) {
            (false, _) => 255,
            (true, true) => 0,
            (true, false) => 200,
        }
    }),
    ("azulejos", |x, y| {
        let is_dark = (x / 75 + y / 75) % 2 == 0;
        let tone = if is_dark { 30 } else { 160 };
        if x % 75 < 6 || y % 75 < 6 { 255 } else { tone }
    }),
    ("persiana", |_, y| if y % 45 < 18 { 0 } else { 255 }),
    ("tablas", |x, y| {
        let start = [0, 170, 60, 230, 110][y / 55 % 5];
        if y % 55 < 3 || (x + start) % 300 < 3 {
            0
        } else {
            255
        }
    }),
];

/// Una pared no tiene una viñeta por ladrillo, ni a sangre ni dentro de una viñeta.
#[test]
fn a_repeated_drawing_is_at_most_one_panel() {
    for (name, level) in REPEATED {
        let found = Page::new(255).paint(|x, y| Some(level(x, y))).boxes();
        assert!(found.len() <= 1, "{name} a sangre: {found:?}");

        let framed = [30, 30, 410, 590];
        let page = Page::new(255).framed(framed).fill(shrunk(framed, 3), level);
        page.check(name, &[framed]);
        let mut page = grid();
        page = page.fill(shrunk(GRID[1], 3), level);
        page.check(name, &GRID);
    }
}

/// Muchas viñetas del mismo tamaño siguen siendo viñetas.
#[test]
fn equal_panels_with_their_own_drawing_are_kept() {
    for (columns, rows) in [(2, 3), (3, 4), (4, 2), (4, 5)] {
        let (width, height) = ((SIZE.0 - 30) / columns, (SIZE.1 - 30) / rows);
        let cells = (0..columns * rows).map(|index| {
            let (left, top) = (20 + index % columns * width, 20 + index / columns * height);
            [left, top, left + width - 10, top + height - 10]
        });
        let cells: Vec<Sides> = cells.collect();
        let mut page = Page::new(255);
        for (index, &sides) in cells.iter().enumerate() {
            // Una figura distinta en cada una.
            let [left, top, right, bottom] = sides;
            let (x, y) = (
                left + (right - left) * (3 + index % 5) / 10,
                top + (bottom - top) * (3 + index * 2 % 5) / 10,
            );
            page = page.framed(sides).disc((x, y), 12 + index % 7, 120, 0);
        }
        page.check(&format!("{columns} por {rows}"), &cells);
    }
}

/// Una pared de cuadros distintos: una página no tiene tantas viñetas.
#[test]
fn too_many_pieces_are_at_most_one_panel() {
    let mut page = Page::new(255);
    for index in 0..35 {
        let (left, top) = (20 + index % 5 * 82, 20 + index / 5 * 84);
        let center = (left + 15 + index * 7 % 40, top + 15 + index * 11 % 44);
        page = page.framed([left, top, left + 72, top + 74]).disc(
            center,
            8 + index % 6,
            60 + (index * 5) as u8,
            0,
        );
    }
    let found = page.boxes();
    assert!(found.len() <= 1, "{found:?}");
}

/// Páginas mínimas, muy largas o hechas para dar trabajo.
#[test]
fn hostile_pages_do_not_fail() {
    let level = |kind: usize, x: usize, y: usize| match kind {
        0 => ((x + y) % 2 * 255) as u8,
        1 => ((x / 3 + y / 3) % 2 * 255) as u8,
        2 => ((x * 7919 + y * 104_729) % 256) as u8,
        // Líneas diagonales, cada una con una caja casi tan grande como la página.
        3 => {
            if (x + y) % 9 < 3 {
                0
            } else {
                255
            }
        }
        // Marcos concéntricos.
        _ => {
            let depth = x.min(y).min(199_usize.saturating_sub(x));
            if depth % 6 < 3 { 0 } else { 255 }
        }
    };
    for size in [(1, 1), (1, 40), (40, 1), (31, 90), (33, 33), (200, 280)] {
        for kind in 0..5 {
            Page::sized(size, 0)
                .paint(|x, y| Some(level(kind, x, y)))
                .boxes();
        }
    }
    let long = MAX_PAGE_SIDE as usize;
    // Las dos últimas tienen sitio para viñetas.
    for size in [(1, long), (long, 1), (100, long), (long, 100)] {
        for kind in [0, 3] {
            Page::sized(size, 0)
                .paint(|x, y| Some(level(kind, x, y)))
                .boxes();
        }
    }
}

/// Piezas de 5 y 6 píxeles con un saliente en cada extremo: quitar los dos no deja nada.
#[test]
fn a_tiny_piece_with_two_overhangs_does_not_fail() {
    for size in [5, 6] {
        let is_ink = |along: usize, across: usize| match across {
            0 | 1 => along < 12,
            2 => along < 15,
            3 if size == 6 => (15..30).contains(&along),
            _ => across < size && (18..30).contains(&along),
        };
        let level = |along: usize, across: usize| {
            let is_ink = along >= 5 && across >= 20 && is_ink(along - 5, across - 20);
            if is_ink { 0 } else { 255 }
        };
        let lying = Page::sized((40, 100), 0).paint(|x, y| Some(level(x, y)));
        let standing = Page::sized((100, 40), 0).paint(|x, y| Some(level(y, x)));
        for page in [lying, standing] {
            for found in page.boxes() {
                assert!(
                    found.width().min(found.height()) >= 4.0,
                    "{size}: {found:?}"
                );
            }
        }
    }
}

#[test]
fn any_text_box_is_accepted() {
    let mut page = grid();
    page.texts = vec![
        [-50.0, -50.0, 10.0, 10.0],
        [440.0, 0.0, 5.0, 5.0],
        [1e30, 1e30, 1.0e30, 1.0e30],
        [-1e30, 0.0, 1.0, 1.0],
        [30.5, 30.5, 1e-6, 1e-6],
    ];
    page.check("cajas fuera de la página", &GRID);
    // Miles de cajas enormes cuestan lo que una.
    page.texts = vec![[-1e6, -1e6, 1e7, 1e7]; 50_000];
    page.boxes();
}

#[test]
fn wrong_inputs_are_errors() {
    let error = |size: (u32, u32), format: PixelFormat| {
        let page = PixelSize::new(size.0, size.1).unwrap();
        let data = vec![255; (size.0 * size.1) as usize * format.channels()];
        let input = PanelInput {
            page_id: PageId::from_raw(RawUlid::from_u128(1)),
            image: ImageView::new(page, format, &data).unwrap(),
            text_boxes: &[],
        };
        match ClassicPanelDetector.panels(&input) {
            Err(VisionError::InvalidInput(cause)) => cause,
            other => panic!("{other:?}"),
        }
    };
    let cause = error((20, 20), PixelFormat::Rgba8);
    assert_eq!(cause, InvalidVisionInput::UnsupportedPixelFormat);
    for size in [(MAX_PAGE_SIDE + 1, 1), (1, MAX_PAGE_SIDE + 1)] {
        let cause = error(size, PixelFormat::Gray8);
        assert_eq!(cause, InvalidVisionInput::ImageTooLarge);
    }
}

/// Si esta prueba falla, alguna viñeta ha cambiado: sube [`PANELS_VERSION`] para que el
/// pipeline la recalcule y actualiza la huella. También comprueba que todas las plataformas
/// dan lo mismo.
#[test]
fn the_version_identifies_the_result() {
    let outer = [30, 30, 410, 590];
    let black = GRID.into_iter().fold(Page::new(0), |page, sides| {
        page.fill(sides, |x, y| 90 + ((x * 3 + y) % 160) as u8)
    });
    let nested = Page::new(250)
        .framed(outer)
        .fill(shrunk(outer, 3), |_, _| 170)
        .fill([72, 72, 238, 268], |_, _| 250)
        .framed([80, 80, 230, 260]);
    let open = GRID[1..].iter().copied().fold(Page::new(240), Page::framed);
    let hatched = GRID.into_iter().fold(Page::new(255), |page, sides| {
        page.framed(sides)
            .fill(shrunk(sides, 3), |_, y| if y % 12 < 4 { 0 } else { 255 })
    });
    let block = Page::new(255).fill([16, 16, 424, 604], |_, _| 0);
    let repeated = |wanted: &str| {
        let (_, level) = REPEATED
            .into_iter()
            .find(|(name, _)| *name == wanted)
            .unwrap();
        Page::new(255).paint(|x, y| Some(level(x, y)))
    };
    let pages = [
        grid().balloon((217, 160), 50).noisy(9),
        grid().balloon((380, 150), 45),
        grid().balloon((217, 45), 40),
        sloped(60, |x, y| 200 + ((x + y) % 50) as u8)
            .0
            .balloon((215, 150), 45),
        black.clone().balloon((217, 160), 50),
        GRID.into_iter()
            .fold(block, |page, sides| page.fill(sides, |_, _| 255)),
        nested,
        open.fill(
            [45, 50, 195, 280],
            |x, y| if (x + y) % 40 < 3 { 0 } else { 170 },
        ),
        hatched.balloon((217, 460), 40),
        Page::new(0),
        Page::sized((97, 2300), 255).paint(|x, y| (y % 230 < 200 && x > 5).then_some(90)),
        repeated("ladrillos grises"),
        repeated("ventanas"),
    ];
    let mut hasher = Sha256::new();
    let mut counts = Vec::new();
    for page in pages {
        let found = page.panels();
        counts.push(found.len());
        for panel in found {
            let bbox = panel.geometry.bbox();
            let confidence = panel.confidence.unwrap().value();
            for value in [bbox.x(), bbox.y(), bbox.width(), bbox.height(), confidence] {
                hasher.update(value.to_le_bytes());
            }
        }
    }
    assert_eq!(counts, [4, 4, 4, 4, 4, 4, 1, 4, 4, 0, 1, 1, 1]);
    assert_eq!(
        (PANELS_VERSION, format!("{:x}", hasher.finalize()).as_str()),
        (
            "1",
            "053439d166650b0871a8451958c8904b454cbe1b0d5debbe49a56d0301b2a734"
        )
    );
}
