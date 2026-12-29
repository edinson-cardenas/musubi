//! Detector de globos y textos: `ogkalu/comic-text-and-bubble-detector`
//! (RT-DETR-v2 r50vd), exportado a ONNX por su autor.
//!
//! | Tensor | Tipo | Forma | Contenido |
//! |---|---|---|---|
//! | `images` (entrada) | f32 | `[N, 3, 640, 640]` | Página en RGB |
//! | `orig_target_sizes` (entrada) | i64 | `[N, 2]` | Ancho y alto, en ese orden, del espacio de las cajas |
//! | `labels` (salida) | i64 | `[N, 300]` | Índice en [`CLASSES`] |
//! | `boxes` (salida) | f32 | `[N, 300, 4]` | `x0, y0, x1, y1` en el espacio de `orig_target_sizes` |
//! | `scores` (salida) | f32 | `[N, 300]` | Puntuación entre 0 y 1, de mayor a menor |
//!
//! El archivo deja libres el alto y el ancho, pero el procesador del modelo los
//! fija en 640 y solo se admite ese tamaño.
//!
//! **Preproceso.** Redimensionar a [`INPUT_SIZE`] × [`INPUT_SIZE`] sin conservar
//! la proporción (bilineal con antialias, como PIL), dividir entre 255 y no
//! aplicar media ni desviación, aunque el procesador las incluya: declara
//! `do_normalize: false`. Una página gris repite el canal.
//!
//! **Diferencia conocida.** El ONNX recorre la codificación de posición por
//! filas, como la implementación original de RT-DETR; `transformers` lo hace por
//! columnas. Con los mismos pesos, las cajas difieren hasta 2 px y las
//! puntuaciones hasta 0,03. La referencia sigue al ONNX.

use std::path::Path;

use crate::known::{CheckError, KnownCase, Mismatch, REFERENCE, compare, gray_planes};
use crate::tensor::Dim::{Fixed, Free};
use crate::{
    ElementType, Input, Model, ModelError, ModelSpec, Provider, Runtime, Tensor, TensorSpec,
    TensorView,
};

/// Lado de la imagen de entrada.
pub const INPUT_SIZE: usize = 640;

/// Cajas candidatas por imagen.
pub const QUERIES: usize = 300;

/// Clases en el orden de `labels`.
pub const CLASSES: [&str; 3] = ["bubble", "text_bubble", "text_free"];

pub static COMIC_DETECTOR: ModelSpec = ModelSpec {
    id: "comic-detector",
    sha256: "065744e91c0594ad8663aa8b870ce3fb27222942eded5a3cc388ce23421bd195",
    inputs: &[
        TensorSpec {
            name: "images",
            element: ElementType::F32,
            limit: None,
            shape: &[Free("N"), Fixed(3), Fixed(INPUT_SIZE), Fixed(INPUT_SIZE)],
        },
        TensorSpec {
            name: "orig_target_sizes",
            element: ElementType::I64,
            limit: None,
            shape: &[Free("N"), Fixed(2)],
        },
    ],
    outputs: &[
        TensorSpec {
            name: "labels",
            element: ElementType::I64,
            limit: None,
            shape: &[Free("N"), Fixed(QUERIES)],
        },
        TensorSpec {
            name: "boxes",
            element: ElementType::F32,
            limit: None,
            shape: &[Free("N"), Fixed(QUERIES), Fixed(4)],
        },
        TensorSpec {
            name: "scores",
            element: ElementType::F32,
            limit: None,
            shape: &[Free("N"), Fixed(QUERIES)],
        },
    ],
};

/// Tolerancia de las cajas del caso conocido, en píxeles de 640. La diferencia
/// medida en CPU y DirectML es menor que 1e-3; una codificación de posición
/// distinta la lleva hasta 2.
const BOX_TOLERANCE: f32 = 0.25;
/// Tolerancia de las puntuaciones, con diferencias medidas menores que 1e-6.
const SCORE_TOLERANCE: f32 = 0.005;

pub fn open(runtime: &Runtime, path: &Path, provider: Provider) -> Result<Model, ModelError> {
    Model::open(runtime, &COMIC_DETECTOR, path, provider, &DetectorCase)
}

/// Comprueba el modelo con su caso conocido.
pub fn check(model: &Model) -> Result<(), CheckError> {
    model.check(&DetectorCase)
}

/// Página de referencia ya preparada.
pub(crate) fn known_page() -> Vec<f32> {
    gray_planes(include_bytes!("known/page.png"), |value| value)
}

struct DetectorCase;

impl KnownCase for DetectorCase {
    fn check<E: From<Mismatch>>(
        &self,
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<(), E> {
        let page = known_page();
        let outputs = run(&[
            (
                "images",
                TensorView::F32 {
                    shape: &[1, 3, INPUT_SIZE, INPUT_SIZE],
                    data: &page,
                },
            ),
            (
                "orig_target_sizes",
                TensorView::I64 {
                    shape: &[1, 2],
                    data: &[INPUT_SIZE as i64; 2],
                },
            ),
        ])?;
        let labels = outputs[0].i64().unwrap_or_default();
        let boxes = outputs[1].f32().unwrap_or_default();
        let scores = outputs[2].f32().unwrap_or_default();
        for (i, expected) in REFERENCE.detector.detections.iter().enumerate() {
            let label = labels.get(i).map(|&label| label as f32);
            compare("labels", i, label, f32::from(expected.class), 0.0)?;
            let score = scores.get(i).copied();
            compare("scores", i, score, expected.score, SCORE_TOLERANCE)?;
            for (side, &value) in expected.bbox.iter().enumerate() {
                let index = i * 4 + side;
                let found = boxes.get(index).copied();
                compare("boxes", index, found, value, BOX_TOLERANCE)?;
            }
        }
        Ok(())
    }
}
