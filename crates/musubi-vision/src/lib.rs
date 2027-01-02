//! Inferencia local con ONNX Runtime (§6.4).
//!
//! [`Runtime`] carga la biblioteca una vez por proceso y reparte un único grupo
//! de hilos entre todos los modelos. Cada módulo de modelo documenta sus
//! tensores y ofrece `open`, que comprueba la huella y el contrato, y `check`,
//! que compara el modelo con su caso conocido:
//!
//! - [`comic_detector`]: cajas de globos y textos.
//! - [`manga_ocr`]: codificador, atención cruzada y paso del descodificador.
//! - [`MangaOcr`]: adaptador de esos tres modelos, con carga diferida.
//! - [`paddle_ocr`]: detector de líneas y reconocedor de inglés.
//! - [`PaddleOcr`]: adaptador de esos dos modelos, con carga diferida.
//! - [`lama_manga`]: relleno de tramas y dibujo.
//! - [`HybridInpainter`]: rellenos plano y de degradado, y adaptador de ese modelo, con
//!   carga diferida.
//! - [`detector`]: adaptador del dominio, con carga diferida y máscara de texto.
//! - [`ClassicBubbleSegmenter`]: interior de los globos, sin modelo.
//! - [`ClassicPanelDetector`]: viñetas, sin modelo.
//! - [`HeuristicClassifier`]: tipo de cada región, sin modelo.
//! - [`is_background_flat`]: si el fondo de un texto es liso.
//! - [`authorized_area`] y [`compose`]: qué se puede limpiar y su copia en el arte.
//! - [`identity`]: modelo mínimo para ensayar la instalación.
//!
//! **Bloqueo.** Cargar la biblioteca, abrir un modelo, ejecutarlo y consultar su
//! proveedor bloquean el hilo que llama. La primera apertura con un acelerador
//! puede tardar decenas de segundos. Hay que llamarlos fuera de los trabajadores
//! asíncronos (§3.2).
//!
//! Ningún mensaje de error lleva rutas: identifican el recurso por su `id` en
//! `models/manifest.toml`.

pub mod comic_detector;
pub mod detector;
pub mod identity;
pub mod lama_manga;
pub mod manga_ocr;
pub mod paddle_ocr;

mod background;
mod bubble;
mod classify;
mod clean;
mod detections;
mod english;
mod inpaint;
mod known;
mod lazy;
mod model;
mod ocr;
mod onnx;
mod panels;
mod provider;
mod raster;
mod resize;
mod resource;
mod runtime;
mod tensor;
mod text_mask;

#[cfg(test)]
mod tests;

pub use background::is_background_flat;
pub use bubble::{BUBBLE_SEG_VERSION, ClassicBubbleSegmenter};
pub use classify::{CLASSIFY_VERSION, HeuristicClassifier};
pub use clean::{
    AuthorizedArea, CLEAN_VERSION, PatchArea, ProtectedZone, TextInBubble, authorized_area,
    compose, crop, patch_area, restore, text_in_bubble,
};
pub use detector::ComicTextDetector;
pub use english::{PaddleOcr, PaddleOcrFiles};
pub use inpaint::{HybridInpainter, InpaintSettings, InvalidUniformPercent};
pub use known::{CheckError, Mismatch};
pub use lazy::{InferenceConfig, LoadError, default_threads};
pub use model::{Model, ModelError, ModelSpec};
pub use ocr::{MangaOcr, MangaOcrFiles};
pub use panels::{ClassicPanelDetector, PANELS_VERSION};
pub use provider::{AssignedNodes, AttemptError, Provider, ProviderReport, UnknownProvider};
pub use runtime::{ONNXRUNTIME_SHA256, Runtime, RuntimeError};
pub use tensor::{
    Dim, ElementType, Input, Tensor, TensorData, TensorProblem, TensorSpec, TensorView,
};
