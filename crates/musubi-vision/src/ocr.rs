//! Adaptador de [`OcrEngine`] para el japonés, con los modelos de [`manga_ocr`].
//!
//! 1. **Recorte.** La caja efectiva con [`MARGIN`], sin salir de la página. El polígono
//!    no se usa: borrar lo que deja fuera añadiría bordes que el modelo no conoce.
//! 2. **Descodificación.** Voraz. La configuración original usa cuatro haces y prohíbe
//!    repetir tres tokens seguidos, lo que estropea textos normales, como «ハハハハ» o
//!    «……». Sin esa prohibición, los haces leyeron lo mismo que la voraz en todas las
//!    muestras con texto, y cuestan más (S3.5).
//! 3. **Texto.** Los caracteres leídos, sin cambiar nada: ni el ancho de los signos ni
//!    los puntos suspensivos. Los tokens especiales no aportan texto, tampoco `[UNK]`.
//!    El modelo ya omite el furigana, así que no hay lectura previa a ninguna regla y
//!    `raw_text` es siempre `None`.
//! 4. **Confianza.** Media geométrica de las probabilidades de los tokens, con el de
//!    fin. No cuenta el de inicio que el modelo repite al empezar: su probabilidad es
//!    casi 1 y subiría la confianza de los textos cortos. Es 0 si se agotan los
//!    [`MAX_TOKENS`] sin el de fin, porque el modelo se ha quedado repitiendo. Un recorte
//!    sin texto también da caracteres, con confianza baja.

use std::fmt;
use std::path::PathBuf;

use musubi_domain::geometry::{PixelRect, PixelSize, Rect};
use musubi_domain::image::ImageView;
use musubi_domain::language::SourceLanguage;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::vision::{
    InvalidVisionInput, OcrEngine, OcrInput, OcrOutput, VisionError,
};
use musubi_domain::text::EditorialText;
use musubi_domain::tracked::Confidence;

use crate::detector::check_format;
use crate::lazy::{InferenceConfig, Lazy, LoadError};
use crate::manga_ocr::{self, END_TOKEN, FIRST_CHARACTER, INPUT_SIZE, START_TOKEN};
use crate::model::Model;
use crate::raster;
use crate::resize::Resizer;
use crate::runtime::Runtime;
use crate::tensor::{Tensor, TensorView};

/// Rutas absolutas de los archivos instalados.
#[derive(Clone, PartialEq, Eq)]
pub struct MangaOcrFiles {
    pub encoder: PathBuf,
    pub cross_kv: PathBuf,
    pub decoder_step: PathBuf,
    pub vocabulary: PathBuf,
}

/// No muestra las rutas.
impl fmt::Debug for MangaOcrFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MangaOcrFiles").finish_non_exhaustive()
    }
}

/// Margen en cada lado, como fracción del lado menor de la caja. Con 0,1 y 0,2 entró
/// texto vecino en los recortes de varias columnas (S3.5).
const MARGIN: f32 = 0.05;

/// Tokens que se piden como mucho, contando el de fin. Es el `max_length` de la
/// referencia sin el token de inicio.
pub(crate) const MAX_TOKENS: usize = 299;

/// OCR japonés con carga diferida.
///
/// Crearlo no abre nada. La primera lectura carga ONNX Runtime, los tres modelos y el
/// vocabulario, una sola vez aunque la pidan varios hilos. Si algo falla, todas las
/// lecturas devuelven [`VisionError::ModelUnavailable`] sin volver a leer los archivos
/// y [`load_error`](Self::load_error) dice por qué.
///
/// Se puede usar desde varios hilos. Los modelos atienden las ejecuciones de una en una y
/// comparten los hilos de ONNX Runtime con los demás del proceso.
///
/// **Duración.** Una lectura no se puede cancelar a mitad. En CPU tarda unas décimas de
/// segundo, y unos 3 s si el modelo se queda repitiendo; con el equipo ocupado se han
/// medido hasta 14 s. La primera añade unos 2 s para cargar los modelos, que ocupan unos
/// 480 MiB.
pub struct MangaOcr {
    models: Lazy<Models>,
}

struct Models {
    encoder: Model,
    cross_kv: Model,
    decoder_step: Model,
    /// Un token por posición.
    vocabulary: Vec<String>,
}

impl MangaOcr {
    pub fn new(config: InferenceConfig, files: MangaOcrFiles) -> Self {
        Self {
            models: Lazy::new(move || Models::open(&config, &files)),
        }
    }

    /// Si los modelos ya están cargados. No carga nada ni espera, ni siquiera a la
    /// carga o a la lectura en curso.
    pub fn is_loaded(&self) -> bool {
        self.models.is_loaded()
    }

    /// Por qué no se pudieron cargar los modelos, o `None` si se cargaron o nadie los
    /// ha pedido todavía. No carga nada ni espera.
    pub fn load_error(&self) -> Option<&LoadError> {
        self.models.error()
    }
}

impl OcrEngine for MangaOcr {
    fn recognize(&self, input: &OcrInput<'_>) -> Result<OcrOutput, VisionError> {
        if input.language != SourceLanguage::Japanese {
            return Err(VisionError::UnsupportedLanguage(input.language));
        }
        check_format(&input.image)?;
        let crop = crop(input.bbox, input.image.size()).ok_or(VisionError::InvalidInput(
            InvalidVisionInput::BoxOutsideImage,
        ))?;
        let models = self
            .models
            .get()
            .map_err(|_| VisionError::ModelUnavailable)?;
        let reading = models.read(&prepare(&input.image, crop))?;
        Ok(OcrOutput {
            text: EditorialText::new(models.text(&reading.tokens)),
            confidence: Some(reading.confidence),
            raw_text: None,
        })
    }
}

impl Models {
    fn open(config: &InferenceConfig, files: &MangaOcrFiles) -> Result<Self, LoadError> {
        // Primero lo que menos tarda en comprobarse.
        let vocabulary = manga_ocr::open_vocabulary(&files.vocabulary)?;
        let runtime = Runtime::load(&config.library, config.threads)?;
        let provider = config.provider;
        let cross_kv = manga_ocr::open_cross_kv(&runtime, &files.cross_kv, provider)?;
        Ok(Self {
            decoder_step: manga_ocr::open_decoder_step(
                &runtime,
                &files.decoder_step,
                provider,
                &cross_kv,
            )?,
            encoder: manga_ocr::open_encoder(&runtime, &files.encoder, provider)?,
            cross_kv,
            vocabulary,
        })
    }

    fn read(&self, pixels: &[f32]) -> Result<Reading, VisionError> {
        let pixels = TensorView::F32 {
            shape: &[1, 3, INPUT_SIZE, INPUT_SIZE],
            data: pixels,
        };
        let [states] = run(&self.encoder, &[("pixel_values", pixels)])?;
        let states = [("encoder_hidden_states", states.view())];
        let [cross_kv] = run(&self.cross_kv, &states)?;
        let mut cache = manga_ocr::empty_cache();
        decode(|token| {
            let inputs = [token];
            let inputs = manga_ocr::step_inputs(&inputs, &cache, &cross_kv);
            let [logits, present] = run(&self.decoder_step, &inputs)?;
            cache = present;
            Ok(logits)
        })
    }

    fn text(&self, tokens: &[usize]) -> String {
        let words = tokens.iter().filter(|&&token| token >= FIRST_CHARACTER);
        words
            .filter_map(|&token| self.vocabulary.get(token))
            .map(String::as_str)
            .collect()
    }
}

fn run<const N: usize>(
    model: &Model,
    inputs: &[crate::Input<'_>],
) -> Result<[Tensor; N], VisionError> {
    let outputs = model.run(inputs).map_err(|cause| {
        tracing::warn!(%cause, "falló el OCR");
        VisionError::Inference(cause.failure())
    })?;
    outputs
        .try_into()
        .map_err(|_| VisionError::Inference(AdapterFailure::InvalidData))
}

/// Píxeles que se leen: la caja con su margen, dentro de la página.
pub(crate) fn crop(bbox: Rect, page: PixelSize) -> Option<PixelRect> {
    raster::crop(bbox, page)?;
    let margin = bbox.width().min(bbox.height()) * MARGIN;
    let (x, y) = (bbox.x() - margin, bbox.y() - margin);
    let (width, height) = (bbox.width() + 2.0 * margin, bbox.height() + 2.0 * margin);
    raster::crop(Rect::new(x, y, width, height).ok()?, page)
}

/// Recorte en gris, repetido en tres planos y normalizado, según el preproceso de
/// [`manga_ocr`]. Aparte de los planos de salida, reserva una fila del recorte y lo que
/// necesita [`Resizer`]: unos dos pesos por píxel de ancho del recorte y unas pocas filas
/// de la salida, con sus pesos.
pub(crate) fn prepare(image: &ImageView<'_>, crop: PixelRect) -> Vec<f32> {
    let channels = image.format().channels();
    let (width, height) = (crop.size().width() as usize, crop.size().height() as usize);
    let left = crop.origin().x as usize * channels;
    let stride = image.size().width() as usize * channels;
    let rows = image.data().chunks_exact(stride);
    let mut resizer = Resizer::new((width, height), 1, (INPUT_SIZE, INPUT_SIZE));
    let mut gray = Vec::with_capacity(width);
    for row in rows.skip(crop.origin().y as usize).take(height) {
        let pixels = row[left..left + width * channels].chunks_exact(channels);
        gray.clear();
        gray.extend(pixels.map(pil_luminance));
        resizer.push(&gray);
    }
    let plane = resizer.finish().into_iter().map(manga_ocr::normalize);
    plane.collect::<Vec<_>>().repeat(3)
}

/// `convert("L")` de PIL, que redondea distinto que [`raster::luma`].
fn pil_luminance(pixel: &[u8]) -> u8 {
    match *pixel {
        [red, green, blue] => {
            let [red, green, blue] = [red, green, blue].map(u32::from);
            ((19595 * red + 38470 * green + 7471 * blue + (1 << 15)) >> 16) as u8
        }
        _ => pixel[0],
    }
}

pub(crate) struct Reading {
    /// Sin el de inicio ni el de fin.
    pub(crate) tokens: Vec<usize>,
    pub(crate) confidence: Confidence,
}

/// Descodificación voraz: en cada paso, el token más probable. `next` recibe el
/// último token y devuelve los `logits` del siguiente.
pub(crate) fn decode(
    mut next: impl FnMut(i64) -> Result<Tensor, VisionError>,
) -> Result<Reading, VisionError> {
    let mut tokens = Vec::new();
    let mut last = START_TOKEN;
    let mut log_probability = 0.0;
    for step in 0..MAX_TOKENS {
        let logits = next(last)?;
        let (token, log) =
            most_likely(&logits).ok_or(VisionError::Inference(AdapterFailure::InvalidData))?;
        last = token as i64;
        if step == 0 && last == START_TOKEN {
            continue;
        }
        log_probability += log;
        if last == END_TOKEN {
            let count = tokens.len() + 1;
            let mean = (log_probability / count as f64).exp() as f32;
            let confidence = Confidence::new(mean)
                .map_err(|_| VisionError::Inference(AdapterFailure::InvalidData))?;
            return Ok(Reading { tokens, confidence });
        }
        tokens.push(token);
    }
    // Sin token de fin, el modelo se ha quedado repitiendo.
    let confidence =
        Confidence::new(0.0).map_err(|_| VisionError::Inference(AdapterFailure::InvalidData))?;
    Ok(Reading { tokens, confidence })
}

/// Token más probable y logaritmo de su probabilidad, que no pasa de 0. `None` si
/// algún valor no es finito.
fn most_likely(logits: &Tensor) -> Option<(usize, f64)> {
    let logits = logits.f32()?;
    if !logits.iter().all(|logit| logit.is_finite()) {
        return None;
    }
    let ranked = logits.iter().enumerate();
    let (token, &best) = ranked.max_by(|a, b| a.1.total_cmp(b.1))?;
    let relative = logits.iter().map(|&logit| f64::from(logit - best).exp());
    Some((token, -relative.sum::<f64>().ln()))
}
