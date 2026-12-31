//! Lector de inglés: líneas, descodificación y lectura con los modelos reales. Los textos se
//! dibujan aquí con trazos propios ([`super::strokes`]).

use std::fs;
use std::path::Path;
use std::sync::LazyLock;
use std::thread;

use musubi_domain::geometry::{PixelSize, Rect};
use musubi_domain::image::{ImageView, OwnedImage, PixelFormat};
use musubi_domain::language::SourceLanguage;
use musubi_domain::stages::vision::{
    InvalidVisionInput, OcrEngine, OcrInput, OcrOutput, VisionError,
};

use super::detector::color_page;
use super::lazy::{captured, ids};
use super::strokes::{Page, known_lines};
use super::{LINE_DETECTOR, RECOGNIZER, THREADS, installed};
use crate::english::lines::{Found, MAX_INPUT_SIDE, MAX_LINES, find, input_size};
use crate::english::picture::{Picture, Tilt};
use crate::english::text::{Alphabet, LineReading, Reading, join};
use crate::english::{MAX_LINE_WIDTH, MAX_SIDE, crop, line_width};
use crate::known::{REFERENCE, gray_image};
use crate::paddle_ocr::{
    self, CHARACTERS, CHARACTERS_ID, LINE_HEIGHT, MIN_LINE_WIDTH, detector_planes, open_characters,
    parse_characters, recognizer_planes,
};
use crate::raster::area::Area;
use crate::{InferenceConfig, LoadError, ModelError, PaddleOcr, PaddleOcrFiles, Provider};

fn installed_files() -> PaddleOcrFiles {
    PaddleOcrFiles {
        line_detector: installed(paddle_ocr::LINE_DETECTOR.id),
        recognizer: installed(paddle_ocr::RECOGNIZER.id),
        characters: installed(CHARACTERS_ID),
    }
}

fn reader(files: PaddleOcrFiles) -> PaddleOcr {
    let config = InferenceConfig {
        library: installed("onnxruntime.dll"),
        threads: THREADS,
        provider: Provider::Cpu,
    };
    PaddleOcr::new(config, files)
}

static READER: LazyLock<PaddleOcr> = LazyLock::new(|| reader(installed_files()));

fn recognize(
    reader: &PaddleOcr,
    image: ImageView<'_>,
    bbox: Rect,
    language: SourceLanguage,
) -> Result<OcrOutput, VisionError> {
    let (page_id, region_id) = ids();
    reader.recognize(&OcrInput {
        page_id,
        region_id,
        image,
        bbox,
        polygon: None,
        language,
    })
}

fn rect([x, y, width, height]: [f32; 4]) -> Rect {
    Rect::new(x, y, width, height).unwrap()
}

/// Texto y confianza de una caja.
fn read(image: &OwnedImage, bbox: [f32; 4]) -> (String, f32) {
    let output = recognize(&READER, image.view(), rect(bbox), SourceLanguage::English).unwrap();
    assert_eq!(output.raw_text, None);
    let text = output.text.as_str().to_owned();
    assert!(!text.contains(['\n', '\r', '\t']) && !text.contains("  "));
    assert_eq!(text.trim(), text);
    (text, output.confidence.unwrap().value())
}

// --- Lista de caracteres ---

#[test]
fn the_character_list_is_read_from_the_configuration() {
    let config = "PostProcess:\n  character_dict:\n  - '!'\n  - $\n  - ''''\n  - 世\n  - ''\n";
    assert_eq!(parse_characters(config), None, "un elemento vacío");
    let config = "a: 1\n  character_dict:\n  - '!'\n  - $\n  - ''''\n  - 世\n  - \"\n";
    let expected = vec!['!', '$', '\'', '世', '"'];
    assert_eq!(parse_characters(config), Some(expected));
    for broken in [
        "sin lista",
        "  character_dict:\n  - AB\n",
        "  character_dict:\n  - A\nOtra: 1\n",
    ] {
        assert_eq!(parse_characters(broken), None, "{broken}");
    }
}

#[test]
fn the_installed_list_fills_the_classes_of_the_model() {
    let characters = open_characters(&installed(CHARACTERS_ID)).unwrap();
    assert_eq!(characters.len(), CHARACTERS);
    assert_eq!((characters[0], characters[CHARACTERS - 1]), ('!', '🛅'));
    let mut sorted = characters.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), CHARACTERS);
    // Lo que se escribe en inglés está en la lista, menos el espacio, que es otra clase.
    let wanted = ('!'..='~').chain("ÀÉéñ‘’“”–—…♪♥".chars());
    for character in wanted {
        assert!(characters.contains(&character), "{character}");
    }
}

// --- Descodificación ---

/// Clases: blanco, A, B, C, 世 y espacio.
fn alphabet() -> Alphabet {
    Alphabet::new(&['A', 'B', 'C', '世'])
}

const BLANK: usize = 0;
const A: usize = 1;
const B: usize = 2;
const WORLD: usize = 4;
const SPACE: usize = 5;

/// Un paso por elemento, con esas probabilidades y las demás a 0.
fn steps(steps: &[&[(usize, f32)]]) -> Vec<f32> {
    let step = |likely: &&[(usize, f32)]| {
        let mut values = [0.0; 6];
        likely
            .iter()
            .for_each(|&(class, value)| values[class] = value);
        values
    };
    steps.iter().flat_map(step).collect()
}

fn decoded(likely: &[&[(usize, f32)]]) -> Reading {
    alphabet().decode(&steps(likely)).unwrap()
}

#[test]
fn repeated_steps_are_one_character_unless_a_blank_splits_them() {
    let reading = decoded(&[
        &[(BLANK, 0.9)],
        &[(A, 0.8)],
        &[(A, 0.9)],
        &[(BLANK, 0.9)],
        &[(A, 0.7)],
        &[(B, 0.6)],
        &[(BLANK, 0.9)],
    ]);
    assert_eq!(reading.text, "AAB");
    // Cada carácter cuenta con la probabilidad del paso en el que aparece.
    assert_eq!(reading.probabilities, [0.8, 0.7, 0.6]);
    assert!((reading.confidence() - (0.8_f64 * 0.7 * 0.6).cbrt()).abs() < 1e-6);
}

#[test]
fn spaces_only_separate_characters() {
    let space: &[_] = &[(SPACE, 0.9)];
    let blank: &[_] = &[(BLANK, 0.9)];
    let a: &[_] = &[(A, 0.9)];
    let reading = decoded(&[space, a, space, blank, space, a, space, blank]);
    assert_eq!(reading.text, "A A");
    // Los espacios no cuentan en la confianza.
    assert_eq!(reading.probabilities, [0.9, 0.9]);
    // Uno que no gana también separa, si no es insignificante.
    let doubtful: &[_] = &[(BLANK, 0.8), (SPACE, 0.15)];
    assert_eq!(decoded(&[a, doubtful, a]).text, "A A");
    let unlikely: &[_] = &[(BLANK, 0.9), (SPACE, 0.05)];
    assert_eq!(decoded(&[a, unlikely, a]).text, "AA");
}

/// Una letra de otra escritura no se escribe, pero baja la confianza, se lea en su lugar una
/// letra latina o nada.
#[test]
fn a_character_that_is_not_english_lowers_the_confidence() {
    let as_letter = decoded(&[&[(WORLD, 0.9), (A, 0.05)], &[(B, 0.9)]]);
    assert_eq!(as_letter.text, "AB");
    assert_eq!(as_letter.probabilities, [0.05, 0.9]);
    let as_nothing = decoded(&[
        &[(WORLD, 0.9), (BLANK, 0.02)],
        &[(WORLD, 0.8), (BLANK, 0.1)],
        &[(B, 0.9)],
    ]);
    assert_eq!(as_nothing.text, "B");
    assert_eq!(as_nothing.probabilities, [0.02, 0.9]);
}

#[test]
fn only_english_characters_are_written() {
    let characters: Vec<char> = "Aé'’“—…♪♥!~世あア한Ωж！×￥".chars().collect();
    let classes = characters.len() + 2;
    let alphabet = Alphabet::new(&characters);
    let text: String = (0..characters.len())
        .map(|index| {
            let mut step = vec![0.0; classes];
            step[index + 1] = 1.0;
            alphabet.decode(&step).unwrap().text
        })
        .collect();
    assert_eq!(text, "Aé'’“—…♪♥!~");
}

#[test]
fn values_that_are_not_probabilities_are_an_error() {
    for value in [f32::NAN, f32::INFINITY, -0.1, 1.5] {
        let values = steps(&[&[(A, 0.9)], &[(BLANK, 0.9), (WORLD, value)]]);
        assert_eq!(alphabet().decode(&values), None, "{value}");
    }
    // El redondeo del modelo pasa un poco de 1.
    assert_eq!(decoded(&[&[(A, 1.0005)]]).text, "A");
}

// --- Unión de las lecturas ---

fn reading(text: &str, probability: f32) -> Reading {
    Reading {
        text: text.into(),
        probabilities: vec![probability; text.chars().filter(|&x| x != ' ').count()],
    }
}

/// Línea de 40 píxeles de alto con la puntuación normal del detector.
fn line(text: &str, probability: f32) -> LineReading {
    LineReading {
        reading: reading(text, probability),
        score: 0.95,
        height: 40.0,
    }
}

fn joined(lines: Vec<LineReading>) -> String {
    join(&lines).0
}

#[test]
fn a_wider_reading_only_adds_marks() {
    let chosen = |text: &str, wider: &str| reading(text, 0.9).or_wider(reading(wider, 0.8)).text;
    assert_eq!(chosen("WAIT.", "WAIT..."), "WAIT...");
    assert_eq!(chosen("SOME", "SOME-"), "SOME-");
    assert_eq!(chosen("NEVER", "\"NEVER"), "\"NEVER");
    // El borde del globo o una letra vecina, o menos de lo que ya había.
    assert_eq!(chosen("LYING!", "LYING! 1"), "LYING!");
    assert_eq!(chosen("LYING!", "LYlNG!!"), "LYING!");
    assert_eq!(chosen("WAIT...", "WAIT."), "WAIT...");
    // Cambia un signo ya leído en vez de añadir otro.
    assert_eq!(chosen("WAIT!", "WAIT..."), "WAIT!");
    assert_eq!(chosen("\"NO", "NO..."), "\"NO");
    assert_eq!(chosen("...", "-----"), "...");
    // Si leen lo mismo vale la de la caja, con su confianza.
    let same = reading("WAIT", 0.9).or_wider(reading("WAIT", 0.8));
    assert_eq!(same, reading("WAIT", 0.9));
}

#[test]
fn lines_are_joined_with_one_space() {
    let (text, confidence) = join(&[line("HE IS", 0.9), line("", 0.9), line("HERE!", 0.8)]);
    assert_eq!(text, "HE IS HERE!");
    let expected = (0.9_f64.powi(4) * 0.8_f64.powi(5)).powf(1.0 / 9.0);
    assert!((confidence - expected).abs() < 1e-6);
    // El guion se conserva: no se sabe si parte una palabra.
    let hyphen = vec![line("SOME-", 0.9), line("THING", 0.9)];
    assert_eq!(joined(hyphen), "SOME- THING");
    assert_eq!(join(&[]), (String::new(), 0.0));
}

#[test]
fn strokes_read_as_text_are_left_out() {
    let sure = || line("LYING!", 0.99);
    for stray in [
        "1",
        "#",
        "tttttttttt",
        "+ + +",
        "0OOOO",
        "++·6'A/.)+",
        "ABCABCABCABC",
    ] {
        assert_eq!(joined(vec![sure(), line(stray, 0.3)]), "LYING!", "{stray}");
    }
    // Dudosa pero variada: puede ser texto, y se nota en la confianza.
    let (text, confidence) = join(&[sure(), line("YOU KNOW", 0.3)]);
    assert_eq!(text, "LYING! YOU KNOW");
    assert!(confidence < 0.6);
    // Una letra mucho más pequeña que las demás es el borde del globo.
    for border in ["E", "100000"] {
        assert_eq!(joined(vec![sure(), small(border)]), "LYING!");
    }
    assert_eq!(joined(vec![sure(), small("1892")]), "LYING! 1892");
}

fn small(text: &str) -> LineReading {
    LineReading {
        height: 24.0,
        ..line(text, 0.99)
    }
}

/// Podía ser texto, así que una onomatopeya queda por debajo del umbral de revisión.
#[test]
fn what_is_left_out_lowers_the_confidence() {
    let sure = || line("BOOM", 0.99);
    assert!(join(&[sure()]).1 > 0.98);
    let other_script = LineReading {
        reading: Reading {
            text: String::new(),
            probabilities: vec![0.02, 0.1],
        },
        ..line("", 0.0)
    };
    for lost in [line("NO", 0.35), small("E"), other_script] {
        let (text, confidence) = join(&[sure(), lost]);
        assert_eq!(text, "BOOM");
        assert!(confidence < 0.8, "{confidence}");
    }
}

/// Lo descartado con probabilidad 1 no cuenta mucho más que con 0,99.
#[test]
fn what_is_left_out_has_a_limited_weight() {
    let long = || line("WHERE WERE YOU LAST NIGHT", 0.99);
    let with = |probability| {
        let border = LineReading {
            height: 24.0,
            ..line("E", probability)
        };
        join(&[long(), border]).1
    };
    assert!((with(1.0) - with(0.99)).abs() < 0.01);
}

/// Si la única línea segura no tiene texto, el que haya se escribe aunque sea dudoso.
#[test]
fn a_line_without_text_does_not_leave_out_the_others() {
    let blank = || LineReading {
        reading: Reading {
            text: String::new(),
            probabilities: vec![0.45],
        },
        score: 0.95,
        height: 100.0,
    };
    let (text, confidence) = join(&[blank(), line("NO", 0.35)]);
    assert_eq!(text, "NO");
    assert!(confidence < 0.5, "{confidence}");
    assert_eq!(joined(vec![blank(), line("I", 0.99)]), "I");
}

/// La certeza cuenta también la puntuación del detector.
#[test]
fn the_detector_score_makes_a_line_doubtful() {
    let scored = |score| LineReading {
        score,
        ..line("NO", 0.6)
    };
    assert_eq!(joined(vec![line("LYING!", 0.99), scored(0.5)]), "LYING!");
    assert_eq!(
        joined(vec![line("LYING!", 0.99), scored(0.95)]),
        "LYING! NO"
    );
}

/// Un rótulo grande no hace pequeñas las letras normales.
#[test]
fn the_usual_height_is_the_median_of_the_sure_lines() {
    let tall = |text: &str, probability| LineReading {
        height: 90.0,
        ..line(text, probability)
    };
    let i = || line("I", 0.99);
    let sure = || line("LYING!", 0.99);
    assert_eq!(
        joined(vec![i(), sure(), tall("BOOM", 0.99)]),
        "I LYING! BOOM"
    );
    let doubtful = || tall("WHAT NOW", 0.3);
    assert_eq!(
        joined(vec![i(), sure(), doubtful(), doubtful()]),
        "I LYING! WHAT NOW WHAT NOW"
    );
}

#[test]
fn a_reading_does_not_show_its_text() {
    let shown = format!("{:?}", reading("GHOST", 0.5));
    assert!(!shown.contains("GHOST") && shown.contains('5'), "{shown}");
}

#[test]
fn short_texts_are_kept() {
    let sure = || line("DO YOU SEE", 0.99);
    for short in ["I", "A?", "1", "..."] {
        assert_eq!(joined(vec![line(short, 0.3)]), short, "sola y dudosa");
        let expected = format!("DO YOU SEE {short}");
        assert_eq!(joined(vec![sure(), line(short, 0.9)]), expected);
    }
    // Una fila de puntos es baja de por sí.
    let dots = LineReading {
        height: 14.0,
        ..line("...", 0.9)
    };
    assert_eq!(joined(vec![sure(), dots]), "DO YOU SEE ...");
}

// --- Líneas ---

const MAP: (usize, usize) = (320, 192);
/// Recorte cuyo mapa, con su marco, está a escala 1.
const SIZE: (usize, usize) = (288, 160);

/// Mapa con los rectángulos `[izquierda, arriba, derecha, abajo]` a esa probabilidad.
fn map(boxes: &[([usize; 4], f32)]) -> Vec<f32> {
    let mut map = vec![0.0; MAP.0 * MAP.1];
    for &([left, top, right, bottom], value) in boxes {
        for y in top..bottom {
            map[y * MAP.0 + left..y * MAP.0 + right].fill(value);
        }
    }
    map
}

/// Bordes izquierdo y superior de cada línea.
fn corners(found: &Found) -> Vec<(usize, usize)> {
    let corner = |area: Area| (area.left, area.top);
    found.lines.iter().map(|line| corner(line.area)).collect()
}

#[test]
fn pieces_of_a_line_are_joined_and_lines_go_down() {
    let found = find(
        &map(&[
            ([180, 124, 260, 134], 0.7),
            ([60, 60, 200, 70], 0.9),
            // Algo más arriba que el trozo de su izquierda.
            ([60, 126, 160, 136], 0.9),
        ]),
        MAP,
        SIZE,
    );
    assert_eq!(found.lines.len(), 2);
    let [first, second] = &found.lines[..] else {
        panic!("{found:?}");
    };
    assert!(first.area.bottom < second.area.top);
    // Un rectángulo de 140 × 10 crece 1400 · 1,4 / 300 = 6,5 por lado; el marco mide 16.
    let expected = Area {
        left: 37,
        top: 37,
        right: 191,
        bottom: 61,
    };
    assert_eq!(first.area, expected);
    assert_eq!((first.height, second.height), (10.0, 10.0));
    assert!(second.area.left < 44 && second.area.right > 244);
    assert!((second.score - 0.9).abs() < 1e-6);
    assert_eq!(found.tilt, None);
}

/// El mapa está al doble de ancho y a la mitad de alto que el recorte con su marco.
#[test]
fn lines_are_placed_on_a_resized_crop() {
    let found = find(&map(&[([60, 60, 200, 70], 0.9)]), MAP, (608, 64));
    let expected = Area {
        left: 90,
        top: 10,
        right: 398,
        bottom: 23,
    };
    assert_eq!(found.lines.len(), 1);
    assert_eq!(
        (found.lines[0].area, found.lines[0].height),
        (expected, 5.0)
    );
}

#[test]
fn faint_or_tiny_pieces_are_not_lines() {
    let found = find(
        &map(&[
            ([60, 40, 200, 50], 0.15),
            ([60, 80, 200, 90], 0.35),
            ([60, 120, 63, 123], 0.9),
        ]),
        MAP,
        SIZE,
    );
    assert_eq!(found, Found::default());
}

/// Franja de 180 × 8 con esa inclinación.
fn tilted_map(sine: f64) -> Vec<f32> {
    bands(&[((160.0, 96.0), 90.0, sine)])
}

/// Franjas de 8 de alto: centro, mitad del largo e inclinación.
fn bands(bands: &[((f64, f64), f64, f64)]) -> Vec<f32> {
    let inside = |index: usize| {
        bands.iter().any(|&(center, half, sine)| {
            let cosine = (1.0 - sine * sine).sqrt();
            let x = (index % MAP.0) as f64 - center.0;
            let y = (index / MAP.0) as f64 - center.1;
            let (along, across) = (x * cosine + y * sine, y * cosine - x * sine);
            along.abs() <= half && across.abs() <= 4.0
        })
    };
    (0..MAP.0 * MAP.1)
        .map(|index| if inside(index) { 0.9 } else { 0.0 })
        .collect()
}

#[test]
fn the_tilt_is_measured_between_its_limits() {
    let tilt = |sine| find(&tilted_map(sine), MAP, SIZE).tilt;
    for sine in [-0.4, -0.1, 0.05, 0.2] {
        let found = tilt(sine).unwrap();
        assert!((found.sin - sine).abs() < 0.01, "{sine}: {found:?}");
        assert!((found.cos * found.cos + found.sin * found.sin - 1.0).abs() < 1e-9);
    }
    for sine in [0.0, 0.01, 0.6, 0.98, -0.98, 1.0] {
        assert_eq!(tilt(sine), None, "{sine}");
    }
    // Manda la línea larga, no los dos trozos cortos inclinados.
    let mixed = bands(&[
        ((160.0, 40.0), 120.0, 0.0),
        ((80.0, 100.0), 20.0, 0.2),
        ((80.0, 150.0), 20.0, 0.2),
    ]);
    assert_eq!(find(&mixed, MAP, SIZE).tilt, None);
    // Un trozo casi cuadrado no dice nada.
    let square = map(&[([100, 80, 130, 100], 0.9)]);
    assert_eq!(find(&square, MAP, SIZE).tilt, None);
}

#[test]
fn a_map_full_of_dots_gives_a_bounded_number_of_lines() {
    let (width, height) = (MAX_INPUT_SIDE, MAX_INPUT_SIDE);
    // Fuera del marco, que el detector nunca marca.
    let is_ink = |at: usize| (30..1600).contains(&at) && at % 6 < 4;
    let map: Vec<f32> = (0..width * height)
        .map(|index| is_ink(index % width) && is_ink(index / width))
        .map(|ink| if ink { 0.9 } else { 0.0 })
        .collect();
    let found = find(&map, (width, height), (MAX_SIDE, MAX_SIDE));
    // Hay 262 puntos iguales por fila y solo se miran 256: los de la primera.
    assert_eq!(found.lines.len(), 1);

    // Cien líneas, las pares más largas: quedan las de más superficie, en su orden.
    let mut map = vec![0.0; 320 * 1632];
    for line in 0..100 {
        for y in 0..5 {
            let start = (line * 16 + y + 20) * 320 + 40;
            map[start..start + 100 + (line + 1) % 2 * 100].fill(0.9);
        }
    }
    let found = find(&map, (320, 1632), (288, 1600));
    assert_eq!(found.lines.len(), MAX_LINES);
    assert!(corners(&found).is_sorted_by_key(|corner| corner.1));
    let long = found.lines.iter().filter(|line| line.area.width() > 180);
    assert_eq!(long.count(), 50);
}

// --- Tamaños e imagen ---

#[test]
fn inputs_stay_within_their_limits() {
    for size in [
        (33, 33),
        (33, 1632),
        (1632, 33),
        (1632, 1632),
        (2300, 2200),
        (100, 60),
        (333, 217),
    ] {
        let (width, height) = input_size(size.0, size.1);
        for side in [width, height] {
            assert!(side.is_multiple_of(32) && (32..=MAX_INPUT_SIDE).contains(&side));
        }
    }
    assert_eq!(input_size(320, 192), (320, 192));
    assert_eq!(input_size(48, 48), (96, 96));

    assert_eq!(line_width(200, 48), 200);
    assert_eq!(line_width(100, 24), 200);
    assert_eq!(line_width(1, 1600), 16);
    assert_eq!(line_width(1600, 1), MAX_LINE_WIDTH);
}

#[test]
fn a_short_line_is_padded_and_uses_bgr() {
    let rgb = [255, 0, 127].repeat(20 * LINE_HEIGHT);
    let (planes, width) = recognizer_planes(&rgb, 20);
    assert_eq!(width, MIN_LINE_WIDTH);
    assert_eq!(planes.len(), 3 * MIN_LINE_WIDTH * LINE_HEIGHT);
    let plane = MIN_LINE_WIDTH * LINE_HEIGHT;
    for (channel, expected) in [(0, 127.0 / 127.5 - 1.0), (1, -1.0), (2, 1.0)] {
        let row = &planes[channel * plane + MIN_LINE_WIDTH..][..MIN_LINE_WIDTH];
        assert!((row[0] - expected).abs() < 1e-6 && (row[19] - expected).abs() < 1e-6);
        assert!(row[20..].iter().all(|&value| value == 0.0));
    }
}

/// Un píxel naranja: los canales van en orden BGR, con la media y la desviación del plano.
#[test]
fn the_line_detector_normalizes_each_plane() {
    let planes = detector_planes(&[255, 128, 0]);
    for (value, expected) in planes.iter().zip([-2.117_904, 0.205_182, 2.64]) {
        assert!((value - expected).abs() < 1e-5, "{planes:?}");
    }
    assert_eq!(planes.len(), 3);
}

#[test]
fn a_flat_part_has_nothing_drawn() {
    let flat = |levels: &[u8]| {
        let data = levels.iter().flat_map(|&level| [200, level, 200]).collect();
        let (width, height) = (levels.len(), 1);
        Picture {
            width,
            height,
            data,
        }
        .is_flat()
    };
    assert!(flat(&[]) && flat(&[255, 215, 230]));
    assert!(!flat(&[255, 214, 230]));
}

fn picture(page: Page) -> Picture {
    let image = page.gray();
    let whole = rect([
        0.0,
        0.0,
        image.size().width() as f32,
        image.size().height() as f32,
    ]);
    let area = crop(whole, image.size()).unwrap();
    Picture::cut(&image.view(), area, MAX_SIDE)
}

#[test]
fn a_large_crop_is_reduced() {
    let long = picture(Page::new(8000, 2));
    assert_eq!((long.width, long.height), (MAX_SIDE, 1));
    assert_eq!(long.data.len(), 3 * MAX_SIDE);
    let large = picture(Page::new(1000, 2000));
    assert_eq!((large.width, large.height), (800, MAX_SIDE));
    let exact = picture(Page::new(MAX_SIDE, 5));
    assert_eq!((exact.width, exact.height), (MAX_SIDE, 5));
}

#[test]
fn the_paper_is_the_usual_color_of_the_border() {
    let mut page = Page::new(60, 40);
    page.segment((0.0, 0.0), (20.0, 0.0), 6.0);
    page.segment((30.0, 0.0), (30.0, 40.0), 8.0);
    assert_eq!(picture(page).background(), [255; 3]);
    let mut dark = Page::new(60, 40);
    dark.segment((0.0, 20.0), (60.0, 20.0), 90.0);
    assert_eq!(picture(dark).background(), [0; 3]);
}

/// Un marco de otro color sería un borde que el modelo podría tomar por texto.
#[test]
fn what_is_added_has_the_color_of_the_paper() {
    let color = [10, 20, 30];
    let dark = Picture {
        width: 40,
        height: 20,
        data: color.repeat(40 * 20),
    };
    let tilt = Tilt {
        cos: 0.96_f64.sqrt(),
        sin: 0.2,
    };
    for added in [dark.framed(5, color), dark.straightened(tilt, color)] {
        assert!(added.width > dark.width && added.height > dark.height);
        assert!(added.data.chunks(3).all(|pixel| pixel == color));
    }
}

/// Un trazo inclinado queda horizontal y conserva su longitud.
#[test]
fn straightening_undoes_the_tilt() {
    let (sin, cos) = (0.2, 0.96_f64.sqrt());
    for sin in [sin, -sin] {
        let mut page = Page::new(200, 160);
        let (dx, dy) = (60.0 * cos, 60.0 * sin);
        page.segment((100.0 - dx, 80.0 - dy), (100.0 + dx, 80.0 + dy), 6.0);
        let straight = picture(page).straightened(Tilt { cos, sin }, [255; 3]);
        let ink = straight
            .data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|pixel| pixel[0] < 128);
        let ink: Vec<bool> = ink.collect();
        let size = (straight.width, straight.height);
        let area = crate::raster::area::bounds(&ink, size).unwrap();
        assert!((5..=8).contains(&area.height()), "{area:?}");
        assert!((122..=129).contains(&area.width()), "{area:?}");
        assert!((area.top + area.bottom).abs_diff(straight.height) <= 2);
    }
    // Sin inclinación no cambia nada.
    let same = picture(known_lines());
    let straight = same.straightened(Tilt { cos: 1.0, sin: 0.0 }, [255; 3]);
    assert_eq!(straight.data, same.data);
}

#[test]
fn the_margin_stays_within_the_page() {
    let page = PixelSize::new(400, 300).unwrap();
    let area = |bbox| {
        crop(rect(bbox), page).map(|area| {
            let (origin, size) = (area.origin(), area.size());
            [origin.x, origin.y, size.width(), size.height()]
        })
    };
    // El lado menor mide 50: tres píxeles por lado.
    assert_eq!(area([100.0, 40.0, 50.0, 200.0]), Some([97, 37, 56, 206]));
    assert_eq!(area([0.0, 0.0, 400.0, 300.0]), Some([0, 0, 400, 300]));
    // Fuera de la página, aunque el margen la toque.
    assert_eq!(area([400.0, 0.0, 40.0, 40.0]), None);
}

// --- Con los modelos ---

#[test]
fn the_known_image_is_drawn_here() {
    let (width, height, levels) = gray_image(include_bytes!("../known/lines.png"));
    assert_eq!((width, height), (320, 96));
    assert_eq!(levels, known_lines().levels());
}

/// Varias líneas, un texto inclinado, uno muy corto, letras grandes y una palabra partida.
fn page() -> Page {
    Page::new(760, 460)
        .write("WAIT! IS THAT", (60.0, 40.0), 26.0, 0.0)
        .write("A MAN OR", (100.0, 78.0), 26.0, 0.0)
        .write("A GHOST?", (100.0, 116.0), 26.0, 0.0)
        .write("HE WALKS", (450.0, 60.0), 26.0, 0.12)
        .write("TOO FAST!", (436.0, 98.0), 26.0, 0.12)
        .write("A?", (80.0, 220.0), 30.0, 0.0)
        .write("BOOM", (60.0, 320.0), 90.0, -0.1)
        .write("I HAVE SOME-", (440.0, 260.0), 24.0, 0.0)
        .write("THING FOR YOU", (430.0, 296.0), 24.0, 0.0)
}

#[test]
fn drawn_texts_are_read() {
    let pages = [page().gray(), page().color(), page().negative()];
    for (bbox, text) in [
        (
            [56.0, 36.0, 324.0, 110.0],
            "WAIT! IS THAT A MAN OR A GHOST?",
        ),
        ([428.0, 54.0, 250.0, 104.0], "HE WALKS TOO FAST!"),
        ([76.0, 216.0, 54.0, 38.0], "A?"),
        ([50.0, 270.0, 370.0, 150.0], "BOOM"),
        ([424.0, 254.0, 320.0, 72.0], "I HAVE SOME- THING FOR YOU"),
    ] {
        for page in &pages {
            let (found, confidence) = read(page, bbox);
            assert_eq!(found, text);
            assert!(confidence > 0.9, "{text}: {confidence}");
        }
    }
    // Papel sin nada.
    assert_eq!(
        read(&pages[0], [200.0, 190.0, 200.0, 60.0]),
        (String::new(), 0.0)
    );
}

/// El detector no incluye el punto en la línea.
#[test]
fn marks_outside_the_line_are_read() {
    let page = Page::new(1012, 212).write("STOP.", (4.0, 4.0), 200.0, 0.0);
    let (text, _) = read(&page.gray(), [0.0, 0.0, 1012.0, 212.0]);
    assert_eq!(text, "STOP.");
}

/// El detector no ve ninguna línea en unos puntos sueltos.
#[test]
fn a_crop_without_lines_is_read_whole() {
    let page = Page::new(244, 124).write("...", (30.0, 30.0), 60.0, 0.0);
    let (text, _) = read(&page.gray(), [0.0, 0.0, 244.0, 124.0]);
    assert_eq!(text, "...");
}

/// Una letra sola en su fila mide lo mismo que las demás: no se toma por el borde del globo.
#[test]
fn a_letter_alone_on_its_line_is_kept() {
    for letter in ["A", "E", "U"] {
        let page = Page::new(400, 200)
            .write(letter, (180.0, 40.0), 30.0, 0.0)
            .write("LOVE YOU", (90.0, 100.0), 30.0, 0.0)
            .gray();
        let (text, confidence) = read(&page, [80.0, 30.0, 250.0, 110.0]);
        assert_eq!(text, format!("{letter} LOVE YOU"));
        assert!(confidence > 0.9, "{confidence}");
    }
}

/// El modelo reconoce las letras japonesas de la página conocida, así que no se escriben o
/// salen con confianza baja.
#[test]
fn japanese_text_is_not_read_as_sure_english() {
    let page = color_page();
    for bbox in [
        [255.0, 88.0, 105.0, 134.0],
        [88.0, 488.0, 72.0, 130.0],
        [250.0, 526.0, 144.0, 78.0],
    ] {
        let (text, confidence) = read(&page, bbox);
        assert!(confidence < 0.5, "{text}: {confidence}");
    }
}

/// Con otra media y otra desviación, el mapa no es el conocido.
#[test]
fn the_known_lines_notice_another_normalization() {
    let (width, height, gray) = gray_image(include_bytes!("../known/lines.png"));
    let rgb: Vec<u8> = gray.iter().flat_map(|&level| [level; 3]).collect();
    let planes = detector_planes(&rgb);
    let matches = |planes: &[f32]| {
        let input = crate::TensorView::F32 {
            shape: &[1, 3, height, width],
            data: planes,
        };
        let outputs = LINE_DETECTOR.run(&[("x", input)]).unwrap();
        let expected = &REFERENCE.paddle_ocr.line_detector;
        let tolerance = paddle_ocr::TOLERANCE;
        expected.compare("mapa", &outputs[0], tolerance).is_ok()
    };
    assert!(matches(&planes));
    let plane = width * height;
    let reversed: Vec<f32> = planes.chunks(plane).rev().flatten().copied().collect();
    assert!(!matches(&reversed));
    let halves: Vec<f32> = rgb.iter().map(|&x| f32::from(x) / 127.5 - 1.0).collect();
    let halves: Vec<f32> = halves.iter().step_by(3).copied().collect();
    assert!(!matches(&halves.repeat(3)));
}

#[test]
fn the_recognizer_returns_probabilities() {
    let (width, _, gray) = gray_image(include_bytes!("../known/lines.png"));
    let rgb: Vec<u8> = gray.iter().flat_map(|&level| [level; 3]).collect();
    let (planes, width) = recognizer_planes(&rgb[..3 * width * LINE_HEIGHT], width);
    let input = crate::TensorView::F32 {
        shape: &[1, 3, LINE_HEIGHT, width],
        data: &planes,
    };
    let outputs = RECOGNIZER.run(&[("x", input)]).unwrap();
    let steps = outputs[0].f32().unwrap();
    for step in steps.as_chunks::<{ paddle_ocr::CLASSES }>().0 {
        assert!((step.iter().sum::<f32>() - 1.0).abs() < 1e-3);
    }
}

#[test]
fn several_threads_read_their_own_text() {
    let lines = known_lines().gray();
    thread::scope(|scope| {
        for (bbox, text) in [
            ([0.0, 0.0, 320.0, 47.0], "WAIT, HE IS"),
            ([0.0, 49.0, 320.0, 47.0], "A GHOST!"),
        ] {
            let lines = &lines;
            scope.spawn(move || assert_eq!(read(lines, bbox).0, text));
        }
    });
}

/// Ninguna caja falla, tenga la página el formato que tenga.
#[test]
fn extreme_boxes_are_read_without_failing() {
    let mut page = Page::new(6000, 1700);
    for x in (0..6000).step_by(12) {
        for y in (0..1700).step_by(100) {
            page.segment((x as f64, y as f64), (x as f64 + 5.0, y as f64), 5.0);
        }
    }
    let page = page.gray();
    for bbox in [
        [0.0, 0.0, 6000.0, 1700.0],
        [10.0, 10.0, 1.0, 1.0],
        [10.0, 0.0, 1.0, 1700.0],
        [0.0, 1.0, 6000.0, 2.0],
        [5999.5, 1699.5, 0.5, 0.5],
    ] {
        read(&page, bbox);
    }
    let color = Page::new(3, 3).color();
    assert_eq!(read(&color, [0.0, 0.0, 3.0, 3.0]), (String::new(), 0.0));
}

/// Nada de esto llega a los modelos: sus rutas no existen.
#[test]
fn a_request_it_cannot_serve_does_not_load_the_models() {
    let nowhere = || "no existe".into();
    let files = PaddleOcrFiles {
        line_detector: nowhere(),
        recognizer: nowhere(),
        characters: nowhere(),
    };
    let reader = PaddleOcr::new(InferenceConfig::new(nowhere()), files);
    let page = known_lines().gray();
    let whole = rect([0.0, 0.0, 320.0, 96.0]);
    for language in [SourceLanguage::Japanese, SourceLanguage::Korean] {
        let error = recognize(&reader, page.view(), whole, language).unwrap_err();
        assert!(
            matches!(error, VisionError::UnsupportedLanguage(found) if found == language),
            "{error:?}"
        );
    }
    let english = SourceLanguage::English;
    let outside = rect([5000.0, 0.0, 20.0, 20.0]);
    let error = recognize(&reader, page.view(), outside, english).unwrap_err();
    assert!(matches!(
        error,
        VisionError::InvalidInput(InvalidVisionInput::BoxOutsideImage)
    ));
    let size = PixelSize::new(1, 1).unwrap();
    let transparent = OwnedImage::new(size, PixelFormat::Rgba8, vec![0; 4]).unwrap();
    let pixel = rect([0.0, 0.0, 1.0, 1.0]);
    let error = recognize(&reader, transparent.view(), pixel, english).unwrap_err();
    assert!(matches!(
        error,
        VisionError::InvalidInput(InvalidVisionInput::UnsupportedPixelFormat)
    ));
    assert!(reader.load_error().is_none() && !reader.is_loaded());
}

#[test]
fn a_missing_or_altered_file_is_diagnosed_without_paths() {
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("privada");
    let altered = folder.path().join("privada-lista");
    let longer = folder.path().join("privada-larga");
    let characters = fs::read_to_string(installed(CHARACTERS_ID)).unwrap();
    fs::write(&altered, characters.replacen("- $", "- 5", 1)).unwrap();
    fs::write(&longer, format!("{characters}  - x\n")).unwrap();

    let with = |change: fn(&mut PaddleOcrFiles, &Path), path: &Path| {
        let mut files = installed_files();
        change(&mut files, path);
        files
    };
    let detector: fn(&mut PaddleOcrFiles, &Path) = |files, path| files.line_detector = path.into();
    let recognizer: fn(&mut PaddleOcrFiles, &Path) = |files, path| files.recognizer = path.into();
    let list: fn(&mut PaddleOcrFiles, &Path) = |files, path| files.characters = path.into();
    let cases = [
        (with(detector, &missing), "paddle-ocr-line-detector", true),
        (with(recognizer, &missing), "paddle-ocr-recognizer", true),
        (with(list, &missing), CHARACTERS_ID, true),
        (with(detector, &altered), "paddle-ocr-line-detector", false),
        (with(recognizer, &altered), "paddle-ocr-recognizer", false),
        (with(list, &altered), CHARACTERS_ID, false),
        (with(list, &longer), CHARACTERS_ID, false),
    ];
    let page = known_lines().gray();
    let whole = rect([0.0, 0.0, 320.0, 96.0]);
    for (files, id, is_missing) in cases {
        assert!(!format!("{files:?}").contains("privada"));
        let reader = reader(files);
        let log = captured(|| {
            for _ in 0..2 {
                let error = recognize(&reader, page.view(), whole, SourceLanguage::English);
                assert!(matches!(error, Err(VisionError::ModelUnavailable)));
            }
        });
        let error = reader.load_error().unwrap();
        match error {
            LoadError::Model(ModelError::Missing { id: found }) if is_missing => {
                assert_eq!(*found, id);
            }
            LoadError::Model(ModelError::FingerprintMismatch { id: found }) if !is_missing => {
                assert_eq!(*found, id);
            }
            _ => panic!("{error:?}"),
        }
        assert!(!reader.is_loaded());
        assert!(!format!("{log}{error}{error:?}").contains("privada"));
    }
}

#[test]
fn a_reading_does_not_log_its_text() {
    let page = known_lines().gray();
    let whole = rect([0.0, 0.0, 320.0, 96.0]);
    let reader = reader(installed_files());
    let log = captured(|| {
        let output = recognize(&reader, page.view(), whole, SourceLanguage::English).unwrap();
        assert!(output.text.as_str().contains("GHOST"));
        assert!(!format!("{output:?}").contains("GHOST"));
    });
    assert!(reader.is_loaded() && reader.load_error().is_none());
    assert!(
        !log.contains("GHOST") && !log.contains("downloads"),
        "{log}"
    );
}
