//! Máscara de texto sobre dibujos con verdad de referencia (§9, D7).
//!
//! Son muestras sintéticas: comprueban cada situación y no dicen qué calidad
//! tiene la máscara en páginas reales, que mide S3.6.

use musubi_domain::asset::{MaskExtent, MaskQuality};
use musubi_domain::geometry::{PixelSize, Rect};
use musubi_domain::image::{ImageView, PixelFormat};
use musubi_domain::stages::vision::{InvalidVisionInput, MaskProposal, VisionError};
use sha2::{Digest, Sha256};

use super::lazy::captured;
use crate::detector::MAX_PAGE_SIDE;
use crate::text_mask::{MAX_TEXT_MASK_AREA, TEXT_MASK_VERSION, text_mask};

use MaskQuality::{Provisional, Usable};

/// Muestras por lado de cada píxel, para suavizar los bordes. Es impar para que
/// ninguno quede justo a la mitad.
const SAMPLES: usize = 5;

/// Trazos de un signo en una celda de lado 1.
type Glyph = &'static [[f32; 4]];

const DAY: Glyph = &[
    [0.2, 0.1, 0.8, 0.1],
    [0.2, 0.5, 0.8, 0.5],
    [0.2, 0.9, 0.8, 0.9],
    [0.2, 0.1, 0.2, 0.9],
    [0.8, 0.1, 0.8, 0.9],
];
const GA: Glyph = &[
    [0.1, 0.35, 0.7, 0.35],
    [0.65, 0.35, 0.55, 0.9],
    [0.4, 0.1, 0.1, 0.9],
    [0.76, 0.08, 0.82, 0.2],
    [0.9, 0.03, 0.96, 0.15],
];
const DOTS: Glyph = &[
    [0.5, 0.2, 0.5, 0.2],
    [0.5, 0.5, 0.5, 0.5],
    [0.5, 0.8, 0.5, 0.8],
];
const COLUMNS: [[Glyph; 3]; 2] = [[DAY, GA, DOTS], [GA, DAY, GA]];

/// Dibujo de `width` × `height` con un nivel de 0 a 1 por píxel.
#[derive(Clone)]
pub(super) struct Layer {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) level: Vec<f32>,
}

impl Layer {
    pub(super) fn new(width: usize, height: usize, inside: impl Fn(f32, f32) -> bool) -> Self {
        let level = (0..width * height)
            .map(|index| {
                let set = (0..SAMPLES * SAMPLES).filter(|sample| {
                    let offset = |sample: usize| (sample as f32 + 0.5) / SAMPLES as f32;
                    let x = (index % width) as f32 + offset(sample % SAMPLES);
                    let y = (index / width) as f32 + offset(sample / SAMPLES);
                    inside(x, y)
                });
                set.count() as f32 / (SAMPLES * SAMPLES) as f32
            })
            .collect();
        Self {
            width,
            height,
            level,
        }
    }

    /// Dos columnas de signos de lado `size`; la primera empieza en `(x, y)`.
    pub(super) fn text(canvas: (usize, usize), (x, y): (f32, f32), size: f32, stroke: f32) -> Self {
        Self::new(canvas.0, canvas.1, |px, py| {
            let columns = COLUMNS.iter().enumerate();
            columns
                .flat_map(|(column, glyphs)| {
                    let row = move |(row, glyph)| (column, row, glyph);
                    glyphs.iter().enumerate().map(row)
                })
                .any(|(column, row, glyph)| {
                    let left = x + column as f32 * size * 1.25;
                    let top = y + row as f32 * size * 1.1;
                    glyph.iter().any(|&[x0, y0, x1, y1]| {
                        let start = (left + x0 * size, top + y0 * size);
                        let end = (left + x1 * size, top + y1 * size);
                        distance((px, py), start, end) <= stroke / 2.0
                    })
                })
        })
    }

    /// Trama de puntos a 45 grados.
    pub(super) fn screentone(width: usize, height: usize, pitch: f32, radius: f32) -> Self {
        Self::new(width, height, |x, y| {
            let turn = std::f32::consts::FRAC_1_SQRT_2 / pitch;
            let (u, v) = ((x + y) * turn, (y - x) * turn);
            (u - u.round()).hypot(v - v.round()) * pitch <= radius
        })
    }

    pub(super) fn truth(&self) -> Vec<bool> {
        self.level.iter().map(|&level| level >= 0.5).collect()
    }
}

pub(super) fn distance((x, y): (f32, f32), (ax, ay): (f32, f32), (bx, by): (f32, f32)) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let length = dx * dx + dy * dy;
    let along = if length > 0.0 {
        (((x - ax) * dx + (y - ay) * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (x - ax - along * dx).hypot(y - ay - along * dy)
}

/// Página en construcción: niveles de 0 a 255 con uno o tres canales.
#[derive(Clone)]
pub(super) struct Canvas {
    size: (usize, usize),
    channels: usize,
    data: Vec<f32>,
}

impl Canvas {
    pub(super) fn new(size: (usize, usize), color: &[u8]) -> Self {
        Self::shaded(size, |_, _| f32::from(color[0])).recolor(color)
    }

    fn shaded(size: (usize, usize), level: impl Fn(usize, usize) -> f32) -> Self {
        let data = (0..size.0 * size.1).map(|i| level(i % size.0, i / size.0));
        Self {
            size,
            channels: 1,
            data: data.collect(),
        }
    }

    fn recolor(mut self, color: &[u8]) -> Self {
        self.channels = color.len();
        let pixels = self.size.0 * self.size.1;
        let color: Vec<_> = color.iter().map(|&level| f32::from(level)).collect();
        self.data = color.repeat(pixels);
        self
    }

    pub(super) fn paint(mut self, layer: &Layer, color: &[u8]) -> Self {
        assert_eq!((layer.width, layer.height), self.size);
        assert_eq!(color.len(), self.channels);
        for (pixel, &level) in self.data.chunks_exact_mut(self.channels).zip(&layer.level) {
            for (value, &color) in pixel.iter_mut().zip(color) {
                *value += (f32::from(color) - *value) * level;
            }
        }
        self
    }

    fn mask(&self, bbox: [f32; 4]) -> Result<Option<MaskProposal>, VisionError> {
        let data: Vec<_> = self.data.iter().map(|value| value.round() as u8).collect();
        let size = PixelSize::new(self.size.0 as u32, self.size.1 as u32).unwrap();
        let format = if self.channels == 1 {
            PixelFormat::Gray8
        } else {
            PixelFormat::Rgb8
        };
        let [x, y, width, height] = bbox;
        text_mask(
            &ImageView::new(size, format, &data).unwrap(),
            Rect::new(x, y, width, height).unwrap(),
        )
    }

    pub(super) fn found(&self, bbox: [f32; 4]) -> MaskProposal {
        self.mask(bbox).unwrap().expect("hay texto")
    }
}

/// Origen y tamaño del recorte.
pub(super) fn extent(proposal: &MaskProposal) -> [u32; 4] {
    let MaskExtent::Crop(crop) = proposal.mask.extent() else {
        panic!("la máscara es un recorte");
    };
    let (origin, size) = (crop.origin(), crop.size());
    [origin.x, origin.y, size.width(), size.height()]
}

/// Cobertura y precisión por píxel dentro de la caja.
pub(super) fn measure(proposal: &MaskProposal, truth: &[bool], width: usize) -> (f64, f64) {
    let [x, y, crop_width, _] = extent(proposal).map(|side| side as usize);
    let (mut both, mut expected, mut found) = (0, 0, 0);
    for (index, &ink) in proposal.mask.bits().iter().enumerate() {
        let (row, column) = (y + index / crop_width, x + index % crop_width);
        let truth = truth[row * width + column];
        both += u32::from(ink && truth);
        expected += u32::from(truth);
        found += u32::from(ink);
    }
    assert!(expected > 0 && found > 0);
    (
        f64::from(both) / f64::from(expected),
        f64::from(both) / f64::from(found),
    )
}

#[track_caller]
pub(super) fn assert_quality(
    proposal: &MaskProposal,
    text: &Layer,
    quality: MaskQuality,
    coverage: f64,
    precision: f64,
) {
    let (found_coverage, found_precision) = measure(proposal, &text.truth(), text.width);
    assert!(
        found_coverage >= coverage && found_precision >= precision,
        "cobertura {found_coverage:.3} y precisión {found_precision:.3}"
    );
    assert_eq!(proposal.quality, quality);
    assert_eq!(proposal.confidence, None);
}

const SIZE: (usize, usize) = (110, 140);
const BOX: [f32; 4] = [6.3, 5.2, 96.5, 128.4];

/// Texto de tamaño normal dentro de [`BOX`].
fn text() -> Layer {
    Layer::text(SIZE, (12.0, 12.0), 36.0, 4.0)
}

/// `text` con el trazo más ancho: el contorno por fuera de las letras.
fn halo() -> Layer {
    Layer::text(SIZE, (12.0, 12.0), 36.0, 10.0)
}

#[test]
fn finds_dark_and_light_ink_on_a_flat_background() {
    let text = text();
    for (ink, background) in [(0, 255), (255, 0), (20, 170), (240, 90), (60, 255)] {
        let found = Canvas::new(SIZE, &[background])
            .paint(&text, &[ink])
            .found(BOX);
        assert_quality(&found, &text, Usable, 0.98, 0.98);
        assert_eq!(extent(&found), [6, 5, 97, 129]);
    }
}

#[test]
fn finds_small_text() {
    let size = (50, 60);
    let text = Layer::text(size, (6.0, 6.0), 15.0, 1.8);
    let found = Canvas::new(size, &[255])
        .paint(&text, &[0])
        .found([3.0, 3.0, 40.0, 54.0]);
    assert_quality(&found, &text, Usable, 0.97, 0.90);
}

#[test]
fn finds_text_in_color() {
    let text = text();
    let white = [255, 255, 255];
    for (ink, background) in [
        ([150, 10, 10], [255, 250, 210]),
        ([255, 255, 255], [200, 30, 30]),
        ([0, 40, 130], [255, 235, 120]),
    ] {
        let found = Canvas::new(SIZE, &background).paint(&text, &ink).found(BOX);
        assert_quality(&found, &text, Usable, 0.98, 0.98);
    }
    // El amarillo casi no cambia la luminancia: solo se ve en el azul.
    let found = Canvas::new(SIZE, &white)
        .paint(&text, &[255, 240, 0])
        .found(BOX);
    assert_quality(&found, &text, Provisional, 0.98, 0.98);
}

#[test]
fn gray_and_equal_channels_give_the_same_mask() {
    let text = text();
    let gray = Canvas::new(SIZE, &[230]).paint(&text, &[30]).found(BOX);
    let color = Canvas::new(SIZE, &[230; 3])
        .paint(&text, &[30; 3])
        .found(BOX);
    assert_eq!(gray, color);
}

#[test]
fn the_dots_of_a_screentone_are_not_text() {
    let text = text();
    // En la más gruesa quedan trozos de los puntos que corta el borde blanco.
    for (pitch, radius, precision) in [(5.0, 1.1, 0.95), (6.0, 1.7, 0.95), (9.0, 2.3, 0.80)] {
        let tone = Layer::screentone(SIZE.0, SIZE.1, pitch, radius);
        // Con un borde blanco, la trama no toca las letras.
        let found = Canvas::new(SIZE, &[255])
            .paint(&tone, &[0])
            .paint(&halo(), &[255])
            .paint(&text, &[0])
            .found(BOX);
        assert_quality(&found, &text, Provisional, 0.95, precision);
        // En negativo es lo mismo.
        let found = Canvas::new(SIZE, &[0])
            .paint(&tone, &[255])
            .paint(&halo(), &[0])
            .paint(&text, &[255])
            .found(BOX);
        assert_quality(&found, &text, Provisional, 0.95, precision);
        // Sin él, los puntos que tocan una letra se quedan con ella.
        let found = Canvas::new(SIZE, &[255])
            .paint(&tone, &[0])
            .paint(&text, &[0])
            .found(BOX);
        assert_quality(&found, &text, Provisional, 0.95, 0.60);
        // Una trama sin texto no tiene máscara.
        let empty = Canvas::new(SIZE, &[255]).paint(&tone, &[0]).mask(BOX);
        assert_eq!(empty.unwrap(), None);
    }
}

/// Letras redondas y macizas del mismo tamaño, en líneas.
#[test]
fn rows_of_similar_letters_are_not_a_screentone() {
    let size = (150, 100);
    let letters = Layer::new(size.0, size.1, |x, y| {
        let (column, row) = ((x - 10.0) / 13.0, (y - 14.0) / 28.0);
        let (dx, dy) = (column - column.floor() - 0.5, row - row.floor() - 0.5);
        let inside = (0.0..10.0).contains(&column) && (0.0..3.0).contains(&row);
        let from_center = (dx * 13.0).hypot(dy * 28.0);
        inside && (1.2..=5.8).contains(&from_center)
    });
    let found = Canvas::new(size, &[255])
        .paint(&letters, &[0])
        .found([4.0, 4.0, 142.0, 92.0]);
    assert_quality(&found, &letters, Usable, 0.98, 0.98);
}

/// Entre dos letras parecidas hay otra más grande: no están en una rejilla.
#[test]
fn similar_letters_between_larger_ones_are_not_a_screentone() {
    let size = (230, 190);
    let letters = Layer::new(size.0, size.1, |x, y| {
        let (column, row) = ((x - 15.0) / 20.0, (y - 5.0) / 36.0);
        let inside = (0.0..10.0).contains(&column) && (0.0..5.0).contains(&row);
        let radius = if column.floor() % 2.0 == 0.0 {
            7.0
        } else {
            9.0
        };
        let dx = (column - column.floor() - 0.5) * 20.0;
        inside && dx.hypot((row - row.floor() - 0.5) * 36.0) <= radius
    });
    let found = Canvas::new(size, &[255])
        .paint(&letters, &[0])
        .found([5.0, 2.0, 220.0, 186.0]);
    assert_quality(&found, &letters, Usable, 0.98, 0.98);
}

/// La máscara contiene la letra, no su contorno.
#[test]
fn outlined_text_is_provisional() {
    let text = text();
    let thin = Layer::text(SIZE, (12.0, 12.0), 36.0, 7.0);
    for (ink, outline) in [(0, 255), (255, 0)] {
        let canvas = Canvas::new(SIZE, &[125]);
        let wide = canvas.clone().paint(&halo(), &[outline]);
        let found = wide.paint(&text, &[ink]).found(BOX);
        assert_quality(&found, &text, Provisional, 0.95, 0.95);
        let found = canvas.paint(&thin, &[outline]).paint(&text, &[ink]);
        assert_quality(&found.found(BOX), &text, Provisional, 0.90, 0.95);
    }
}

#[test]
fn wide_strokes_are_solid() {
    let size = (300, 260);
    let text = Layer::new(size.0, size.1, |x, y| {
        let bar = (40.0..260.0).contains(&x) && (50.0..110.0).contains(&y);
        let stem = (110.0..190.0).contains(&x) && (50.0..220.0).contains(&y);
        bar || stem
    });
    for (ink, background) in [(0, 255), (255, 20)] {
        let found = Canvas::new(size, &[background])
            .paint(&text, &[ink])
            .found([10.0, 10.0, 280.0, 240.0]);
        assert_quality(&found, &text, Usable, 1.0, 1.0);
    }
    // Más ancho que la ventana en la que se mide el fondo.
    let size = (300, 130);
    let bar = Layer::new(size.0, size.1, |x, y| {
        (60.0..240.0).contains(&x) && (35.0..95.0).contains(&y)
    });
    let mut canvas = Canvas::new(size, &[255]).paint(&bar, &[0]);
    for (index, level) in canvas.data.iter_mut().enumerate() {
        *level += if *level == 0.0 {
            (index % 7 * 6) as f32
        } else {
            0.0
        };
    }
    let found = canvas.found([10.0, 10.0, 280.0, 110.0]);
    assert_quality(&found, &bar, Usable, 1.0, 1.0);
}

#[test]
fn faint_ink_is_provisional() {
    let text = text();
    let found = Canvas::new(SIZE, &[230]).paint(&text, &[165]).found(BOX);
    assert_quality(&found, &text, Provisional, 0.98, 0.98);
}

/// Una textura más suave que la tinta o una trama muy abierta no entran en la
/// máscara, pero el fondo ya no es liso.
#[test]
fn a_faint_texture_is_provisional() {
    let text = text();
    let texture = |x: usize, y: usize| {
        if x / 6 % 2 + y / 6 % 2 == 0 {
            210.0
        } else {
            255.0
        }
    };
    let found = Canvas::shaded(SIZE, texture).paint(&text, &[0]).found(BOX);
    assert_quality(&found, &text, Provisional, 0.95, 0.95);
    let tone = Layer::screentone(SIZE.0, SIZE.1, 14.0, 1.8);
    let found = Canvas::new(SIZE, &[255])
        .paint(&tone, &[0])
        .paint(&halo(), &[255])
        .paint(&text, &[0])
        .found(BOX);
    assert_quality(&found, &text, Provisional, 0.95, 0.80);
}

/// Una mancha gris con el texto encima pasa por tinta, pero no es apta.
#[test]
fn a_gray_drawing_behind_the_text_is_provisional() {
    let patch = Layer::new(SIZE.0, SIZE.1, |x, y| (x - 45.0).hypot(y - 60.0) <= 35.0);
    for level in [90, 130] {
        let found = Canvas::new(SIZE, &[255])
            .paint(&patch, &[level])
            .paint(&text(), &[0])
            .found(BOX);
        assert_eq!(found.quality, Provisional, "{level}");
    }
    // Si la mancha es casi toda la tinta, lo que desentona es el texto.
    let bar = Layer::new(SIZE.0, SIZE.1, |x, y| {
        (30.0..70.0).contains(&x) && (50.0..60.0).contains(&y)
    });
    let found = Canvas::new(SIZE, &[255])
        .paint(&patch, &[90])
        .paint(&bar, &[0])
        .found(BOX);
    assert_eq!(found.quality, Provisional);
}

#[test]
fn a_soft_gradient_is_usable_and_a_strong_one_is_not() {
    let text = text();
    for (last, quality) in [(205.0, Usable), (110.0, Provisional)] {
        let step = (255.0 - last) / (SIZE.1 - 1) as f32;
        let found = Canvas::shaded(SIZE, |_, y| 255.0 - y as f32 * step)
            .paint(&text, &[0])
            .found(BOX);
        assert_quality(&found, &text, quality, 0.98, 0.98);
    }
}

/// Bloques de grises al azar: encuentre lo que encuentre, no permite limpiar.
#[test]
fn a_complex_background_is_never_usable() {
    for block in [3, 7, 12] {
        let noise = |x: usize, y: usize| ((x / block * 73 + y / block * 151) * 89 % 256) as f32;
        let canvas = Canvas::shaded(SIZE, noise);
        for canvas in [canvas.clone(), canvas.paint(&text(), &[0])] {
            let found = canvas.mask(BOX).unwrap();
            assert!(found.is_none_or(|found| found.quality == Provisional));
        }
    }
}

#[test]
fn a_box_without_contrast_has_no_mask() {
    for level in [0, 128, 255] {
        assert_eq!(Canvas::new(SIZE, &[level]).mask(BOX).unwrap(), None);
    }
    let faint = Canvas::new(SIZE, &[200]).paint(&text(), &[170]);
    assert_eq!(faint.mask(BOX).unwrap(), None);
    let speck = Layer::new(SIZE.0, SIZE.1, |x, y| {
        (50.0..52.0).contains(&x) && (50.0..51.0).contains(&y)
    });
    let dirty = Canvas::new(SIZE, &[255]).paint(&speck, &[0]);
    assert_eq!(dirty.mask(BOX).unwrap(), None);
    // Un único píxel.
    let pixel = Canvas::new((1, 1), &[0]).mask([0.0, 0.0, 1.0, 1.0]);
    assert_eq!(pixel.unwrap(), None);
}

#[test]
fn an_almost_full_box_is_provisional() {
    let size = (100, 100);
    let block = Layer::new(size.0, size.1, |x, y| {
        (14.0..86.0).contains(&x) && (14.0..86.0).contains(&y)
    });
    let found = Canvas::new(size, &[255])
        .paint(&block, &[0])
        .found([0.0, 0.0, 100.0, 100.0]);
    // El borde de la caja decide cuál de los dos es el fondo.
    assert_quality(&found, &block, Provisional, 1.0, 1.0);
}

#[test]
fn a_line_across_the_box_is_provisional() {
    let text = text();
    let line = Layer::new(SIZE.0, SIZE.1, |x, y| (x + y - 45.0).abs() <= 1.5);
    let found = Canvas::new(SIZE, &[255])
        .paint(&text, &[0])
        .paint(&line, &[0])
        .found(BOX);
    assert_quality(&found, &text, Provisional, 0.98, 0.5);
    // Una de un píxel solo está unida en diagonal.
    let thin: [fn(usize, usize) -> bool; 2] = [|x, y| x + y == 45, |x, y| x == y + 70];
    for line in thin {
        let level = |x, y| if line(x, y) { 0.0 } else { 255.0 };
        let found = Canvas::shaded(SIZE, level).paint(&text, &[0]).found(BOX);
        assert_quality(&found, &text, Provisional, 0.98, 0.5);
    }
}

/// La caja llega al borde de la página o lo pasa.
#[test]
fn text_near_the_edge_of_the_page() {
    let corner = Layer::text(SIZE, (1.5, 1.5), 36.0, 4.0);
    let canvas = Canvas::new(SIZE, &[255]).paint(&corner, &[0]);
    let expected = canvas.found([0.0, 0.0, 88.0, 122.0]);
    assert_quality(&expected, &corner, Usable, 0.98, 0.98);
    let outside = canvas.found([-7.6, -30.0, 95.6, 152.0]);
    assert_eq!(outside, expected);

    let end = Layer::text(SIZE, (26.0, 24.0), 36.0, 4.0);
    let found = Canvas::new(SIZE, &[255])
        .paint(&end, &[0])
        .found([22.5, 20.5, 500.0, 500.0]);
    assert_quality(&found, &end, Usable, 0.98, 0.98);
    assert_eq!(extent(&found), [22, 20, 88, 120]);
}

/// Cada caja solo ve sus píxeles, incluidos los del otro texto que contiene.
#[test]
fn overlapping_boxes_do_not_affect_each_other() {
    let size = (220, 140);
    let first = Layer::text(size, (12.0, 12.0), 36.0, 4.0);
    let second = Layer::text(size, (112.0, 12.0), 36.0, 4.0);
    let both = Canvas::new(size, &[255])
        .paint(&first, &[0])
        .paint(&second, &[0]);
    // Se solapan en la franja sin tinta que hay entre los dos.
    let (left, right) = ([6.0, 5.0, 104.0, 128.0], [97.0, 5.0, 110.0, 128.0]);
    assert_quality(&both.found(left), &first, Usable, 0.98, 0.98);
    assert_quality(&both.found(right), &second, Usable, 0.98, 0.98);

    // Una caja que corta el texto vecino lo marca, pero no permite limpiar.
    let wide = [6.0, 5.0, 122.0, 128.0];
    let found = both.found(wide);
    let mut truth = first.clone();
    for (level, other) in truth.level.iter_mut().zip(&second.level) {
        *level = level.max(*other);
    }
    assert_quality(&found, &truth, Provisional, 0.98, 0.98);
}

/// Lo que hay fuera de la caja no cambia la máscara.
#[test]
fn nothing_outside_the_box_matters() {
    let text = text();
    let clean = Canvas::new(SIZE, &[255]).paint(&text, &[0]);
    let bbox = [6.0, 5.0, 97.0, 129.0];
    let expected = clean.found(bbox);
    let mut dirty = clean;
    for (index, level) in dirty.data.iter_mut().enumerate() {
        let (x, y) = (index % SIZE.0, index / SIZE.0);
        if !(6..103).contains(&x) || !(5..134).contains(&y) {
            *level = (index * 31 % 256) as f32;
        }
    }
    assert_eq!(dirty.found(bbox), expected);
}

#[test]
fn a_box_outside_the_page_is_an_error() {
    let canvas = Canvas::new(SIZE, &[255]).paint(&text(), &[0]);
    for bbox in [
        [110.0, 0.0, 10.0, 10.0],
        [0.0, 140.0, 10.0, 10.0],
        [-10.0, 0.0, 10.0, 10.0],
        [0.0, -10.5, 10.0, 10.0],
        [1e30, 1e30, 1e30, 1e30],
    ] {
        assert!(
            matches!(
                canvas.mask(bbox),
                Err(VisionError::InvalidInput(
                    InvalidVisionInput::BoxOutsideImage
                ))
            ),
            "{bbox:?}"
        );
    }
    // Una caja enorme se recorta a la página.
    let found = canvas.found([-1e9, -1e9, 2e9, 2e9]);
    assert_eq!(extent(&found), [0, 0, 110, 140]);
}

/// El límite acota la memoria.
#[test]
fn a_box_that_is_too_large_has_no_mask() {
    let side = 4000;
    assert_eq!(u64::from(side * side), MAX_TEXT_MASK_AREA);
    let size = PixelSize::new(side, side + 1).unwrap();
    // Un cuadrado de tinta, para que haya algo que encontrar.
    let inked = |i: u32| (100..140).contains(&(i % side)) && (100..180).contains(&(i / side));
    let level = |i: u32| if inked(i) { 0 } else { 255 };
    let data: Vec<u8> = (0..side * (side + 1)).map(level).collect();
    let image = ImageView::new(size, PixelFormat::Gray8, &data).unwrap();
    let find = |height: f32| {
        let bbox = Rect::new(0.0, 0.0, side as f32, height).unwrap();
        text_mask(&image, bbox).unwrap()
    };
    assert_warned(&captured(|| assert_eq!(find(side as f32 + 1.0), None)));
    // Justo en el límite se busca, sin aviso.
    let log = captured(|| assert_eq!(find(side as f32), None));
    assert_eq!(log, "");
}

/// Con un lado enorme casi toda la caja es borde, y el área no acota la memoria.
#[test]
fn a_box_with_a_longer_side_has_no_mask() {
    let long = MAX_PAGE_SIDE + 1;
    // Un trazo que se ve en cualquiera de las dos orientaciones.
    let data: Vec<u8> = (0..long * 60)
        .map(|i| if i % 5 < 2 { 0 } else { 255 })
        .collect();
    for (width, height) in [(60, long), (long, 60)] {
        let size = PixelSize::new(width, height).unwrap();
        let image = ImageView::new(size, PixelFormat::Gray8, &data).unwrap();
        let find = |width: u32, height: u32| {
            let bbox = Rect::new(0.0, 0.0, width as f32, height as f32).unwrap();
            text_mask(&image, bbox).unwrap()
        };
        assert_warned(&captured(|| assert_eq!(find(width, height), None)));
        // En el límite se busca, y una caja normal de esa página también.
        for limit in [MAX_PAGE_SIDE, 60] {
            let found = captured(|| {
                assert!(find(width.min(limit), height.min(limit)).is_some());
            });
            assert_eq!(found, "");
        }
    }
}

/// Un aviso sin datos de la obra, ni siquiera el tamaño de la caja.
#[track_caller]
fn assert_warned(log: &str) {
    assert_eq!(log.matches("WARN").count(), 1, "{log}");
    let message = log.split("text_mask:").last().unwrap();
    assert!(!message.contains(|c: char| c.is_ascii_digit()), "{log}");
}

/// Si esta prueba falla, la máscara ha cambiado: sube [`TEXT_MASK_VERSION`] para
/// que el pipeline la recalcule y actualiza la huella. También comprueba que
/// todas las plataformas dan los mismos píxeles.
#[test]
fn the_version_identifies_the_result() {
    // Niveles enteros, para no depender de cómo redondea el dibujo.
    let ink = |x: usize, y: usize| x % 30 < 6 && y % 40 < 33 || y % 40 < 5 && x % 30 < 24;
    let level = |background: usize, x: usize, y: usize| {
        let inside = (10..100).contains(&x) && (10..130).contains(&y);
        if inside && ink(x - 10, y - 10) {
            (x * 7 + y * 3) % 40
        } else {
            background
        }
    };
    let backgrounds: [fn(usize, usize) -> usize; 5] = [
        |_, _| 250,
        |_, y| 255 - y / 2,
        |x, y| if x % 6 < 3 && y % 6 < 3 { 0 } else { 255 },
        |x, y| (x / 9 * 73 + y / 9 * 151) * 89 % 256,
        // Un trazo que corta una esquina.
        |x, y| {
            if (222..226).contains(&(x + y)) {
                0
            } else {
                250
            }
        },
    ];
    let mut canvases: Vec<Canvas> = backgrounds
        .iter()
        .map(|background| Canvas::shaded(SIZE, |x, y| level(background(x, y), x, y) as f32))
        .collect();

    let is_ink = |x: usize, y: usize| {
        (10..100).contains(&x) && (10..130).contains(&y) && ink(x - 10, y - 10)
    };
    // Los píxeles de tinta y los que los rodean, con vecindad de 8.
    let is_edge = |x: usize, y: usize| (0..9).any(|i| is_ink(x + i % 3 - 1, y + i / 3 - 1));
    let is_stroke = |x: usize, y: usize| (222..226).contains(&(x + y));
    // Según si es tinta, si la rodea, si es el trazo de la esquina y un contador.
    type Color = fn(bool, bool, bool, usize) -> [usize; 3];
    let colors: [Color; 5] = [
        // La mitad de la tinta es negra y la otra está cerca del umbral, a un lado o
        // a otro según lo que pese cada canal.
        |ink, _, _, i| match (ink, i % 2) {
            (false, _) => [255, 255, 255],
            (_, 0) => [0, 0, 0],
            _ => [i * 37 % 256, 90 + i * 11 % 70, i * 91 % 256],
        },
        // Amarillo sobre blanco: solo se ve en el azul.
        |ink, _, _, i| [255, 255, if ink { i % 40 } else { 255 }],
        // Tinta clara.
        |ink, _, _, i| {
            if ink {
                [255, 250 - i % 30, 240]
            } else {
                [20, 30, 60]
            }
        },
        // Letra con contorno y un fondo desigual: importa hasta dónde se mide.
        |ink, edge, _, i| match (ink, edge) {
            (true, _) => [250 - i * 13 % 110; 3],
            (_, true) => [0, 0, 0],
            _ => [110 + i * 17 % 60, 130, 120],
        },
        // El trazo de la esquina es más oscuro que el texto.
        |ink, _, stroke, i| match (ink, stroke) {
            (true, _) => [200, 40 + i % 30, 60],
            (_, true) => [0, 0, 0],
            _ => [255, 250, 240],
        },
    ];
    canvases.extend(colors.iter().map(|color| {
        let mut canvas = Canvas::new(SIZE, &[0, 0, 0]);
        for (i, pixel) in canvas.data.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let (x, y) = (i % SIZE.0, i / SIZE.0);
            // La tinta no llega al borde de la página.
            let edge = x > 0 && y > 0 && is_edge(x, y);
            let color = color(is_ink(x, y), edge, is_stroke(x, y), x * 7 + y * 3);
            *pixel = color.map(|level| level as f32);
        }
        canvas
    }));

    let mut hasher = Sha256::new();
    let mut qualities = Vec::new();
    for canvas in canvases {
        let found = canvas.found(BOX);
        qualities.push(found.quality == Usable);
        for side in extent(&found) {
            hasher.update(side.to_le_bytes());
        }
        hasher.update([u8::from(found.quality == Usable)]);
        hasher.update(
            found
                .mask
                .bits()
                .iter()
                .map(|&b| b.into())
                .collect::<Vec<u8>>(),
        );
    }
    // Solo las dudas esperadas: degradado fuerte, trama, fondo complejo, texto en un
    // solo canal y letras con contorno.
    let usable = [
        true, false, false, false, true, true, false, true, false, true,
    ];
    assert_eq!(qualities, usable);
    assert_eq!(
        (
            TEXT_MASK_VERSION,
            format!("{:x}", hasher.finalize()).as_str()
        ),
        (
            "1",
            "8a6d1d9c0c5451790c1819c5c98343bd78753d925d0a5f0c8511ba9cacc5e175"
        )
    );
}
