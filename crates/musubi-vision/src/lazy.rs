//! Modelos que se abren la primera vez que hacen falta.

use std::fmt;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::thread;

use thiserror::Error;

use crate::model::{Model, ModelError};
use crate::provider::Provider;
use crate::runtime::{Runtime, RuntimeError};

/// Hilos de inferencia por defecto: la mitad de los lógicos, entre 1 y 4.
///
/// Los hilos son un único grupo del proceso y cada modelo atiende las ejecuciones
/// de una en una, así que dos tareas de CPU a la vez no duplican el grupo: la otra
/// mitad del equipo queda para ellas y para la interfaz.
pub fn default_threads() -> NonZeroU16 {
    let logical = thread::available_parallelism().map_or(1, |count| count.get());
    let threads = (logical / 2).clamp(1, MAX_DEFAULT_THREADS.into());
    NonZeroU16::new(threads as u16).unwrap_or(NonZeroU16::MIN)
}

/// Más hilos casi no aceleran el detector (medido en S3.2).
const MAX_DEFAULT_THREADS: u16 = 4;

/// Biblioteca, hilos y proveedor con los que se abre un modelo. Todos los
/// adaptadores de un proceso tienen que usar la misma biblioteca y los mismos
/// hilos ([`Runtime::load`]).
#[derive(Clone, PartialEq, Eq)]
pub struct InferenceConfig {
    /// Ruta absoluta de la biblioteca ONNX Runtime instalada.
    pub library: PathBuf,
    pub threads: NonZeroU16,
    pub provider: Provider,
}

impl InferenceConfig {
    /// CPU con [`default_threads`].
    pub fn new(library: PathBuf) -> Self {
        Self {
            library,
            threads: default_threads(),
            provider: Provider::Cpu,
        }
    }
}

/// No muestra la ruta.
impl fmt::Debug for InferenceConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InferenceConfig")
            .field("threads", &self.threads)
            .field("provider", &self.provider)
            .finish_non_exhaustive()
    }
}

/// Por qué no se pudo cargar un modelo. Los mensajes no llevan rutas.
#[derive(Debug, Error)]
pub enum LoadError {
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    #[error(transparent)]
    Model(#[from] ModelError),
}

type Loader<M> = dyn Fn() -> Result<M, LoadError> + Send + Sync;

/// Modelo que se carga una vez. Conserva el resultado, también si es un error:
/// reponer un archivo exige crear otro adaptador.
pub(crate) struct Lazy<M> {
    load: Box<Loader<M>>,
    result: OnceLock<Result<M, LoadError>>,
}

impl<M> Lazy<M> {
    pub(crate) fn new(load: impl Fn() -> Result<M, LoadError> + Send + Sync + 'static) -> Self {
        Self {
            load: Box::new(load),
            result: OnceLock::new(),
        }
    }

    /// Carga el modelo si nadie lo ha hecho. Si otro hilo lo está cargando,
    /// espera a que termine.
    pub(crate) fn get(&self) -> Result<&M, &LoadError> {
        self.result
            .get_or_init(|| {
                (self.load)().inspect_err(|cause| {
                    tracing::info!(%cause, "no se pudo cargar un modelo");
                })
            })
            .as_ref()
    }

    /// Resultado de la carga, sin cargar ni esperar.
    pub(crate) fn loaded(&self) -> Option<Result<&M, &LoadError>> {
        self.result.get().map(Result::as_ref)
    }

    pub(crate) fn is_loaded(&self) -> bool {
        matches!(self.loaded(), Some(Ok(_)))
    }

    pub(crate) fn error(&self) -> Option<&LoadError> {
        self.loaded()?.err()
    }
}

impl Lazy<Model> {
    /// `open` recibe el entorno ya cargado y el proveedor pedido.
    pub(crate) fn model(
        config: InferenceConfig,
        open: impl Fn(&Runtime, Provider) -> Result<Model, ModelError> + Send + Sync + 'static,
    ) -> Self {
        Self::new(move || {
            let runtime = Runtime::load(&config.library, config.threads)?;
            Ok(open(&runtime, config.provider)?)
        })
    }
}
