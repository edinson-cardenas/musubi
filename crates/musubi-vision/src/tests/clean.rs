//! Área autorizada y composición, con un relleno que cambia todos los canales.

use musubi_domain::asset::MaskExtent;
use musubi_domain::geometry::{
    PageDimensions, PhysicalSize, PixelPoint, PixelRect, PixelSize, Rect,
};
use musubi_domain::image::{MaskBitmap, OwnedImage, PixelFormat};
use musubi_domain::stages::vision::{InpaintOutput, InvalidVisionInput, VisionError};
use sha2::{Digest, Sha256};

use super::text_mask::{Canvas, Layer, distance};
use crate::clean::{Reach, cover_boxes};
use crate::raster::area::Area;
use crate::{
    AuthorizedArea, CLEAN_VERSION, PatchArea, ProtectedZone, TextInBubble, authorized_area,
    compose, crop, patch_area, restore, text_in_bubble,
};

use AuthorizedArea::{NoText, Overlap, TextOutsideBubble, Whole};
use InvalidVisionInput::{
    BoxOutsideImage, MaskSizeMismatch, UnsupportedPixelFormat as WrongFormat,
};

type Size = (usize, usize);

fn pixels((width, height): Size) -> PixelSize {
    PixelSize::new(width as u32, height as u32).unwrap()
}

/// Página con la resolución de cada eje, en ppp.
fn page(size: Size, (across, down): (f64, f64)) -> PageDimensions {
    let points = |side: usize, dpi: f64| (72.0 * side as f64 / dpi) as f32;
    let physical = PhysicalSize::new(points(size.0, across), points(size.1, down));
    PageDimensions::new(pixels(size), physical.unwrap())
}

fn at_300(size: Size) -> PageDimensions {
    page(size, (300.0, 300.0))
}

/// Máscara de página entera.
fn full(size: Size, set: impl Fn(usize, usize) -> bool) -> MaskBitmap {
    let bits = (0..size.0 * size.1).map(|i| set(i % size.0, i / size.0));
    MaskBitmap::new(MaskExtent::FullPage, pixels(size), bits.collect()).unwrap()
}

/// Lo que cae de `mask` en `[x, y, ancho, alto]`, como recorte.
fn cropped(mask: &MaskBitmap, size: Size, [x, y, width, height]: [usize; 4]) -> MaskBitmap {
    let bits = (0..width * height).map(|i| is_set(mask, x + i % width, y + i / width));
    let origin = PixelPoint {
        x: x as u32,
        y: y as u32,
    };
    let rect = PixelRect::new(origin, pixels((width, height))).unwrap();
    MaskBitmap::new(MaskExtent::Crop(rect), pixels(size), bits.collect()).unwrap()
}

fn is_set(mask: &MaskBitmap, x: usize, y: usize) -> bool {
    mask.is_set_at_page(PixelPoint {
        x: x as u32,
        y: y as u32,
    })
}

/// `[x, y, ancho, alto]` de lo que ocupan los píxeles de `bits`.
fn occupied(bits: &[bool], width: usize) -> Option<[usize; 4]> {
    let set = || (0..bits.len()).filter(|&i| bits[i]);
    let (left, right) = (
        set().map(|i| i % width).min()?,
        set().map(|i| i % width).max()?,
    );
    let (top, bottom) = (set().next()? / width, set().next_back()? / width);
    Some([left, top, right + 1 - left, bottom + 1 - top])
}

fn bbox([x, y, width, height]: [f32; 4]) -> Rect {
    Rect::new(x, y, width, height).unwrap()
}

fn in_rect([left, top, width, height]: [usize; 4]) -> impl Fn(usize, usize) -> bool {
    move |x, y| (left..left + width).contains(&x) && (top..top + height).contains(&y)
}

/// Arte con niveles distintos en píxeles vecinos.
fn noise(size: Size, format: PixelFormat) -> OwnedImage {
    let data = (0..size.0 * size.1 * format.channels()).map(|i| (i * 89 % 251) as u8);
    OwnedImage::new(pixels(size), format, data.collect()).unwrap()
}

/// El inverso de cada canal en `[x, y, ancho, alto]`: ningún píxel copiado queda igual.
fn inverted(art: &OwnedImage, [x, y, width, height]: [usize; 4]) -> InpaintOutput {
    let channels = art.format().channels();
    let stride = art.size().width() as usize * channels;
    let view = art.view();
    let data = (y..y + height).flat_map(|y| {
        let start = y * stride + x * channels;
        view.data()[start..start + width * channels]
            .iter()
            .map(|level| 255 - level)
    });
    InpaintOutput {
        origin: PixelPoint {
            x: x as u32,
            y: y as u32,
        },
        pixels: OwnedImage::new(pixels((width, height)), art.format(), data.collect()).unwrap(),
    }
}

/// Rellena `area` en gris y en RGB con una salida de la página entera y con una justa, y
/// comprueba cada canal de la página.
#[track_caller]
fn assert_fill(size: Size, area: &MaskBitmap, expected: impl Fn(usize, usize) -> bool) {
    let bits: Vec<_> = (0..size.0 * size.1)
        .map(|i| is_set(area, i % size.0, i / size.0))
        .collect();
    let tight = occupied(&bits, size.0).expect("el área no está vacía");
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let original = noise(size, format);
        for patch in [[0, 0, size.0, size.1], tight] {
            let mut art = original.clone();
            compose(&mut art, area, &inverted(&original, patch)).unwrap();
            assert_eq!((art.size(), art.format()), (original.size(), format));
            let (art, original) = (art.view(), original.view());
            let channels = format.channels();
            for (i, (&new, &old)) in art.data().iter().zip(original.data()).enumerate() {
                let (x, y) = (i / channels % size.0, i / channels / size.0);
                let level = if expected(x, y) { 255 - old } else { old };
                assert_eq!(new, level, "({x}, {y}), canal {}", i % channels);
            }
        }
    }
}

/// Dilatación según su definición.
fn dilated(reach: Reach, set: impl Fn(usize, usize) -> bool, size: Size) -> Vec<bool> {
    let axis = |reach: u8| 2 * i64::from(reach) + 1;
    let (across, down) = (axis(reach.across).pow(2), axis(reach.down).pow(2));
    let source: Vec<_> = (0..size.0 * size.1)
        .filter(|i| set(i % size.0, i / size.0))
        .collect();
    (0..size.0 * size.1)
        .map(|i| {
            source.iter().any(|from| {
                let dx = (i % size.0).abs_diff(from % size.0) as i64;
                let dy = (i / size.0).abs_diff(from / size.0) as i64;
                4 * (dx * dx * down + dy * dy * across) <= across * down
            })
        })
        .collect()
}

/// El resultado según la especificación, sin recortes ni atajos.
fn naive(
    page: PageDimensions,
    text: &MaskBitmap,
    bubble: &MaskBitmap,
    zones: &[ProtectedZone<'_>],
) -> AuthorizedArea {
    let size = (page.work().width() as usize, page.work().height() as usize);
    let reach = Reach::of(page);
    let mut protected = vec![false; size.0 * size.1];
    for zone in zones {
        let zone: Vec<bool> = match zone {
            ProtectedZone::Mask(mask) => dilated(reach, |x, y| is_set(mask, x, y), size),
            ProtectedZone::Box(bbox) => {
                let covers = |at: usize, start: f32, side: f32| {
                    at as f32 + 1.0 > start && (at as f32) < start + side
                };
                (0..size.0 * size.1)
                    .map(|i| {
                        covers(i % size.0, bbox.x(), bbox.width())
                            && covers(i / size.0, bbox.y(), bbox.height())
                    })
                    .collect()
            }
        };
        for (all, zone) in protected.iter_mut().zip(zone) {
            *all |= zone;
        }
    }
    let cover = dilated(reach, |x, y| is_set(text, x, y), size);
    let in_bubble = |i: usize| is_set(bubble, i % size.0, i / size.0);
    let ink: Vec<_> = (0..cover.len())
        .filter(|i| is_set(text, i % size.0, i / size.0))
        .collect();
    if ink.is_empty() {
        return NoText;
    }
    if !ink.iter().any(|&i| in_bubble(i)) {
        return TextOutsideBubble;
    }
    let area: Vec<_> = (0..cover.len())
        .map(|i| cover[i] && in_bubble(i) && !protected[i])
        .collect();
    let area = occupied(&area, size.0)
        .map(|tight| cropped(&full(size, |x, y| area[y * size.0 + x]), size, tight));
    if ink.iter().any(|&i| in_bubble(i) && protected[i]) {
        Overlap(area)
    } else {
        Whole(area.expect("hay texto sin proteger"))
    }
}

/// Comprueba el resultado con la especificación y con el relleno, y lo devuelve.
#[track_caller]
fn checked(
    page: PageDimensions,
    text: &MaskBitmap,
    bubble: &MaskBitmap,
    zones: &[ProtectedZone<'_>],
) -> AuthorizedArea {
    let found = authorized_area(page, text, bubble, zones).unwrap();
    let expected = naive(page, text, bubble, zones);
    let place = match expected {
        NoText => TextInBubble::NoText,
        TextOutsideBubble => TextInBubble::Outside,
        Whole(_) | Overlap(_) => TextInBubble::Inside,
    };
    assert_eq!(text_in_bubble(page.work(), text, bubble).unwrap(), place);
    assert!(found == expected, "{found:?} en lugar de {expected:?}");
    if let (Whole(found) | Overlap(Some(found)), Whole(expected) | Overlap(Some(expected))) =
        (&found, &expected)
    {
        let size = (page.work().width() as usize, page.work().height() as usize);
        assert_fill(size, found, |x, y| is_set(expected, x, y));
    }
    found
}

const SIZE: Size = (90, 70);
const BUBBLE: [usize; 4] = [10, 10, 60, 50];
const TEXT: [usize; 4] = [25, 25, 20, 12];

/// Trazos verticales de tres píxeles en [`TEXT`].
fn text() -> MaskBitmap {
    full(SIZE, |x, y| in_rect(TEXT)(x, y) && (x - TEXT[0]) % 6 < 3)
}

fn bubble() -> MaskBitmap {
    full(SIZE, in_rect(BUBBLE))
}

fn whole_area(result: AuthorizedArea) -> MaskBitmap {
    match result {
        Whole(area) => area,
        other => panic!("{other:?}"),
    }
}

fn overlap_area(result: AuthorizedArea) -> MaskBitmap {
    match result {
        Overlap(Some(area)) => area,
        other => panic!("{other:?}"),
    }
}

#[track_caller]
fn assert_invalid<T>(result: Result<T, VisionError>, expected: InvalidVisionInput) {
    match result {
        Err(VisionError::InvalidInput(found)) => assert_eq!(found, expected),
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("se esperaba {expected:?}"),
    }
}

#[test]
fn the_area_is_the_dilated_text_inside_the_bubble() {
    let area = whole_area(checked(at_300(SIZE), &text(), &bubble(), &[]));
    // Tres píxeles alrededor de los trazos, que acaban en la columna 44.
    assert!(is_set(&area, 22, 30) && !is_set(&area, 21, 30));
    assert!(is_set(&area, 47, 30) && !is_set(&area, 48, 30));
    assert!(is_set(&area, 26, 22) && !is_set(&area, 26, 21));
    // Las esquinas son redondas.
    assert!(!is_set(&area, 22, 22) && is_set(&area, 23, 23));
}

/// El globo invade una onomatopeya dibujada con bordes suaves: no cambia ni uno de sus
/// píxeles, tampoco los que la máscara deja fuera.
#[test]
fn a_bubble_over_a_sound_effect_does_not_touch_it() {
    let size = (200, 140);
    let text = Layer::text(size, (14.0, 14.0), 30.0, 3.5);
    let effect = Layer::new(size.0, size.1, |x, y| {
        distance((x, y), (96.0, 20.0), (138.0, 120.0)) <= 5.0
            || distance((x, y), (158.0, 15.0), (113.0, 70.0)) <= 5.0
    });
    let canvas = Canvas::new(size, &[255])
        .paint(&text, &[0])
        .paint(&effect, &[0]);
    let text_mask = canvas.found([8.0, 8.0, 76.0, 116.0]).mask;
    let box_of_effect = [86.0, 6.0, 90.0, 126.0];
    let effect_mask = canvas.found(box_of_effect).mask;
    let bubble = full(size, in_rect([4, 4, 150, 130]));
    // Sin proteger nada, el relleno alcanzaría la onomatopeya.
    let near = full(size, |x, y| {
        is_set(&text_mask, x, y) || (is_set(&effect_mask, x, y) && x < 108)
    });
    let bare = whole_area(checked(at_300(size), &near, &bubble, &[]));
    let touched = |area: &MaskBitmap| {
        let soft = effect
            .level
            .iter()
            .enumerate()
            .filter(|&(_, &level)| level > 0.0);
        soft.filter(|(i, _)| is_set(area, i % size.0, i / size.0))
            .count()
    };
    assert!(touched(&bare) > 100);
    for zone in [
        ProtectedZone::Mask(&effect_mask),
        ProtectedZone::Box(bbox(box_of_effect)),
    ] {
        let area = overlap_area(checked(at_300(size), &near, &bubble, &[zone]));
        assert_eq!(touched(&area), 0, "{zone:?}");
        // El texto de verdad se limpia entero.
        whole_area(checked(at_300(size), &text_mask, &bubble, &[zone]));
    }
}

/// Texto de fondo, descarte o duda: quien llama lo protege igual, con máscara o con caja.
#[test]
fn a_protected_zone_over_the_text_is_reported() {
    let (text, bubble) = (text(), bubble());
    let hidden = full(SIZE, in_rect([40, 20, 10, 30]));
    for zone in [
        ProtectedZone::Mask(&hidden),
        ProtectedZone::Box(bbox([39.5, 20.0, 10.0, 30.0])),
    ] {
        let area = overlap_area(checked(at_300(SIZE), &text, &bubble, &[zone]));
        assert!(is_set(&area, 26, 30) && !is_set(&area, 44, 30));
    }
    // Todo protegido.
    let all = full(SIZE, |_, _| true);
    for zone in [
        ProtectedZone::Mask(&all),
        ProtectedZone::Mask(&bubble),
        ProtectedZone::Box(bbox([-5.0, -5.0, 500.0, 500.0])),
    ] {
        let found = checked(at_300(SIZE), &text, &bubble, &[zone]);
        assert_eq!(found, Overlap(None));
    }
}

/// Recortar solo el margen no es un solape, y basta un píxel de texto para que lo sea.
#[test]
fn only_the_text_counts_as_overlap() {
    let (text, bubble) = (text(), bubble());
    // El primer trazo empieza en la columna 25 y el radio es 3.
    let band = |right: usize| full(SIZE, move |x, _| (15..right).contains(&x));
    let margin = whole_area(checked(
        at_300(SIZE),
        &text,
        &bubble,
        &[ProtectedZone::Mask(&band(22))],
    ));
    assert!(is_set(&margin, 25, 30) && !is_set(&margin, 24, 30));
    let one_more = [ProtectedZone::Mask(&band(23))];
    overlap_area(checked(at_300(SIZE), &text, &bubble, &one_more));

    // La caja se redondea hacia fuera.
    let band = |right: f32| [ProtectedZone::Box(bbox([0.0, 0.0, right, 70.0]))];
    whole_area(checked(at_300(SIZE), &text, &bubble, &band(25.0)));
    overlap_area(checked(at_300(SIZE), &text, &bubble, &band(25.01)));

    // El texto tapado fuera del globo no cuenta.
    let part = full(SIZE, in_rect([10, 10, 25, 50]));
    let zone = [ProtectedZone::Box(bbox([40.0, 20.0, 20.0, 30.0]))];
    whole_area(checked(at_300(SIZE), &text, &part, &zone));
}

#[test]
fn several_zones_are_all_protected() {
    let (text, bubble) = (text(), bubble());
    let left = full(SIZE, in_rect([12, 12, 9, 40]));
    let right = cropped(&full(SIZE, in_rect([50, 12, 9, 40])), SIZE, [50, 12, 9, 40]);
    let zones = [
        ProtectedZone::Mask(&left),
        ProtectedZone::Mask(&right),
        ProtectedZone::Box(bbox([12.0, 23.2, 50.0, 0.5])),
        ProtectedZone::Box(bbox([80.0, 60.0, 50.0, 50.0])),
    ];
    let area = whole_area(checked(at_300(SIZE), &text, &bubble, &zones));
    assert!(is_set(&area, 26, 24) && !is_set(&area, 26, 23) && is_set(&area, 26, 22));
    assert!(!is_set(&area, 23, 30) && !is_set(&area, 47, 30));
}

#[test]
fn text_at_the_edges_stays_inside() {
    // Pegado al borde del globo y saliéndose de él.
    let text = full(SIZE, in_rect([8, 30, 20, 6]));
    let area = whole_area(checked(at_300(SIZE), &text, &bubble(), &[]));
    assert!(is_set(&area, 10, 32) && !is_set(&area, 9, 32));
    // En las cuatro esquinas de la página.
    let corners = full(SIZE, |x, y| {
        (x < 2 || x >= SIZE.0 - 2) && (y < 2 || y >= SIZE.1 - 2)
    });
    let everything = full(SIZE, |_, _| true);
    let area = whole_area(checked(at_300(SIZE), &corners, &everything, &[]));
    assert_eq!(area.size(), pixels(SIZE));
    let one = full((1, 1), |_, _| true);
    whole_area(checked(at_300((1, 1)), &one, &one, &[]));
}

#[test]
fn the_reason_to_keep_the_art_is_known() {
    let (text, bubble) = (text(), bubble());
    let nothing = full(SIZE, |_, _| false);
    let empty_crop = cropped(&nothing, SIZE, [20, 20, 5, 5]);
    let page = at_300(SIZE);
    for empty in [&nothing, &empty_crop] {
        assert_eq!(checked(page, empty, &bubble, &[]), NoText);
        assert_eq!(checked(page, empty, empty, &[]), NoText);
        assert_eq!(checked(page, &text, empty, &[]), TextOutsideBubble);
        // Una máscara vacía no protege nada.
        whole_area(checked(page, &text, &bubble, &[ProtectedZone::Mask(empty)]));
    }
    // A un píxel: el margen entraría en el globo, pero no hay texto que limpiar.
    let next_to_it = full(SIZE, in_rect([5, 20, 5, 10]));
    assert_eq!(checked(page, &next_to_it, &bubble, &[]), TextOutsideBubble);
    // Los recortes se tocan y los píxeles no.
    let around = full(SIZE, |x, y| !in_rect(BUBBLE)(x, y));
    assert_eq!(checked(page, &around, &bubble, &[]), TextOutsideBubble);
}

#[test]
fn invalid_inputs_are_errors() {
    let (text, bubble) = (text(), bubble());
    let page = at_300(SIZE);
    let other = full((SIZE.0 + 1, SIZE.1), |_, _| true);
    let outside = cropped(&full((200, 200), |_, _| true), (200, 200), [85, 60, 10, 10]);
    for wrong in [&other, &outside] {
        assert_invalid(authorized_area(page, wrong, &bubble, &[]), MaskSizeMismatch);
        assert_invalid(authorized_area(page, &text, wrong, &[]), MaskSizeMismatch);
        let zone = [ProtectedZone::Mask(wrong)];
        assert_invalid(
            authorized_area(page, &text, &bubble, &zone),
            MaskSizeMismatch,
        );
    }
    for wrong in [&other, &outside] {
        let page = pixels(SIZE);
        assert_invalid(text_in_bubble(page, wrong, &bubble), MaskSizeMismatch);
        assert_invalid(text_in_bubble(page, &text, wrong), MaskSizeMismatch);
    }
}

/// Una caja sin píxeles en la página no protege nada y no es un error. Dentro de ella, por
/// estrecha que sea, protege el píxel en el que está.
#[test]
fn a_box_protects_at_least_its_pixel() {
    let everything = full(SIZE, |_, _| true);
    let page = at_300(SIZE);
    let kept = |zone: [f32; 4]| {
        let zone = [ProtectedZone::Box(bbox(zone))];
        match authorized_area(page, &everything, &everything, &zone).unwrap() {
            Whole(area) => {
                assert_eq!(area.count_set(), SIZE.0 * SIZE.1, "{zone:?}");
                None
            }
            Overlap(Some(area)) => {
                let bits: Vec<_> = area.bits().iter().map(|set| !set).collect();
                assert_eq!(area.size(), pixels(SIZE));
                occupied(&bits, SIZE.0)
            }
            other => panic!("{other:?}"),
        }
    };
    for outside in [
        [90.0, 10.0, 1e-6, 5.0],
        [90.0, 10.0, 5.0, 5.0],
        [10.0, 70.0, 5.0, 1e-30],
        [-9.0, 10.0, 9.0, 5.0],
        [-1e-30, 10.0, 1e-31, 5.0],
        [10.0, -3.0, 5.0, 1e-30],
        [1e30, 1e30, 1e30, 1e30],
        [-1e30, -1e30, 1e-30, 1e-30],
    ] {
        assert_eq!(kept(outside), None, "{outside:?}");
    }
    for (inside, expected) in [
        ([10.0, 20.0, 1e-30, 1e-30], [10, 20, 1, 1]),
        ([10.5, 20.5, 1e-30, 1e-30], [10, 20, 1, 1]),
        ([0.0, 0.0, 1e-30, 4.0], [0, 0, 1, 4]),
        ([89.0, 69.0, 1e-6, 1e-6], [89, 69, 1, 1]),
        ([10.0, 20.0, 2.0, 1.0], [10, 20, 2, 1]),
        ([-5.0, -5.0, 5.5, 6.0], [0, 0, 1, 1]),
    ] {
        assert_eq!(kept(inside), Some(expected), "{inside:?}");
    }
}

/// Con miles de cajas superpuestas, cada píxel se escribe una sola vez: el trabajo es el
/// del área que cubren, sin multiplicar por las cajas.
#[test]
fn many_boxes_write_each_pixel_once() {
    let mut random = Random(7);
    let area = |[left, top, width, height]: [usize; 4]| Area {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    for count in [0, 1, 2, 3, 8, 40, 5000] {
        for _ in 0..20 {
            // La mitad de las veces, todas ocupan casi toda la página.
            let is_large = random.below(2) == 0;
            let boxes: Vec<_> = (0..count)
                .map(|_| {
                    if is_large {
                        let (x, y) = (random.below(3), random.below(3));
                        [
                            x,
                            y,
                            SIZE.0 - x - random.below(3),
                            SIZE.1 - y - random.below(3),
                        ]
                    } else {
                        let [x, y, width, height] = random.rect(SIZE);
                        [x, y, width.div_ceil(3), height.div_ceil(3)]
                    }
                })
                .collect();
            let mut writes = vec![0; SIZE.0 * SIZE.1];
            cover_boxes(boxes.iter().copied().map(area), |y, columns| {
                for x in columns {
                    writes[y * SIZE.0 + x] += 1;
                }
            });
            for (i, &writes) in writes.iter().enumerate() {
                let covers = |&rect: &[usize; 4]| in_rect(rect)(i % SIZE.0, i / SIZE.0);
                assert_eq!(
                    writes,
                    usize::from(boxes.iter().any(covers)),
                    "{count} cajas"
                );
            }
        }
    }
}

/// Miles de cajas de página entera sobre un texto, con lo que cubre cada una.
#[test]
fn thousands_of_page_boxes_are_protected() {
    let page = at_300(SIZE);
    let mut zones = vec![ProtectedZone::Box(bbox([0.0, 0.0, 30.0, 70.0])); 20_000];
    let found = authorized_area(page, &text(), &bubble(), &zones).unwrap();
    assert!(found == naive(page, &text(), &bubble(), &zones[..1]));
    zones.push(ProtectedZone::Box(bbox([0.0, 0.0, 90.0, 70.0])));
    let found = authorized_area(page, &text(), &bubble(), &zones).unwrap();
    assert_eq!(found, Overlap(None));
}

#[test]
fn the_reach_follows_the_resolution_of_each_axis() {
    let reach = |across: f64, down: f64| {
        let found = Reach::of(page((1764, 2508), (across, down)));
        (found.across, found.down)
    };
    for (dpi, expected) in [
        (20.0, 1),
        (72.0, 1),
        (100.0, 1),
        (149.0, 2),
        (150.0, 2),
        (200.0, 2),
        (300.0, 3),
        (600.0, 6),
        (1200.0, 12),
        (10_000.0, 100),
        (1e9, 254),
    ] {
        assert_eq!(reach(dpi, dpi), (expected, expected), "{dpi} ppp");
    }
    assert_eq!(reach(600.0, 150.0), (6, 2));
    for points in [f32::MIN_POSITIVE, f32::MAX] {
        let physical = PhysicalSize::new(points, points).unwrap();
        let found = Reach::of(PageDimensions::new(pixels((9, 9)), physical));
        let expected = if points > 1.0 { 1 } else { 254 };
        assert_eq!((found.across, found.down), (expected, expected));
    }
}

#[test]
fn every_resolution_gives_its_area() {
    let dot = |x: usize, y: usize| (x, y) == (45, 35);
    let everything = full(SIZE, |_, _| true);
    for (resolution, width, height) in [
        ((72.0, 72.0), 3, 3),
        ((150.0, 150.0), 5, 5),
        ((300.0, 300.0), 7, 7),
        ((600.0, 600.0), 13, 13),
        ((600.0, 72.0), 13, 3),
        ((150.0, 1200.0), 5, 25),
        ((10_000.0, 10_000.0), 90, 70),
    ] {
        let page = page(SIZE, resolution);
        let area = whole_area(checked(page, &full(SIZE, dot), &everything, &[]));
        assert_eq!(area.size(), pixels((width, height)), "{resolution:?}");
    }
}

/// Las máscaras de página entera y sus recortes dan lo mismo.
#[test]
fn crops_and_full_masks_give_the_same_area() {
    let (text, bubble) = (text(), bubble());
    let effect = full(SIZE, in_rect([44, 20, 30, 8]));
    let crops = [
        cropped(&text, SIZE, TEXT),
        cropped(&bubble, SIZE, BUBBLE),
        cropped(&effect, SIZE, [40, 15, 50, 20]),
    ];
    let expected = checked(
        at_300(SIZE),
        &text,
        &bubble,
        &[ProtectedZone::Mask(&effect)],
    );
    for choice in 0..8 {
        let pick = |index: usize| {
            let fulls = [&text, &bubble, &effect];
            [fulls[index], &crops[index]][choice >> index & 1]
        };
        let zones = [ProtectedZone::Mask(pick(2))];
        let found = checked(at_300(SIZE), pick(0), pick(1), &zones);
        assert!(found == expected, "{choice}");
    }
    overlap_area(expected);
}

/// Números deterministas.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % limit
    }

    fn rect(&mut self, size: Size) -> [usize; 4] {
        let (x, y) = (self.below(size.0), self.below(size.1));
        [x, y, 1 + self.below(size.0 - x), 1 + self.below(size.1 - y)]
    }

    /// Un rectángulo, puntos sueltos, las dos cosas o nada, de página entera o recortado.
    fn mask(&mut self, size: Size) -> MaskBitmap {
        let (shape, kind) = (self.rect(size), self.below(16));
        let dots: Vec<_> = (0..1 + self.below(4))
            .map(|_| (self.below(size.0), self.below(size.1)))
            .collect();
        let mask = full(size, |x, y| {
            (kind % 3 != 1 && kind > 0 && in_rect(shape)(x, y))
                || (kind % 3 > 0 && dots.contains(&(x, y)))
        });
        if self.below(2) == 0 {
            mask
        } else {
            cropped(&mask, size, self.rect(size))
        }
    }
}

#[test]
fn many_combinations_follow_the_specification() {
    let mut random = Random(42);
    let mut seen = [0; 5];
    for _ in 0..4000 {
        let size = (1 + random.below(28), 1 + random.below(24));
        let mut dpi = || [20.0, 72.0, 150.0, 300.0, 450.0, 600.0, 2400.0][random.below(7)];
        let page = page(size, (dpi(), dpi()));
        let text = random.mask(size);
        let bubble = if random.below(4) == 0 {
            random.mask(size)
        } else {
            full(size, in_rect(random.rect(size)))
        };
        let masks: Vec<_> = (0..random.below(3)).map(|_| random.mask(size)).collect();
        let mut zones: Vec<_> = masks.iter().map(ProtectedZone::Mask).collect();
        for _ in 0..random.below(3) {
            // Con fracciones de un octavo y a veces fuera de la página en parte.
            let [x, y, width, height] = random.rect(size).map(|side| side as f32);
            let mut eighths = || random.below(8) as f32 / 8.0;
            let (left, top) = (eighths(), eighths());
            let side = |length: f32| length / 2.0 + 0.5;
            zones.push(ProtectedZone::Box(bbox([
                x + left,
                y + top,
                side(width),
                side(height),
            ])));
        }
        let found = checked(page, &text, &bubble, &zones);
        seen[match found {
            Whole(_) => 0,
            Overlap(Some(_)) => 1,
            Overlap(None) => 2,
            NoText => 3,
            TextOutsideBubble => 4,
        }] += 1;
    }
    assert!(seen.iter().all(|&count| count > 100), "{seen:?}");
}

#[test]
fn the_output_can_be_any_crop_that_covers_the_area() {
    let area = full(SIZE, |x, y| in_rect(TEXT)(x, y) && (x + y) % 3 > 0);
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let original = noise(SIZE, format);
        let compose = |area: &MaskBitmap, output: &InpaintOutput| {
            let mut art = original.clone();
            let result = compose(&mut art, area, output);
            if result.is_err() {
                assert!(art == original, "el arte cambia con un error");
            }
            result.map(|()| art)
        };
        let exact = compose(&area, &inverted(&original, TEXT)).unwrap();
        for patch in [[0, 0, SIZE.0, SIZE.1], [25, 25, 65, 45], [0, 3, 45, 34]] {
            assert!(compose(&area, &inverted(&original, patch)).unwrap() == exact);
            let area = cropped(&area, SIZE, TEXT);
            assert!(compose(&area, &inverted(&original, patch)).unwrap() == exact);
        }

        // Falta una fila o una columna.
        let [x, y, width, height] = TEXT;
        for patch in [
            [x + 1, y, width, height],
            [x, y + 1, width, height],
            [x - 1, y, width, height],
            [x, y - 1, width, height],
            [x, y, width, height - 1],
            [x + 5, y + 5, 1, 1],
            [60, 50, 8, 8],
        ] {
            let output = inverted(&original, patch);
            assert_invalid(compose(&area, &output), MaskSizeMismatch);
        }

        // Fuera de la página, aunque cubra el área.
        let output = |x: u32, y: u32, size: Size, format: PixelFormat| InpaintOutput {
            origin: PixelPoint { x, y },
            pixels: noise(size, format),
        };
        for (x, y, size) in [
            (1, 0, SIZE),
            (0, 1, SIZE),
            (0, 0, (SIZE.0 + 1, SIZE.1)),
            (u32::MAX, 0, SIZE),
            (0, u32::MAX, SIZE),
        ] {
            let output = output(x, y, size, format);
            assert_invalid(compose(&area, &output), BoxOutsideImage);
        }

        // Otro formato.
        for other in [PixelFormat::Gray8, PixelFormat::Rgb8, PixelFormat::Rgba8] {
            if other != format {
                assert_invalid(compose(&area, &output(0, 0, SIZE, other)), WrongFormat);
            }
        }

        // Un área de otra página, o vacía.
        let other = full((SIZE.1, SIZE.0), |_, _| true);
        let all = inverted(&original, [0, 0, SIZE.0, SIZE.1]);
        assert_invalid(compose(&other, &all), MaskSizeMismatch);
        let empty = full(SIZE, |_, _| false);
        let one = inverted(&original, [3, 3, 1, 1]);
        assert!(compose(&empty, &one).unwrap() == original);
    }
    let mut art = noise(SIZE, PixelFormat::Rgba8);
    let output = inverted(&art, [0, 0, SIZE.0, SIZE.1]);
    let original = art.clone();
    assert_invalid(compose(&mut art, &area, &output), WrongFormat);
    assert!(art == original);
}

/// Medida del radio (§6.4). Las letras dibujadas se suavizan como en un escaneo: con 3
/// no queda nada visible de su borde y con 2 sí.
#[test]
fn the_reach_covers_the_soft_edge_of_the_letters() {
    let size = (110, 140);
    let text = |stroke: f32| Layer::text(size, (12.0, 12.0), 36.0, stroke);
    for (background, layers) in [
        (255, vec![(text(4.0), 0)]),
        (255, vec![(text(2.0), 0)]),
        (0, vec![(text(4.0), 255)]),
    ] {
        let sharp = layers.iter().fold(
            Canvas::new(size, &[background]),
            |canvas, (layer, level)| canvas.paint(layer, &[*level]),
        );
        let sharp = sharp.image();
        let levels = sharp.view();
        // Dos pasadas de 1-2-1 en cada eje.
        let weights = [1.0, 4.0, 6.0, 4.0, 1.0];
        let soft = Canvas::shaded(size, |x, y| {
            let sum: f32 = (0..25)
                .map(|i| {
                    let at = |base: usize, step: usize, limit: usize| {
                        (base + step).saturating_sub(2).min(limit - 1)
                    };
                    let (x, y) = (at(x, i % 5, size.0), at(y, i / 5, size.1));
                    weights[i % 5] * weights[i / 5] * f32::from(levels.data()[y * size.0 + x])
                })
                .sum();
            (sum / 256.0).round()
        });
        let mask = soft.found([2.0, 2.0, 106.0, 136.0]).mask;
        let image = soft.image();
        let left = |reach: Reach, tolerance: u8| {
            let cover = dilated(reach, |x, y| is_set(&mask, x, y), size);
            let pixels = image.view().data().iter().zip(cover);
            pixels
                .filter(|&(&level, cover)| !cover && level.abs_diff(background) > tolerance)
                .count()
        };
        let two = Reach { across: 2, down: 2 };
        assert!(left(two, 0) > 100);
        let chosen = Reach::of(at_300(size));
        assert_eq!(left(chosen, 8), 0);
    }
}

/// El área de un parche son los píxeles marcados, sin dilatar, menos lo que protege cada
/// zona, que es lo mismo que en la limpieza.
#[test]
fn a_patch_covers_what_was_marked_except_what_is_protected() {
    let page = at_300(SIZE);
    let marked = |x: usize, y: usize| in_rect([20, 15, 40, 40])(x, y) && !(x + y).is_multiple_of(3);
    let (effect, sign) = ([30, 20, 6, 10], [50.0, 40.0, 30.0, 30.0]);
    let mask = full(SIZE, in_rect(effect));
    let near = dilated(Reach::of(page), in_rect(effect), SIZE);
    let in_sign = in_rect([50, 40, 30, 30]);
    let zones = [ProtectedZone::Mask(&mask), ProtectedZone::Box(bbox(sign))];
    for (zones, is_clipped) in [(&zones[..], true), (&[], false)] {
        let full_mask = full(SIZE, marked);
        let crop_mask = cropped(&full_mask, SIZE, [10, 10, 60, 50]);
        for mask in [&full_mask, &crop_mask] {
            let found = patch_area(page, mask, zones).unwrap();
            assert_eq!(found.is_clipped, is_clipped);
            let area = found.area.unwrap();
            for (x, y) in (0..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| (x, y))) {
                let is_protected = is_clipped && (near[y * SIZE.0 + x] || in_sign(x, y));
                let expected = marked(x, y) && !is_protected;
                assert_eq!(is_set(&area, x, y), expected, "({x}, {y})");
            }
            let bits: Vec<_> = (0..SIZE.0 * SIZE.1)
                .map(|i| is_set(&area, i % SIZE.0, i / SIZE.0))
                .collect();
            let [left, top, width, height] = occupied(&bits, SIZE.0).unwrap();
            let origin = PixelPoint {
                x: left as u32,
                y: top as u32,
            };
            let tight = PixelRect::new(origin, pixels((width, height))).unwrap();
            assert_eq!(area.extent(), MaskExtent::Crop(tight));
        }
    }
}

/// El borde de unas letras protegidas también limita lo que se marca a su lado, sin tocarlas.
#[test]
fn a_patch_beside_protected_letters_respects_their_edge() {
    let page = at_300(SIZE);
    let effect = in_rect([30, 20, 6, 10]);
    let mask = full(SIZE, &effect);
    let near = dilated(Reach::of(page), effect, SIZE);
    for beside in [
        [36, 18, 12, 14],
        [18, 18, 12, 14],
        [28, 30, 12, 9],
        [28, 8, 12, 12],
    ] {
        let marked = in_rect(beside);
        let found = patch_area(page, &full(SIZE, &marked), &[ProtectedZone::Mask(&mask)]).unwrap();
        assert!(found.is_clipped);
        let area = found.area.unwrap();
        for (x, y) in (0..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| (x, y))) {
            let expected = marked(x, y) && !near[y * SIZE.0 + x];
            assert_eq!(is_set(&area, x, y), expected, "({x}, {y})");
        }
    }
}

#[test]
fn a_patch_without_pixels_says_why() {
    let page = at_300(SIZE);
    let nothing = full(SIZE, |_, _| false);
    let mark = full(SIZE, in_rect([20, 20, 5, 5]));
    let whole = ProtectedZone::Box(bbox([0.0, 0.0, 90.0, 90.0]));
    let none = |is_clipped| PatchArea {
        area: None,
        is_clipped,
    };
    assert_eq!(patch_area(page, &nothing, &[whole]).unwrap(), none(false));
    assert_eq!(patch_area(page, &mark, &[whole]).unwrap(), none(true));
    // Protege otra parte: no recorta nada.
    let far = ProtectedZone::Box(bbox([60.0, 60.0, 5.0, 5.0]));
    assert!(!patch_area(page, &mark, &[far]).unwrap().is_clipped);
    let other = full((10, 10), |_, _| true);
    assert_invalid(patch_area(page, &other, &[]), MaskSizeMismatch);
    let zone = [ProtectedZone::Mask(&other)];
    assert_invalid(patch_area(page, &mark, &zone), MaskSizeMismatch);
}

#[test]
fn restoring_returns_only_the_pixels_of_the_area() {
    let area = full(SIZE, |x, y| in_rect([5, 6, 30, 20])(x, y) && x % 2 == 0);
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let original = noise(SIZE, format);
        let changed = inverted(&original, [0, 0, SIZE.0, SIZE.1]).pixels;
        let mut art = changed.clone();
        restore(&mut art, &area, &original).unwrap();
        let channels = format.channels();
        for (i, &level) in art.view().data().iter().enumerate() {
            let (x, y) = (i / channels % SIZE.0, i / channels / SIZE.0);
            let source = if is_set(&area, x, y) {
                &original
            } else {
                &changed
            };
            assert_eq!(level, source.view().data()[i], "({x}, {y})");
        }
    }
    let mut art = noise(SIZE, PixelFormat::Gray8);
    let other = noise(SIZE, PixelFormat::Rgb8);
    assert_invalid(restore(&mut art, &area, &other), WrongFormat);
}

#[test]
fn a_crop_has_the_pixels_of_its_rectangle() {
    let rect = |x, y, width, height| {
        PixelRect::new(PixelPoint { x, y }, PixelSize::new(width, height).unwrap()).unwrap()
    };
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let image = noise(SIZE, format);
        let cut = crop(&image, rect(7, 9, 11, 5)).unwrap();
        assert_eq!((cut.size(), cut.format()), (pixels((11, 5)), format));
        let channels = format.channels();
        for (i, &level) in cut.view().data().iter().enumerate() {
            let (x, y) = (7 + i / channels % 11, 9 + i / channels / 11);
            let source = (y * SIZE.0 + x) * channels + i % channels;
            assert_eq!(level, image.view().data()[source]);
        }
        assert_eq!(crop(&image, rect(0, 0, SIZE.0 as u32 + 1, 1)), None);
    }
}

/// Si esta prueba falla, el área o la copia han cambiado: sube [`CLEAN_VERSION`] para que
/// el pipeline las recalcule y actualiza la huella.
#[test]
fn the_version_identifies_the_result() {
    let (text, bubble) = (text(), bubble());
    let effect = full(SIZE, |x, y| x + y > 78 && x + y < 82);
    let zones = [
        ProtectedZone::Mask(&effect),
        ProtectedZone::Box(bbox([21.5, 20.0, 2.0, 9.5])),
    ];
    let mut hasher = Sha256::new();
    for dpi in [72.0, 120.0, 150.0, 220.0, 300.0, 400.0, 600.0] {
        let page = page(SIZE, (dpi, dpi * 1.5));
        for zones in [&zones[..], &[]] {
            let (Whole(area) | Overlap(Some(area))) =
                authorized_area(page, &text, &bubble, zones).unwrap()
            else {
                panic!("hay área");
            };
            let mut art = noise(SIZE, PixelFormat::Rgb8);
            let output = inverted(&art, [0, 0, SIZE.0, SIZE.1]);
            compose(&mut art, &area, &output).unwrap();
            hasher.update(art.view().data());
        }
    }
    assert_eq!(
        (CLEAN_VERSION, format!("{:x}", hasher.finalize()).as_str()),
        (
            "1",
            "b1cf55443ce755ea714db0022559122d74bd6e27f6219bc5ca39412f00a2564f"
        )
    );
}
