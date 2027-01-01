//! Rellenos sobre fondos dibujados, con un modelo de prueba.

use std::cell::RefCell;
use std::path::Path;

use musubi_domain::asset::MaskExtent;
use musubi_domain::geometry::{PageDimensions, PhysicalSize, PixelSize, Rect};
use musubi_domain::image::{ImageView, MaskBitmap, OwnedImage, PixelFormat};
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, InpaintInput, InpaintOutput, Inpainter,
    InvalidVisionInput, TextMaskInput, VisionError,
};

use sha2::{Digest, Sha256};

use super::bubble::oval;
use super::lazy::ids;
use super::text_mask::{Canvas, Layer};
use super::{THREADS, installed};
use crate::detector::text_mask;
use crate::inpaint::scale::{enlarge_mask, resize};
use crate::inpaint::windows::{Window, windows};
use crate::inpaint::{INPAINT_VERSION, filled, inpaint};
use crate::lama_manga::INPUT_SIZE;
use crate::raster::area::Area;
use crate::tensor::{Tensor, TensorData, TensorProblem};
use crate::text_mask::MAX_TEXT_MASK_AREA;
use crate::{
    AuthorizedArea, ClassicBubbleSegmenter, HybridInpainter, InferenceConfig, InpaintSettings,
    InvalidUniformPercent, LoadError, ModelError, Provider, authorized_area, compose,
};

use PixelFormat::{Gray8, Rgb8, Rgba8};

type Size = (usize, usize);
/// `[x, y, ancho, alto]`.
type Box4 = [usize; 4];
type Model<'a> = &'a dyn Fn(&[f32], &[f32]) -> Result<Vec<f32>, VisionError>;

const PLANE: usize = INPUT_SIZE * INPUT_SIZE;
/// Lo que la limpieza dilata el texto a 300 ppp.
const MARGIN: usize = 3;

fn within([left, top, width, height]: Box4, margin: usize) -> impl Fn(usize, usize) -> bool {
    move |x, y| {
        (left..left + width + 2 * margin).contains(&(x + margin))
            && (top..top + height + 2 * margin).contains(&(y + margin))
    }
}

fn pixels((width, height): Size) -> PixelSize {
    PixelSize::new(width as u32, height as u32).unwrap()
}

fn mask(size: Size, set: impl Fn(usize, usize) -> bool) -> MaskBitmap {
    let bits = (0..size.0 * size.1).map(|i| set(i % size.0, i / size.0));
    MaskBitmap::new(MaskExtent::FullPage, pixels(size), bits.collect()).unwrap()
}

/// Página con letras, que son rectángulos, sobre un fondo.
pub(super) struct Scene {
    size: Size,
    format: PixelFormat,
    data: Vec<u8>,
    area: MaskBitmap,
    text: MaskBitmap,
    bubble: Option<MaskBitmap>,
}

impl Scene {
    /// Se limpian las letras de `own`, con su margen. Las de `others` son de otro texto.
    pub(super) fn new(
        size: Size,
        format: PixelFormat,
        background: impl Fn(usize, usize) -> [u8; 3],
        ink: u8,
        [own, others]: [&[Box4]; 2],
    ) -> Self {
        let any = |boxes: &[Box4], margin: usize, x: usize, y: usize| {
            boxes.iter().any(|&area| within(area, margin)(x, y))
        };
        let is_ink = |x, y| any(own, 0, x, y) || any(others, 0, x, y);
        let data = (0..size.0 * size.1).flat_map(|i| {
            let (x, y) = (i % size.0, i / size.0);
            let pixel = if is_ink(x, y) {
                [ink; 3]
            } else {
                background(x, y)
            };
            pixel.into_iter().take(format.channels())
        });
        Self {
            size,
            format,
            data: data.collect(),
            area: mask(size, |x, y| {
                any(own, MARGIN, x, y) && !any(others, MARGIN, x, y)
            }),
            text: mask(size, is_ink),
            bubble: None,
        }
    }

    fn is_cleaned(&self, x: usize, y: usize) -> bool {
        self.area.bits()[y * self.size.0 + x]
    }

    pub(super) fn input(&self) -> InpaintInput<'_> {
        InpaintInput {
            page_id: ids().0,
            image: ImageView::new(pixels(self.size), self.format, &self.data).unwrap(),
            authorized: &self.area,
            bubble: self.bubble.as_ref(),
            text: &self.text,
        }
    }

    fn fill(&self, model: Model<'_>) -> Result<InpaintOutput, VisionError> {
        inpaint(&self.input(), InpaintSettings::default(), model)
    }

    /// Compone `output` y comprueba que lo de fuera del área no cambia en ningún canal, ni
    /// en la página ni en la propuesta, que ocupa justo lo que el área.
    #[track_caller]
    pub(super) fn composed(&self, output: &InpaintOutput) -> Vec<u8> {
        let channels = self.format.channels();
        let original = self.input().image;
        let mut art = OwnedImage::new(original.size(), self.format, self.data.clone()).unwrap();
        compose(&mut art, &self.area, output).unwrap();
        let data = art.into_data();
        let (left, top) = (output.origin.x as usize, output.origin.y as usize);
        let patch = output.pixels.view();
        let (width, height) = (
            patch.size().width() as usize,
            patch.size().height() as usize,
        );
        let occupied = (0..self.size.0 * self.size.1).filter(|&i| self.area.bits()[i]);
        let (mut right, mut bottom) = (0, 0);
        for i in occupied {
            right = right.max(i % self.size.0 + 1);
            bottom = bottom.max(i / self.size.0 + 1);
        }
        assert_eq!((left + width, top + height), (right, bottom));
        for (i, (&new, &old)) in data.iter().zip(&self.data).enumerate() {
            let (x, y) = (i / channels % self.size.0, i / channels / self.size.0);
            if self.is_cleaned(x, y) {
                continue;
            }
            assert_eq!(new, old, "({x}, {y}), canal {}", i % channels);
            if within([left, top, width, height], 0)(x, y) {
                let i = ((y - top) * width + x - left) * channels + i % channels;
                assert_eq!(patch.data()[i], old, "propuesta en ({x}, {y})");
            }
        }
        data
    }

    /// Diferencias con `expected` en los canales de los píxeles que se limpian.
    #[track_caller]
    pub(super) fn errors(
        &self,
        output: &InpaintOutput,
        expected: impl Fn(usize, usize) -> [u8; 3],
    ) -> Vec<i32> {
        let (data, channels) = (self.composed(output), self.format.channels());
        let errors = data
            .chunks_exact(channels)
            .enumerate()
            .flat_map(|(i, pixel)| {
                let (x, y) = (i % self.size.0, i / self.size.0);
                let cleaned = self.is_cleaned(x, y).then(|| {
                    let pairs = pixel.iter().zip(expected(x, y));
                    pairs.map(|(&new, expected)| i32::from(new) - i32::from(expected))
                });
                cleaned.into_iter().flatten().collect::<Vec<_>>()
            });
        errors.collect()
    }

    #[track_caller]
    fn worst_error(
        &self,
        output: &InpaintOutput,
        expected: impl Fn(usize, usize) -> [u8; 3],
    ) -> i32 {
        let errors = self.errors(output, expected).into_iter().map(i32::abs);
        errors.max().expect("el área no está vacía")
    }
}

/// El relleno no usa el modelo y queda a `tolerance` o menos de `expected`.
#[track_caller]
fn assert_filled(scene: &Scene, expected: impl Fn(usize, usize) -> [u8; 3], tolerance: i32) {
    let output = scene.fill(&|_, _| panic!("usa el modelo")).unwrap();
    let worst = scene.worst_error(&output, expected);
    assert!(worst <= tolerance, "se aparta {worst}");
}

fn uses_the_model(scene: &Scene) -> bool {
    let calls = RefCell::new(0);
    let output = scene.fill(&|_, _| {
        *calls.borrow_mut() += 1;
        Ok(vec![0.5; 3 * PLANE])
    });
    scene.composed(&output.unwrap());
    calls.into_inner() > 0
}

/// Dos líneas de tres letras, con huecos entre ellas.
fn letters(x: usize, y: usize) -> Vec<Box4> {
    let places = (0..6).map(|i| [x + i % 3 * 26, y + i / 3 * 36, 14, 24]);
    places.collect()
}

const SIZE: Size = (200, 160);

fn scene(format: PixelFormat, background: impl Fn(usize, usize) -> [u8; 3], ink: u8) -> Scene {
    Scene::new(SIZE, format, background, ink, [&letters(60, 50), &[]])
}

/// Ruido que siempre es el mismo, de `-amount` a `amount`.
fn grain(x: usize, y: usize, amount: i32) -> i32 {
    let mixed = (y as u64 * 7919 + x as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mixed = (mixed ^ mixed >> 31).wrapping_mul(0xD6E8_FEB8_6659_FD93);
    (mixed >> 40) as i32 % (2 * amount + 1) - amount
}

fn noisy(colour: [u8; 3], x: usize, y: usize, amount: i32) -> [u8; 3] {
    let level = |level: u8| (i32::from(level) + grain(x, y, amount)).clamp(0, 255) as u8;
    colour.map(level)
}

#[test]
fn a_plain_background_is_filled_with_its_colour() {
    for (colour, ink) in [([255; 3], 0), ([0; 3], 255), ([128; 3], 0), ([40; 3], 255)] {
        for format in [Gray8, Rgb8] {
            assert_filled(&scene(format, |_, _| colour, ink), |_, _| colour, 0);
            let noise = scene(format, |x, y| noisy(colour, x, y, 6), ink);
            assert_filled(&noise, |_, _| colour, 2);
        }
    }
    let colour = [240, 200, 90];
    assert_filled(&scene(Rgb8, |_, _| colour, 0), |_, _| colour, 0);
}

/// El anillo mide (14 + 16) × (20 + 16) − 14 × 20 = 800 píxeles, y el 8 % son 64.
#[test]
fn more_than_92_percent_of_the_ring_has_to_be_uniform() {
    let (area, letter) = ([60, 60, 14, 20], [63, 63, 8, 14]);
    let dirty = |amount: usize, channel: Option<usize>| {
        let is_ring = |x, y| within(area, 8)(x, y) && !within(area, 0)(x, y);
        let ring: Vec<_> = (0..SIZE.1)
            .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
            .filter(|&(x, y)| is_ring(x, y))
            .collect();
        assert_eq!(ring.len(), 800);
        let dark: Vec<_> = ring.into_iter().step_by(12).take(amount).collect();
        let background = move |x, y| {
            let level = |c| channel.is_none_or(|channel| channel == c) && dark.contains(&(x, y));
            [0, 1, 2].map(|c| if level(c) { 20 } else { 220 })
        };
        let format = if channel.is_some() { Rgb8 } else { Gray8 };
        Scene::new(SIZE, format, background, 0, [&[letter], &[]])
    };
    for channel in [None, Some(0), Some(1), Some(2)] {
        assert_filled(&dirty(63, channel), |_, _| [220; 3], 0);
        assert!(uses_the_model(&dirty(64, channel)), "{channel:?}");
    }

    // El umbral se puede cambiar.
    let scene = dirty(64, None);
    for (percent, expected) in [(91, 0), (92, 1)] {
        let calls = RefCell::new(0);
        let settings = InpaintSettings::new(percent).unwrap();
        inpaint(&scene.input(), settings, |_, _| {
            *calls.borrow_mut() += 1;
            Ok(vec![0.5; 3 * PLANE])
        })
        .unwrap();
        assert_eq!(calls.into_inner(), expected, "{percent}");
    }
}

#[test]
fn a_uniform_pixel_is_within_12_levels_of_the_dominant_colour() {
    // Uno de cada tres píxeles se aparta.
    let mixed = |difference: u8| {
        scene(
            Gray8,
            move |x, y| [150 + u8::from((x + y).is_multiple_of(3)) * difference; 3],
            0,
        )
    };
    assert_filled(&mixed(12), |_, _| [150; 3], 0);
    assert!(uses_the_model(&mixed(13)));
}

#[test]
fn a_linear_gradient_continues_under_the_text() {
    let gradient = |across: f64, down: f64, offset: f64| {
        move |x: usize, y: usize| {
            let level = offset + across * x as f64 + down * y as f64;
            [level, 255.0 - level, level / 2.0 + 30.0].map(|level| level.round() as u8)
        }
    };
    for (across, down, offset) in [
        (0.9, 0.0, 20.0),
        (0.0, 1.1, 30.0),
        (0.6, 0.5, 15.0),
        (-0.5, 0.7, 120.0),
    ] {
        let clean = gradient(across, down, offset);
        for format in [Gray8, Rgb8] {
            assert_filled(&scene(format, clean, 0), clean, 1);
            let noise = scene(format, |x, y| noisy(clean(x, y), x, y, 6), 0);
            assert_filled(&noise, clean, 2);
        }
    }
}

#[test]
fn a_gradient_stops_at_white_and_at_black() {
    let place = letters(SIZE.0 - 66, 50);
    let light = |x: usize, _| [(66 + x).min(255) as u8; 3];
    let dark = |x: usize, _| [189_usize.saturating_sub(x) as u8; 3];
    let scene = Scene::new(SIZE, Gray8, light, 0, [&place, &[]]);
    assert_filled(&scene, light, 1);
    let scene = Scene::new(SIZE, Gray8, dark, 255, [&place, &[]]);
    assert_filled(&scene, dark, 1);
}

/// Un dibujo ocupa menos del 8 % del anillo, todo en una esquina.
#[test]
fn a_drawing_does_not_bend_the_gradient() {
    let gradient = |x: usize, _| [(40 + x) as u8; 3];
    let drawn = |x, y| {
        if x < 62 && y < 66 {
            [255; 3]
        } else {
            gradient(x, y)
        }
    };
    assert_filled(&scene(Gray8, drawn, 0), gradient, 1);
    let grey = |x, y| if x < 62 && y < 66 { [255; 3] } else { [90; 3] };
    assert_filled(&scene(Gray8, grey, 0), |_, _| [90; 3], 0);
}

/// Un degradado con `amount` píxeles negros repartidos por el anillo, que tiene 800, como
/// en la prueba del 92 %.
fn speckled(amount: usize) -> (Scene, impl Fn(usize, usize) -> [u8; 3]) {
    let (area, letter) = ([60, 60, 14, 20], [63, 63, 8, 14]);
    let is_ring = |x, y| within(area, 8)(x, y) && !within(area, 0)(x, y);
    let page = (0..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| (x, y)));
    let ring = page.filter(|&(x, y)| is_ring(x, y));
    let dark: Vec<_> = ring.step_by(12).take(amount).collect();
    let gradient = |x: usize, _| [(80 + 2 * x).min(255) as u8; 3];
    let background = |x, y| {
        if dark.contains(&(x, y)) {
            [0; 3]
        } else {
            gradient(x, y)
        }
    };
    let scene = Scene::new(SIZE, Gray8, background, 0, [&[letter], &[]]);
    (scene, gradient)
}

/// El primer ajuste se aparta demasiado: hay que repetirlo sin los atípicos.
#[test]
fn the_gradient_is_fitted_again_without_the_speckles() {
    let (scene, gradient) = speckled(63);
    assert_filled(&scene, gradient, 1);
}

/// El umbral configurado también decide con un degradado.
#[test]
fn the_percentage_applies_to_gradients() {
    let (scene, _) = speckled(64);
    for (percent, expected) in [(91, 0), (92, 1)] {
        let calls = RefCell::new(0);
        let settings = InpaintSettings::new(percent).unwrap();
        inpaint(&scene.input(), settings, |_, _| {
            *calls.borrow_mut() += 1;
            Ok(vec![0.5; 3 * PLANE])
        })
        .unwrap();
        assert_eq!(calls.into_inner(), expected, "{percent}");
    }
}

/// Sin fondo a los dos lados, la pendiente sería una suposición.
#[test]
fn a_gradient_needs_background_around_the_text() {
    let mut scene = scene(Gray8, |x, y| [(20 + x + y / 2) as u8; 3], 0);
    assert!(!uses_the_model(&scene));
    scene.bubble = Some(mask(SIZE, |x, _| x < 62));
    assert!(uses_the_model(&scene));
}

/// Nivel de una trama de puntos a 45°, suavizada. `level` es la parte que cubren.
pub(super) fn dots(x: usize, y: usize, period: f64, level: f64) -> u8 {
    let turn = std::f64::consts::TAU / period * std::f64::consts::FRAC_1_SQRT_2;
    let (x, y) = (x as f64, y as f64);
    let wave = (((x + y) * turn).cos() + ((y - x) * turn).cos()) / 4.0 + 0.5;
    (255.0 / (1.0 + ((level - wave) * 18.0).exp())).round() as u8
}

#[test]
fn a_screentone_goes_to_the_model() {
    let fine = |x, y| [dots(x, y, 6.0, 0.45); 3];
    let coarse = |x, y| [dots(x, y, 11.0, 0.5); 3];
    let light = |x, y| [dots(x, y, 7.0, 0.25); 3];
    let fading = |x, y| [dots(x, y, 8.0, 0.25 + 0.5 * y as f64 / 160.0); 3];
    let stripes = |x: usize, y: usize| [u8::from((x + y) % 9 < 3) * 255; 3];
    // Dos grises que se alternan, a 24 niveles: la media se aparta 12 de cada uno.
    let faint = |x: usize, y: usize| [u8::from((x / 2 + y / 2).is_multiple_of(2)) * 24 + 150; 3];
    let backgrounds: [&dyn Fn(usize, usize) -> [u8; 3]; 6] =
        [&fine, &coarse, &light, &fading, &stripes, &faint];
    for (i, background) in backgrounds.into_iter().enumerate() {
        for format in [Gray8, Rgb8] {
            assert!(uses_the_model(&scene(format, background, 0)), "{i}");
        }
    }
}

#[test]
fn the_background_is_measured_inside_the_balloon() {
    // El contorno pasa a 4 píxeles del área, con su suavizado, y fuera hay trama.
    let inside = [53, 43, 80, 74];
    let background = |x, y| {
        if within(inside, 0)(x, y) {
            [230; 3]
        } else if within(inside, 1)(x, y) {
            [140; 3]
        } else if within(inside, 3)(x, y) {
            [0; 3]
        } else {
            [dots(x, y, 7.0, 0.5); 3]
        }
    };
    let mut scene = scene(Rgb8, background, 0);
    assert!(uses_the_model(&scene));
    // La máscara del globo se queda con el suavizado.
    scene.bubble = Some(mask(SIZE, within(inside, 1)));
    assert_filled(&scene, |_, _| [230; 3], 0);
}

#[test]
fn letters_of_other_texts_are_not_background() {
    // Están en el anillo, con un borde gris a su alrededor.
    let others = [[50, 34, 90, 9], [136, 40, 8, 80]];
    let background = |x, y| {
        if others.iter().any(|&other| within(other, 2)(x, y)) {
            [110; 3]
        } else {
            [200; 3]
        }
    };
    let mut scene = Scene::new(SIZE, Gray8, background, 0, [&letters(60, 50), &others]);
    assert_filled(&scene, |_, _| [200; 3], 0);
    scene.text = mask(SIZE, |x, y| {
        letters(60, 50).iter().any(|&own| within(own, 0)(x, y))
    });
    assert!(uses_the_model(&scene));
}

#[test]
fn an_area_at_the_edge_of_the_page_uses_the_ring_that_is_left() {
    let gradient = |x: usize, y: usize| [(30 + x / 2 + y / 2) as u8; 3];
    for (x, y) in [
        (0, 0),
        (SIZE.0 - 66, 0),
        (0, SIZE.1 - 60),
        (SIZE.0 - 66, SIZE.1 - 60),
    ] {
        let place = [letters(x, y), vec![]];
        let text = [&place[0][..], &place[1][..]];
        let plain = Scene::new(SIZE, Gray8, |_, _| [90; 3], 0, text);
        assert_filled(&plain, |_, _| [90; 3], 0);
        let scene = Scene::new(SIZE, Gray8, gradient, 0, text);
        assert_filled(&scene, gradient, 1);
    }
}

#[test]
fn without_a_ring_the_model_fills() {
    let mut scene = scene(Gray8, |_, _| [255; 3], 0);
    let area = scene.area.clone();
    scene.bubble = Some(area);
    assert!(uses_the_model(&scene));
    // También si las letras ocupan la página entera.
    let scene = Scene::new((40, 30), Gray8, |_, _| [0; 3], 0, [&[[0, 0, 40, 30]], &[]]);
    assert!(uses_the_model(&scene));
}

/// Unos pocos píxeles podrían ser el hueco entre dos puntos de una trama.
#[test]
fn a_few_pixels_do_not_decide_the_background() {
    for (count, expected) in [(31, true), (32, false)] {
        let mut scene = scene(Gray8, |_, _| [200; 3], 0);
        let area = scene.area.bits().to_vec();
        scene.bubble = Some(mask(SIZE, |x, y| {
            // Quedan los de la columna 50: el exterior del globo se dilata 2 píxeles.
            area[y * SIZE.0 + x] || (x.abs_diff(50) <= 2 && (58..62 + count).contains(&y))
        }));
        assert_eq!(uses_the_model(&scene), expected, "{count}");
    }
}

/// Un área mayor tardaría más de ocho minutos con el modelo.
#[test]
fn an_area_that_is_too_large_is_not_filled() {
    let side = MAX_TEXT_MASK_AREA.isqrt() as usize;
    assert_eq!((side * side) as u64, MAX_TEXT_MASK_AREA);
    let size = (side + 1, side);
    // El área ocupa `width` × `side`: dos puntos en esquinas opuestas.
    let result = |width: usize| {
        let data = vec![200; size.0 * size.1];
        let corners = mask(size, |x, y| {
            (x, y) == (0, 0) || (x, y) == (width - 1, side - 1)
        });
        let input = InpaintInput {
            page_id: ids().0,
            image: ImageView::new(pixels(size), Gray8, &data).unwrap(),
            authorized: &corners,
            bubble: None,
            text: &corners,
        };
        inpaint(&input, InpaintSettings::default(), |_, _| unreachable!())
    };
    assert!(result(side).is_ok());
    let error = result(side + 1).unwrap_err();
    let expected = VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge);
    assert_eq!(error.to_string(), expected.to_string());
}

#[test]
fn an_empty_area_changes_nothing() {
    let mut scene = scene(Rgb8, |x, y| [dots(x, y, 7.0, 0.5); 3], 0);
    scene.area = mask(SIZE, |_, _| false);
    let output = scene.fill(&|_, _| panic!("usa el modelo")).unwrap();
    assert_eq!(output.pixels.size(), pixels((1, 1)));
    assert_eq!(output.pixels.view().data(), &scene.data[..3]);
}

#[test]
fn rejects_what_does_not_match_the_page() {
    let fill = |scene: &Scene| match scene.fill(&|_, _| panic!("usa el modelo")) {
        Err(VisionError::InvalidInput(reason)) => reason,
        result => panic!("{result:?}"),
    };
    let plain = || scene(Gray8, |_, _| [255; 3], 0);
    let other = || mask((SIZE.0, SIZE.1 + 1), |_, _| true);
    let size = InvalidVisionInput::MaskSizeMismatch;
    let (mut area, mut text, mut bubble) = (plain(), plain(), plain());
    area.area = other();
    text.text = other();
    bubble.bubble = Some(other());
    assert_eq!([area, text, bubble].map(|scene| fill(&scene)), [size; 3]);
    let transparent = Scene {
        format: Rgba8,
        data: vec![255; 4 * SIZE.0 * SIZE.1],
        ..plain()
    };
    let format = InvalidVisionInput::UnsupportedPixelFormat;
    assert_eq!(fill(&transparent), format);
}

/// Un globo dibujado, con sus máscaras de verdad, el texto cerca del contorno y trama
/// detrás. Lo que se ve es el globo vacío.
#[test]
fn a_drawn_balloon_is_cleaned_without_the_model() {
    let size = (400, 300);
    let balloon = oval((200.0, 150.0), (66.0, 72.0));
    let outline = Layer::new(size.0, size.1, |x, y| balloon(x, y).abs() <= 1.5);
    let inside = Layer::new(size.0, size.1, |x, y| balloon(x, y) <= 0.0);
    let text = Layer::text(size, (167.0, 102.0), 30.0, 3.5);
    let bbox = [163.0, 98.0, 76.0, 104.0];
    for (paper, ink) in [(255, 0), (190, 0), (0, 255)] {
        let empty = Canvas::new(size, &[255])
            .paint(&Layer::screentone(size.0, size.1, 7.0, 2.5), &[0])
            .paint(&inside, &[paper])
            .paint(&outline, &[ink]);
        let page = empty.clone().paint(&text, &[ink]).image();
        let image = page.view();
        let bbox = Rect::new(bbox[0], bbox[1], bbox[2], bbox[3]).unwrap();
        let (page_id, region_id) = ids();
        let found = text_mask(&TextMaskInput {
            page_id,
            region_id,
            image,
            bbox,
        });
        let text = found.unwrap().expect("hay texto").mask;
        let found = ClassicBubbleSegmenter.segment(&BubbleSegmentInput {
            page_id,
            region_id,
            image,
            region_bbox: bbox,
            container: Some(Rect::new(132.0, 76.0, 136.0, 148.0).unwrap()),
            text_mask: Some(&text),
            other_text_boxes: &[],
        });
        let bubble = found.unwrap().expect("hay globo").mask;
        let physical = PhysicalSize::new(size.0 as f32 * 0.24, size.1 as f32 * 0.24);
        let dimensions = PageDimensions::new(image.size(), physical.unwrap());
        let area = match authorized_area(dimensions, &text, &bubble, &[]).unwrap() {
            AuthorizedArea::Whole(area) => area,
            result => panic!("{result:?}"),
        };
        let input = InpaintInput {
            page_id,
            image,
            authorized: &area,
            bubble: Some(&bubble),
            text: &text,
        };
        let no_model = |_: &[f32], _: &[f32]| panic!("usa el modelo");
        let output = inpaint(&input, InpaintSettings::default(), no_model).unwrap();
        let mut art = page.clone();
        compose(&mut art, &area, &output).unwrap();
        let (art, empty) = (art.into_data(), empty.image().into_data());
        let worst = art.iter().zip(&empty).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(worst <= Some(8), "{paper}: {worst:?}");
    }
}

/// Repite en el hueco el primer píxel visible de cada fila o de cada columna, que es lo
/// que hay debajo si el fondo solo cambia en la otra dirección.
fn copying(by_rows: bool) -> impl Fn(&[f32], &[f32]) -> Result<Vec<f32>, VisionError> {
    move |image, mask| {
        let at = |line: usize, i: usize| {
            let (x, y) = if by_rows { (i, line) } else { (line, i) };
            y * INPUT_SIZE + x
        };
        let mut output = image.to_vec();
        for plane in output.as_chunks_mut::<PLANE>().0 {
            for line in 0..INPUT_SIZE {
                let mut pixels = (0..INPUT_SIZE).map(|i| at(line, i));
                let seen = pixels.find(|&i| mask[i] == 0.0).expect("hay fondo");
                let level = plane[seen];
                for i in (0..INPUT_SIZE).map(|i| at(line, i)) {
                    if mask[i] != 0.0 {
                        plane[i] = level;
                    }
                }
            }
        }
        Ok(output)
    }
}

/// Áreas que se amplían, que llenan una ventana y que necesitan varias en uno y en los dos
/// lados, también en páginas menores que la entrada y en sus bordes.
#[test]
fn the_output_returns_to_its_place_and_scale() {
    let wave = |position: usize, period: f64| {
        let angle = position as f64 * std::f64::consts::TAU / period;
        (128.0 + 100.0 * angle.sin()) as u8
    };
    let cases: [(Size, Box4); 10] = [
        ((900, 800), [400, 300, 20, 30]),
        ((900, 800), [400, 300, 130, 90]),
        ((900, 800), [0, 770, 60, 30]),
        ((900, 800), [300, 250, 350, 200]),
        ((900, 400), [100, 120, 700, 200]),
        ((800, 760), [150, 130, 500, 450]),
        ((600, 700), [400, 0, 200, 700]),
        ((300, 220), [100, 60, 90, 80]),
        ((300, 800), [50, 100, 200, 600]),
        ((520, 40), [20, 5, 480, 30]),
    ];
    for (size, [left, top, width, height]) in cases {
        // Letras anchas con huecos: se ve fondo en cada fila y en cada columna.
        let step = 40.max(width.max(height) / 3);
        let across = width.div_ceil(step);
        let own: Vec<_> = (0..across * height.div_ceil(step))
            .map(|i| (i % across * step, i / across * step))
            .map(|(x, y)| {
                let side = |start: usize, limit: usize| (step - 14).min(limit - start);
                [left + x, top + y, side(x, width), side(y, height)]
            })
            .collect();
        for format in [Gray8, Rgb8] {
            for by_rows in [true, false] {
                let background = |x, y| {
                    let level = wave(if by_rows { y } else { x }, 48.0);
                    [level, 255 - level, level / 2]
                };
                let scene = Scene::new(size, format, background, 0, [&own, &[]]);
                let output = scene.fill(&copying(by_rows)).unwrap();
                let worst = scene.worst_error(&output, background);
                assert!(worst <= 8, "{size:?} {left} {top} {width}: {worst}");
            }
        }
    }
}

/// Cada píxel del área lo rellena una ventana, en la que está al menos tan lejos del borde
/// como en las demás.
#[test]
fn windows_cover_the_area_with_margin() {
    let area = |[left, top, width, height]: Box4| Area {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    for (size, occupied, expected) in [
        ((2000, 2000), [800, 700, 384, 300], 1),
        ((2000, 2000), [800, 700, 385, 300], 2),
        ((2000, 2000), [800, 700, 300, 769], 3),
        ((2000, 2000), [800, 700, 769, 385], 6),
        ((2000, 2000), [0, 0, 2000, 2000], 36),
        ((2000, 2000), [1600, 1590, 400, 410], 1),
        ((1000, 300), [10, 10, 980, 280], 3),
        ((600, 600), [90, 100, 400, 400], 4),
    ] {
        let found = windows(area(occupied), size);
        assert_eq!(found.len(), expected, "{size:?} {occupied:?}");
        let distance = |window: &Window, x: usize, y: usize| {
            let side = |from: usize, at: usize| {
                let inside = at.checked_sub(from).filter(|at| *at < INPUT_SIZE);
                inside.map(|at| at.min(INPUT_SIZE - 1 - at))
            };
            Some(side(window.left, x)?.min(side(window.top, y)?))
        };
        let mut filled = vec![0; size.0 * size.1];
        for (window, cell) in &found {
            assert_eq!(window.side, INPUT_SIZE);
            for (from, limit) in [(window.left, size.0), (window.top, size.1)] {
                assert!(from + INPUT_SIZE <= limit || from == 0);
            }
            for y in cell.top..cell.bottom {
                for x in cell.left..cell.right {
                    filled[y * size.0 + x] += 1;
                    let own = distance(window, x, y).expect("está en su ventana");
                    let best = found.iter().filter_map(|(other, _)| distance(other, x, y));
                    assert!(own + 1 >= best.max().unwrap(), "({x}, {y})");
                    let edge = x.min(y).min(size.0 - 1 - x).min(size.1 - 1 - y);
                    assert!(own >= edge.min(63), "({x}, {y}) está a {own} del borde");
                }
            }
        }
        for (i, &count) in filled.iter().enumerate() {
            let inside = within(occupied, 0)(i % size.0, i / size.0);
            assert_eq!(count, i32::from(inside));
        }
    }
}

/// Un área pequeña nunca se reduce: va entera, con su margen, en un recorte que se amplía.
#[test]
fn a_small_area_is_centred_in_an_enlarged_crop() {
    let single = |[left, top, width, height]: Box4, size| {
        let area = Area {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
        let found = windows(area, size);
        assert_eq!((found.len(), found[0].1), (1, area));
        let Window { left, top, side } = found[0].0;
        [left, top, side]
    };
    let page = (1000, 900);
    assert_eq!(single([500, 400, 20, 10], page), [468, 363, 84]);
    // El margen pasa a ser la cuarta parte desde 128.
    assert_eq!(single([500, 400, 128, 10], page)[2], 128 + 64);
    assert_eq!(single([500, 400, 10, 129], page)[2], 129 + 66);
    assert_eq!(single([300, 300, 340, 341], page), [214, 214, 513 - 1]);
    // En el borde se desplaza, y en una página menor empieza en él.
    assert_eq!(single([0, 890, 20, 10], page), [0, 816, 84]);
    assert_eq!(single([980, 0, 20, 10], page), [916, 0, 84]);
    assert_eq!(single([10, 10, 20, 10], (50, 900)), [0, 0, 84]);
}

#[test]
fn a_window_without_area_does_not_run() {
    // Dos letras en esquinas opuestas: 2 de las 9 ventanas.
    let own = [[20, 20, 30, 30], [1000, 1000, 30, 30]];
    let stripes = |x: usize, y: usize| [u8::from((x + y) % 9 < 3) * 255; 3];
    let scene = Scene::new((1100, 1100), Gray8, stripes, 0, [&own, &[]]);
    let calls = RefCell::new(0);
    let output = scene.fill(&|_, mask| {
        *calls.borrow_mut() += 1;
        assert!(mask.contains(&1.0));
        Ok(vec![0.5; 3 * PLANE])
    });
    scene.composed(&output.unwrap());
    assert_eq!(calls.into_inner(), 2);
}

/// Entradas que recibe el modelo en cada ventana.
fn inputs(scene: &Scene) -> Vec<(Vec<f32>, Vec<f32>)> {
    let seen = RefCell::new(Vec::new());
    let output = scene.fill(&|image, mask| {
        seen.borrow_mut().push((image.to_vec(), mask.to_vec()));
        Ok(image.to_vec())
    });
    output.unwrap();
    seen.into_inner()
}

/// Cambiar las letras, propias o de otro texto, no cambia nada de lo que recibe.
#[test]
fn the_model_never_sees_a_letter() {
    let small = (
        (400, 300),
        letters(150, 120),
        [[140, 95, 90, 15], [240, 120, 12, 60]],
    );
    let large = (
        (900, 700),
        vec![[200, 200, 450, 30]],
        [[200, 250, 400, 30], [120, 190, 40, 90]],
    );
    for (size, own, others) in [small, large] {
        for format in [Gray8, Rgb8] {
            let stripes = |x: usize, y: usize| [u8::from((x + y) % 9 < 3) * 200; 3];
            let [black, white] =
                [0, 255].map(|ink| Scene::new(size, format, stripes, ink, [&own, &others]));
            let (black_seen, white_seen) = (inputs(&black), inputs(&white));
            assert!(!black_seen.is_empty());
            assert!(black_seen == white_seen, "{size:?} {format:?}");
            for (image, mask) in &black_seen {
                assert_eq!((image.len(), mask.len()), (3 * PLANE, PLANE));
                for plane in image.as_chunks::<PLANE>().0 {
                    let hidden = plane.iter().zip(mask).filter(|(_, hole)| **hole != 0.0);
                    assert!(hidden.clone().count() > 0);
                    assert!(
                        hidden
                            .clone()
                            .all(|(value, hole)| (*value, *hole) == (0.0, 1.0))
                    );
                }
            }
        }
    }
}

/// El hueco es el área y las letras con su suavizado, sin nada más.
#[test]
fn the_hole_is_the_area_and_the_letters() {
    let (own, other) = ([[300, 300, 400, 20]], [[300, 340, 100, 20]]);
    let stripes = |x: usize, y: usize| [u8::from((x + y) % 9 < 3) * 200; 3];
    let scene = Scene::new((1000, 700), Gray8, stripes, 0, [&own, &other]);
    let seen = inputs(&scene);
    let found = windows(
        Area {
            left: 297,
            top: 297,
            right: 703,
            bottom: 323,
        },
        scene.size,
    );
    assert_eq!((seen.len(), found.len()), (2, 2));
    for ((image, mask), (window, _)) in seen.iter().zip(&found) {
        for i in 0..PLANE {
            let (x, y) = (window.left + i % INPUT_SIZE, window.top + i / INPUT_SIZE);
            let is_hole = within(own[0], MARGIN)(x, y) || within(other[0], 2)(x, y);
            assert_eq!(mask[i], f32::from(u8::from(is_hole)), "({x}, {y})");
            let level = f32::from(stripes(x, y)[0]) / 255.0;
            assert_eq!(image[i], if is_hole { 0.0 } else { level }, "({x}, {y})");
        }
    }
}

/// Lo que falta en una página estrecha es su reflejo, también el hueco: una letra
/// reflejada se vería.
#[test]
fn a_narrow_page_is_completed_with_its_reflection() {
    let size = (300, 1000);
    let fading = |x: usize, y: usize| [dots(x, y, 9.0, 0.3 + x as f64 / 800.0); 3];
    let own = [[200, 100, 60, 800], [280, 100, 20, 800]];
    let scene = Scene::new(size, Gray8, fading, 0, [&own, &[]]);
    let seen = inputs(&scene);
    assert_eq!(seen.len(), 3);
    for (image, mask) in seen {
        for row in 0..INPUT_SIZE {
            for x in 300..INPUT_SIZE {
                let (at, from) = (row * INPUT_SIZE + x, row * INPUT_SIZE + 598 - x);
                assert_eq!((image[at], mask[at]), (image[from], mask[from]), "{x}");
            }
        }
    }
}

/// Lejos de la página no se corrige el nivel, así que se ve la media de los tres planos.
#[test]
fn a_grey_page_averages_the_three_planes() {
    let stripes = |x: usize, y: usize| [u8::from((x + y) % 9 < 3) * 200; 3];
    for (format, expected) in [(Gray8, [102; 3]), (Rgb8, [51, 51, 204])] {
        let scene = Scene::new((300, 300), format, stripes, 0, [&[[103, 103, 94, 94]], &[]]);
        let output = scene.fill(&|_, _| {
            let planes = [0.2_f32, 0.2, 0.8].map(|level| vec![level; PLANE]);
            Ok(planes.concat())
        });
        let data = scene.composed(&output.unwrap());
        let channels = format.channels();
        let center = &data[(150 * 300 + 150) * channels..][..channels];
        assert_eq!(center, &expected[..channels]);
    }
}

/// La salida del modelo suele quedar algo más clara u oscura que la página.
#[test]
fn the_level_follows_the_pixels_that_are_kept() {
    let background = |x: usize, y: usize| {
        let level = 150.0 + 60.0 * (x as f32 / 12.0).sin() * (y as f32 / 12.0).sin();
        [level as u8, 255 - level as u8, level as u8 / 2]
    };
    let area = Area {
        left: 57,
        top: 47,
        right: 129,
        bottom: 113,
    };
    let window = windows(area, SIZE)[0].0;
    for format in [Gray8, Rgb8] {
        let scene = scene(format, background, 0);
        for shift in [-0.1, 0.1] {
            // El fondo entero, con otro nivel.
            let plane = |channel: usize| {
                let levels = (0..window.side * window.side).map(|i| {
                    let (x, y) = (window.left + i % window.side, window.top + i / window.side);
                    f32::from(background(x, y)[channel % format.channels()]) / 255.0 + shift
                });
                resize(&levels.collect::<Vec<_>>(), window.side, INPUT_SIZE)
            };
            let output = scene.fill(&|_, _| Ok([plane(0), plane(1), plane(2)].concat()));
            let worst = scene.worst_error(&output.unwrap(), background);
            assert!(worst <= 2, "{format:?} {shift}: {worst}");
        }
    }
}

/// Sin píxeles conservados a 16 o menos, la salida no se corrige.
#[test]
fn the_level_is_not_corrected_far_from_the_page() {
    let stripes = |x: usize, y: usize| [u8::from((x + y) % 9 < 3) * 200; 3];
    let own = [[103, 103, 94, 94]];
    let scene = Scene::new((300, 300), Gray8, stripes, 0, [&own, &[]]);
    let data = scene.composed(&scene.fill(&|_, _| Ok(vec![0.2; 3 * PLANE])).unwrap());
    let level = |x: usize, y: usize| data[y * 300 + x];
    // El área va de 100 a 200.
    assert_eq!([level(150, 150), level(116, 150), level(183, 116)], [51; 3]);
    assert!(level(115, 150) > 51 && level(150, 184) > 51);
}

#[test]
fn an_output_that_is_not_finite_is_a_failure() {
    let stripes = |x: usize, y: usize| [u8::from((x + y) % 9 < 3) * 200; 3];
    let scene = scene(Gray8, stripes, 0);
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let result = scene.fill(&|_, _| {
            let mut output = vec![0.5; 3 * PLANE];
            *output.last_mut().unwrap() = value;
            Ok(output)
        });
        let failure = VisionError::Inference(AdapterFailure::InvalidData);
        assert_eq!(result.unwrap_err().to_string(), failure.to_string());
    }
    let result = scene.fill(&|_, _| Err(VisionError::ModelUnavailable));
    assert!(matches!(result, Err(VisionError::ModelUnavailable)));
}

/// Un relleno a medias no vale: la región se conserva entera.
#[test]
fn a_failure_in_the_second_window_is_a_failure() {
    let stripes = |x: usize, y: usize| [u8::from((x + y) % 9 < 3) * 200; 3];
    let scene = Scene::new(
        (1000, 700),
        Gray8,
        stripes,
        0,
        [&[[300, 300, 400, 20]], &[]],
    );
    let calls = RefCell::new(0);
    let result = scene.fill(&|_, _| {
        *calls.borrow_mut() += 1;
        if *calls.borrow() == 2 {
            return Err(VisionError::Inference(AdapterFailure::Runtime));
        }
        Ok(vec![0.5; 3 * PLANE])
    });
    assert!(matches!(
        result,
        Err(VisionError::Inference(AdapterFailure::Runtime))
    ));
    assert_eq!(calls.into_inner(), 2);
}

/// Con [`VisionError::ModelUnavailable`] se quedaría sin limpiar la página entera.
#[test]
fn a_loaded_model_that_fails_is_not_a_missing_model() {
    let output = |data| Tensor {
        shape: vec![1],
        data,
    };
    let values = vec![output(TensorData::F32(vec![0.5]))];
    assert_eq!(filled(Ok(values)).unwrap(), [0.5]);
    let broken = ModelError::InvalidInput {
        id: "lama-manga",
        problem: TensorProblem::Missing {
            name: "mask".into(),
        },
    };
    for outputs in [
        Err(broken),
        Ok(vec![]),
        Ok(vec![output(TensorData::I64(vec![1]))]),
    ] {
        let result = filled(outputs);
        assert!(
            matches!(
                result,
                Err(VisionError::Inference(AdapterFailure::InvalidData))
            ),
            "{result:?}"
        );
    }
}

/// Si esta prueba falla, ha cambiado algún píxel: sube [`INPAINT_VERSION`] para que el
/// pipeline repita la limpieza y actualiza la huella.
#[test]
fn the_version_identifies_the_result() {
    let plain = |x: usize, y: usize| noisy([200, 180, 90], x, y, 9);
    let gradient = |x: usize, y: usize| {
        if x < 60 && y < 64 {
            return [255; 3];
        }
        let level = |offset: usize| (offset + x / 2 + y / 3) as u8;
        noisy([level(10), level(40), level(90)], x, y, 8)
    };
    let stripes = |x: usize, y: usize| noisy([((x + 2 * y) % 11 * 20) as u8; 3], x, y, 5);
    let model = |image: &[f32], mask: &[f32]| {
        let hole = mask.iter().cycle();
        let values = image.iter().zip(hole).enumerate();
        let value =
            |(i, (level, hole)): (usize, (&f32, &f32))| 0.9 * level + hole * (i % 97) as f32 / 97.0;
        Ok(values.map(value).collect())
    };
    let wide = [[300, 300, 400, 20]];
    let mut hasher = Sha256::new();
    // Casos al límite: ruido y dibujo que apenas caben en la tolerancia, y cada vez menos
    // fondo alrededor.
    let steep = |x: usize, y: usize| {
        if (x + 3 * y).is_multiple_of(29) {
            return [0; 3];
        }
        noisy([(240 - x - y / 8) as u8; 3], x, y, 12)
    };
    for edge in (52..140).step_by(4) {
        let mut scene = scene(Gray8, steep, 0);
        scene.bubble = Some(mask(SIZE, |x, _| x < edge));
        let used = uses_the_model(&scene);
        hasher.update([u8::from(used)]);
        hasher.update(scene.composed(&scene.fill(&model).unwrap()));
    }
    for format in [Gray8, Rgb8] {
        let scenes = [
            (scene(format, plain, 0), false),
            (scene(format, gradient, 0), false),
            (scene(format, stripes, 0), true),
            (
                Scene::new((1000, 700), format, stripes, 0, [&wide, &[]]),
                true,
            ),
        ];
        for (scene, expected) in scenes {
            assert_eq!(uses_the_model(&scene), expected);
            let output = scene.fill(&model).unwrap();
            hasher.update(scene.composed(&output));
        }
    }
    assert_eq!(
        (INPAINT_VERSION, format!("{:x}", hasher.finalize()).as_str()),
        (
            "1",
            "bc0a95dc13fdfb7ccde3f5a3c0ef09f19573699694426d15e6b9ee4f58585c4c"
        )
    );
}

/// `Image.resize` de PIL con `BICUBIC` y un plano de 32 bits: la segunda fila de 8 × 8 y el
/// plano de 3 × 3.
const LARGER: [f32; 8] = [
    2.850196, 6.352507, 12.195611, 17.379787, 18.369192, 14.962928, 9.446326, 5.859446,
];
const SMALLER: [f32; 9] = [
    7.104142, 16.677998, 10.582249, 11.557425, 11.812872, 14.553489, 13.938462, 10.962433,
    10.446154,
];

#[test]
fn resizing_matches_pil() {
    let plane: Vec<f32> = (0..25).map(|i| (i * 7 % 25) as f32).collect();
    let larger = resize(&plane, 5, 8);
    let smaller = resize(&plane, 5, 3);
    let close = |found: &[f32], expected: &[f32]| {
        let errors = found.iter().zip(expected).map(|(a, b)| (a - b).abs());
        assert!(errors.clone().all(|error| error < 1e-3), "{found:?}");
    };
    close(&larger[8..16], &LARGER);
    close(&smaller, &SMALLER);
    assert_eq!(resize(&plane, 5, 5), plane);
}

/// Cada píxel de la entrada marca todos los que lo tocan.
#[test]
fn enlarging_a_mask_loses_nothing() {
    for (side, output) in [(3, 8), (84, 512), (511, 512), (512, 512)] {
        let set = |i: usize| (i % side * 5 + i / side * 3).is_multiple_of(7);
        let mask: Vec<_> = (0..side * side).map(set).collect();
        let found = enlarge_mask(&mask, side, output);
        for (i, &found) in found.iter().enumerate() {
            let (x, y) = (i % output, i / output);
            // Ni el principio ni el final de un píxel caen dentro de otro que no mira.
            let touched = |i: usize| [i * side / output, ((i + 1) * side - 1) / output];
            let expected = touched(y)
                .iter()
                .any(|y| touched(x).iter().any(|x| mask[y * side + x]));
            assert_eq!(found, expected, "{side} ({x}, {y})");
        }
    }
}

#[test]
fn the_percentage_is_between_50_and_99() {
    assert_eq!(InpaintSettings::default().uniform_percent(), 92);
    for percent in [50, 99] {
        let settings = InpaintSettings::new(percent).unwrap();
        assert_eq!(settings.uniform_percent(), percent);
    }
    for percent in [0, 49, 100, 255] {
        assert_eq!(InpaintSettings::new(percent), Err(InvalidUniformPercent));
    }
}

pub(super) fn inpainter(model: &Path) -> HybridInpainter {
    let config = InferenceConfig {
        library: installed("onnxruntime.dll"),
        threads: THREADS,
        provider: Provider::Cpu,
    };
    HybridInpainter::new(config, model.to_owned(), InpaintSettings::default())
}

#[test]
fn without_the_model_the_other_fills_still_work() {
    let folder = tempfile::tempdir().unwrap();
    let inpainter = inpainter(&folder.path().join("carpeta-privada"));
    let plain = scene(Gray8, |_, _| [200; 3], 0);
    let gradient = scene(Rgb8, |x, _| [(20 + x) as u8; 3], 0);
    let screentone = scene(Gray8, |x, y| [dots(x, y, 7.0, 0.4); 3], 0);
    for _ in 0..2 {
        plain.composed(&inpainter.inpaint(&plain.input()).unwrap());
        gradient.composed(&inpainter.inpaint(&gradient.input()).unwrap());
    }
    // Ninguno de los dos intenta cargarlo.
    assert!(inpainter.load_error().is_none() && inpainter.providers().is_none());
    for _ in 0..2 {
        let result = inpainter.inpaint(&screentone.input());
        assert!(matches!(result, Err(VisionError::ModelUnavailable)));
    }
    let error = inpainter.load_error().unwrap();
    let id = "lama-manga";
    assert!(matches!(error, LoadError::Model(ModelError::Missing { id: found }) if *found == id));
    assert!(!format!("{error} {error:?} {inpainter:?}").contains("privada"));
    assert!(!inpainter.is_loaded());
    plain.composed(&inpainter.inpaint(&plain.input()).unwrap());
}
