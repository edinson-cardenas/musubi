//! Segmentador de globos sobre dibujos con el interior de referencia (§6.4, §9).
//!
//! Las formas se dibujan a partir de su distancia al borde, y el interior de
//! referencia sale de esa misma forma, no del algoritmo. Son muestras sintéticas:
//! no dicen qué calidad tiene en páginas reales, que mide S3.6.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use musubi_domain::asset::MaskExtent;
use musubi_domain::asset::MaskQuality::{self, Provisional, Usable};
use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize, Rect};
use musubi_domain::id::{PageId, RawUlid, RegionId};
use musubi_domain::image::{ImageView, MaskBitmap, PixelFormat};
use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, InvalidVisionInput, MaskProposal, VisionError,
};

use sha2::{Digest, Sha256};

use super::lazy::captured;
use super::text_mask::{Canvas, Layer, assert_warned, distance, extent};
use crate::bubble::MAX_BUBBLE_AREA;
use crate::detector::MAX_PAGE_SIDE;
use crate::raster::crop;
use crate::{BUBBLE_SEG_VERSION, ClassicBubbleSegmenter};

const SIZE: (usize, usize) = (400, 300);
const STROKE: f32 = 3.0;

/// Distancia al borde de una forma, negativa por dentro.
pub(super) type Shape = Box<dyn Fn(f32, f32) -> f32>;

pub(super) fn oval((cx, cy): (f32, f32), (rx, ry): (f32, f32)) -> Shape {
    Box::new(move |x, y| {
        let (x, y) = (x - cx, y - cy);
        let radius = (x / rx).hypot(y / ry);
        let slope = (x / rx / rx).hypot(y / ry / ry);
        (radius - 1.0) * radius / slope.max(1e-6)
    })
}

/// Rectángulo de medio lado `(rx, ry)` girado `turn` radianes y con las esquinas
/// redondeadas con radio `round`.
pub(super) fn rectangle(
    (cx, cy): (f32, f32),
    (rx, ry): (f32, f32),
    turn: f32,
    round: f32,
) -> Shape {
    let (sin, cos) = turn.sin_cos();
    Box::new(move |x, y| {
        let (x, y) = (x - cx, y - cy);
        let dx = (x * cos + y * sin).abs() - rx + round;
        let dy = (y * cos - x * sin).abs() - ry + round;
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - round
    })
}

/// Banda de anchura `width` entre dos puntos.
fn band(a: (f32, f32), b: (f32, f32), width: f32) -> Shape {
    Box::new(move |x, y| distance((x, y), a, b) - width / 2.0)
}

/// Rabillo: un triángulo desde un segmento de anchura `width` hasta su punta.
pub(super) fn tail(base: (f32, f32), tip: (f32, f32), width: f32) -> Shape {
    let (dx, dy) = (tip.0 - base.0, tip.1 - base.1);
    let length = dx.hypot(dy);
    Box::new(move |x, y| {
        let along = ((x - base.0) * dx + (y - base.1) * dy) / length;
        let across = ((x - base.0) * dy - (y - base.1) * dx).abs() / length;
        (across - width / 2.0 * (1.0 - along / length)).max(-along)
    })
}

fn joined(shapes: Vec<Shape>) -> Shape {
    Box::new(move |x, y| {
        shapes
            .iter()
            .map(|shape| shape(x, y))
            .fold(f32::MAX, f32::min)
    })
}

/// Caja de un globo con su línea.
fn box_of((x, y): (f32, f32), (rx, ry): (f32, f32)) -> [f32; 4] {
    let (rx, ry) = (rx + STROKE, ry + STROKE);
    [x - rx, y - ry, 2.0 * rx, 2.0 * ry]
}

struct Scene {
    canvas: Canvas,
    region: [f32; 4],
    container: Option<[f32; 4]>,
    others: Vec<[f32; 4]>,
}

/// Fondo de página con dibujo: grises y rayas que nunca llegan al nivel del globo.
fn drawing() -> Canvas {
    Canvas::shaded(SIZE, |x, y| {
        (90 + (x * 3 + y * 5) % 40 + x / 8 % 2 * 30) as f32
    })
}

impl Scene {
    /// Una forma con su línea y un texto en cada caja. La primera es la región.
    fn new(canvas: Canvas, shape: &Shape, texts: &[[f32; 4]], container: Option<[f32; 4]>) -> Self {
        Self::colored(canvas, shape, texts, container, 0, 255)
    }

    fn colored(
        canvas: Canvas,
        shape: &Shape,
        texts: &[[f32; 4]],
        container: Option<[f32; 4]>,
        line: u8,
        fill: u8,
    ) -> Self {
        let outline = grown(shape, STROKE);
        let canvas = canvas
            .paint(&outline, &[line])
            .paint(&interior(shape), &[fill]);
        Self {
            canvas,
            region: texts[0],
            container,
            others: texts[1..].to_vec(),
        }
        .write(line)
    }

    /// Escribe un texto en cada caja.
    fn write(mut self, ink: u8) -> Self {
        for text in [&self.region].into_iter().chain(&self.others) {
            self.canvas = self.canvas.paint(&letters(*text), &[ink]);
        }
        self
    }

    fn found(&self) -> Option<MaskProposal> {
        let ink = self.canvas.mask(self.region).unwrap();
        self.found_with(ink.as_ref().map(|found| &found.mask))
    }

    fn found_with(&self, text_mask: Option<&MaskBitmap>) -> Option<MaskProposal> {
        let image = self.canvas.image();
        let others: Vec<Rect> = self.others.iter().map(|&other| rect(other)).collect();
        let input = BubbleSegmentInput {
            page_id: PageId::from_raw(RawUlid::from_u128(1)),
            region_id: RegionId::from_raw(RawUlid::from_u128(2)),
            image: image.view(),
            region_bbox: rect(self.region),
            container: self.container.map(rect),
            text_mask,
            other_text_boxes: &others,
        };
        let found: Result<_, VisionError> = ClassicBubbleSegmenter.segment(&input);
        found.unwrap()
    }
}

pub(super) fn rect([x, y, width, height]: [f32; 4]) -> Rect {
    Rect::new(x, y, width, height).unwrap()
}

/// Los píxeles hasta la distancia `reach` de una forma, con el borde suavizado.
fn grown(shape: &Shape, reach: f32) -> Layer {
    Layer {
        width: SIZE.0,
        height: SIZE.1,
        level: (0..SIZE.0 * SIZE.1)
            .map(|index| {
                let (x, y) = (index % SIZE.0, index / SIZE.0);
                (reach + 0.5 - shape(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0)
            })
            .collect(),
    }
}

fn interior(shape: &Shape) -> Layer {
    grown(shape, 0.0)
}

/// Columnas de signos con un margen de 4 píxeles dentro de la caja.
fn letters([x, y, width, height]: [f32; 4]) -> Layer {
    let (x, y, width, height) = (x + 4.0, y + 4.0, width - 8.0, height - 8.0);
    let columns = (width / 22.0).round().max(1.0);
    let rows = (height / 20.0).round().max(1.0);
    let shape: Shape = Box::new(move |px, py| {
        let (u, v) = ((px - x) / width * columns, (py - y) / height * rows);
        if !(0.0..columns).contains(&u) || !(0.0..rows).contains(&v) {
            return f32::MAX;
        }
        let (column, row) = (u.floor(), v.floor());
        let (u, v) = ((u - column) * width / columns, (v - row) * height / rows);
        let (right, bottom) = (width / columns - 5.0, height / rows - 5.0);
        let is_box = (column + row) % 2.0 == 0.0;
        let strokes = [
            ((1.0, 1.0), (right, 1.0)),
            ((right, 1.0), (right, bottom)),
            ((1.0, bottom), (right, bottom)),
            ((1.0, 1.0), (1.0, if is_box { bottom } else { 1.0 })),
        ];
        let far = strokes.iter().map(|&(a, b)| distance((u, v), a, b));
        far.fold(f32::MAX, f32::min) - 1.4
    });
    interior(&shape)
}

/// Lo que mide una máscara frente al interior de referencia.
#[derive(Debug)]
struct Score {
    iou: f64,
    /// Píxeles que no tienen nada del interior. Uno del borde lo ocupa en parte.
    outside: usize,
}

fn score(found: &MaskProposal, truth: &Layer) -> Score {
    let (mut both, mut either, mut outside) = (0, 0, 0);
    for (index, &level) in truth.level.iter().enumerate() {
        let point = PixelPoint {
            x: (index % truth.width) as u32,
            y: (index / truth.width) as u32,
        };
        let set = found.mask.is_set_at_page(point);
        both += usize::from(set && level >= 0.5);
        either += usize::from(set || level >= 0.5);
        outside += usize::from(set && level == 0.0);
    }
    Score {
        iou: both as f64 / either as f64,
        outside,
    }
}

/// Comprueba la aptitud y el IoU mínimo. Una máscara apta no puede tener ningún
/// píxel del todo fuera de `allowed`: esa es la tolerancia del borde.
#[track_caller]
fn assert_within(
    name: &str,
    scene: &Scene,
    truth: &Shape,
    allowed: &Shape,
    quality: MaskQuality,
    iou: f64,
) {
    let found = scene.found();
    let found = found.unwrap_or_else(|| panic!("{name}: sin máscara"));
    let (truth, allowed) = (interior(truth), interior(allowed));
    let (iou_found, outside) = (score(&found, &truth).iou, score(&found, &allowed).outside);
    assert_eq!(found.quality, quality, "{name}: IoU {iou_found:.3}");
    assert_eq!(found.confidence, None);
    assert!(iou_found >= iou, "{name}: IoU {iou_found:.3}");
    assert!(quality != Usable || outside == 0, "{name}: {outside} fuera");
}

#[track_caller]
fn assert_found(name: &str, scene: &Scene, truth: &Shape, quality: MaskQuality, iou: f64) {
    assert_within(name, scene, truth, truth, quality, iou);
}

#[track_caller]
fn assert_none(name: &str, scene: &Scene) {
    let found = scene.found().map(|found| found.quality);
    assert_eq!(found, None, "{name}");
}

/// Texto y caja de [`balloon`].
const TEXT: [f32; 4] = [150.0, 105.0, 100.0, 90.0];
const BOX: [f32; 4] = [76.0, 56.0, 248.0, 188.0];

fn balloon() -> Shape {
    oval((200.0, 150.0), (120.0, 90.0))
}

/// Página en blanco con un texto, y lo que se pinte antes.
fn free(canvas: Canvas) -> Scene {
    Scene {
        canvas,
        region: TEXT,
        container: None,
        others: Vec::new(),
    }
    .write(0)
}

fn tone(pitch: f32, radius: f32) -> Layer {
    Layer::screentone(SIZE.0, SIZE.1, pitch, radius)
}

/// La parte de `layer` que cae en una forma.
fn inside(mut layer: Layer, shape: &Shape) -> Layer {
    for (level, inside) in layer.level.iter_mut().zip(interior(shape).level) {
        *level *= inside;
    }
    layer
}

#[test]
fn a_closed_balloon_is_usable() {
    let shape = balloon();
    let scene = Scene::new(drawing(), &shape, &[TEXT], Some(BOX));
    assert_found("cerrado", &scene, &shape, Usable, 0.98);
    let white = Canvas::new(SIZE, &[255]);
    let scene = Scene::new(white, &shape, &[TEXT], Some(BOX));
    assert_found("cerrado sobre blanco", &scene, &shape, Usable, 0.98);
    let scene = Scene::colored(drawing(), &shape, &[TEXT], Some(BOX), 255, 10);
    assert_found("oscuro", &scene, &shape, Usable, 0.98);
    let tailed = joined(vec![balloon(), tail((170.0, 200.0), (120.0, 285.0), 40.0)]);
    let scene = Scene::new(
        drawing(),
        &tailed,
        &[TEXT],
        Some([76.0, 56.0, 248.0, 234.0]),
    );
    assert_found("con rabillo", &scene, &tailed, Usable, 0.98);
    let cloud: Shape = Box::new(|x, y| {
        let bump = ((y - 150.0).atan2(x - 200.0) * 6.0).cos().abs();
        balloon()(x, y) + 8.0 * (1.0 - bump)
    });
    let scene = Scene::new(drawing(), &cloud, &[TEXT], Some(BOX));
    assert_found("nube", &scene, &cloud, Usable, 0.97);
}

/// El borde solo se distingue del globo en uno de los canales.
#[test]
fn an_outline_is_seen_in_any_channel() {
    let shape = balloon();
    for channel in 0..3 {
        let fill = [60, 90, 190];
        let mut line = fill;
        line[channel] = if fill[channel] < 128 { 230 } else { 20 };
        let canvas = Canvas::new(SIZE, &[130, 20, 100])
            .paint(&grown(&shape, STROKE), &line)
            .paint(&interior(&shape), &fill)
            .paint(&letters(TEXT), &[255, 255, 255]);
        let scene = Scene {
            canvas,
            region: TEXT,
            container: Some(BOX),
            others: Vec::new(),
        };
        assert_found("en color", &scene, &shape, Usable, 0.98);
    }
}

#[test]
fn the_dots_of_a_screentone_are_not_walls() {
    let shape = balloon();
    for (pitch, radius) in [(5.0, 1.1), (6.0, 1.7), (9.0, 2.3)] {
        for (line, fill) in [(0, 255), (255, 0)] {
            let canvas = drawing()
                .paint(&grown(&shape, STROKE), &[line])
                .paint(&interior(&shape), &[fill])
                .paint(&inside(tone(pitch, radius), &shape), &[line]);
            let scene = Scene {
                canvas,
                region: TEXT,
                container: Some(BOX),
                others: Vec::new(),
            };
            let name = format!("trama de {pitch} sobre {fill}");
            assert_found(&name, &scene.write(line), &shape, Usable, 0.95);
        }
    }
}

/// Dos globos con un cuello entre sus centros.
struct Pair {
    centers: [(f32, f32); 2],
    radii: (f32, f32),
    texts: [[f32; 4]; 2],
    container: [f32; 4],
}

impl Pair {
    const HORIZONTAL: Self = Self {
        centers: [(110.0, 150.0), (290.0, 150.0)],
        radii: (75.0, 70.0),
        texts: [[75.0, 115.0, 70.0, 70.0], [255.0, 115.0, 70.0, 70.0]],
        container: [32.0, 77.0, 336.0, 146.0],
    };
    const VERTICAL: Self = Self {
        centers: [(200.0, 80.0), (200.0, 220.0)],
        radii: (90.0, 58.0),
        texts: [[160.0, 55.0, 80.0, 50.0], [160.0, 195.0, 80.0, 50.0]],
        container: [107.0, 19.0, 186.0, 262.0],
    };
    const DIAGONAL: Self = Self {
        centers: [(130.0, 90.0), (265.0, 205.0)],
        radii: (65.0, 60.0),
        texts: [[100.0, 65.0, 60.0, 50.0], [235.0, 180.0, 60.0, 50.0]],
        container: [62.0, 27.0, 271.0, 241.0],
    };

    fn neck(&self, width: f32) -> Shape {
        band(self.centers[0], self.centers[1], width)
    }

    fn whole(&self, width: f32) -> Shape {
        let ovals = self.centers.map(|center| oval(center, self.radii));
        joined(ovals.into_iter().chain([self.neck(width)]).collect())
    }

    /// Anchura de un paso que es `part` de la del globo.
    fn part(&self, part: f32) -> f32 {
        part * 2.0 * self.radii.1
    }

    /// Caja de un solo globo. El otro no cabe en su ventana.
    fn own_box(&self, index: usize) -> [f32; 4] {
        box_of(self.centers[index], self.radii)
    }

    /// Comprueba la parte de cada texto con la caja de los dos globos.
    #[track_caller]
    fn check(&self, name: &str, width: f32, quality: MaskQuality) {
        let whole = self.whole(width);
        self.check_with(name, width, (quality, 0.95, 0.0), |_, texts| {
            Scene::new(drawing(), &whole, texts, Some(self.container))
        });
    }

    /// Lo mismo en la escena que da `scene` para cada texto y el otro. La referencia corta
    /// el cuello por la mitad. Como su anchura es constante, vale cualquier corte que no
    /// entre en el otro globo más de `depth`, ni nunca en la caja de su texto.
    #[track_caller]
    fn check_with(
        &self,
        name: &str,
        width: f32,
        (quality, iou, depth): (MaskQuality, f64, f32),
        scene: impl Fn(usize, &[[f32; 4]]) -> Scene,
    ) {
        for index in [0, 1] {
            let (own, other) = (self.centers[index], self.centers[1 - index]);
            let scene = scene(index, &[self.texts[index], self.texts[1 - index]]);
            let half = move |x: f32, y: f32| {
                let (dx, dy) = (other.0 - own.0, other.1 - own.1);
                let (x, y) = (x - (own.0 + other.0) / 2.0, y - (own.1 + other.1) / 2.0);
                (x * dx + y * dy) / dx.hypot(dy)
            };
            let (part, neck) = (oval(own, self.radii), self.neck(width));
            // Lo de fuera de la caja no cuenta.
            let [x, y, width, height] = scene.container.unwrap();
            let (rx, ry) = (width / 2.0, height / 2.0);
            let limit = rectangle((x + rx, y + ry), (rx, ry), 0.0, 0.0);
            let truth: Shape = Box::new(move |x, y| {
                let part = part(x, y).min(neck(x, y));
                part.max(half(x, y)).max(limit(x, y))
            });
            let (own_oval, other_oval) = (oval(own, self.radii), oval(other, self.radii));
            let neck = self.neck(width);
            let [x, y, width, height] = self.texts[1 - index];
            let (rx, ry) = (width / 2.0, height / 2.0);
            let text = rectangle((x + rx, y + ry), (rx, ry), 0.0, 0.0);
            let allowed: Shape = Box::new(move |x, y| {
                let neck = neck(x, y).max(-depth - other_oval(x, y));
                own_oval(x, y).min(neck).max(-text(x, y))
            });
            let name = format!("{name}, texto {index}");
            assert_within(&name, &scene, &truth, &allowed, quality, iou);
        }
    }
}

#[test]
fn balloons_joined_by_a_narrow_neck_are_split_in_any_direction() {
    for width in [8.0, 24.0] {
        let name = |side: &str| format!("unidos en {side}, cuello de {width}");
        Pair::HORIZONTAL.check(&name("horizontal"), width, Usable);
    }
    Pair::VERTICAL.check("unidos en vertical", 16.0, Usable);
    Pair::DIAGONAL.check("unidos en diagonal", 14.0, Usable);
}

/// Entre dos textos, en un grupo cerrado y sin dibujo, el corte cae sobre fondo liso.
/// Con la caja de cada globo, el otro está fuera de la ventana.
#[test]
fn balloons_joined_by_a_wide_neck_are_split_in_any_direction() {
    // En diagonal, el corte de un paso ancho puede estar en cualquiera de sus extremos y
    // la referencia lo pone en la mitad. Con los globos más lejos, aún se apartan más.
    let diagonal = Pair {
        centers: [(146.0, 102.0), (250.0, 192.0)],
        texts: [[116.0, 77.0, 60.0, 50.0], [220.0, 167.0, 60.0, 50.0]],
        container: [78.0, 39.0, 240.0, 216.0],
        ..Pair::DIAGONAL
    };
    for (side, pair, iou, depth) in [
        ("horizontal", Pair::HORIZONTAL, 0.97, 2.0),
        ("vertical", Pair::VERTICAL, 0.97, 2.0),
        ("diagonal", diagonal, 0.82, 32.0),
    ] {
        for part in [0.32, 0.45, 0.6, 0.76] {
            let width = pair.part(part);
            let whole = pair.whole(width);
            let name = format!("{side}, cuello de {part}");
            for (line, fill) in [(0, 255), (255, 10)] {
                // La boca del otro globo es ancha y el corte puede entrar un poco en ella.
                let expected = (Usable, iou, depth);
                let name = format!("{name}, fondo {fill}");
                pair.check_with(&name, width, expected, |_, texts| {
                    let container = Some(pair.container);
                    Scene::colored(drawing(), &whole, texts, container, line, fill)
                });
                let name = format!("{name}, caja propia");
                pair.check_with(&name, width, expected, |index, texts| {
                    let container = Some(pair.own_box(index));
                    Scene::colored(drawing(), &whole, texts, container, line, fill)
                });
            }
        }
    }
}

/// Con el otro globo abierto hasta el borde de la página no hay un grupo: solo vale el
/// cuello claro.
#[test]
fn a_wide_neck_is_doubtful_if_the_group_is_open() {
    let pair = Pair::HORIZONTAL;
    for (part, quality) in [(0.28, Usable), (0.36, Provisional), (0.7, Provisional)] {
        let whole = pair.whole(pair.part(part));
        // Con la caja de los dos, el otro texto está en la ventana.
        for (index, container) in [0, 1].into_iter().flat_map(|index| {
            let containers = [pair.own_box(index), pair.container];
            containers.map(|container| (index, container))
        }) {
            let texts = [pair.texts[index], pair.texts[1 - index]];
            let mut scene = Scene::new(drawing(), &whole, &texts, Some(container));
            let other = pair.centers[1 - index];
            let edge = if index == 0 { SIZE.0 as f32 } else { 0.0 };
            // Por debajo del otro texto.
            let gap = band((other.0, 205.0), (edge, 205.0), 16.0);
            scene.canvas = scene.canvas.paint(&interior(&gap), &[255]);
            let found = scene.found().unwrap();
            assert_eq!(found.quality, quality, "cuello de {part}, texto {index}");
        }
    }
}

/// A cada lado del globo compartido (80 %). El del cuello claro (30 %) solo se nota si el
/// grupo está abierto.
#[test]
fn the_width_of_the_neck_decides() {
    for pair in [Pair::HORIZONTAL, Pair::VERTICAL] {
        for part in [0.28, 0.36] {
            pair.check(&format!("cuello de {part}"), pair.part(part), Usable);
        }
    }
    let pair = Pair::HORIZONTAL;
    pair.check("cuello del 76 %", pair.part(0.76), Usable);
    let whole = pair.whole(pair.part(0.84));
    let scene = Scene::new(drawing(), &whole, &pair.texts, Some(pair.container));
    assert_found("cuello del 84 %", &scene, &whole, Usable, 0.98);
}

#[test]
fn three_balloons_in_a_row_are_split_at_wide_necks() {
    let (centers, radii) = ([70.0, 200.0, 330.0], (54.0, 62.0));
    let center = |index: usize| (centers[index], 150.0);
    let text = |index: usize| [centers[index] - 26.0, 124.0, 52.0, 52.0];
    for part in [0.35, 0.5, 0.7] {
        let necks = || band(center(0), center(2), part * 2.0 * radii.0);
        let ovals = [0, 1, 2].map(|index| oval(center(index), radii));
        let shape = joined(ovals.into_iter().chain([necks()]).collect());
        for order in [[0, 1, 2], [1, 2, 0], [2, 0, 1]] {
            let container = Some(box_of(center(order[0]), radii));
            let scene = Scene::new(drawing(), &shape, &order.map(text), container);
            let others = || joined(order[1..].iter().map(|&i| oval(center(i), radii)).collect());
            let (own, necks, others) = (oval(center(order[0]), radii), necks(), others());
            let allowed: Shape = Box::new(move |x, y| {
                let near = (x - centers[order[0]]).abs() - 76.0;
                own(x, y).min(necks(x, y).max(-others(x, y)).max(near))
            });
            let own = oval(center(order[0]), radii);
            let name = format!("cadena con cuellos de {part}, texto {}", order[0]);
            assert_within(&name, &scene, &own, &allowed, Usable, 0.90);
        }
    }
}

/// Los rabillos salen de la caja del detector y no impiden el corte.
#[test]
fn joined_balloons_with_tails_are_split() {
    let pair = Pair::HORIZONTAL;
    let width = pair.part(0.5);
    let tails = || {
        let down = tail((100.0, 205.0), (60.0, 275.0), 36.0);
        joined(vec![down, tail((300.0, 95.0), (345.0, 25.0), 36.0)])
    };
    let whole = joined(vec![pair.whole(width), tails()]);
    for index in [0, 1] {
        let texts = [pair.texts[index], pair.texts[1 - index]];
        let scene = Scene::new(drawing(), &whole, &texts, Some(pair.own_box(index)));
        let own = || oval(pair.centers[index], pair.radii);
        let other = oval(pair.centers[1 - index], pair.radii);
        let (inside, neck, tails) = (own(), pair.neck(width), tails());
        let allowed: Shape = Box::new(move |x, y| {
            let joined = neck(x, y).min(tails(x, y));
            inside(x, y).min(joined.max(-other(x, y)))
        });
        let name = format!("con rabillo, texto {index}");
        assert_within(&name, &scene, &own(), &allowed, Usable, 0.90);
    }
}

/// Dos globos con la línea del segundo rota hacia unas rayas que llegan a la página.
#[test]
fn a_group_with_a_broken_balloon_is_provisional() {
    let pair = Pair::HORIZONTAL;
    let whole = pair.whole(pair.part(0.5));
    let stripes = Layer::new(SIZE.0, SIZE.1, |x, y| (x + y / 2.0).rem_euclid(32.0) < 2.0);
    for broken in [0, 1] {
        let canvas = Canvas::new(SIZE, &[255]).paint(&stripes, &[0]);
        for index in [0, 1] {
            let texts = [pair.texts[index], pair.texts[1 - index]];
            let container = Some(pair.own_box(index));
            let mut scene = Scene::new(canvas.clone(), &whole, &texts, container);
            let center = pair.centers[broken].0;
            let gap = Layer::new(SIZE.0, SIZE.1, |x, y| {
                let on_the_line = (-1.0..STROKE + 1.0).contains(&whole(x, y));
                on_the_line && y > 150.0 && (x - center).abs() < 15.0
            });
            scene.canvas = scene.canvas.paint(&gap, &[255]);
            let found = scene.found().unwrap();
            let name = format!("roto el {broken}, texto {index}");
            assert_eq!(found.quality, Provisional, "{name}");
        }
    }
}

/// Una viñeta blanca cerrada parece un grupo. La distingue el dibujo.
#[test]
fn two_texts_in_a_panel_with_a_drawing_are_not_a_group() {
    let panel = rectangle((200.0, 150.0), (180.0, 130.0), 0.0, 0.0);
    let texts = [[60.0, 60.0, 80.0, 60.0], [260.0, 60.0, 80.0, 60.0]];
    for (radius, quality) in [(20.0, Usable), (50.0, Provisional)] {
        for index in [0, 1] {
            let [x, y, width, height] = texts[index];
            let container = Some([x - 14.0, y - 14.0, width + 28.0, height + 28.0]);
            let texts = [texts[index], texts[1 - index]];
            let mut scene = Scene::new(drawing(), &panel, &texts, container);
            let figure = oval((200.0, 215.0), (radius, radius));
            scene.canvas = scene.canvas.paint(&interior(&figure), &[90]);
            let found = scene.found().unwrap();
            assert_eq!(found.quality, quality, "figura de {radius}, texto {index}");
        }
    }
}

/// La caja del otro texto cruza el cuello ancho.
#[test]
fn a_wide_cut_through_a_text_is_not_valid() {
    let pair = Pair::HORIZONTAL;
    let whole = pair.whole(pair.part(0.5));
    let mut scene = Scene::new(drawing(), &whole, &pair.texts, Some(pair.own_box(0)));
    assert_eq!(scene.found().unwrap().quality, Usable);
    scene.others = vec![[165.0, 115.0, 160.0, 70.0]];
    assert_eq!(scene.found().unwrap().quality, Provisional);
}

/// En un grupo, un hueco sin texto unido por un paso ancho sigue siendo una duda.
#[test]
fn a_lobe_without_text_in_a_group_is_doubtful() {
    let pair = Pair::HORIZONTAL;
    let lobe = (pair.centers[0].0, 255.0);
    for (width, has_text, quality) in [
        (16.0, false, Usable),
        (30.0, false, Provisional),
        (30.0, true, Usable),
    ] {
        let shape = joined(vec![
            pair.whole(pair.part(0.5)),
            oval(lobe, (60.0, 30.0)),
            band(pair.centers[0], lobe, width),
        ]);
        let mut scene = Scene::new(drawing(), &shape, &pair.texts, Some(pair.own_box(0)));
        if has_text {
            scene.others.push([lobe.0 - 25.0, 242.0, 50.0, 26.0]);
        }
        let found = scene.found().unwrap();
        let name = format!("lóbulo con cuello de {width}, con texto: {has_text}");
        assert_eq!(found.quality, quality, "{name}");
    }
}

/// El borde de la página corta uno de los dos globos.
#[test]
fn a_group_that_touches_the_page_is_not_closed() {
    let pair = Pair::HORIZONTAL;
    for (moved, quality) in [(20.0, Usable), (40.0, Provisional)] {
        let (centers, radii) = ([(110.0 - moved, 150.0), (290.0 - moved, 150.0)], pair.radii);
        let shape = joined(vec![
            oval(centers[0], radii),
            oval(centers[1], radii),
            band(centers[0], centers[1], pair.part(0.5)),
        ]);
        let text = |index: usize| [centers[index].0 - 30.0, 120.0, 60.0, 60.0];
        for index in [0, 1] {
            let [x, y, width, height] = box_of(centers[index], radii);
            let container = Some([x.max(0.0), y, width + x.min(0.0), height]);
            let texts = [text(index), text(1 - index)];
            let scene = Scene::new(drawing(), &shape, &texts, container);
            let found = scene.found().unwrap();
            assert_eq!(found.quality, quality, "a {moved}, texto {index}");
        }
    }
}

/// El fondo se escapa a una casilla blanca cerrada. Sin otro texto en ella no es un
/// grupo, aunque haya uno en otra parte o el mismo tenga dos cajas.
#[test]
fn a_leak_with_a_single_text_is_not_a_group() {
    for (name, other) in [
        ("texto lejano", [20.0, 250.0, 40.0, 30.0]),
        ("caja repetida", [154.0, 109.0, 92.0, 82.0]),
    ] {
        let mut scene = broken(white_cell(), 34.0, -0.7);
        scene.others = vec![other];
        // La casilla se ve entera con las dos cajas.
        for container in [[70.0, 50.0, 260.0, 200.0], BOX] {
            scene.container = Some(container);
            let found = scene.found().unwrap();
            assert_eq!(found.quality, Provisional, "{name}");
        }
    }
}

/// Un globo unido a un rectángulo de `side` píxeles de lado con `count` textos.
fn beside_a_large_one(side: u32, count: u32) -> MaskQuality {
    let page = (side + 400, side + 40);
    let is_in = |value: u32, start: u32, length: u32| (start..start + length).contains(&value);
    let is_open = |x: u32, y: u32, line: u32| {
        let small = is_in(x, 20 - line, 200 + 2 * line) && is_in(y, 20 - line, 200 + 2 * line);
        let neck = is_in(x, 200, 100) && is_in(y, 70 - line, 100 + 2 * line);
        let large = is_in(x, 260 - line, side + 2 * line) && is_in(y, 20 - line, side + 2 * line);
        small || neck || large
    };
    let data: Vec<u8> = (0..page.0 * page.1)
        .map(|i| (i % page.0, i / page.0))
        .map(|(x, y)| match (is_open(x, y, 0), is_open(x, y, 3)) {
            (true, _) => 255,
            (_, true) => 0,
            _ => 120,
        })
        .collect();
    let size = PixelSize::new(page.0, page.1).unwrap();
    let image = ImageView::new(size, PixelFormat::Gray8, &data).unwrap();
    let others: Vec<Rect> = (0..count)
        .map(|i| (320 + i % 5 * 50, 60 + i / 5 * 50))
        .map(|(x, y)| rect([x as f32, y as f32, 30.0, 30.0]))
        .collect();
    let input = BubbleSegmentInput {
        other_text_boxes: &others,
        ..input(
            image,
            [80.0, 80.0, 80.0, 80.0],
            Some([17.0, 17.0, 206.0, 206.0]),
        )
    };
    let found = ClassicBubbleSegmenter.segment(&input).unwrap();
    found.unwrap().quality
}

/// Un grupo no pasa del área máxima de un globo ni tiene miles de textos.
#[test]
fn a_group_that_is_too_large_is_provisional() {
    assert_eq!(beside_a_large_one(600, 1), Usable);
    assert_eq!(beside_a_large_one(4000, 1), Provisional);
    assert_eq!(beside_a_large_one(600, 16), Usable);
    assert_eq!(beside_a_large_one(600, 17), Provisional);
}

/// Dos globos unidos al azar: una máscara apta no tiene nada de fuera ni letras del otro.
#[test]
fn a_cut_never_takes_anything_from_outside() {
    let mut state = 2027_u64;
    let mut random = |from: f32, to: f32| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        from + (to - from) * ((state >> 40) as f32 / (1_u32 << 24) as f32)
    };
    let mut usable = 0;
    for case in 0..30 {
        let radii = [0, 1].map(|_| (random(45.0, 72.0), random(42.0, 72.0)));
        let turn = random(-0.5, 0.5);
        let (sin, cos) = turn.sin_cos();
        let away = radii[0].0 + radii[1].0 + random(4.0, 14.0);
        let first = (200.0 - away * cos / 2.0, 150.0 - away * sin / 2.0);
        let centers = [first, (first.0 + away * cos, first.1 + away * sin)];
        let narrowest = [radii[0].0, radii[0].1, radii[1].0, radii[1].1];
        let narrowest = 2.0 * narrowest.into_iter().fold(f32::MAX, f32::min);
        let width = random(0.1, 0.78) * narrowest;
        let is_box = case % 4 == 3;
        let balloon = |index: usize| match is_box && index == 0 {
            true => rectangle(centers[0], radii[0], 0.0, 14.0),
            false => oval(centers[index], radii[index]),
        };
        let neck = || band(centers[0], centers[1], width);
        let whole = joined(vec![balloon(0), balloon(1), neck()]);
        let (line, fill) = if case % 5 == 4 { (255, 5) } else { (0, 255) };
        let paper = Canvas::new(SIZE, &[fill]);
        let canvas = match case % 3 {
            0 => drawing(),
            1 => paper.paint(&tone(6.0, 1.7), &[line]),
            _ => {
                let stripes = Layer::new(SIZE.0, SIZE.1, |x, y| (x + y).rem_euclid(23.0) < 2.0);
                paper.paint(&stripes, &[line])
            }
        };
        let text = |index: usize| {
            let (center, radii) = (centers[index], radii[index]);
            let (width, height) = (radii.0 * 0.95, radii.1 * 0.95);
            [
                center.0 - width / 2.0,
                center.1 - height / 2.0,
                width,
                height,
            ]
        };
        for index in [0, 1] {
            let [x, y, width, height] = box_of(centers[index], radii[index]);
            let (dx, dy) = (random(-4.0, 4.0), random(-4.0, 4.0));
            let container = Some([x + dx, y + dy, width, height]);
            let texts = [text(index), text(1 - index)];
            let scene = Scene::colored(canvas.clone(), &whole, &texts, container, line, fill);
            let found = scene.found().unwrap();
            if found.quality != Usable {
                continue;
            }
            usable += 1;
            let name = format!("caso {case}, texto {index}");
            assert_eq!(score(&found, &interior(&whole)).outside, 0, "{name}");
            let other = letters(text(1 - index));
            let taken = other.level.iter().enumerate().filter(|&(i, &level)| {
                let (x, y) = ((i % SIZE.0) as u32, (i / SIZE.0) as u32);
                level > 0.0 && found.mask.is_set_at_page(PixelPoint { x, y })
            });
            assert_eq!(taken.count(), 0, "{name}");
        }
    }
    // Si casi ninguna es apta, no se ha comprobado nada.
    assert!(usable >= 50, "{usable}");
}

/// Dos pasos separados, con dibujo entre ellos.
#[test]
fn balloons_joined_by_two_necks_are_split() {
    let (centers, radii) = ([(110.0, 150.0), (290.0, 150.0)], (80.0, 100.0));
    let texts = [[75.0, 110.0, 70.0, 80.0], [255.0, 110.0, 70.0, 80.0]];
    for (width, away) in [(10.0, 60.0), (30.0, 45.0), (55.0, 50.0)] {
        let necks = || {
            let neck = |y: f32| band((centers[0].0, y), (centers[1].0, y), width);
            joined(vec![neck(150.0 - away), neck(150.0 + away)])
        };
        let shape = joined(vec![
            oval(centers[0], radii),
            oval(centers[1], radii),
            necks(),
        ]);
        for index in [0, 1] {
            let texts = [texts[index], texts[1 - index]];
            let container = Some([26.0, 46.0, 348.0, 208.0]);
            let scene = Scene::new(drawing(), &shape, &texts, container);
            let (own, other) = (oval(centers[index], radii), oval(centers[1 - index], radii));
            let necks = necks();
            let allowed: Shape = Box::new(move |x, y| own(x, y).min(necks(x, y).max(-other(x, y))));
            let own = oval(centers[index], radii);
            let name = format!("dos pasos de {width}, texto {index}");
            assert_within(&name, &scene, &own, &allowed, Usable, 0.90);
        }
    }
}

/// Una cintura leve no separa dos textos.
#[test]
fn a_slight_waist_is_one_balloon() {
    let pair = Pair::HORIZONTAL;
    let height = 2.0 * pair.radii.1;
    let shape = pair.whole(0.9 * height);
    let scene = Scene::new(drawing(), &shape, &pair.texts, Some(pair.container));
    assert_found("cintura leve", &scene, &shape, Usable, 0.98);
}

/// Un hueco sin texto puede ser parte del globo o de lo que hay detrás.
#[test]
fn a_lobe_without_text_is_doubtful() {
    let pair = Pair::HORIZONTAL;
    let radii = (55.0, 45.0);
    // Al menos con el 60 % de la anchura del lóbulo, es parte del globo.
    for (part, quality) in [(0.45, Provisional), (0.55, Provisional), (0.65, Usable)] {
        let shape = joined(vec![
            oval(pair.centers[0], pair.radii),
            oval(pair.centers[1], radii),
            pair.neck(part * 2.0 * radii.1),
        ]);
        let scene = Scene::new(drawing(), &shape, &pair.texts[..1], Some(pair.container));
        assert_found(
            &format!("lóbulo, cuello de {part}"),
            &scene,
            &shape,
            quality,
            0.98,
        );
    }
}

#[test]
fn three_joined_balloons_are_split() {
    let centers = [(80.0, 80.0), (200.0, 200.0), (320.0, 80.0)];
    let radii = (55.0, 50.0);
    let neck = |from: usize| band(centers[from], centers[1], 12.0);
    let ovals = centers.map(|center| oval(center, radii));
    let shape = joined(ovals.into_iter().chain([neck(0), neck(2)]).collect());
    let text = |index: usize| [centers[index].0 - 28.0, centers[index].1 - 22.0, 56.0, 44.0];
    // El corte puede entrar hasta dos píxeles en la boca del otro globo.
    const DEPTH: f32 = 2.0;
    for order in [[0, 1, 2], [1, 2, 0], [2, 0, 1]] {
        let texts = order.map(text);
        let scene = Scene::new(drawing(), &shape, &texts, Some([22.0, 27.0, 356.0, 226.0]));
        let own = oval(centers[order[0]], radii);
        let (part, necks) = (
            oval(centers[order[0]], radii),
            joined(vec![neck(0), neck(2)]),
        );
        let others = joined(
            order[1..]
                .iter()
                .map(|&i| oval(centers[i], radii))
                .collect(),
        );
        let allowed: Shape =
            Box::new(move |x, y| part(x, y).min(necks(x, y).max(-DEPTH - others(x, y))));
        let name = format!("tres unidos, texto {}", order[0]);
        assert_within(&name, &scene, &own, &allowed, Usable, 0.90);
    }
}

/// Es la regla de `docs/anotacion.md`: comparten el globo entero.
#[test]
fn two_texts_in_one_balloon_share_it() {
    let shape = oval((200.0, 150.0), (170.0, 100.0));
    let texts = [[80.0, 110.0, 90.0, 80.0], [230.0, 110.0, 90.0, 80.0]];
    let container = Some([27.0, 47.0, 346.0, 206.0]);
    let scene = Scene::new(drawing(), &shape, &texts, container);
    assert_found("dos bloques", &scene, &shape, Usable, 0.98);
    let swapped = Scene {
        region: texts[1],
        others: vec![texts[0]],
        ..scene
    };
    assert_found("dos bloques, el otro", &swapped, &shape, Usable, 0.98);
}

/// La caja del otro texto llega a los dos lados del cuello.
#[test]
fn a_cut_through_a_text_is_not_valid() {
    let pair = Pair::HORIZONTAL;
    let shape = pair.whole(16.0);
    let texts = [pair.texts[0], [175.0, 115.0, 150.0, 70.0]];
    let mut scene = Scene::new(drawing(), &shape, &pair.texts, Some(pair.container));
    scene.others = vec![texts[1]];
    assert_found("corte por un texto", &scene, &shape, Provisional, 0.98);
}

/// Quita del borde del globo una banda de anchura `width` hacia la derecha.
fn opened(shape: &Shape, width: f32) -> Scene {
    opened_towards(shape, width, 0.0)
}

/// Lo mismo hacia `turn`, en radianes. El blanco llega al borde de la página.
fn opened_towards(shape: &Shape, width: f32, turn: f32) -> Scene {
    let mut scene = Scene::new(drawing(), shape, &[TEXT], Some(BOX));
    let gap = Layer::new(SIZE.0, SIZE.1, |x, y| {
        is_towards((x, y), width, turn) && balloon()(x, y) > -1.0
    });
    scene.canvas = scene.canvas.paint(&gap, &[255]);
    scene
}

/// [`balloon`] con una caja holgada y un hueco de anchura `width` solo en la línea:
/// detrás sigue lo que haya en `canvas`.
fn broken(canvas: Canvas, width: f32, turn: f32) -> Scene {
    broken_line(canvas, STROKE, width, turn)
}

/// Lo mismo con una línea de grosor `line`.
fn broken_line(canvas: Canvas, line: f32, width: f32, turn: f32) -> Scene {
    let shape = balloon();
    let container = Some([70.0, 50.0, 260.0, 200.0]);
    let canvas = canvas.paint(&grown(&shape, line), &[0]);
    let mut scene = Scene::new(canvas, &shape, &[TEXT], container);
    let gap = Layer::new(SIZE.0, SIZE.1, |x, y| {
        is_towards((x, y), width, turn) && (-1.0..=line + 1.0).contains(&shape(x, y))
    });
    scene.canvas = scene.canvas.paint(&gap, &[255]);
    scene
}

/// En la banda de anchura `width` que sale del centro del globo hacia `turn`.
fn is_towards((x, y): (f32, f32), width: f32, turn: f32) -> bool {
    let ((x, y), (sin, cos)) = ((x - 200.0, y - 150.0), turn.sin_cos());
    x * cos + y * sin > 0.0 && (y * cos - x * sin).abs() < width / 2.0
}

/// Lo que hay en la máscara más allá del borde del globo, y cuánto es dibujo. Nada
/// puede salir de la caja.
#[track_caller]
fn leaked(scene: &Scene, found: &MaskProposal) -> (usize, usize) {
    let with_line = grown(&balloon(), STROKE + 1.0);
    let image = scene.canvas.image();
    let limit = crop(rect(scene.container.unwrap()), image.view().size()).unwrap();
    let (mut all, mut drawn) = (0, 0);
    for (index, &level) in with_line.level.iter().enumerate() {
        let (x, y) = ((index % SIZE.0) as u32, (index / SIZE.0) as u32);
        if !found.mask.is_set_at_page(PixelPoint { x, y }) {
            continue;
        }
        let (origin, size) = (limit.origin(), limit.size());
        assert!((origin.x..origin.x + size.width()).contains(&x));
        assert!((origin.y..origin.y + size.height()).contains(&y));
        if level == 0.0 {
            all += 1;
            drawn += usize::from(image.view().data()[index] < 255);
        }
    }
    (all, drawn)
}

#[test]
fn a_small_gap_in_the_outline_is_closed() {
    let shape = balloon();
    // En el hueco no hay borde: la máscara puede llegar hasta donde acababa.
    let with_line: Shape = Box::new(|x, y| balloon()(x, y) - STROKE - 1.0);
    for width in [3.0, 20.0] {
        let name = format!("hueco de {width}");
        assert_within(
            &name,
            &opened(&shape, width),
            &shape,
            &with_line,
            Usable,
            0.98,
        );
    }
}

/// Un hueco del 30 % de la altura del globo, unos 56 píxeles, se cierra en cualquier
/// dirección. Con uno mayor, el globo está abierto.
#[test]
fn the_width_of_the_gap_decides() {
    let shape = balloon();
    let with_line: Shape = Box::new(|x, y| balloon()(x, y) - STROKE - 1.0);
    for turn in [0.0, FRAC_PI_2, PI, -FRAC_PI_2] {
        let name = |width: f32| format!("hueco de {width} hacia {turn}");
        let scene = opened_towards(&shape, 50.0, turn);
        assert_within(&name(50.0), &scene, &shape, &with_line, Usable, 0.98);
        let scene = opened_towards(&shape, 62.0, turn);
        assert_found(&name(62.0), &scene, &shape, Provisional, 0.85);
    }
}

/// Un hueco de hasta cuatro píxeles es un defecto de la línea. Por uno mayor puede
/// entrar lo que haya detrás, aunque en estos no entre nada.
#[test]
fn only_a_tiny_gap_next_to_white_is_usable() {
    let dots = [(5.0, 1.1), (6.0, 1.7), (9.0, 1.5), (14.0, 1.8)];
    let paper = || Canvas::new(SIZE, &[255]);
    let toned = dots.map(|(pitch, radius)| paper().paint(&tone(pitch, radius), &[0]));
    for (index, canvas) in [paper()].into_iter().chain(toned).enumerate() {
        for turn in [0.0, 0.7, FRAC_PI_2, -2.2] {
            for (width, quality) in [(4.0, Usable), (6.0, Provisional)] {
                let scene = broken(canvas.clone(), width, turn);
                let found = scene.found().unwrap();
                let name = format!("fondo {index}, hueco de {width} hacia {turn}");
                assert_eq!(found.quality, quality, "{name}");
                assert_eq!(leaked(&scene, &found), (0, 0), "{name}");
            }
        }
    }
    // El extremo de una línea gruesa.
    let found = broken_line(paper(), 6.0, 16.0, 0.7).found().unwrap();
    assert_eq!(found.quality, Provisional);
}

/// Por el contorno roto entra lo que hay detrás: fondo blanco o puntos de trama.
#[test]
fn a_leak_through_a_gap_is_provisional() {
    let paper = || Canvas::new(SIZE, &[255]);
    let lines = |period: f32| {
        let across = |x: f32, y: f32| (x + y / 2.0).rem_euclid(period) < 2.0;
        paper().paint(&Layer::new(SIZE.0, SIZE.1, across), &[0])
    };
    for (name, scene, has_dots) in [
        ("casilla", broken(white_cell(), 34.0, -0.7), false),
        ("rayas", broken(lines(32.0), 50.0, 0.7), false),
        ("rayas juntas", broken(lines(24.0), 34.0, 0.0), false),
        (
            "trama",
            broken(paper().paint(&tone(5.0, 1.1), &[0]), 44.0, FRAC_PI_2),
            true,
        ),
    ] {
        let found = scene.found().unwrap();
        assert_eq!(found.quality, Provisional, "{name}");
        let (all, drawn) = leaked(&scene, &found);
        // Si no entra nada, el caso ya no comprueba la aptitud.
        assert!(all > 0, "{name}");
        assert_eq!(drawn > 0, has_dots, "{name}");
    }
}

/// Una casilla blanca junto al globo, rodeada de dibujo.
fn white_cell() -> Canvas {
    let cell = rectangle((295.0, 70.0), (35.0, 20.0), 0.0, 0.0);
    drawing()
        .paint(&grown(&cell, STROKE), &[0])
        .paint(&interior(&cell), &[255])
}

/// Límite conocido: con un hueco tan ancho como la casilla, el extremo de la línea no
/// se distingue y toda ella entra en un globo apto. Es fondo blanco, nunca dibujo. Si
/// pasa a ser provisional, este caso va con los de la prueba anterior.
#[test]
fn a_white_cell_as_wide_as_the_gap_can_leak() {
    let scene = broken(white_cell(), 44.0, -0.7);
    let found = scene.found().unwrap();
    assert_eq!(found.quality, Usable);
    let (all, drawn) = leaked(&scene, &found);
    assert!(all <= 2400, "{all}");
    assert_eq!(drawn, 0);
}

/// Alcance decidido por el usuario el 2027-01-01: con dos textos en el globo es un grupo,
/// y una línea rota hacia una casilla blanca cerrada no impide que sea apto. Lo que entra
/// es papel y no pasa de la caja.
#[test]
fn a_broken_balloon_with_two_texts_can_take_white_paper_from_a_cell() {
    let halves = [[150.0, 105.0, 46.0, 90.0], [204.0, 105.0, 46.0, 90.0]];
    for (texts, quality) in [(&halves[..], Usable), (&halves[..1], Provisional)] {
        let mut scene = broken(white_cell(), 34.0, -0.7);
        scene.region = texts[0];
        scene.others = texts[1..].to_vec();
        let found = scene.found().unwrap();
        assert_eq!(found.quality, quality, "{} textos", texts.len());
        // Comprueba también que no sale de la caja.
        let (all, drawn) = leaked(&scene, &found);
        assert!((1..=2400).contains(&all), "{all}");
        assert_eq!(drawn, 0);
    }
}

/// Más allá de la página no hay globo: la línea pegada a su borde no está rota.
#[test]
fn an_outline_on_the_page_border_is_closed() {
    let (rx, ry) = (120.0, 90.0);
    let (left, top) = (rx + STROKE, ry + STROKE);
    let (right, bottom) = (SIZE.0 as f32 - left, SIZE.1 as f32 - top);
    for (x, y) in [(left, 150.0), (200.0, top), (right, 150.0), (200.0, bottom)] {
        let container = [x - left, y - top, 2.0 * left, 2.0 * top];
        let text = [x - 50.0, y - 45.0, 100.0, 90.0];
        for (name, shape) in [
            ("óvalo", oval((x, y), (rx, ry))),
            ("recuadro", rectangle((x, y), (rx, ry), 0.0, 0.0)),
        ] {
            let scene = Scene::new(drawing(), &shape, &[text], Some(container));
            let name = format!("{name} en {x}, {y}");
            assert_found(&name, &scene, &shape, Usable, 0.98);
        }
    }
}

/// Los entrantes de un globo de grito acaban en pico, como una línea rota.
#[test]
fn the_peaks_of_a_shout_are_not_a_broken_outline() {
    for (spikes, depth) in [(10.0, 0.25), (16.0, 0.25), (24.0, 0.25)] {
        let shape: Shape = Box::new(move |x, y| {
            let (x, y) = ((x - 200.0) / 100.0, (y - 150.0) / 75.0);
            let turn = (y.atan2(x) * spikes / TAU).rem_euclid(1.0);
            let edge = 1.0 + depth * (1.0 - 2.0 * (turn - 0.5).abs());
            // Aproxima la distancia al borde: la línea es más fina en los lados.
            (x.hypot(y) - edge) * 50.0
        });
        let container = Some([72.0, 53.0, 256.0, 194.0]);
        let scene = Scene::new(drawing(), &shape, &[TEXT], container);
        let found = scene.found().unwrap();
        assert_eq!(found.quality, Usable, "{spikes} picos de {depth}");
        assert_eq!(score(&found, &interior(&shape)).outside, 0);
    }
}

/// Lo que no es el contorno roto y se le parece: los puntos de una trama densa
/// pegados al borde y un dibujo suelto junto a él.
#[test]
fn marks_next_to_the_edge_are_not_a_broken_outline() {
    let shape = rectangle((200.0, 150.0), (90.0, 67.0), 0.25, 0.0);
    let container = Some([80.0, 50.0, 240.0, 200.0]);
    let mut scene = Scene::new(drawing(), &shape, &[TEXT], container);
    let dots = inside(tone(6.0, 2.1), &shape);
    scene.canvas = scene.canvas.paint(&dots, &[0]);
    assert_eq!(scene.write(0).found().unwrap().quality, Usable, "trama");

    let shape = balloon();
    let mut scene = Scene::new(drawing(), &shape, &[TEXT], Some(BOX));
    let mark = Layer::new(SIZE.0, SIZE.1, |x, y| {
        (-6.0..-4.0).contains(&shape(x, y)) && y < 150.0 && (x - 200.0).abs() < 20.0
    });
    scene.canvas = scene.canvas.paint(&mark, &[0]);
    assert_eq!(scene.found().unwrap().quality, Usable, "dibujo suelto");
}

/// Dos globos separados por una línea con un hueco: el corte es un cuello claro.
#[test]
fn a_gap_between_two_texts_is_a_neck() {
    let both = rectangle((200.0, 150.0), (150.0, 70.0), 0.0, 0.0);
    // Hasta el centro de la línea.
    let left = rectangle((125.0, 150.0), (75.0, 70.0), 0.0, 0.0);
    let texts = [[80.0, 110.0, 90.0, 80.0], [230.0, 110.0, 90.0, 80.0]];
    let container = Some([47.0, 77.0, 306.0, 146.0]);
    let mut scene = Scene::new(drawing(), &both, &texts, container);
    let wall = Layer::new(SIZE.0, SIZE.1, |x, y| {
        (x - 200.0).abs() < 1.5 && (10.0..70.0).contains(&(y - 150.0).abs())
    });
    scene.canvas = scene.canvas.paint(&wall, &[0]);
    assert_found("pared rota", &scene, &left, Usable, 0.97);
}

/// Globos con el contorno cerrado, de forma, tamaño, fondo y caja al azar.
#[test]
fn a_closed_balloon_never_has_anything_from_outside() {
    // Generador congruencial con semilla fija.
    let mut state = 77_u64;
    let mut random = |from: f32, to: f32| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        from + (to - from) * ((state >> 40) as f32 / (1_u32 << 24) as f32)
    };
    let mut usable = 0;
    for case in 0..24 {
        let center = (random(150.0, 250.0), random(120.0, 180.0));
        let radii = (random(45.0, 120.0), random(45.0, 100.0));
        let tip = (center.0 + radii.0 * 1.1, center.1 + radii.1 * 1.3);
        let base = (center.0 + radii.0 * 0.5, center.1 + radii.1 * 0.6);
        let shape = match case % 3 {
            0 => oval(center, radii),
            1 => rectangle(center, radii, 0.0, 12.0),
            _ => joined(vec![oval(center, radii), tail(base, tip, 25.0)]),
        };
        let (line, fill) = if random(0.0, 1.0) < 0.25 {
            (255, 5)
        } else {
            (0, 255)
        };
        let (period, slope) = (random(20.0, 60.0), random(0.3, 2.0));
        let paper = Canvas::new(SIZE, &[fill]);
        let canvas = match case % 5 {
            0 => paper,
            1 => drawing(),
            2 => paper.paint(&tone(6.0, 1.7), &[line]),
            kind => {
                let lines = Layer::new(SIZE.0, SIZE.1, |x, y| {
                    let across = kind == 4 && (x - y * slope).rem_euclid(period) < 2.0;
                    across || (x + y * slope).rem_euclid(period) < 2.0
                });
                paper.paint(&lines, &[line])
            }
        };
        let size = (radii.0 * random(0.9, 1.3), radii.1 * random(0.9, 1.3));
        let text = [
            center.0 - size.0 / 2.0,
            center.1 - size.1 / 2.0,
            size.0,
            size.1,
        ];
        // La caja del detector se aparta hasta un 5 % por cada lado.
        let mut side = |length: f32| length * random(0.96, 1.05);
        let (left, top) = (center.0 - side(radii.0), center.1 - side(radii.1));
        let (right, bottom) = (center.0 + side(radii.0), center.1 + side(radii.1));
        let container = [left, top, right - left, bottom - top];
        let scene = Scene::colored(canvas, &shape, &[text], Some(container), line, fill);
        let found = scene.found().unwrap();
        if found.quality == Usable {
            usable += 1;
            let score = score(&found, &interior(&shape));
            assert_eq!(score.outside, 0, "caso {case}: {score:?}");
        }
    }
    // Si casi ninguna es apta, no se ha comprobado nada.
    assert!(usable >= 18, "{usable}");
}

#[test]
fn an_open_balloon_gives_a_provisional_ellipse() {
    let shape = balloon();
    for width in [70.0, 120.0] {
        let scene = opened(&shape, width);
        assert_found(
            &format!("abierto {width}"),
            &scene,
            &shape,
            Provisional,
            0.85,
        );
    }
    // Con otro texto en la caja, la elipse solo rodea el de la región.
    let mut scene = opened(&shape, 120.0);
    scene.others = vec![[262.0, 120.0, 30.0, 60.0]];
    let around = oval((200.0, 150.0), (50.0 * 2_f32.sqrt(), 45.0 * 2_f32.sqrt()));
    assert_found("abierto con otro texto", &scene, &around, Provisional, 0.97);
    // Un texto con caja en medio de la nada.
    let mut scene = free(Canvas::new(SIZE, &[255]));
    scene.container = Some(BOX);
    let ellipse = oval((200.0, 150.0), (124.0, 94.0));
    assert_found("caja sin globo", &scene, &ellipse, Provisional, 0.98);
    // Sobre un fondo con textura no hay ni elipse.
    let rough = |x: usize, y: usize| {
        if (x / 2 + y / 2).is_multiple_of(2) {
            255.0
        } else {
            222.0
        }
    };
    let mut scene = free(Canvas::shaded(SIZE, rough));
    scene.container = Some(BOX);
    assert_none("caja con textura sin globo", &scene);
}

/// Un pasillo blanco que sale del globo se corta donde empieza.
#[test]
fn a_corridor_is_cut_at_the_balloon() {
    let shape = balloon();
    let corridor: Shape = Box::new(|x, y| ((y - 150.0).abs() - 7.0).max(300.0 - x));
    let mut scene = Scene::new(
        drawing().paint(&grown(&corridor, STROKE), &[0]),
        &shape,
        &[TEXT],
        Some([76.0, 56.0, 262.0, 188.0]),
    );
    scene.canvas = scene.canvas.paint(&interior(&corridor), &[255]);
    assert_found("pasillo", &scene, &shape, Usable, 0.98);
}

/// Entre las dos líneas de un borde doble hay tanto blanco como en el hueco: el
/// borde roto queda en medio de la máscara.
#[test]
fn a_leak_along_the_outline_is_doubtful() {
    let shape = balloon();
    let double = drawing()
        .paint(&grown(&shape, 23.0), &[0])
        .paint(&grown(&shape, 20.0), &[255]);
    let container = Some([54.0, 34.0, 292.0, 232.0]);
    let mut scene = Scene::new(double, &shape, &[TEXT], container);
    let gap: Shape = Box::new(|x, y| ((y - 150.0).abs() - 14.0).max((x - 322.0).abs() - 6.0));
    scene.canvas = scene.canvas.paint(&interior(&gap), &[255]);
    let whole: Shape = Box::new(|x, y| balloon()(x, y) - 20.0);
    assert_found("borde doble roto", &scene, &whole, Provisional, 0.85);

    // Con el borde doble solo a la derecha, el roto no es un dibujo suelto.
    let outer = || -> Shape { Box::new(|x, y| (balloon()(x, y) - 20.0).max(200.0 - x)) };
    let double = drawing()
        .paint(&grown(&outer(), STROKE), &[0])
        .paint(&interior(&outer()), &[255]);
    let mut scene = Scene::new(double, &shape, &[TEXT], container);
    scene.canvas = scene.canvas.paint(&interior(&gap), &[255]);
    let whole = joined(vec![balloon(), outer()]);
    assert_found("borde medio doble", &scene, &whole, Provisional, 0.85);
}

#[test]
fn the_edge_of_the_page_closes_a_balloon() {
    let shape = oval((90.0, 150.0), (120.0, 90.0));
    let text = [50.0, 105.0, 100.0, 90.0];
    let scene = Scene::new(drawing(), &shape, &[text], Some([0.0, 56.0, 214.0, 188.0]));
    assert_found("cortado por la página", &scene, &shape, Usable, 0.98);
    let shape = oval((330.0, 240.0), (120.0, 90.0));
    let text = [290.0, 200.0, 90.0, 80.0];
    let scene = Scene::new(
        drawing(),
        &shape,
        &[text],
        Some([206.0, 146.0, 194.0, 154.0]),
    );
    assert_found("cortado por una esquina", &scene, &shape, Usable, 0.98);
    let shape = oval((200.0, 60.0), (120.0, 90.0));
    let text = [150.0, 20.0, 100.0, 80.0];
    let scene = Scene::new(drawing(), &shape, &[text], Some([76.0, 0.0, 248.0, 154.0]));
    assert_found("cortado por arriba", &scene, &shape, Usable, 0.98);
    // Sin borde, lo que cierran dos lados opuestos es la página.
    let mut scene = free(Canvas::new(SIZE, &[255]));
    scene.container = Some([0.0, 0.0, 400.0, 300.0]);
    let page = rectangle((200.0, 150.0), (200.0, 150.0), 0.0, 0.0);
    assert_found("página entera", &scene, &page, Provisional, 0.98);
    // Tampoco con una trama cuyos puntos llegan al borde.
    let dots = Layer::new(SIZE.0, SIZE.1, |x, y| x % 2.0 < 1.0 && y % 2.0 < 1.0);
    scene.canvas = Canvas::new(SIZE, &[255]).paint(&dots, &[0]);
    let found = scene.found_with(None).unwrap();
    assert_eq!(found.quality, Provisional, "página con trama");
}

#[test]
fn a_narration_box_is_found_without_a_container() {
    let center = (200.0, 150.0);
    for (name, shape) in [
        ("recuadro", rectangle(center, (75.0, 65.0), 0.0, 0.0)),
        (
            "recuadro redondeado",
            rectangle(center, (75.0, 65.0), 0.0, 15.0),
        ),
        ("recuadro rotado", rectangle(center, (85.0, 75.0), 0.3, 0.0)),
        ("globo sin caja", oval(center, (90.0, 80.0))),
    ] {
        let scene = Scene::new(drawing(), &shape, &[TEXT], None);
        assert_found(name, &scene, &shape, Usable, 0.98);
        let scene = Scene::colored(drawing(), &shape, &[TEXT], None, 255, 10);
        assert_found(&format!("{name}, oscuro"), &scene, &shape, Usable, 0.98);
    }
    // Con trama dentro.
    let shape = rectangle(center, (75.0, 65.0), 0.0, 0.0);
    for (pitch, radius) in [(5.0, 1.1), (6.0, 1.7), (9.0, 2.3)] {
        let mut scene = Scene::new(drawing(), &shape, &[TEXT], None);
        scene.canvas = scene
            .canvas
            .paint(&inside(tone(pitch, radius), &shape), &[0]);
        let name = format!("recuadro con trama de {pitch}");
        assert_found(&name, &scene.write(0), &shape, Usable, 0.95);
    }
    // Con otro texto dentro no se sabe si es un recuadro o una viñeta.
    let shape = rectangle(center, (90.0, 60.0), 0.0, 0.0);
    let texts = [[116.0, 105.0, 80.0, 90.0], [204.0, 105.0, 80.0, 90.0]];
    let scene = Scene::new(drawing(), &shape, &texts, None);
    assert_found("recuadro compartido", &scene, &shape, Provisional, 0.98);
}

/// Una viñeta es mucho mayor que su texto, contiene dibujo o llega al borde de la
/// página.
#[test]
fn a_panel_or_the_page_is_not_a_container() {
    let white = || Canvas::new(SIZE, &[255]);
    assert_none("texto libre sobre blanco", &free(white()));
    assert_none("texto libre sobre dibujo", &free(drawing()));
    let panel = rectangle((200.0, 150.0), (180.0, 130.0), 0.0, 0.0);
    assert_none(
        "texto en una viñeta",
        &Scene::new(white(), &panel, &[TEXT], None),
    );
    // Cabe en la ventana, pero el texto ocupa menos de la cuarta parte.
    let panel = rectangle((200.0, 150.0), (110.0, 95.0), 0.0, 0.0);
    assert_none(
        "viñeta mediana",
        &Scene::new(drawing(), &panel, &[TEXT], None),
    );
    let panel = rectangle((200.0, 150.0), (85.0, 95.0), 0.0, 0.0);
    let mut scene = Scene::new(drawing(), &panel, &[TEXT], None);
    let sketch: Shape = Box::new(|x, y| (oval((200.0, 218.0), (60.0, 18.0))(x, y)).abs() - 1.5);
    scene.canvas = scene.canvas.paint(&interior(&sketch), &[0]);
    assert_none("viñeta con dibujo", &scene);
    let corner = rectangle((50.0, 50.0), (75.0, 65.0), 0.0, 0.0);
    let text = [10.0, 10.0, 100.0, 90.0];
    assert_none("sangrado", &Scene::new(drawing(), &corner, &[text], None));
    // El contorno de las letras rodea el texto, pero no lo contiene.
    let halo: Shape = Box::new(|x, y| {
        let far = |cx: f32| oval((cx, 150.0), (26.0, 40.0))(x, y).abs();
        far(170.0).min(far(230.0)) - 12.0
    });
    let outlined = drawing().paint(&interior(&halo), &[255]);
    assert_none("contorno de las letras", &free(outlined));
    // Una forma con entrantes.
    let cross = joined(vec![
        rectangle((200.0, 150.0), (95.0, 45.0), 0.0, 0.0),
        rectangle((200.0, 150.0), (40.0, 95.0), 0.0, 0.0),
    ]);
    assert_none("cruz", &Scene::new(drawing(), &cross, &[TEXT], None));
}

#[test]
fn a_complex_background_has_no_mask() {
    let shape = balloon();
    for container in [None, Some(BOX)] {
        for block in [3, 7, 12] {
            let noise = |x: usize, y: usize| ((x / block * 73 + y / block * 151) * 89 % 256) as f32;
            let mut scene = free(Canvas::shaded(SIZE, noise));
            scene.container = container;
            assert_none(&format!("fondo de bloques de {block}"), &scene);
        }
        // El fondo del ensayo de S0.5.
        let grain = |x: usize, y: usize| {
            let level = if shape(x as f32, y as f32) < 0.0 {
                148
            } else {
                127
            };
            (level + (11 * x + 7 * y + (x ^ y)) % 54) as f32
        };
        let mut scene = free(Canvas::shaded(SIZE, grain));
        scene.container = container;
        assert_none("fondo complejo de S0.5", &scene);
    }
}

/// Un globo cerrado con el papel desigual se ve, pero no permite limpiar.
#[test]
fn a_rough_balloon_is_provisional() {
    let shape = balloon();
    let grain = |x: usize, y: usize| (190 + (11 * x + 7 * y + (x ^ y)) % 60) as f32;
    let mut paper = Canvas::shaded(SIZE, grain);
    let around: Shape = Box::new(|x, y| -balloon()(x, y));
    paper = paper.paint(&interior(&around), &[0]);
    let mut scene = free(paper);
    scene.container = Some(BOX);
    assert_found("papel desigual", &scene, &shape, Provisional, 0.90);
}

/// La máscara de texto no da forma al globo. Si dice que el texto está en otra
/// parte, hay una duda.
#[test]
fn a_wrong_text_mask_never_changes_the_shape() {
    let shape = balloon();
    let scene = Scene::new(drawing(), &shape, &[TEXT], Some(BOX));
    let expected = scene.found().unwrap();
    let mask = |[x, y, width, height]: [u32; 4], is_set: fn(u32, u32) -> bool| {
        let origin = PixelPoint { x, y };
        let rect = PixelRect::new(origin, PixelSize::new(width, height).unwrap()).unwrap();
        let bits = (0..width * height).map(|i| is_set(x + i % width, y + i / width));
        let page = PixelSize::new(SIZE.0 as u32, SIZE.1 as u32).unwrap();
        MaskBitmap::new(MaskExtent::Crop(rect), page, bits.collect()).unwrap()
    };
    let whole = [0, 0, SIZE.0 as u32, SIZE.1 as u32];
    assert_eq!(scene.found_with(None).unwrap(), expected);
    for (mask, quality) in [
        (mask([150, 105, 100, 90], |_, _| false), Usable),
        (mask([150, 105, 100, 90], |_, _| true), Usable),
        (mask([150, 105, 100, 90], |x, _| x < 170), Usable),
        (mask(whole, |_, _| true), Provisional),
        (mask([0, 0, 40, 40], |_, _| true), Provisional),
        // Marca el borde del globo y lo de fuera.
        (mask(whole, |x, y| x < 100 && y > 80), Provisional),
    ] {
        let found = scene.found_with(Some(&mask)).unwrap();
        let score = score(&found, &interior(&shape));
        assert!(score.iou >= 0.98 && score.outside == 0, "{score:?}");
        assert_eq!(found.quality, quality);
    }
}

/// Sin la máscara, una letra pegada al borde deja un entrante.
#[test]
fn a_letter_that_touches_the_outline_is_covered() {
    let shape = balloon();
    let mut scene = Scene::new(drawing(), &shape, &[TEXT], Some(BOX));
    let bar = rectangle((200.0, 72.0), (3.0, 14.0), 0.0, 0.0);
    let bar = inside(interior(&bar), &shape);
    scene.canvas = scene.canvas.paint(&bar, &[0]);
    let page = PixelSize::new(SIZE.0 as u32, SIZE.1 as u32).unwrap();
    let mask = MaskBitmap::new(MaskExtent::FullPage, page, bar.truth()).unwrap();
    let found = scene.found_with(Some(&mask)).unwrap();
    let covered = |found: &MaskProposal| {
        let set = bar.truth().into_iter().enumerate().filter(|&(_, set)| set);
        let set = set.map(|(i, _)| (i % SIZE.0, i / SIZE.0));
        let (all, hit) = set.fold((0, 0), |(all, hit), (x, y)| {
            let point = PixelPoint {
                x: x as u32,
                y: y as u32,
            };
            (all + 1, hit + usize::from(found.mask.is_set_at_page(point)))
        });
        100 * hit / all
    };
    assert_eq!(found.quality, Usable);
    assert!(covered(&found) >= 90, "{}", covered(&found));
    assert_eq!(score(&found, &interior(&shape)).outside, 0);
    // Si la máscara no la marca, no se añade.
    assert!(covered(&scene.found_with(None).unwrap()) < 50);
}

#[test]
fn a_drawing_in_the_balloon_is_doubtful_unless_it_is_small() {
    let shape = oval((200.0, 150.0), (160.0, 120.0));
    let container = Some([36.0, 26.0, 328.0, 248.0]);
    for (radius, quality) in [(14.0, Usable), (34.0, Provisional)] {
        let mut scene = Scene::new(drawing(), &shape, &[TEXT], container);
        let ring: Shape =
            Box::new(move |x, y| oval((300.0, 150.0), (radius, radius))(x, y).abs() - 1.5);
        scene.canvas = scene.canvas.paint(&interior(&ring), &[0]);
        assert_found(
            &format!("dibujo de {radius}"),
            &scene,
            &shape,
            quality,
            0.90,
        );
    }
}

/// El detector no da la caja exacta: la máscara no sale de ella.
#[test]
fn the_container_can_be_loose_or_short() {
    let shape = balloon();
    let clipped = |[x, y, width, height]: [f32; 4]| -> Shape {
        let center = (x + width / 2.0, y + height / 2.0);
        let limit = rectangle(center, (width / 2.0, height / 2.0), 0.0, 0.0);
        Box::new(move |x, y| balloon()(x, y).max(limit(x, y)))
    };
    let loose = [50.0, 40.0, 300.0, 222.0];
    let scene = Scene::new(drawing(), &shape, &[TEXT], Some(loose));
    assert_found("caja holgada", &scene, &shape, Usable, 0.98);
    let short = [87.0, 65.0, 226.0, 170.0];
    let scene = Scene::new(drawing(), &shape, &[TEXT], Some(short));
    assert_found("caja corta", &scene, &clipped(short), Usable, 0.98);
    // Le falta un cuarto del globo.
    let half = [76.0, 56.0, 170.0, 188.0];
    let scene = Scene::new(drawing(), &shape, &[TEXT], Some(half));
    assert_eq!(scene.found().unwrap().quality, Provisional);
    // Le falta algo más de lo que se admite, sin llegar al borde de la ventana.
    let narrow = [104.0, 56.0, 192.0, 188.0];
    let scene = Scene::new(drawing(), &shape, &[TEXT], Some(narrow));
    assert_found("caja estrecha", &scene, &clipped(narrow), Provisional, 0.98);
    // Es mucho más grande que el globo.
    let huge = [0.0, 0.0, 400.0, 300.0];
    let small = oval((200.0, 150.0), (75.0, 70.0));
    let text = [165.0, 115.0, 70.0, 70.0];
    let scene = Scene::new(drawing(), &small, &[text], Some(huge));
    assert_found("caja enorme", &scene, &small, Provisional, 0.98);
}

/// Un tercio de la caja del texto cae fuera del globo.
#[test]
fn a_loose_text_box_is_doubtful() {
    let shape = oval((200.0, 150.0), (75.0, 70.0));
    let container = Some([122.0, 77.0, 156.0, 146.0]);
    let mut scene = Scene::new(drawing(), &shape, &[[165.0, 115.0, 70.0, 70.0]], container);
    scene.region = [112.0, 78.0, 176.0, 144.0];
    let found = scene.found_with(None).unwrap();
    assert_eq!(found.quality, Provisional);
}

/// Con una caja pequeña no se mira el resto de la página.
#[test]
fn nothing_far_from_the_box_matters() {
    let shape = balloon();
    let scene = Scene::new(drawing(), &shape, &[TEXT], Some(BOX));
    let expected = scene.found();
    let mut dirty = Scene::new(drawing(), &shape, &[TEXT], Some(BOX));
    // La ventana añade un sexto del lado menor.
    let far = Layer::new(SIZE.0, SIZE.1, |x, y| {
        !(44.0..356.0).contains(&x) || !(24.0..276.0).contains(&y)
    });
    dirty.canvas = dirty.canvas.paint(&far, &[200]);
    assert_eq!(dirty.found(), expected);
}

/// Busca en una imagen gris de `size` con el nivel que da `level`.
fn find(
    size: (u32, u32),
    region: [f32; 4],
    container: Option<[f32; 4]>,
    level: impl Fn(u32, u32) -> u8,
) -> Result<Option<MaskProposal>, VisionError> {
    let data: Vec<u8> = (0..size.0 * size.1)
        .map(|i| level(i % size.0, i / size.0))
        .collect();
    let page = PixelSize::new(size.0, size.1).unwrap();
    let image = ImageView::new(page, PixelFormat::Gray8, &data).unwrap();
    ClassicBubbleSegmenter.segment(&input(image, region, container))
}

pub(super) fn input(
    image: ImageView<'_>,
    region: [f32; 4],
    container: Option<[f32; 4]>,
) -> BubbleSegmentInput<'_> {
    BubbleSegmentInput {
        page_id: PageId::from_raw(RawUlid::from_u128(1)),
        region_id: RegionId::from_raw(RawUlid::from_u128(2)),
        image,
        region_bbox: rect(region),
        container: container.map(rect),
        text_mask: None,
        other_text_boxes: &[],
    }
}

#[test]
fn tiny_pages_and_boxes_do_not_fail() {
    for size in [(1, 1), (1, 40), (40, 1), (2, 2), (3, 3), (17, 9)] {
        let whole = [0.0, 0.0, size.0 as f32, size.1 as f32];
        for container in [None, Some(whole)] {
            for level in [|_, _| 255, |x, y| ((x + y) % 2 * 255) as u8] {
                let found = find(size, whole, container, level).unwrap();
                assert!(found.is_none_or(|found| found.quality == Provisional));
                find(size, [0.0, 0.0, 1.0, 1.0], container, level).unwrap();
            }
        }
    }
    // Una caja de un píxel dentro de un recuadro, y otra lejos de su globo.
    let framed = |x: u32, y: u32| {
        if (10..50).contains(&x) && (10..50).contains(&y) {
            255
        } else {
            0
        }
    };
    let dot = [30.0, 30.0, 1.0, 1.0];
    assert_eq!(find((60, 60), dot, None, framed).unwrap(), None);
    let far = find((60, 60), dot, Some([0.0, 0.0, 9.0, 9.0]), framed);
    assert_eq!(far.unwrap(), None);
}

/// El límite acota la memoria y el tiempo, y no depende de la página.
#[test]
fn a_balloon_that_is_too_large_has_no_mask() {
    let side = 4000;
    assert_eq!(u64::from(side * side), MAX_BUBBLE_AREA);
    let text = [1000.0, 1000.0, 100.0, 100.0];
    // El globo es pequeño para que la prueba sea rápida.
    let inside = |side: u32| (980..1120).contains(&side);
    let small = |x: u32, y: u32| if inside(x) && inside(y) { 255 } else { 0 };
    let page = |height: u32| Some([0.0, 0.0, side as f32, height as f32]);
    let log = captured(|| {
        let found = find((side, side + 1), text, page(side + 1), small);
        assert_eq!(found.unwrap(), None);
    });
    assert_warned(&log, "bubble:");
    let log = captured(|| {
        assert!(
            find((side, side), text, page(side), small)
                .unwrap()
                .is_some()
        )
    });
    assert_eq!(log, "");

    let long = MAX_PAGE_SIDE + 1;
    let text = [2.0, 2.0, 6.0, 20.0];
    let framed = |x: u32, y: u32| if x < 3 || y < 3 { 0 } else { 255 };
    let log = captured(|| {
        let whole = Some([0.0, 0.0, 10.0, long as f32]);
        assert_eq!(find((10, long), text, whole, framed).unwrap(), None);
    });
    assert_warned(&log, "bubble:");
    // Un globo pequeño de esa página se busca.
    let log = captured(|| {
        let near = Some([0.0, 0.0, 10.0, 60.0]);
        assert!(find((10, long), text, near, framed).unwrap().is_some());
    });
    assert_eq!(log, "");
}

/// Miles de cajas que cubren la página no multiplican el trabajo.
#[test]
fn too_many_texts_are_doubtful() {
    let shape = balloon();
    let mut scene = Scene::new(drawing(), &shape, &[TEXT], Some(BOX));
    scene.others = vec![TEXT; 20];
    assert_found("textos repetidos", &scene, &shape, Usable, 0.98);
    scene.others = vec![[0.0, 0.0, 400.0, 300.0]; 5];
    assert_eq!(scene.found().unwrap().quality, Provisional);
}

#[test]
fn wrong_inputs_are_errors() {
    let page = PixelSize::new(20, 20).unwrap();
    let data = [255; 20 * 20 * 4];
    let error = |input: &BubbleSegmentInput<'_>| match ClassicBubbleSegmenter.segment(input) {
        Err(VisionError::InvalidInput(cause)) => cause,
        other => panic!("{other:?}"),
    };
    let alpha = ImageView::new(page, PixelFormat::Rgba8, &data).unwrap();
    let inside = [2.0, 2.0, 5.0, 5.0];
    let cause = error(&input(alpha, inside, None));
    assert_eq!(cause, InvalidVisionInput::UnsupportedPixelFormat);
    let gray = ImageView::new(page, PixelFormat::Gray8, &data[..400]).unwrap();
    let outside = [20.0, 0.0, 5.0, 5.0];
    for (region, container) in [(outside, None), (inside, Some(outside))] {
        let cause = error(&input(gray, region, container));
        assert_eq!(cause, InvalidVisionInput::BoxOutsideImage);
    }
    let other = PixelSize::new(30, 20).unwrap();
    let mask = MaskBitmap::new(MaskExtent::FullPage, other, vec![true; 600]).unwrap();
    let with_mask = BubbleSegmentInput {
        text_mask: Some(&mask),
        ..input(gray, inside, None)
    };
    assert_eq!(error(&with_mask), InvalidVisionInput::MaskSizeMismatch);
}

/// Si esta prueba falla, algún globo ha cambiado: sube [`BUBBLE_SEG_VERSION`] para
/// que el pipeline lo recalcule y actualiza la huella. También comprueba que todas
/// las plataformas dan los mismos píxeles.
#[test]
fn the_version_identifies_the_result() {
    // Niveles enteros, para no depender de cómo redondea el dibujo.
    let is_in = |x: u32, y: u32, (cx, cy): (u32, u32), (rx, ry): (u32, u32)| {
        let (dx, dy) = (x.abs_diff(cx), y.abs_diff(cy));
        dx * dx * ry * ry + dy * dy * rx * rx <= rx * rx * ry * ry
    };
    let lobe = |x: u32, y: u32, grow: u32| {
        is_in(x, y, (60, 60), (45 + grow, 40 + grow))
            || is_in(x, y, (170, 80), (45 + grow, 40 + grow))
    };
    let neck = |x: u32, y: u32, grow: u32, half: u32| {
        (60..170).contains(&x) && y.abs_diff(70) <= half + grow
    };
    let ink = |x: u32, y: u32| {
        let inside = (40..80).contains(&x) && (40..80).contains(&y)
            || (150..190).contains(&x) && (60..100).contains(&y);
        inside && x % 10 < 3 && y % 13 < 9
    };
    let mut hasher = Sha256::new();
    let mut qualities = Vec::new();
    let mut record = |found: &MaskProposal| {
        qualities.push(found.quality == Usable);
        for side in extent(found) {
            hasher.update(side.to_le_bytes());
        }
        hasher.update([u8::from(found.quality == Usable)]);
        let bits = found.mask.bits().iter().map(|&bit| bit.into());
        hasher.update(bits.collect::<Vec<u8>>());
    };
    for (half, dots, container) in [
        (6, false, Some([10.0, 14.0, 212.0, 112.0])),
        (24, false, Some([10.0, 14.0, 212.0, 112.0])),
        (6, true, Some([10.0, 14.0, 212.0, 112.0])),
        (0, false, None),
        (6, false, Some([12.0, 17.0, 100.0, 90.0])),
        // El otro globo está fuera de la ventana.
        (24, false, Some([12.0, 17.0, 100.0, 90.0])),
    ] {
        let level = |x: u32, y: u32| {
            let is_dot = dots && x % 7 < 2 && y % 7 < 2;
            if ink(x, y) || (is_dot && lobe(x, y, 0)) {
                (x * 7 + y * 3) as u8 % 40
            } else if lobe(x, y, 0) || (half > 0 && neck(x, y, 0, half)) {
                255 - (x * 3 + y) as u8 % 20
            } else if lobe(x, y, 3) || (half > 0 && neck(x, y, 3, half)) {
                0
            } else {
                (x * 13 + y * 29) as u8 % 200
            }
        };
        let data: Vec<u8> = (0..230 * 140).map(|i| level(i % 230, i / 230)).collect();
        let page = PixelSize::new(230, 140).unwrap();
        let image = ImageView::new(page, PixelFormat::Gray8, &data).unwrap();
        let others = [rect([146.0, 56.0, 46.0, 46.0])];
        let input = BubbleSegmentInput {
            other_text_boxes: &others,
            ..input(image, [36.0, 36.0, 46.0, 46.0], container)
        };
        record(&ClassicBubbleSegmenter.segment(&input).unwrap().unwrap());
    }

    // Un solo globo: abierto por la derecha, en color y con una letra pegada al borde.
    let page = PixelSize::new(120, 120).unwrap();
    let is_bar = |x: u32, y: u32| (58..63).contains(&x) && (18..34).contains(&y);
    type Level = fn(u32, u32) -> [u8; 3];
    let paper: Level = |x, y| {
        [
            250 - (x * 3 + y) as u8 % 20,
            240,
            200 - (x + y * 5) as u8 % 20,
        ]
    };
    let around: Level = |x, y| [(x * 13 + y * 29) as u8 % 200, 90, 40];
    for (is_open, is_color, has_bar) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let color = |x: u32, y: u32| {
            let is_gap = is_open && x >= 60 && y.abs_diff(60) < 30;
            if ink(x, y) || (has_bar && is_bar(x, y) && is_in(x, y, (60, 60), (45, 40))) {
                [20, 10, 60]
            } else if is_gap || is_in(x, y, (60, 60), (45, 40)) {
                paper(x, y)
            } else if is_in(x, y, (60, 60), (48, 43)) {
                // Solo se aparta del papel en el rojo.
                [30, 240, 190]
            } else {
                around(x, y)
            }
        };
        let points = (0..120 * 120).map(|i| (i % 120, i / 120));
        let (format, data): (_, Vec<u8>) = if is_color {
            let data = points.clone().flat_map(|(x, y)| color(x, y));
            (PixelFormat::Rgb8, data.collect())
        } else {
            let data = points.clone().map(|(x, y)| color(x, y)[0]);
            (PixelFormat::Gray8, data.collect())
        };
        let marked = points.map(|(x, y)| ink(x, y) || is_bar(x, y)).collect();
        let marked = MaskBitmap::new(MaskExtent::FullPage, page, marked).unwrap();
        let image = ImageView::new(page, format, &data).unwrap();
        let input = BubbleSegmentInput {
            text_mask: has_bar.then_some(&marked),
            ..input(
                image,
                [36.0, 36.0, 46.0, 46.0],
                Some([12.0, 17.0, 97.0, 87.0]),
            )
        };
        record(&ClassicBubbleSegmenter.segment(&input).unwrap().unwrap());
    }
    // El contorno roto ante papel blanco, a cada lado del límite.
    for half in [4, 2] {
        let level = |x: u32, y: u32| {
            let is_gap = x >= 60 && (60 - half..60 + half).contains(&y);
            let is_line =
                is_in(x, y, (60, 60), (48, 43)) && !is_in(x, y, (60, 60), (45, 40)) && !is_gap;
            if ink(x, y) || is_line {
                0
            } else {
                255 - (x * 3 + y) as u8 % 20
            }
        };
        let data: Vec<u8> = (0..120 * 120).map(|i| level(i % 120, i / 120)).collect();
        let image = ImageView::new(page, PixelFormat::Gray8, &data).unwrap();
        let container = Some([12.0, 17.0, 97.0, 87.0]);
        let input = input(image, [36.0, 36.0, 46.0, 46.0], container);
        record(&ClassicBubbleSegmenter.segment(&input).unwrap().unwrap());
    }
    assert_eq!(
        qualities,
        [
            true, true, true, true, true, true, false, true, true, false, true
        ]
    );
    assert_eq!(
        (
            BUBBLE_SEG_VERSION,
            format!("{:x}", hasher.finalize()).as_str()
        ),
        (
            "2",
            "8ee96e274525aebb545cc5c3f82fc1121d8004deea3dd2162520d3a3162465fe"
        )
    );
}
