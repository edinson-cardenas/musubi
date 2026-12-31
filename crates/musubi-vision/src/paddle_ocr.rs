//! OCR inglés con dos modelos de PaddleOCR (PP-OCRv6).
//!
//! [`LINE_DETECTOR`] separa las líneas de un recorte y [`RECOGNIZER`] lee cada una.
//!
//! | Modelo | Tensor | Tipo | Forma |
//! |---|---|---|---|
//! | Detector de líneas | `x` (entrada) | f32 | `[batch, 3, height, width]` |
//! | | `fetch_name_0` (salida) | f32 | `[batch, 1, height, width]` |
//! | Reconocedor | `x` (entrada) | f32 | `[batch, 3, 48, width]` |
//! | | `fetch_name_0` (salida) | f32 | `[batch, steps, 18710]` |
//!
//! Los canales van en orden BGR.
//!
//! **Detector.** Los lados son múltiplos de `SIDE_STEP`. Cada canal se divide entre 255
//! y se normaliza con `MEAN` y `DEVIATION`, que PaddleOCR aplica en ese orden de
//! canales aunque sean los valores de RGB. La salida es la probabilidad de que cada píxel
//! sea el centro de una línea.
//!
//! **Reconocedor.** La línea se lleva a `LINE_HEIGHT` píxeles de alto con su proporción,
//! se normaliza entre −1 y 1 y se completa con ceros hasta `MIN_LINE_WIDTH`. La salida
//! ya son probabilidades: suman 1 en cada paso. La clase 0 es el blanco de CTC, la última
//! es el espacio y las demás son la lista de `paddle-ocr-recognizer-config`, en orden.

use std::path::Path;

use crate::known::{CheckError, KnownCase, Mismatch, REFERENCE, gray_image};
use crate::resource;
use crate::tensor::Dim::{Fixed, Free};
use crate::{
    ElementType, Input, Model, ModelError, ModelSpec, Provider, Runtime, Tensor, TensorSpec,
    TensorView,
};

/// Los lados de la entrada del detector son múltiplos de este valor.
pub(crate) const SIDE_STEP: usize = 32;
pub(crate) const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
pub(crate) const DEVIATION: [f32; 3] = [0.229, 0.224, 0.225];

pub(crate) const LINE_HEIGHT: usize = 48;
/// Ancho con el que se entrenó el reconocedor. Una línea más corta se completa.
pub(crate) const MIN_LINE_WIDTH: usize = 320;

/// Caracteres de la lista.
pub(crate) const CHARACTERS: usize = 18_708;
/// Los caracteres, el blanco y el espacio.
pub(crate) const CLASSES: usize = CHARACTERS + 2;

/// Configuración instalada del reconocedor, que contiene la lista de caracteres:
/// identificador en el manifiesto y SHA-256.
pub const CHARACTERS_ID: &str = "paddle-ocr-recognizer-config";
pub(crate) const CHARACTERS_SHA256: &str =
    "ab078671bb49f06228eadccd34f1bb501e157f7a047095ffb943ba81512c77d1";

/// Lo que se lee de la configuración como mucho: ocupa 148 KiB.
const MAX_CHARACTERS_BYTES: u64 = 256 << 10;

/// Versión del recorte, la búsqueda de líneas, la descodificación y la confianza, con todas
/// sus constantes. Sube si cambia alguna lectura o su confianza con los mismos modelos.
pub(crate) const PADDLE_OCR_VERSION: &str = "1";

/// Todo lo que decide una lectura además de la imagen y la caja, para la huella de la
/// etapa: la versión y las SHA-256 de los dos modelos y de la lista de caracteres.
pub fn identity() -> String {
    [
        PADDLE_OCR_VERSION,
        LINE_DETECTOR.sha256,
        RECOGNIZER.sha256,
        CHARACTERS_SHA256,
    ]
    .join(" ")
}

pub static LINE_DETECTOR: ModelSpec = ModelSpec {
    id: "paddle-ocr-line-detector",
    sha256: "193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8",
    inputs: &[TensorSpec {
        name: "x",
        element: ElementType::F32,
        limit: None,
        shape: &[Free("batch"), Fixed(3), Free("height"), Free("width")],
    }],
    outputs: &[TensorSpec {
        name: "fetch_name_0",
        element: ElementType::F32,
        limit: None,
        shape: &[Free("batch"), Fixed(1), Free("height"), Free("width")],
    }],
};

pub static RECOGNIZER: ModelSpec = ModelSpec {
    id: "paddle-ocr-recognizer",
    sha256: "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634",
    inputs: &[TensorSpec {
        name: "x",
        element: ElementType::F32,
        limit: None,
        shape: &[Free("batch"), Fixed(3), Fixed(LINE_HEIGHT), Free("width")],
    }],
    outputs: &[TensorSpec {
        name: "fetch_name_0",
        element: ElementType::F32,
        limit: None,
        shape: &[Free("batch"), Free("steps"), Fixed(CLASSES)],
    }],
};

/// Tolerancia de los dos casos conocidos, que comparan probabilidades: deja margen a los
/// aceleradores y no admite otra normalización.
pub(crate) const TOLERANCE: f32 = 0.01;

pub fn open_line_detector(
    runtime: &Runtime,
    path: &Path,
    provider: Provider,
) -> Result<Model, ModelError> {
    Model::open(runtime, &LINE_DETECTOR, path, provider, &LinesCase)
}

pub fn open_recognizer(
    runtime: &Runtime,
    path: &Path,
    provider: Provider,
) -> Result<Model, ModelError> {
    Model::open(runtime, &RECOGNIZER, path, provider, &LineCase)
}

/// Comprueba el detector de líneas con su caso conocido.
pub fn check_line_detector(model: &Model) -> Result<(), CheckError> {
    model.check(&LinesCase)
}

/// Comprueba el reconocedor con su caso conocido.
pub fn check_recognizer(model: &Model) -> Result<(), CheckError> {
    model.check(&LineCase)
}

/// Comprueba la huella de la configuración y devuelve los caracteres, en orden.
pub(crate) fn open_characters(path: &Path) -> Result<Vec<char>, ModelError> {
    let id = CHARACTERS_ID;
    let config = resource::read_text(id, path, MAX_CHARACTERS_BYTES, CHARACTERS_SHA256)?;
    parse_characters(&config).ok_or(ModelError::FingerprintMismatch { id })
}

/// Lista `character_dict`, que llega hasta el final del archivo. Solo entiende la forma del
/// archivo de huella fijada, un carácter por línea, así que no hace falta leer YAML.
pub(crate) fn parse_characters(config: &str) -> Option<Vec<char>> {
    let mut lines = config.lines();
    lines.find(|line| *line == "  character_dict:")?;
    lines
        .map(|line| {
            let item = line.strip_prefix("  - ")?;
            let quoted = item.strip_prefix('\'').and_then(|x| x.strip_suffix('\''));
            let mut characters = match quoted {
                // Entre comillas simples, YAML escribe la propia comilla doblada.
                Some("''") => "'",
                Some(quoted) => quoted,
                None => item,
            }
            .chars();
            let character = characters.next()?;
            characters.next().is_none().then_some(character)
        })
        .collect()
}

/// Entrada del detector: `rgb` son píxeles con los canales intercalados.
pub(crate) fn detector_planes(rgb: &[u8]) -> Vec<f32> {
    bgr_planes(rgb, rgb.len() / 3, |channel, level| {
        (f32::from(level) / 255.0 - MEAN[channel]) / DEVIATION[channel]
    })
}

/// Entrada del reconocedor: `rgb` mide `width` × [`LINE_HEIGHT`].
pub(crate) fn recognizer_planes(rgb: &[u8], width: usize) -> (Vec<f32>, usize) {
    let padded = width.max(MIN_LINE_WIDTH);
    let normalize = |_, level| (f32::from(level) / 255.0 - 0.5) / 0.5;
    let narrow = bgr_planes(rgb, rgb.len() / 3, normalize);
    let mut planes = Vec::with_capacity(3 * padded * LINE_HEIGHT);
    for row in narrow.chunks_exact(width) {
        planes.extend_from_slice(row);
        planes.resize(planes.len() + padded - width, 0.0);
    }
    (planes, padded)
}

fn bgr_planes(rgb: &[u8], pixels: usize, normalize: impl Fn(usize, u8) -> f32) -> Vec<f32> {
    let mut planes = Vec::with_capacity(3 * pixels);
    for channel in 0..3 {
        let samples = rgb.iter().skip(2 - channel).step_by(3);
        planes.extend(samples.map(|&level| normalize(channel, level)));
    }
    planes
}

/// Dos líneas dibujadas, de ancho y alto múltiplos de [`SIDE_STEP`].
fn known_lines() -> (usize, usize, Vec<u8>) {
    let (width, height, gray) = gray_image(include_bytes!("known/lines.png"));
    let rgb = gray.iter().flat_map(|&level| [level; 3]).collect();
    (width, height, rgb)
}

struct LinesCase;

impl KnownCase for LinesCase {
    fn check<E: From<Mismatch>>(
        &self,
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<(), E> {
        let (width, height, rgb) = known_lines();
        let pixels = TensorView::F32 {
            shape: &[1, 3, height, width],
            data: &detector_planes(&rgb),
        };
        let outputs = run(&[("x", pixels)])?;
        let expected = &REFERENCE.paddle_ocr.line_detector;
        Ok(expected.compare("fetch_name_0", &outputs[0], TOLERANCE)?)
    }
}

/// Las primeras [`LINE_HEIGHT`] filas de la misma imagen, que son su primera línea.
struct LineCase;

impl KnownCase for LineCase {
    fn check<E: From<Mismatch>>(
        &self,
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<(), E> {
        let (width, _, rgb) = known_lines();
        let (planes, width) = recognizer_planes(&rgb[..3 * width * LINE_HEIGHT], width);
        let pixels = TensorView::F32 {
            shape: &[1, 3, LINE_HEIGHT, width],
            data: &planes,
        };
        let outputs = run(&[("x", pixels)])?;
        let expected = &REFERENCE.paddle_ocr.recognizer;
        Ok(expected.compare("fetch_name_0", &outputs[0], TOLERANCE)?)
    }
}
