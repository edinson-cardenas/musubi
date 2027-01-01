//! Modelo de relleno `lama-manga`: LaMa reentrenado con manga y exportado a ONNX.
//!
//! | Tensor | Tipo | Forma | Contenido |
//! |---|---|---|---|
//! | `image` (entrada) | f32 | `[batch, 3, 512, 512]` | RGB entre 0 y 1, con 0 en el hueco |
//! | `mask` (entrada) | f32 | `[batch, 1, 512, 512]` | 1 en el hueco y 0 en lo demás |
//! | `output` (salida) | f32 | `[batch, 3, 512, 512]` | RGB entre 0 y 1 |
//!
//! La salida no está compuesta: fuera del hueco se parece a la entrada, pero no es igual.
//! Una página gris repite el canal, y al volver se promedian los tres.

use std::path::Path;

use crate::inpaint::INPAINT_VERSION;
use crate::known::{CheckError, KnownCase, Mismatch, REFERENCE, gray_image};
use crate::tensor::Dim::{Fixed, Free};
use crate::{
    ElementType, Input, Model, ModelError, ModelSpec, Provider, Runtime, Tensor, TensorSpec,
    TensorView,
};

/// Lado de la entrada y de la salida.
pub const INPUT_SIZE: usize = 512;

pub static LAMA_MANGA: ModelSpec = ModelSpec {
    id: "lama-manga",
    sha256: "4512adab295ee5a5e02ccd1bdf8d45dccbac88309d9cff1532ffd5de876f02a4",
    inputs: &[
        TensorSpec {
            name: "image",
            element: ElementType::F32,
            limit: None,
            shape: &[
                Free("batch"),
                Fixed(3),
                Fixed(INPUT_SIZE),
                Fixed(INPUT_SIZE),
            ],
        },
        TensorSpec {
            name: "mask",
            element: ElementType::F32,
            limit: None,
            shape: &[
                Free("batch"),
                Fixed(1),
                Fixed(INPUT_SIZE),
                Fixed(INPUT_SIZE),
            ],
        },
    ],
    outputs: &[TensorSpec {
        name: "output",
        element: ElementType::F32,
        limit: None,
        shape: &[
            Free("batch"),
            Fixed(3),
            Fixed(INPUT_SIZE),
            Fixed(INPUT_SIZE),
        ],
    }],
};

/// Todo lo que decide un relleno además de la entrada y de
/// [`InpaintSettings`](crate::InpaintSettings), para la huella de la etapa: la versión,
/// que incluye los rellenos sin modelo, y la SHA-256 del modelo.
pub fn identity() -> String {
    [INPAINT_VERSION, LAMA_MANGA.sha256].join(" ")
}

/// Tolerancia del caso conocido. Deja margen a los aceleradores.
const TOLERANCE: f32 = 0.02;

pub fn open(runtime: &Runtime, path: &Path, provider: Provider) -> Result<Model, ModelError> {
    Model::open(runtime, &LAMA_MANGA, path, provider, &HoleCase)
}

/// Comprueba el modelo con su caso conocido.
pub fn check(model: &Model) -> Result<(), CheckError> {
    model.check(&HoleCase)
}

/// Entradas del modelo: tres planos con 0 en el hueco y la máscara.
pub(crate) fn inputs<'a>(image: &'a [f32], mask: &'a [f32]) -> [Input<'a>; 2] {
    let image = TensorView::F32 {
        shape: &[1, 3, INPUT_SIZE, INPUT_SIZE],
        data: image,
    };
    let mask = TensorView::F32 {
        shape: &[1, 1, INPUT_SIZE, INPUT_SIZE],
        data: mask,
    };
    [("image", image), ("mask", mask)]
}

/// Esquina de la página conocida, con un hueco que corta una trama, una viñeta y un globo.
struct HoleCase;

impl KnownCase for HoleCase {
    fn check<E: From<Mismatch>>(
        &self,
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<(), E> {
        let (width, _, page) = gray_image(include_bytes!("known/page.png"));
        let (mut plane, mut mask) = (Vec::new(), Vec::new());
        for (y, row) in page.chunks_exact(width).take(INPUT_SIZE).enumerate() {
            for (x, &level) in row[..INPUT_SIZE].iter().enumerate() {
                let is_hole = (180..320).contains(&y) && (270..450).contains(&x);
                plane.push(if is_hole {
                    0.0
                } else {
                    f32::from(level) / 255.0
                });
                mask.push(f32::from(u8::from(is_hole)));
            }
        }
        let outputs = run(&inputs(&plane.repeat(3), &mask))?;
        Ok(REFERENCE
            .lama_manga
            .compare("output", &outputs[0], TOLERANCE)?)
    }
}
