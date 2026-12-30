//! Tipo de cada región con contornos y trazos dibujados (§6.4).
//!
//! Son muestras sintéticas: comprueban cada regla y no dicen qué exactitud tiene en páginas
//! reales, que mide S3.6.

use std::f32::consts::TAU;

use musubi_domain::asset::MaskExtent;
use musubi_domain::asset::MaskQuality::{self, Provisional, Usable};
use musubi_domain::geometry::{PixelPoint, PixelRect, PixelSize, Rect};
use musubi_domain::id::{PageId, RawUlid, RegionId};
use musubi_domain::image::{ImageView, MaskBitmap, PixelFormat};
use musubi_domain::region::RegionKind::{
    self, BackgroundText, DialogueBubble, Ignore, NarrationBox, SfxFloating, ThoughtBubble,
};
use musubi_domain::stages::vision::DetectionClass::{Bubble, TextBubble, TextFree};
use musubi_domain::stages::vision::{
    BubbleMask, ClassifyInput, DetectedText, DetectionClass, InvalidVisionInput, KindProposal,
    RegionClassifier, VisionError,
};
use sha2::{Digest, Sha256};

use super::bubble::{Shape, oval, rect, rectangle, tail};
use crate::detector::MAX_PAGE_SIDE;
use crate::{CLASSIFY_VERSION, HeuristicClassifier};

/// Una página B5 a 300 ppp: de su tamaño dependen los umbrales del trazo.
const PAGE: (u32, u32) = (1764, 2508);
/// Donde se dibujan los globos y los textos.
const CROP: [u32; 4] = [500, 600, 400, 300];
/// Caja de la región y de su globo, en la página.
const TEXT: [f32; 4] = [650.0, 700.0, 100.0, 100.0];
const BOX: [f32; 4] = [560.0, 640.0, 280.0, 220.0];
const CENTER: (f32, f32) = (200.0, 150.0);

/// Máscara de [`CROP`] con los puntos que cumplen `is_set`, en coordenadas del recorte.
fn mask(is_set: impl Fn(f32, f32) -> bool) -> MaskBitmap {
    let [x, y, width, height] = CROP;
    let size = PixelSize::new(width, height).unwrap();
    let crop = PixelRect::new(PixelPoint { x, y }, size).unwrap();
    let point = |index: u32| {
        let (x, y) = (index % width, index / width);
        is_set(x as f32 + 0.5, y as f32 + 0.5)
    };
    let bits = (0..width * height).map(point).collect();
    MaskBitmap::new(MaskExtent::Crop(crop), page(), bits).unwrap()
}

fn page() -> PixelSize {
    PixelSize::new(PAGE.0, PAGE.1).unwrap()
}

fn shaped(shape: &Shape) -> MaskBitmap {
    mask(|x, y| shape(x, y) <= 0.0)
}

fn balloon() -> Shape {
    oval(CENTER, (120.0, 90.0))
}

fn narration(turn: f32, round: f32) -> Shape {
    rectangle(CENTER, (110.0, 80.0), turn, round)
}

/// Óvalo con `count` bultos redondos o picos hacia fuera.
fn ruffled(count: f32, is_cloud: bool) -> Shape {
    Box::new(move |x, y| {
        let (u, v) = ((x - CENTER.0) / 105.0, (y - CENTER.1) / 85.0);
        let part = (v.atan2(u) / TAU * count).rem_euclid(1.0) * 2.0 - 1.0;
        let edge = if is_cloud {
            0.16 * (1.0 - part * part).sqrt()
        } else {
            0.3 * (1.0 - part.abs())
        };
        u.hypot(v) - 1.0 - edge
    })
}

/// Dos columnas de tres letras de lado `size`, con trazos de grosor `stroke` y giradas `turn`
/// radianes.
fn letters(size: f32, stroke: f32, turn: f32) -> MaskBitmap {
    columns(1.2, size, stroke, turn)
}

/// `half` es la mitad de la anchura, en letras.
fn columns(half: f32, size: f32, stroke: f32, turn: f32) -> MaskBitmap {
    let (sin, cos) = turn.sin_cos();
    mask(move |x, y| {
        let (dx, dy) = (x - CENTER.0, y - CENTER.1);
        let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
        if u.abs() >= size * half || v.abs() >= size * 1.8 {
            return false;
        }
        let (u, v) = (
            (u + size * half).rem_euclid(size * 1.2),
            (v + size * 1.8).rem_euclid(size * 1.2),
        );
        u < size && v < size && (u < stroke || v < stroke || v >= size - stroke)
    })
}

#[derive(Clone, Copy)]
struct Case<'a> {
    detected: Option<(DetectionClass, bool)>,
    has_box: bool,
    bubble: Option<(&'a MaskBitmap, MaskQuality)>,
    text: Option<&'a MaskBitmap>,
    region: [f32; 4],
    background: u8,
}

const BUBBLE: Option<(DetectionClass, bool)> = Some((TextBubble, false));
const FREE: Option<(DetectionClass, bool)> = Some((TextFree, false));

/// Texto que el detector vio en un globo, con su caja.
fn in_bubble(bubble: &MaskBitmap) -> Case<'_> {
    Case {
        detected: BUBBLE,
        has_box: true,
        bubble: Some((bubble, Usable)),
        text: None,
        region: TEXT,
        background: 255,
    }
}

/// Texto que el detector vio fuera de un globo.
fn free(text: &MaskBitmap) -> Case<'_> {
    Case {
        detected: FREE,
        has_box: false,
        bubble: None,
        text: Some(text),
        region: [500.0, 600.0, 400.0, 300.0],
        background: 255,
    }
}

impl Case<'_> {
    fn found(&self) -> KindProposal {
        let data = vec![self.background; (PAGE.0 * PAGE.1) as usize];
        let detected = self
            .detected
            .map(|(class, is_class_doubtful)| DetectedText {
                class,
                is_class_doubtful,
            });
        let found = HeuristicClassifier.classify(&ClassifyInput {
            region_bbox: rect(self.region),
            detected,
            container: self.has_box.then(|| rect(BOX)),
            text_mask: self.text,
            bubble_mask: self
                .bubble
                .map(|(mask, quality)| BubbleMask { mask, quality }),
            ..input(
                ImageView::new(page(), PixelFormat::Gray8, &data).unwrap(),
                rect(TEXT),
            )
        });
        let found = found.unwrap();
        assert_ne!(found.kind, Ignore);
        found
    }

    #[track_caller]
    fn check(&self, name: &str, kind: RegionKind, has_doubt: bool) -> f32 {
        let found = self.found();
        assert_eq!(
            (found.kind, found.has_cleaning_doubt),
            (kind, has_doubt),
            "{name}"
        );
        found.confidence.value()
    }
}

fn input(image: ImageView<'_>, region_bbox: Rect) -> ClassifyInput<'_> {
    ClassifyInput {
        page_id: PageId::from_raw(RawUlid::from_u128(1)),
        region_id: RegionId::from_raw(RawUlid::from_u128(2)),
        image,
        region_bbox,
        detected: None,
        container: None,
        text_mask: None,
        bubble_mask: None,
    }
}

#[test]
fn a_balloon_is_dialogue() {
    let tailed = {
        let tail = tail((170.0, 200.0), (120.0, 285.0), 40.0);
        shaped(&(Box::new(move |x, y| balloon()(x, y).min(tail(x, y))) as Shape))
    };
    let round = shaped(&balloon());
    let clear = in_bubble(&round).check("óvalo", DialogueBubble, false);
    in_bubble(&tailed).check("con rabillo", DialogueBubble, false);
    // Un recuadro con rabillo habla: es un globo.
    let boxed: Shape = {
        let tail = tail((170.0, 200.0), (120.0, 290.0), 50.0);
        Box::new(move |x, y| narration(0.0, 0.0)(x, y).min(tail(x, y)))
    };
    in_bubble(&shaped(&boxed)).check("recuadro con rabillo", DialogueBubble, false);
    // Un globo casi rectangular puede ser narración, y las dos se limpian.
    let soft: Shape = Box::new(|x, y| {
        let (u, v) = ((x - CENTER.0) / 120.0, (y - CENTER.1) / 90.0);
        (u.powi(4) + v.powi(4)).powf(0.25) - 1.0
    });
    let near = in_bubble(&shaped(&soft)).check("cuadrado suave", DialogueBubble, false);
    assert!(near < clear);
}

#[test]
fn a_cloud_is_a_thought_and_a_shout_is_dialogue() {
    let clear = in_bubble(&shaped(&balloon())).found().confidence.value();
    for count in [7.0, 9.0, 12.0] {
        let cloud = shaped(&ruffled(count, true));
        let confidence = in_bubble(&cloud).check("nube", ThoughtBubble, false);
        assert!(confidence < 0.5, "{confidence}");
        let shout = shaped(&ruffled(count, false));
        let confidence = in_bubble(&shout).check("grito", DialogueBubble, false);
        assert!(confidence < clear, "{confidence}");
    }
}

#[test]
fn a_rectangle_is_narration() {
    let straight = shaped(&narration(0.0, 0.0));
    in_bubble(&straight).check("recuadro", NarrationBox, false);
    let round = shaped(&narration(0.0, 18.0));
    in_bubble(&round).check("esquinas redondas", NarrationBox, false);
    let night = Case {
        background: 8,
        ..in_bubble(&straight)
    };
    night.check("recuadro negro", NarrationBox, false);
}

/// Un cartel también es un rectángulo con texto, aunque el detector lo tome por globo.
#[test]
fn a_rectangle_that_may_be_a_sign_is_doubtful() {
    for turn in [0.08, -0.08, 0.3] {
        let sign = shaped(&narration(turn, 0.0));
        let bubble = in_bubble(&sign);
        bubble.check("cartel inclinado", NarrationBox, true);
        let free = Case {
            detected: FREE,
            has_box: false,
            ..bubble
        };
        free.check("cartel inclinado y libre", BackgroundText, true);
    }
    let straight = shaped(&narration(0.0, 0.0));
    let gray = Case {
        background: 128,
        ..in_bubble(&straight)
    };
    gray.check("fondo gris", NarrationBox, true);
    let gray = Case {
        detected: FREE,
        ..gray
    };
    gray.check("fondo gris y libre", BackgroundText, true);
}

/// El peor error es limpiar arte: un tipo que se limpia solo va sin duda si el detector lo
/// vio en un globo, sin dudar, y lo confirma un contorno.
#[test]
fn only_a_confirmed_balloon_is_cleaned_without_doubt() {
    let shapes = [
        shaped(&balloon()),
        shaped(&narration(0.0, 0.0)),
        shaped(&ruffled(9.0, true)),
        shaped(&ruffled(9.0, false)),
        mask(|_, _| false),
    ];
    let text = letters(38.0, 4.0, 0.0);
    let classes = [TextBubble, TextFree, Bubble];
    let detections = classes
        .into_iter()
        .flat_map(|class| [(class, false), (class, true)]);
    let mut sure = 0;
    for detected in detections.map(Some).chain([None]) {
        for (index, shape) in shapes.iter().enumerate() {
            let bubbles = [None, Some((shape, Usable)), Some((shape, Provisional))];
            for (has_box, bubble) in [false, true]
                .into_iter()
                .flat_map(|b| bubbles.map(|m| (b, m)))
            {
                let case = Case {
                    detected,
                    has_box,
                    bubble,
                    text: Some(&text),
                    region: TEXT,
                    background: 255,
                };
                let found = case.found();
                let is_usable = matches!(bubble, Some((_, Usable)));
                let has_shape = bubble.is_some() && index < 4;
                let is_confirmed = has_shape
                    && match detected {
                        BUBBLE => has_box || is_usable,
                        Some((TextBubble | TextFree, _)) => false,
                        _ => has_box && is_usable,
                    };
                let is_sure = found.kind.is_cleanable() && !found.has_cleaning_doubt;
                assert_eq!(is_sure, is_confirmed, "{detected:?} {has_box} {index}");
                sure += usize::from(is_sure);
            }
        }
    }
    assert!(sure > 0);
}

#[test]
fn a_provisional_mask_is_less_evidence() {
    for shape in [balloon(), narration(0.0, 0.0)] {
        let shape = shaped(&shape);
        let usable = in_bubble(&shape);
        let provisional = Case {
            bubble: Some((&shape, Provisional)),
            ..usable
        };
        let absent = Case {
            bubble: None,
            ..usable
        };
        let confidence = [usable, provisional, absent].map(|case| case.found().confidence.value());
        assert!(confidence.is_sorted_by(|a, b| a > b), "{confidence:?}");
        assert!(absent.found().has_cleaning_doubt);
    }
}

#[test]
fn free_text_depends_on_its_strokes() {
    let large = letters(140.0, 24.0, 0.2);
    let sure = free(&large).check("onomatopeya", SfxFloating, false);
    let medium = letters(100.0, 9.0, 0.0);
    let less = free(&medium).check("letra grande", SfxFloating, true);
    // Letra muy grande con el grosor de un monólogo con contorno blanco.
    let thin = letters(140.0, 11.0, 0.2);
    free(&thin).check("letra grande y fina", SfxFloating, true);
    let small = letters(38.0, 4.0, 0.0);
    let least = free(&small).check("monólogo o letrero", NarrationBox, true);
    assert!(sure > less && less > least);
    let slanted = columns(0.6, 38.0, 4.0, 0.35);
    free(&slanted).check("letrero inclinado", BackgroundText, false);
    // Un bloque casi cuadrado no tiene una dirección clara.
    let block = letters(38.0, 4.0, 0.35);
    free(&block).check("bloque girado", NarrationBox, true);
    let dense = letters(24.0, 7.0, 0.0);
    let region = [671.0, 707.0, 58.0, 87.0];
    let dense = Case {
        region,
        ..free(&dense)
    };
    dense.check("rótulo grueso", BackgroundText, true);
    // Sin trazo que medir se protege el arte, con duda.
    let empty = mask(|_, _| false);
    free(&empty).check("sin tinta", SfxFloating, true);
    let absent = Case {
        text: None,
        ..free(&empty)
    };
    absent.check("sin máscara", SfxFloating, true);
}

#[test]
fn the_detector_can_contradict_itself() {
    let large = letters(140.0, 24.0, 0.2);
    for detected in [(TextFree, true), (TextBubble, false), (TextBubble, true)] {
        let case = Case {
            detected: Some(detected),
            ..free(&large)
        };
        case.check("onomatopeya dudosa", SfxFloating, true);
    }
    let small = letters(38.0, 4.0, 0.0);
    let lost = Case {
        detected: BUBBLE,
        ..free(&small)
    };
    lost.check("globo sin contorno", DialogueBubble, true);
    let unseen = Case { text: None, ..lost };
    unseen.check("globo sin nada", DialogueBubble, true);
}

#[test]
fn a_region_of_the_editor_uses_its_masks() {
    let round = shaped(&balloon());
    let case = Case {
        detected: None,
        ..in_bubble(&round)
    };
    case.check("en un globo", DialogueBubble, false);
    let boxless = Case {
        has_box: false,
        ..case
    };
    boxless.check("solo el contorno", DialogueBubble, true);
    let large = letters(140.0, 24.0, 0.2);
    let free = Case {
        detected: None,
        ..free(&large)
    };
    free.check("onomatopeya", SfxFloating, false);
}

/// Un globo muy grande se reduce antes de medirlo y da lo mismo.
#[test]
fn the_size_of_the_mask_does_not_matter() {
    let shapes = [
        balloon(),
        narration(0.0, 0.0),
        narration(0.3, 0.0),
        ruffled(9.0, true),
        ruffled(9.0, false),
    ];
    let page = PixelSize::new(1764, 2508).unwrap();
    for (index, shape) in shapes.iter().enumerate() {
        let small = shaped(shape);
        let bits = (0..1764 * 2508).map(|index| {
            let (x, y) = ((index % 1764) as f32 + 0.5, (index / 1764) as f32 + 0.5);
            shape(x / 4.0, y / 4.0) <= 0.0
        });
        let large = MaskBitmap::new(MaskExtent::FullPage, page, bits.collect()).unwrap();
        let expected = in_bubble(&small).found();
        assert_eq!(in_bubble(&large).found(), expected, "{index}");
    }
}

#[test]
fn hostile_masks_do_not_fail() {
    let patterns: [fn(f32, f32) -> bool; 6] = [
        |_, _| true,
        |x, y| x < 1.0 && y < 1.0,
        |x, y| (x as u32 + y as u32).is_multiple_of(2),
        |x, _| (x as u32).is_multiple_of(2),
        |x, y| (x as u32 * 7919 + y as u32 * 104_729).is_multiple_of(3),
        |x, y| (x - y).abs() < 0.5,
    ];
    for pattern in patterns {
        let noise = mask(pattern);
        for detected in [BUBBLE, FREE, None] {
            for region in [TEXT, [0.0, 0.0, 1e30, 1e30], [899.5, 899.5, 1e-6, 1e-6]] {
                let case = Case {
                    detected,
                    text: Some(&noise),
                    region,
                    ..in_bubble(&noise)
                };
                case.found();
                let case = Case {
                    bubble: None,
                    has_box: false,
                    ..case
                };
                case.found();
            }
        }
    }
    // Una página de un píxel.
    let dot = PixelSize::new(1, 1).unwrap();
    let image = ImageView::new(dot, PixelFormat::Rgb8, &[9; 3]).unwrap();
    let whole = MaskBitmap::new(MaskExtent::FullPage, dot, vec![true]).unwrap();
    let input = ClassifyInput {
        text_mask: Some(&whole),
        bubble_mask: Some(BubbleMask {
            mask: &whole,
            quality: Usable,
        }),
        ..input(image, rect([-5.0, -5.0, 9.0, 9.0]))
    };
    assert!(
        HeuristicClassifier
            .classify(&input)
            .unwrap()
            .has_cleaning_doubt
    );
}

/// Con una caja demasiado grande no se mide el trazo ni el fondo: queda la duda.
#[test]
fn a_box_that_is_too_large_is_doubtful() {
    let page = PixelSize::new(4001, 4000).unwrap();
    let data = vec![255; 4001 * 4000];
    let image = ImageView::new(page, PixelFormat::Gray8, &data).unwrap();
    let ink = MaskBitmap::new(MaskExtent::FullPage, page, vec![true; 4001 * 4000]).unwrap();
    let has_doubt = |width: f32, class: DetectionClass| {
        let is_free = class == TextFree;
        let input = ClassifyInput {
            text_mask: Some(&ink),
            bubble_mask: (!is_free).then_some(BubbleMask {
                mask: &ink,
                quality: Usable,
            }),
            detected: Some(DetectedText {
                class,
                is_class_doubtful: false,
            }),
            ..input(image, rect([0.0, 0.0, width, 4000.0]))
        };
        let found = HeuristicClassifier.classify(&input).unwrap();
        found.has_cleaning_doubt
    };
    for class in [TextFree, TextBubble] {
        assert!(has_doubt(4001.0, class));
        assert!(!has_doubt(400.0, class));
    }
}

#[test]
fn wrong_inputs_are_errors() {
    let page = PixelSize::new(20, 20).unwrap();
    let data = [255; 20 * 20 * 4];
    let error = |input: &ClassifyInput<'_>| match HeuristicClassifier.classify(input) {
        Err(VisionError::InvalidInput(cause)) => cause,
        other => panic!("{other:?}"),
    };
    let (inside, outside) = (rect([2.0, 2.0, 5.0, 5.0]), rect([20.0, 0.0, 5.0, 5.0]));
    let alpha = ImageView::new(page, PixelFormat::Rgba8, &data).unwrap();
    let cause = error(&input(alpha, inside));
    assert_eq!(cause, InvalidVisionInput::UnsupportedPixelFormat);
    let gray = ImageView::new(page, PixelFormat::Gray8, &data[..400]).unwrap();
    let cause = error(&input(gray, outside));
    assert_eq!(cause, InvalidVisionInput::BoxOutsideImage);
    let far = ClassifyInput {
        container: Some(outside),
        ..input(gray, inside)
    };
    assert_eq!(error(&far), InvalidVisionInput::BoxOutsideImage);
    for (width, height) in [(MAX_PAGE_SIDE + 1, 1), (1, MAX_PAGE_SIDE + 1)] {
        let long = PixelSize::new(width, height).unwrap();
        let data = vec![255; long.width() as usize * long.height() as usize];
        let long = ImageView::new(long, PixelFormat::Gray8, &data).unwrap();
        let cause = error(&input(long, rect([0.0, 0.0, 1.0, 1.0])));
        assert_eq!(cause, InvalidVisionInput::ImageTooLarge);
    }

    let other = PixelSize::new(30, 20).unwrap();
    let mask = MaskBitmap::new(MaskExtent::FullPage, other, vec![true; 600]).unwrap();
    let text = ClassifyInput {
        text_mask: Some(&mask),
        ..input(gray, inside)
    };
    assert_eq!(error(&text), InvalidVisionInput::MaskSizeMismatch);
    let bubble = ClassifyInput {
        bubble_mask: Some(BubbleMask {
            mask: &mask,
            quality: Usable,
        }),
        ..input(gray, inside)
    };
    assert_eq!(error(&bubble), InvalidVisionInput::MaskSizeMismatch);
}

/// Si esta prueba falla, el tipo, la confianza o la duda de alguna región han cambiado: sube
/// [`CLASSIFY_VERSION`] para que el pipeline la recalcule y actualiza la huella.
#[test]
fn the_version_identifies_the_result() {
    let shapes = [
        shaped(&balloon()),
        shaped(&narration(0.0, 0.0)),
        shaped(&narration(0.1, 0.0)),
        shaped(&ruffled(8.0, true)),
        shaped(&ruffled(8.0, false)),
    ];
    let texts = [
        letters(38.0, 4.0, 0.0),
        letters(24.0, 7.0, 0.0),
        columns(0.6, 38.0, 4.0, 0.35),
        letters(100.0, 9.0, 0.0),
        letters(140.0, 24.0, 0.2),
    ];
    let mut hasher = Sha256::new();
    let mut kinds = Vec::new();
    let mut record = |case: Case<'_>| {
        let found = case.found();
        hasher.update(found.kind.wire_name());
        hasher.update(found.confidence.value().to_le_bytes());
        hasher.update([u8::from(found.has_cleaning_doubt)]);
        kinds.push(found.kind);
    };
    for detected in [BUBBLE, FREE, Some((TextBubble, true)), None] {
        for shape in &shapes {
            for (quality, background) in [(Usable, 255), (Provisional, 255), (Usable, 128)] {
                record(Case {
                    detected,
                    bubble: Some((shape, quality)),
                    background,
                    ..in_bubble(shape)
                });
            }
        }
        for text in &texts {
            record(Case {
                detected,
                region: [671.0, 707.0, 58.0, 87.0],
                ..free(text)
            });
            record(Case {
                detected,
                ..free(text)
            });
        }
    }
    let all = RegionKind::ALL.into_iter().filter(|&kind| kind != Ignore);
    assert!(all.into_iter().all(|kind| kinds.contains(&kind)));
    assert_eq!(
        (
            CLASSIFY_VERSION,
            format!("{:x}", hasher.finalize()).as_str()
        ),
        (
            "1",
            "0c415c2e8a5005ade3ea2df8f5afc8a7c8365d05c1e39eb64506ce4443c2ffb4"
        )
    );
}
