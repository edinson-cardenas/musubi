//! OCR japonés `kha-white/manga-ocr-base` en tres modelos ONNX.
//!
//! [`ENCODER`] lee un recorte, [`CROSS_KV`] prepara una sola vez las claves y
//! valores de la atención cruzada y [`DECODER_STEP`] produce un token por
//! llamada, con una caché que crece en cada paso.
//!
//! | Modelo | Tensor | Tipo | Forma |
//! |---|---|---|---|
//! | Codificador | `pixel_values` (entrada) | f32 | `[batch, 3, 224, 224]` |
//! | | `last_hidden_state` (salida) | f32 | `[batch, 197, 768]` |
//! | Atención cruzada | `encoder_hidden_states` (entrada) | f32 | `[batch, sequence, 768]` |
//! | | `cross_kv` (salida) | f32 | `[batch, 2, 2, 12, sequence, 64]` |
//! | Paso | `input_ids` (entrada) | i64 | `[batch, 1]` |
//! | | `self_kv` (entrada) | f32 | `[batch, 2, 2, 12, past, 64]` |
//! | | `cross_kv` (entrada) | f32 | `[batch, 2, 2, 12, sequence, 64]` |
//! | | `logits` (salida) | f32 | `[batch, 6144]` |
//! | | `present_self_kv` (salida) | f32 | `[batch, 2, 2, 12, present, 64]` |
//!
//! Los ejes de las cachés son lote, capa, clave o valor, cabeza, posición y
//! componente. En el primer paso `past` es 0 y `self_kv`, un tensor vacío;
//! después se pasa el `present_self_kv` anterior.
//!
//! **Preproceso.** Convertir el recorte a gris y repetirlo en los tres canales,
//! redimensionar a [`INPUT_SIZE`] × [`INPUT_SIZE`] sin conservar la proporción
//! (bilineal con antialias, como PIL), dividir entre 255 y normalizar con
//! `(x − `[`MEAN`]`) / `[`DEVIATION`].
//!
//! **Tokens.** Se empieza con [`START_TOKEN`] y se termina en [`END_TOKEN`]. Los
//! índices son líneas de `manga-ocr-vocabulary`. Un texto admite como mucho
//! [`MAX_POSITIONS`] tokens: con `past` mayor que 511, el modelo falla. El primer
//! token que devuelve es otra vez [`START_TOKEN`].
//!
//! **Caracteres.** Desde el 15, cada token es un carácter y el texto es su unión. El
//! vocabulario está en Unicode NFKC, así que el modelo no distingue el ancho: lee «！？»
//! como «!?», «…» como «...» y «Ａ» como «A».

use std::path::Path;

use sha2::{Digest, Sha256};

use crate::known::{CheckError, KnownCase, Mismatch, REFERENCE, gray_planes, pattern};
use crate::resource::LocalFile;
use crate::tensor::Dim::{Fixed, Free, UpTo};
use crate::{
    Dim, ElementType, Input, Model, ModelError, ModelSpec, Provider, Runtime, Tensor, TensorSpec,
    TensorView,
};

/// Lado de la imagen de entrada.
pub const INPUT_SIZE: usize = 224;
pub const MEAN: f32 = 0.5;
pub const DEVIATION: f32 = 0.5;

/// Posiciones que devuelve el codificador: 14 × 14 parches y uno de clase.
pub const SEQUENCE: usize = 197;
const HIDDEN: usize = 768;

pub const PADDING_TOKEN: i64 = 0;
pub const START_TOKEN: i64 = 2;
pub const END_TOKEN: i64 = 3;
pub const VOCABULARY_SIZE: usize = 6144;
/// Primer token con texto. Los anteriores son especiales o no se usan.
pub(crate) const FIRST_CHARACTER: usize = 15;
/// Tokens que admite el descodificador en un texto, contando el de inicio.
pub const MAX_POSITIONS: usize = 512;

/// Vocabulario instalado: identificador en el manifiesto y SHA-256.
pub const VOCABULARY_ID: &str = "manga-ocr-vocabulary";
pub const VOCABULARY_SHA256: &str =
    "344fbb6b8bf18c57839e924e2c9365434697e0227fac00b88bb4899b78aa594d";

/// Lo que se lee del vocabulario como mucho: ocupa 24 KiB. De un archivo mayor solo se
/// lee el principio y su huella no coincide.
const MAX_VOCABULARY_BYTES: u64 = 64 << 10;

/// Versión del recorte, el preproceso, la descodificación y la confianza, con todas sus
/// constantes. Sube si cambia alguna lectura o su confianza con los mismos modelos.
pub const MANGA_OCR_VERSION: &str = "1";

/// Todo lo que decide una lectura además de la imagen y la caja, para la huella de la
/// etapa: la versión y las SHA-256 de los tres modelos y del vocabulario.
pub fn identity() -> String {
    [
        MANGA_OCR_VERSION,
        ENCODER.sha256,
        CROSS_KV.sha256,
        DECODER_STEP.sha256,
        VOCABULARY_SHA256,
    ]
    .join(" ")
}

const CROSS_CACHE: TensorSpec = TensorSpec {
    name: "cross_kv",
    element: ElementType::F32,
    limit: None,
    shape: &cache(Free("sequence")),
};

/// Caché de dos capas, clave y valor, y doce cabezas de 64.
const fn cache(positions: Dim) -> [Dim; 6] {
    [
        Free("batch"),
        Fixed(2),
        Fixed(2),
        Fixed(12),
        positions,
        Fixed(64),
    ]
}

pub static ENCODER: ModelSpec = ModelSpec {
    id: "manga-ocr-encoder",
    sha256: "df35f64c2400ea860c70a2d06f2a1f99892374a78c89fcf35308076557a3863f",
    inputs: &[TensorSpec {
        name: "pixel_values",
        element: ElementType::F32,
        limit: None,
        shape: &[
            Free("batch"),
            Fixed(3),
            Fixed(INPUT_SIZE),
            Fixed(INPUT_SIZE),
        ],
    }],
    outputs: &[TensorSpec {
        name: "last_hidden_state",
        element: ElementType::F32,
        limit: None,
        shape: &[Free("batch"), Fixed(SEQUENCE), Fixed(HIDDEN)],
    }],
};

pub static CROSS_KV: ModelSpec = ModelSpec {
    id: "manga-ocr-cross-kv",
    sha256: "26d390934ce96ad86b5a28dd54ae168b7ef3a278520f67acc311aca10054560f",
    inputs: &[TensorSpec {
        name: "encoder_hidden_states",
        element: ElementType::F32,
        limit: None,
        shape: &[Free("batch"), Free("sequence"), Fixed(HIDDEN)],
    }],
    outputs: &[CROSS_CACHE],
};

pub static DECODER_STEP: ModelSpec = ModelSpec {
    id: "manga-ocr-decoder-step",
    sha256: "5ca7b4fb54ece570a5eb44c7cc32b9e9c447e81cca491809c7ab1ef7e738be03",
    inputs: &[
        TensorSpec {
            name: "input_ids",
            element: ElementType::I64,
            limit: Some(VOCABULARY_SIZE as i64),
            shape: &[Free("batch"), Fixed(1)],
        },
        TensorSpec {
            name: "self_kv",
            element: ElementType::F32,
            limit: None,
            shape: &cache(UpTo("past", MAX_POSITIONS - 1)),
        },
        CROSS_CACHE,
    ],
    outputs: &[
        TensorSpec {
            name: "logits",
            element: ElementType::F32,
            limit: None,
            shape: &[Free("batch"), Fixed(VOCABULARY_SIZE)],
        },
        TensorSpec {
            name: "present_self_kv",
            element: ElementType::F32,
            limit: None,
            shape: &cache(Free("present")),
        },
    ],
};

/// Tolerancia de los tres casos conocidos. La diferencia medida en CPU y
/// DirectML es menor que 1e-5, con valores de hasta 14: queda margen para otros
/// aceleradores sin admitir una entrada o una caché equivocadas.
const TOLERANCE: f32 = 0.01;

pub fn open_encoder(
    runtime: &Runtime,
    path: &Path,
    provider: Provider,
) -> Result<Model, ModelError> {
    Model::open(runtime, &ENCODER, path, provider, &EncoderCase)
}

pub fn open_cross_kv(
    runtime: &Runtime,
    path: &Path,
    provider: Provider,
) -> Result<Model, ModelError> {
    Model::open(runtime, &CROSS_KV, path, provider, &CrossCase)
}

/// `cross_kv` es el modelo [`CROSS_KV`] abierto, que prepara la entrada del caso
/// conocido.
pub fn open_decoder_step(
    runtime: &Runtime,
    path: &Path,
    provider: Provider,
    cross_kv: &Model,
) -> Result<Model, ModelError> {
    let case = StepCase::new(cross_kv)?;
    Model::open(runtime, &DECODER_STEP, path, provider, &case)
}

/// Comprueba la huella del vocabulario y devuelve sus tokens, en orden.
pub(crate) fn open_vocabulary(path: &Path) -> Result<Vec<String>, ModelError> {
    let id = VOCABULARY_ID;
    let bytes = LocalFile::open(path).and_then(|file| file.read(MAX_VOCABULARY_BYTES));
    let bytes = bytes.map_err(|failure| failure.of(id))?;
    if format!("{:x}", Sha256::digest(&bytes)) != VOCABULARY_SHA256 {
        return Err(ModelError::FingerprintMismatch { id });
    }
    let text = String::from_utf8(bytes).map_err(|_| ModelError::FingerprintMismatch { id })?;
    Ok(text.lines().map(str::to_owned).collect())
}

/// Comprueba el codificador con su caso conocido.
pub fn check_encoder(model: &Model) -> Result<(), CheckError> {
    model.check(&EncoderCase)
}

/// Comprueba el modelo de atención cruzada con su caso conocido.
pub fn check_cross_kv(model: &Model) -> Result<(), CheckError> {
    model.check(&CrossCase)
}

/// Comprueba cuatro pasos encadenados del descodificador.
pub fn check_decoder_step(model: &Model, cross_kv: &Model) -> Result<(), CheckError> {
    model.check(&StepCase::new(cross_kv)?)
}

/// Lleva un nivel de gris a la entrada del codificador.
pub(crate) fn normalize(level: u8) -> f32 {
    (f32::from(level) / 255.0 - MEAN) / DEVIATION
}

/// Recorte de referencia ya preparado.
pub(crate) fn known_crop() -> Vec<f32> {
    let normalize = |value| (value - MEAN) / DEVIATION;
    gray_planes(include_bytes!("known/vertical.png"), normalize)
}

struct EncoderCase;

impl KnownCase for EncoderCase {
    fn check<E: From<Mismatch>>(
        &self,
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<(), E> {
        let crop = known_crop();
        let pixels = TensorView::F32 {
            shape: &[1, 3, INPUT_SIZE, INPUT_SIZE],
            data: &crop,
        };
        let outputs = run(&[("pixel_values", pixels)])?;
        let expected = &REFERENCE.ocr.encoder;
        Ok(expected.compare("last_hidden_state", &outputs[0], TOLERANCE)?)
    }
}

struct CrossCase;

impl CrossCase {
    fn run<E>(
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<Vec<Tensor>, E> {
        let states = TensorView::F32 {
            shape: &[1, SEQUENCE, HIDDEN],
            data: &pattern(SEQUENCE * HIDDEN),
        };
        run(&[("encoder_hidden_states", states)])
    }
}

impl KnownCase for CrossCase {
    fn check<E: From<Mismatch>>(
        &self,
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<(), E> {
        let outputs = Self::run(run)?;
        let expected = &REFERENCE.ocr.cross_kv_of_pattern;
        Ok(expected.compare("cross_kv", &outputs[0], TOLERANCE)?)
    }
}

struct StepCase {
    cross_kv: Vec<Tensor>,
}

impl StepCase {
    fn new(cross_kv: &Model) -> Result<Self, ModelError> {
        Ok(Self {
            cross_kv: CrossCase::run(&mut |inputs: &[Input<'_>]| cross_kv.run(inputs))?,
        })
    }
}

impl KnownCase for StepCase {
    fn check<E: From<Mismatch>>(
        &self,
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<(), E> {
        let expected = &REFERENCE.ocr.decoder_of_pattern;
        let mut cache = empty_cache();
        for (&id, step) in expected.ids.iter().zip(&expected.steps) {
            let outputs = run(&step_inputs(&[id], &cache, &self.cross_kv[0]))?;
            let [logits, present]: [Tensor; 2] =
                outputs.try_into().expect("el contrato tiene dos salidas");
            step.compare("logits", &logits, TOLERANCE)?;
            cache = present;
        }
        Ok(())
    }
}

/// `self_kv` del primer paso.
pub(crate) fn empty_cache() -> Tensor {
    Tensor {
        shape: vec![1, 2, 2, 12, 0, 64],
        data: crate::TensorData::F32(Vec::new()),
    }
}

/// Entradas de un paso con un solo texto.
pub(crate) fn step_inputs<'a>(
    id: &'a [i64; 1],
    self_kv: &'a Tensor,
    cross_kv: &'a Tensor,
) -> [Input<'a>; 3] {
    let id = TensorView::I64 {
        shape: &[1, 1],
        data: id,
    };
    [
        ("input_ids", id),
        ("self_kv", self_kv.view()),
        ("cross_kv", cross_kv.view()),
    ]
}
