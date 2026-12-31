//! Adaptador de [`OcrEngine`] para el inglés, con los modelos de
//! [`paddle_ocr`](crate::paddle_ocr).
//!
//! 1. **Recorte.** La caja efectiva con [`MARGIN`], sin salir de la página. El polígono no
//!    se usa, como en [`MangaOcr`](crate::MangaOcr).
//! 2. **Líneas.** Las separa un detector, porque el reconocedor lee una por imagen. Si el
//!    texto está inclinado, el recorte se endereza y se buscan otra vez.
//! 3. **Lectura.** Cada línea se lee en su caja. Si hay algo dibujado a los lados, se lee
//!    también con [`REACH`] más de ancho, porque el detector deja fuera algunos puntos y
//!    guiones finales; esa lectura solo sirve para añadirlos.
//! 4. **Texto.** Los caracteres leídos, sin corregir nada, entre los del inglés. Las líneas
//!    se unen con un espacio, también tras un guion, y nunca hay espacios en los extremos ni
//!    dos seguidos. `raw_text` es siempre `None`.
//! 5. **Confianza.** Media geométrica de las probabilidades originales del modelo, sin los
//!    espacios. Es 0 si no se lee nada.
//!
//! Si hay una línea segura, las dudosas de hasta tres caracteres, las repetitivas y las que
//! tienen más signos que letras no se escriben. Tampoco una letra o cifra suelta, o una fila
//! de cifras repetidas, más baja que las demás: suelen ser dibujo o el borde del globo. Como
//! podían ser texto, bajan la confianza.
//! No se corrigen confusiones como «I» y «1»: haría falta adivinar el texto.
//!
//! **Topes.** El recorte se reduce si pasa de [`MAX_SIDE`], una línea se comprime si pasa de
//! [`MAX_LINE_WIDTH`] y se leen como mucho [`MAX_LINES`](lines::MAX_LINES). Acotan la memoria
//! y el tiempo con cualquier caja.

pub(crate) mod lines;
pub(crate) mod picture;
pub(crate) mod text;

use std::fmt;
use std::path::PathBuf;

use musubi_domain::geometry::{PixelRect, PixelSize, Rect};
use musubi_domain::language::SourceLanguage;
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::vision::{
    InvalidVisionInput, OcrEngine, OcrInput, OcrOutput, VisionError,
};
use musubi_domain::text::EditorialText;
use musubi_domain::tracked::Confidence;

use crate::detector::check_format;
use crate::lazy::{InferenceConfig, Lazy, LoadError};
use crate::model::Model;
use crate::paddle_ocr::{self, LINE_HEIGHT};
use crate::raster;
use crate::raster::area::Area;
use crate::runtime::Runtime;
use crate::tensor::{Tensor, TensorView};

use lines::Found;
use picture::Picture;
use text::{Alphabet, LineReading, Reading};

/// Rutas absolutas de los archivos instalados.
#[derive(Clone, PartialEq, Eq)]
pub struct PaddleOcrFiles {
    pub line_detector: PathBuf,
    pub recognizer: PathBuf,
    /// Configuración del reconocedor, que contiene su lista de caracteres.
    pub characters: PathBuf,
}

/// No muestra las rutas.
impl fmt::Debug for PaddleOcrFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaddleOcrFiles").finish_non_exhaustive()
    }
}

/// Margen en cada lado, como fracción del lado menor de la caja. Con menos se cortan puntos
/// finales y con 0,08 o más entra dibujo que se lee como texto (S4.1).
const MARGIN: f32 = 0.06;

/// Lado mayor del recorte en el que se busca y se lee.
pub(crate) const MAX_SIDE: usize = 1600;

/// Ancho de una línea en la entrada del reconocedor. Es el máximo de PaddleOCR.
pub(crate) const MAX_LINE_WIDTH: usize = 3200;
const LEAST_LINE_WIDTH: usize = 16;

/// Lo que se amplía una línea a cada lado para buscar signos, como fracción de su alto.
const REACH: f64 = 0.6;

/// OCR inglés con carga diferida.
///
/// Crearlo no abre nada. La primera lectura carga ONNX Runtime, los dos modelos y la lista de
/// caracteres, una sola vez aunque la pidan varios hilos. Si algo falla, todas las lecturas
/// devuelven [`VisionError::ModelUnavailable`] sin volver a leer los archivos y
/// [`load_error`](Self::load_error) dice por qué.
///
/// Se puede usar desde varios hilos. Los modelos atienden las ejecuciones de una en una y
/// comparten los hilos de ONNX Runtime con los demás del proceso.
///
/// **Duración.** Una lectura no se puede cancelar a mitad. En CPU, un texto de globo suele
/// tardar menos de una décima de segundo, y una página entera de texto a los topes, unos 20 s. La
/// primera añade unas décimas para cargar los modelos, que ocupan unos 60 MiB.
pub struct PaddleOcr {
    models: Lazy<Models>,
}

struct Models {
    line_detector: Model,
    recognizer: Model,
    alphabet: Alphabet,
}

impl PaddleOcr {
    pub fn new(config: InferenceConfig, files: PaddleOcrFiles) -> Self {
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

impl OcrEngine for PaddleOcr {
    fn recognize(&self, input: &OcrInput<'_>) -> Result<OcrOutput, VisionError> {
        if input.language != SourceLanguage::English {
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
        let (text, confidence) = models.read(Picture::cut(&input.image, crop, MAX_SIDE))?;
        Ok(OcrOutput {
            text: EditorialText::new(text),
            confidence: Some(Confidence::new(confidence as f32).map_err(|_| INVALID)?),
            raw_text: None,
        })
    }
}

const INVALID: VisionError = VisionError::Inference(AdapterFailure::InvalidData);

impl Models {
    fn open(config: &InferenceConfig, files: &PaddleOcrFiles) -> Result<Self, LoadError> {
        // Primero lo que menos tarda en comprobarse.
        let characters = paddle_ocr::open_characters(&files.characters)?;
        let runtime = Runtime::load(&config.library, config.threads)?;
        let provider = config.provider;
        Ok(Self {
            alphabet: Alphabet::new(&characters),
            line_detector: paddle_ocr::open_line_detector(
                &runtime,
                &files.line_detector,
                provider,
            )?,
            recognizer: paddle_ocr::open_recognizer(&runtime, &files.recognizer, provider)?,
        })
    }

    fn read(&self, mut picture: Picture) -> Result<(String, f64), VisionError> {
        let paper = picture.background();
        let mut found = self.find_lines(&picture, paper)?;
        if let Some(tilt) = found.tilt {
            picture = picture.straightened(tilt, paper);
            found = self.find_lines(&picture, paper)?;
        }
        let mut lines = Vec::with_capacity(found.lines.len());
        for line in &found.lines {
            lines.push(LineReading {
                reading: self.read_line(&picture, line.area)?,
                score: line.score,
                height: line.height,
            });
        }
        if lines.iter().all(|line| line.reading.text.is_empty()) {
            // El detector pierde algún texto muy corto o muy grande.
            lines = vec![LineReading {
                reading: self.read_area(&picture, picture.whole())?,
                score: 1.0,
                height: picture.height as f64,
            }];
        }
        Ok(text::join(&lines))
    }

    fn find_lines(&self, picture: &Picture, paper: [u8; 3]) -> Result<Found, VisionError> {
        let input = lines::prepare(picture, paper);
        let map = run(
            &self.line_detector,
            &[1, 3, input.height, input.width],
            &input.planes,
        )?;
        let map = map.f32().ok_or(INVALID)?;
        if !map.iter().all(|value| value.is_finite()) {
            return Err(INVALID);
        }
        let size = (picture.width, picture.height);
        Ok(lines::find(map, (input.width, input.height), size))
    }

    fn read_line(&self, picture: &Picture, area: Area) -> Result<Reading, VisionError> {
        let reading = self.read_area(picture, area)?;
        let reach = (REACH * area.height() as f64) as usize;
        let wider = Area {
            left: area.left.saturating_sub(reach),
            right: (area.right + reach).min(picture.width),
            ..area
        };
        let left = Area {
            right: area.left,
            ..wider
        };
        let right = Area {
            left: area.right,
            ..wider
        };
        if reading.text.is_empty()
            || [left, right]
                .iter()
                .all(|&side| picture.part(side).is_flat())
        {
            return Ok(reading);
        }
        Ok(reading.or_wider(self.read_area(picture, wider)?))
    }

    fn read_area(&self, picture: &Picture, area: Area) -> Result<Reading, VisionError> {
        let line = picture.part(area);
        let width = line_width(line.width, line.height);
        let rgb = line.resized((width, LINE_HEIGHT));
        let (planes, width) = paddle_ocr::recognizer_planes(&rgb, width);
        let output = run(&self.recognizer, &[1, 3, LINE_HEIGHT, width], &planes)?;
        let probabilities = output.f32().ok_or(INVALID)?;
        self.alphabet.decode(probabilities).ok_or(INVALID)
    }
}

/// Ancho de una línea a [`LINE_HEIGHT`] de alto, con su proporción.
pub(crate) fn line_width(width: usize, height: usize) -> usize {
    (width * LINE_HEIGHT)
        .div_ceil(height)
        .clamp(LEAST_LINE_WIDTH, MAX_LINE_WIDTH)
}

/// Los dos modelos tienen una entrada, `x`, y una salida.
fn run(model: &Model, shape: &[usize], data: &[f32]) -> Result<Tensor, VisionError> {
    let input = TensorView::F32 { shape, data };
    let outputs = model.run(&[("x", input)]).map_err(|cause| {
        tracing::warn!(%cause, "falló el OCR");
        VisionError::Inference(cause.failure())
    })?;
    outputs.into_iter().next().ok_or(INVALID)
}

/// Píxeles que se leen: la caja con su margen, dentro de la página.
pub(crate) fn crop(bbox: Rect, page: PixelSize) -> Option<PixelRect> {
    raster::crop_with_margin(bbox, page, MARGIN)
}
