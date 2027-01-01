//! Relleno del área que se limpia (§6.4): plano, de degradado o con el modelo
//! [`lama_manga`].
//!
//! 1. **Plano.** Si más del [`uniform_percent`](InpaintSettings::uniform_percent) % de los
//!    píxeles del anillo que rodea el área son uniformes, el color dominante.
//! 2. **Degradado.** Si lo son al restarles el degradado lineal que mejor se ajusta a
//!    ellos, ese degradado. Una trama no pasa: sus puntos se apartan de cualquier plano.
//! 3. **Modelo.** Si no, y también sin anillo (véase [`windows`]).
//!
//! En una página en color, los dos primeros exigen lo mismo de cada canal. El anillo está
//! dentro del globo y no incluye letras. El modelo tampoco las ve. Valen las de
//! cualquier texto que tenga máscara.
//!
//! El tiempo y la memoria son proporcionales a lo que ocupa el área, más lo que necesita
//! el modelo en cada ventana. Un área que ocupa más de [`MAX_TEXT_MASK_AREA`] no se
//! rellena: solo la daría una máscara pintada a mano, y con el modelo serían más de ocho
//! minutos sin poder cancelar.

mod ring;
pub(crate) mod scale;
mod surface;
pub(crate) mod windows;

use std::fmt;
use std::path::PathBuf;

use musubi_domain::geometry::{PixelPoint, PixelSize};
use musubi_domain::image::{ImageView, OwnedImage, PixelFormat};
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::vision::{
    InpaintInput, InpaintOutput, Inpainter, InvalidVisionInput, VisionError,
};
use thiserror::Error;

use crate::clean::{Plane, Reach, whole};
use crate::detector::check_format;
use crate::lama_manga;
use crate::lazy::{InferenceConfig, Lazy, LoadError};
use crate::model::{Model, ModelError};
use crate::provider::ProviderReport;
use crate::raster::area::Area;
use crate::tensor::{Tensor, TensorData};
use crate::text_mask::MAX_TEXT_MASK_AREA;

/// Versión de los tres rellenos, con todas sus constantes. Sube si cambia algún píxel con
/// la misma entrada, los mismos ajustes y el mismo modelo.
pub(crate) const INPAINT_VERSION: &str = "1";

/// Los píxeles a esta distancia de un trazo, o menos, llevan su suavizado.
pub(crate) const HALO: u8 = 2;
/// Hasta qué distancia llega el anillo.
pub(crate) const RING: u8 = 8;
/// Diferencia con el fondo de un píxel uniforme. Es la menor que admite el ruido de un
/// JPEG de calidad 50 con grano de sigma 5 junto a las letras (S4.3). Con más, un
/// degradado suave pasaría por plano y el relleno se notaría en los extremos.
pub(crate) const TOLERANCE: u8 = 12;

/// Ajustes del relleno. Entran en la huella de la etapa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InpaintSettings {
    uniform_percent: u8,
}

/// Porcentaje que no está entre 50 y 99.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("el porcentaje de fondo uniforme debe estar entre 50 y 99")]
pub struct InvalidUniformPercent;

impl InpaintSettings {
    /// `uniform_percent` es la parte del anillo que tiene que superarse para rellenar sin
    /// modelo, de 50 a 99: con menos, el color podría no ser el de la mayoría, y nada
    /// supera 100.
    pub fn new(uniform_percent: u8) -> Result<Self, InvalidUniformPercent> {
        if (50..=99).contains(&uniform_percent) {
            Ok(Self { uniform_percent })
        } else {
            Err(InvalidUniformPercent)
        }
    }

    pub fn uniform_percent(&self) -> u8 {
        self.uniform_percent
    }
}

impl Default for InpaintSettings {
    /// El 92 % de §6.4.
    fn default() -> Self {
        Self {
            uniform_percent: 92,
        }
    }
}

/// Relleno híbrido con carga diferida.
///
/// Crearlo no abre nada. El primer relleno que necesita el modelo carga ONNX Runtime y el
/// archivo, una sola vez aunque lo pidan varios hilos. Si falla, los que lo necesitan
/// devuelven [`VisionError::ModelUnavailable`] sin volver a leer el archivo y
/// [`load_error`](Self::load_error) dice por qué. Los demás siguen funcionando.
///
/// Los rellenos con el modelo se atienden de uno en uno, ventana a ventana; los otros, a
/// la vez. Un área de hasta 384 píxeles de lado usa una ventana. Ninguno se puede cancelar
/// a mitad.
pub struct HybridInpainter {
    model: Lazy<Model>,
    settings: InpaintSettings,
}

impl HybridInpainter {
    /// `model` es la ruta absoluta del archivo instalado.
    pub fn new(config: InferenceConfig, model: PathBuf, settings: InpaintSettings) -> Self {
        let open = move |runtime: &_, provider| lama_manga::open(runtime, &model, provider);
        Self {
            model: Lazy::model(config, open),
            settings,
        }
    }

    pub fn settings(&self) -> &InpaintSettings {
        &self.settings
    }

    /// Si el modelo ya está cargado. No carga nada ni espera, ni siquiera a la carga o al
    /// relleno en curso.
    pub fn is_loaded(&self) -> bool {
        self.model.is_loaded()
    }

    /// Por qué no se pudo cargar el modelo, o `None` si se cargó o nadie lo ha pedido
    /// todavía. No carga nada ni espera.
    pub fn load_error(&self) -> Option<&LoadError> {
        self.model.error()
    }

    /// Proveedor del modelo, o `None` si no está cargado. No carga nada, pero espera a que
    /// termine la ventana en curso.
    pub fn providers(&self) -> Option<ProviderReport> {
        Some(self.model.loaded()?.ok()?.providers())
    }

    fn run(&self, pixels: &[f32], mask: &[f32]) -> Result<Vec<f32>, VisionError> {
        let model = self
            .model
            .get()
            .map_err(|_| VisionError::ModelUnavailable)?;
        filled(model.run(&lama_manga::inputs(pixels, mask)))
    }
}

/// Los datos de la salida del modelo. Un modelo cargado que falla no es un modelo que
/// falta: solo se conserva la región.
pub(crate) fn filled(outputs: Result<Vec<Tensor>, ModelError>) -> Result<Vec<f32>, VisionError> {
    let mut outputs = outputs.map_err(|cause| {
        tracing::warn!(%cause, "falló el relleno");
        VisionError::Inference(cause.failure())
    })?;
    match outputs.pop().map(|output| output.data) {
        Some(TensorData::F32(output)) => Ok(output),
        _ => Err(VisionError::Inference(AdapterFailure::InvalidData)),
    }
}

impl fmt::Debug for HybridInpainter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HybridInpainter")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl Inpainter for HybridInpainter {
    fn inpaint(&self, input: &InpaintInput<'_>) -> Result<InpaintOutput, VisionError> {
        inpaint(input, self.settings, |pixels, mask| self.run(pixels, mask))
    }
}

/// Recorte de lo que ocupa el área, con los píxeles originales salvo los que rellena.
///
/// `run` es el modelo: recibe los datos de sus dos entradas y devuelve los de la salida.
pub(crate) fn inpaint(
    input: &InpaintInput<'_>,
    settings: InpaintSettings,
    run: impl FnMut(&[f32], &[f32]) -> Result<Vec<f32>, VisionError>,
) -> Result<InpaintOutput, VisionError> {
    let image = &input.image;
    check_format(image)?;
    let size = image.size();
    let area = Plane::new(input.authorized, size)?;
    let text = Plane::new(input.text, size)?;
    let bubble = input
        .bubble
        .map(|mask| Plane::new(mask, size))
        .transpose()?;
    // Un área vacía no cambia nada: se devuelve un píxel cualquiera.
    let corner = Area {
        left: 0,
        top: 0,
        right: 1,
        bottom: 1,
    };
    let Some(occupied) = area.occupied() else {
        return Ok(Patch::new(image, corner).output());
    };
    if occupied.area() as u64 > MAX_TEXT_MASK_AREA {
        return Err(VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge));
    }

    let mut patch = Patch::new(image, occupied);
    let ring = ring::ring(area, occupied, text, bubble, whole(size));
    match surface::surfaces(image, &ring, occupied, settings.uniform_percent) {
        Some(surfaces) => {
            let level = |x, y, channel: usize| surfaces[channel].at(x as u32, y as u32);
            patch.fill(area.points(occupied), level);
        }
        None => windows::fill(image, area, text, &mut patch, run)?,
    }
    Ok(patch.output())
}

/// Píxeles que se proponen para un recorte de la página.
struct Patch {
    area: Area,
    format: PixelFormat,
    pixels: Vec<u8>,
}

impl Patch {
    /// Los de la página.
    fn new(image: &ImageView<'_>, area: Area) -> Self {
        let format = image.format();
        let channels = format.channels();
        let rows = area.rows(image.size().width() as usize);
        let rows = rows.flat_map(|row| &image.data()[row.start * channels..row.end * channels]);
        Self {
            area,
            format,
            pixels: rows.copied().collect(),
        }
    }

    /// Cambia los píxeles de la página que da `points`. `level` recibe uno y su canal.
    fn fill(
        &mut self,
        points: impl Iterator<Item = (usize, usize)>,
        level: impl Fn(usize, usize, usize) -> u8,
    ) {
        let channels = self.format.channels();
        for (x, y) in points {
            let index = (y - self.area.top) * self.area.width() + x - self.area.left;
            let pixel = &mut self.pixels[index * channels..][..channels];
            for (channel, value) in pixel.iter_mut().enumerate() {
                *value = level(x, y, channel);
            }
        }
    }

    fn output(self) -> InpaintOutput {
        let size = PixelSize::new(self.area.width() as u32, self.area.height() as u32)
            .expect("el recorte tiene área");
        InpaintOutput {
            origin: PixelPoint {
                x: self.area.left as u32,
                y: self.area.top as u32,
            },
            pixels: OwnedImage::new(size, self.format, self.pixels)
                .expect("el búfer es del recorte"),
        }
    }
}

fn grow(area: Area, margin: u8, page: Area) -> Area {
    let reach = Reach {
        across: margin,
        down: margin,
    };
    reach.grow(area, page)
}
