//! Adaptador de [`Detector`] (§6.4): cajas con el modelo [`comic_detector`] y
//! máscara de texto por umbral adaptativo.
//!
//! **Huella de la etapa.** [`DetectionSettings::identity`] reúne lo que decide
//! las cajas y [`TEXT_MASK_VERSION`] lo que decide la máscara, que no usa el
//! modelo. No incluyen los hilos, el proveedor ni la versión de ONNX Runtime:
//! cambian los últimos decimales de las cajas, no el algoritmo.
//!
//! **Formatos.** `Gray8` y `Rgb8`, los de una imagen de trabajo. `Rgba8` se
//! rechaza: la ingesta ya compone la transparencia sobre blanco (§6.3).
//!
//! **Tamaños.** Se detecta en páginas de hasta [`MAX_PAGE_SIDE`] y la máscara se
//! busca en cajas de hasta ese lado y [`MAX_TEXT_MASK_AREA`]. Acotan la memoria y el tiempo.
//! La ingesta ya rechaza una página de más lado, pero no una anterior a ese límite.

use std::path::PathBuf;

use musubi_domain::IOU_THRESHOLD;
use musubi_domain::geometry::PixelSize;
use musubi_domain::image::{ImageView, MaskBitmap, PixelFormat};
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::vision::{
    DetectInput, DetectOutput, Detector, InvalidVisionInput, MaskProposal, TextMaskInput,
    VisionError,
};
use musubi_domain::tracked::Confidence;

use crate::comic_detector::{self, COMIC_DETECTOR, INPUT_SIZE};
use crate::detections::decode;
use crate::lazy::{InferenceConfig, Lazy, LoadError};
use crate::model::{Model, ModelError};
use crate::provider::ProviderReport;
use crate::resize::resize;
use crate::tensor::TensorView;
use crate::text_mask;

pub use crate::text_mask::{MAX_TEXT_MASK_AREA, TEXT_MASK_VERSION};

/// Versión del preproceso y la decodificación. Sube si cambian las detecciones con
/// el mismo modelo y los mismos ajustes.
pub const DETECTION_VERSION: &str = "2";

/// Confianza mínima por defecto. Es provisional hasta calibrarla en S3.6.
pub const DEFAULT_MIN_CONFIDENCE: f32 = 0.3;

/// IoU desde el que dos cajas del mismo grupo son la misma. Es el umbral de
/// emparejamiento de la reconciliación (§4.4).
pub const DUPLICATE_IOU: f64 = IOU_THRESHOLD;

/// También es el lado máximo de una caja en la que se busca la máscara. Por encima, la
/// detección devuelve [`InvalidVisionInput::ImageTooLarge`] y no hay máscara.
pub use musubi_domain::geometry::MAX_PAGE_SIDE;

/// Ajustes de la detección.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectionSettings {
    /// Umbral inclusivo.
    pub min_confidence: Confidence,
}

impl Default for DetectionSettings {
    fn default() -> Self {
        Self {
            min_confidence: Confidence::new(DEFAULT_MIN_CONFIDENCE)
                .expect("la confianza por defecto está entre 0 y 1"),
        }
    }
}

impl DetectionSettings {
    /// Todo lo que decide las cajas además de la imagen, en pares de clave y
    /// valor para la huella de la etapa.
    pub fn identity(&self) -> [(&'static str, String); 5] {
        [
            ("detection_version", DETECTION_VERSION.to_owned()),
            ("detection_model", COMIC_DETECTOR.id.to_owned()),
            ("detection_model_sha256", COMIC_DETECTOR.sha256.to_owned()),
            ("min_confidence", self.min_confidence.value().to_string()),
            ("duplicate_iou", DUPLICATE_IOU.to_string()),
        ]
    }
}

/// Detector de globos y textos con carga diferida.
///
/// Crearlo no abre nada. La primera detección carga ONNX Runtime y el modelo, una
/// sola vez aunque la pidan varios hilos. Si falla, todas las detecciones
/// devuelven [`VisionError::ModelUnavailable`] sin volver a leer los archivos y
/// [`load_error`](Self::load_error) dice por qué. La máscara de texto no usa el
/// modelo ni lo carga.
///
/// Las detecciones se atienden de una en una; las máscaras, a la vez.
pub struct ComicTextDetector {
    model: Lazy<Model>,
    settings: DetectionSettings,
}

impl ComicTextDetector {
    /// `model` es la ruta absoluta del archivo instalado.
    pub fn new(config: InferenceConfig, model: PathBuf, settings: DetectionSettings) -> Self {
        let open = move |runtime: &_, provider| comic_detector::open(runtime, &model, provider);
        Self {
            model: Lazy::model(config, open),
            settings,
        }
    }

    pub fn settings(&self) -> &DetectionSettings {
        &self.settings
    }

    /// Si el modelo ya está cargado. No carga nada ni espera, ni siquiera a la
    /// carga o a la detección en curso.
    pub fn is_loaded(&self) -> bool {
        matches!(self.model.loaded(), Some(Ok(_)))
    }

    /// Por qué no se pudo cargar el modelo, o `None` si se cargó o nadie lo ha
    /// pedido todavía. No carga nada ni espera.
    pub fn load_error(&self) -> Option<&LoadError> {
        self.model.loaded()?.err()
    }

    /// Proveedor del modelo, o `None` si no está cargado. No carga nada, pero
    /// espera a que termine la detección en curso.
    pub fn providers(&self) -> Option<ProviderReport> {
        Some(self.model.loaded()?.ok()?.providers())
    }
}

impl Detector for ComicTextDetector {
    fn detect(&self, input: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        check_format(&input.image)?;
        let page = input.image.size();
        if page.width().max(page.height()) > MAX_PAGE_SIDE {
            return Err(VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge));
        }
        let model = self
            .model
            .get()
            .map_err(|_| VisionError::ModelUnavailable)?;
        let images = prepare(&input.image);
        let sizes = target_sizes(page);
        let outputs = model
            .run(&[
                (
                    "images",
                    TensorView::F32 {
                        shape: &[1, 3, INPUT_SIZE, INPUT_SIZE],
                        data: &images,
                    },
                ),
                (
                    "orig_target_sizes",
                    TensorView::I64 {
                        shape: &[1, 2],
                        data: &sizes,
                    },
                ),
            ])
            .map_err(|cause| {
                tracing::warn!(%cause, "falló la detección");
                VisionError::Inference(failure(&cause))
            })?;
        let detections = decode(&outputs, page, &self.settings).map_err(VisionError::Inference)?;
        Ok(DetectOutput { detections })
    }

    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        check_format(&input.image)?;
        text_mask::text_mask(&input.image, input.bbox)
    }
}

pub(crate) fn check_format(image: &ImageView<'_>) -> Result<(), VisionError> {
    match image.format() {
        PixelFormat::Gray8 | PixelFormat::Rgb8 => Ok(()),
        PixelFormat::Rgba8 => Err(VisionError::InvalidInput(
            InvalidVisionInput::UnsupportedPixelFormat,
        )),
    }
}

/// La máscara cabe en la página y tiene el tamaño de su cobertura.
pub(crate) fn check_mask(mask: &MaskBitmap, page: PixelSize) -> Result<(), VisionError> {
    let extent = mask.extent();
    if extent.fits_within(page) && extent.pixel_size(page) == mask.size() {
        Ok(())
    } else {
        Err(VisionError::InvalidInput(
            InvalidVisionInput::MaskSizeMismatch,
        ))
    }
}

/// Página en tres planos RGB de 640 × 640 entre 0 y 1, según el preproceso de
/// [`comic_detector`].
pub(crate) fn prepare(image: &ImageView<'_>) -> Vec<f32> {
    let size = (
        image.size().width() as usize,
        image.size().height() as usize,
    );
    let channels = image.format().channels();
    let resized = resize(image.data(), size, channels, (INPUT_SIZE, INPUT_SIZE));
    let mut planes = Vec::with_capacity(3 * INPUT_SIZE * INPUT_SIZE);
    for plane in 0..3 {
        // Una página gris repite su canal.
        let samples = resized.iter().skip(plane % channels).step_by(channels);
        planes.extend(samples.map(|&sample| f32::from(sample) / 255.0));
    }
    planes
}

/// Ancho y alto, en ese orden: el modelo devuelve las cajas en la página.
fn target_sizes(page: PixelSize) -> [i64; 2] {
    [page.width().into(), page.height().into()]
}

fn failure(error: &ModelError) -> AdapterFailure {
    match error {
        ModelError::InvalidInput { .. } | ModelError::IncompatibleContract { .. } => {
            AdapterFailure::InvalidData
        }
        ModelError::Cpu { .. } | ModelError::Fallback { .. } => AdapterFailure::Runtime,
        ModelError::Missing { .. }
        | ModelError::NotLocal { .. }
        | ModelError::Unreadable { .. }
        | ModelError::FingerprintMismatch { .. } => AdapterFailure::Unavailable,
    }
}
