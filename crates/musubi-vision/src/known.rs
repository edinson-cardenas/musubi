//! Casos conocidos: entradas fijas cuyas salidas se calcularon con los pesos
//! originales de PyTorch, no con los ONNX (`scripts/reference-models.py`). Los de PaddleOCR
//! y `lama-manga` son la excepción: se calcularon con el ONNX que se instala, en ONNX
//! Runtime para Python, con un preproceso aparte (`scripts/reference-paddle-ocr.py` y
//! `scripts/reference-lama-manga.py`).

use std::io::Cursor;
use std::sync::LazyLock;

use serde::Deserialize;
use thiserror::Error;

use crate::model::ModelError;
use crate::tensor::{Input, Tensor};

/// Valor de un caso conocido que difiere más de lo admitido.
#[derive(Debug, Clone, PartialEq, Error)]
#[error("{tensor}[{index}] vale {found} y se esperaba {expected}")]
pub struct Mismatch {
    pub tensor: &'static str,
    /// Índice por filas.
    pub index: usize,
    pub expected: f32,
    /// `NaN` si la salida no tiene ese elemento.
    pub found: f32,
}

/// Resultado de comprobar un modelo abierto con su caso conocido.
#[derive(Debug, Error)]
pub enum CheckError {
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("el caso conocido no cuadra: {0}")]
    Mismatch(#[from] Mismatch),
}

pub(crate) trait KnownCase {
    /// Llama a `run` con las entradas y compara lo que devuelve.
    fn check<E: From<Mismatch>>(
        &self,
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<(), E>;
}

/// Compara un valor. `NaN` nunca cuadra.
pub(crate) fn compare(
    tensor: &'static str,
    index: usize,
    found: Option<f32>,
    expected: f32,
    tolerance: f32,
) -> Result<(), Mismatch> {
    let found = found.unwrap_or(f32::NAN);
    if (found - expected).abs() <= tolerance {
        return Ok(());
    }
    Err(Mismatch {
        tensor,
        index,
        expected,
        found,
    })
}

#[derive(Deserialize)]
pub(crate) struct Reference {
    pub(crate) detector: DetectorReference,
    pub(crate) ocr: OcrReference,
    pub(crate) paddle_ocr: PaddleOcrReference,
    pub(crate) lama_manga: Sample,
}

#[derive(Deserialize)]
pub(crate) struct DetectorReference {
    pub(crate) detections: Vec<DetectionReference>,
}

#[derive(Deserialize)]
pub(crate) struct DetectionReference {
    pub(crate) class: u8,
    pub(crate) score: f32,
    #[serde(rename = "box")]
    pub(crate) bbox: [f32; 4],
}

#[derive(Deserialize)]
pub(crate) struct OcrReference {
    pub(crate) encoder: Sample,
    pub(crate) cross_kv_of_pattern: Sample,
    pub(crate) decoder_of_pattern: StepsReference,
}

#[derive(Deserialize)]
pub(crate) struct PaddleOcrReference {
    pub(crate) line_detector: Sample,
    pub(crate) recognizer: Sample,
}

#[derive(Deserialize)]
pub(crate) struct StepsReference {
    pub(crate) ids: Vec<i64>,
    pub(crate) steps: Vec<Sample>,
}

/// Valores repartidos por un tensor, con su índice por filas.
#[derive(Deserialize)]
pub(crate) struct Sample {
    pub(crate) index: Vec<usize>,
    pub(crate) value: Vec<f32>,
}

impl Sample {
    pub(crate) fn compare(
        &self,
        tensor: &'static str,
        found: &Tensor,
        tolerance: f32,
    ) -> Result<(), Mismatch> {
        let data = found.f32().unwrap_or_default();
        for (&index, &expected) in self.index.iter().zip(&self.value) {
            compare(tensor, index, data.get(index).copied(), expected, tolerance)?;
        }
        Ok(())
    }
}

pub(crate) static REFERENCE: LazyLock<Reference> = LazyLock::new(|| {
    serde_json::from_str(include_str!("known/reference.json")).expect("reference.json es válido")
});

/// Entrada sintética: `((37·i) mod 101)/101 − 0,5` en el elemento `i`.
pub(crate) fn pattern(length: usize) -> Vec<f32> {
    (0..length)
        .map(|i| (i * 37 % 101) as f32 / 101.0 - 0.5)
        .collect()
}

/// PNG gris de 8 bits como tres canales iguales `[3, alto, ancho]`, con
/// `normalize` aplicado a cada valor entre 0 y 1.
pub(crate) fn gray_planes(png: &[u8], normalize: impl Fn(f32) -> f32) -> Vec<f32> {
    let (_, _, pixels) = gray_image(png);
    let plane: Vec<_> = pixels
        .iter()
        .map(|&pixel| normalize(f32::from(pixel) / 255.0))
        .collect();
    plane.repeat(3)
}

/// Ancho, alto y píxeles de un PNG gris de 8 bits.
pub(crate) fn gray_image(png: &[u8]) -> (usize, usize, Vec<u8>) {
    let mut reader = png::Decoder::new(Cursor::new(png))
        .read_info()
        .expect("la imagen conocida es un PNG");
    let info = reader.info();
    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Grayscale, png::BitDepth::Eight)
    );
    let (width, height) = (info.width as usize, info.height as usize);
    let mut pixels = vec![0; width * height];
    reader
        .next_frame(&mut pixels)
        .expect("la imagen conocida está completa");
    (width, height, pixels)
}
