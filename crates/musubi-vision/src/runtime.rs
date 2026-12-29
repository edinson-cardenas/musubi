//! Biblioteca ONNX Runtime: comprobación, carga y grupo de hilos del proceso.

use std::ffi::{CStr, c_char};
use std::io;
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use libloading::Library;
use ort::environment::{Environment, GlobalThreadPoolOptions};
use ort::logging::LogLevel;
use ort::sys::{ORT_API_VERSION, OrtApi, OrtApiBase};
use thiserror::Error;

use crate::onnx::describe;
use crate::resource::{FileFailure, LocalFile};

/// SHA-256 de la única biblioteca que [`Runtime::load`] admite en esta
/// plataforma, en hexadecimal, o `None` si la plataforma no tiene ninguna.
///
/// Está en el programa y no en `models/manifest.toml` porque esa carpeta se
/// busca donde se ejecuta Musubi: una carpeta ajena podría traer su propia
/// biblioteca con su propia huella.
pub const ONNXRUNTIME_SHA256: Option<&str> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some("417bed96648ef4c6b5b9df0f7518350c7315bfbda702bc29dcf6296061156c8c")
} else {
    None
};

/// Error al preparar ONNX Runtime. Los mensajes no llevan rutas.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RuntimeError {
    #[error("falta la biblioteca ONNX Runtime. Ejecuta `musubi init-models` para instalarla")]
    Missing,
    #[error(
        "la biblioteca ONNX Runtime no es la esperada: su SHA-256 no coincide. Ejecuta \
         `musubi init-models` para reponerla"
    )]
    FingerprintMismatch,
    /// No hay una versión fijada, así que instalarla no lo resuelve.
    #[error("no hay una biblioteca ONNX Runtime para esta plataforma")]
    UnsupportedPlatform,
    #[error(
        "la biblioteca ONNX Runtime tiene que indicarse con una ruta absoluta de un disco de este \
         equipo"
    )]
    NotLocal,
    #[error("no se pudo leer la biblioteca ONNX Runtime ({0})")]
    Unreadable(io::ErrorKind),
    #[error(
        "no se pudo cargar la biblioteca ONNX Runtime. En Windows necesita Microsoft Visual C++ \
         Redistributable 2015-2022 (x64)"
    )]
    Unloadable,
    #[error("la biblioteca indicada no es ONNX Runtime")]
    NotOnnxRuntime,
    #[error("ONNX Runtime tiene la versión {found} y se requiere 1.31.x")]
    Version { found: String },
    #[error("ONNX Runtime no ofrece la API {ORT_API_VERSION}")]
    MissingApi,
    #[error("el proceso ya usa otra biblioteca ONNX Runtime")]
    LibraryConflict,
    #[error("el proceso ya usa {active} hilos de inferencia y se pidieron {requested}")]
    ThreadLimitConflict {
        active: NonZeroU16,
        requested: NonZeroU16,
    },
    #[error("no se pudo iniciar ONNX Runtime: {message}")]
    Initialize { message: String },
}

impl From<FileFailure> for RuntimeError {
    fn from(failure: FileFailure) -> Self {
        match failure {
            FileFailure::Missing => Self::Missing,
            FileFailure::NotLocal => Self::NotLocal,
            FileFailure::Unreadable(kind) => Self::Unreadable(kind),
        }
    }
}

/// ONNX Runtime cargado, con un solo grupo de hilos para todo el proceso.
///
/// La primera carga fija la biblioteca y el límite de hilos hasta que termina el
/// proceso. El hilo que llama a [`Model::run`](crate::Model::run) también
/// trabaja: `threads` incluye uno, y cada modelo más que se ejecute a la vez
/// suma el hilo de quien lo llama. La telemetría está desactivada.
#[derive(Debug, Clone)]
pub struct Runtime {
    pub(crate) environment: Environment,
    version: String,
    build_info: String,
    threads: NonZeroU16,
}

struct Loaded {
    /// El archivo sigue bloqueado mientras la biblioteca está cargada.
    file: LocalFile,
    version: String,
    build_info: String,
    environment: Option<(Environment, NonZeroU16)>,
    // ort conserva punteros a la biblioteca incluso si la creación del entorno falla.
    _library: Library,
}

static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);

/// Dónde se buscan las bibliotecas que necesita ONNX Runtime.
#[derive(Clone, Copy)]
enum Dependencies {
    /// Solo en el sistema: las de su carpeta no se han comprobado.
    System,
    /// También en su carpeta, donde un acelerador trae las suyas.
    Folder,
}

impl Runtime {
    /// Carga la biblioteca instalada si su huella es [`ONNXRUNTIME_SHA256`].
    ///
    /// La ruta se comprueba siempre, aunque ya esté cargada. Pedir otro límite
    /// de hilos u otra biblioteca después de la primera carga es un error.
    ///
    /// Lee y carga la biblioteca en el hilo que llama: fuera de los trabajadores
    /// asíncronos.
    pub fn load(library: &Path, threads: NonZeroU16) -> Result<Self, RuntimeError> {
        let file = verify(library, ONNXRUNTIME_SHA256)?;
        // SAFETY: la huella identifica la biblioteca oficial de Microsoft, el
        // archivo está bloqueado y sus dependencias salen del sistema.
        unsafe { Self::start(file, threads, Dependencies::System) }
    }

    /// Carga una biblioteca sin comprobar su huella. Es para las aceleradas, que
    /// aún no están fijadas.
    ///
    /// # Safety
    /// Quien llama debe confiar en la biblioteca y en las que haya en su carpeta:
    /// cargarlas ejecuta su código antes de comprobar la versión.
    pub unsafe fn load_unpinned(library: &Path, threads: NonZeroU16) -> Result<Self, RuntimeError> {
        let file = LocalFile::open(library)?;
        // SAFETY: lo garantiza quien llama.
        unsafe { Self::start(file, threads, Dependencies::Folder) }
    }

    /// Versión de ONNX Runtime.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Descripción de la compilación de ONNX Runtime.
    pub fn build_info(&self) -> &str {
        &self.build_info
    }

    /// Límite de hilos del grupo.
    pub fn threads(&self) -> NonZeroU16 {
        self.threads
    }

    /// # Safety
    /// La biblioteca y sus dependencias deben ser de confianza.
    unsafe fn start(
        file: LocalFile,
        threads: NonZeroU16,
        dependencies: Dependencies,
    ) -> Result<Self, RuntimeError> {
        let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
        let runtime = match loaded.as_mut() {
            Some(runtime) if runtime.file.path() != file.path() => {
                return Err(RuntimeError::LibraryConflict);
            }
            Some(runtime) => runtime,
            None => {
                // SAFETY: lo garantiza quien llama.
                let library = unsafe { load_library(file.path(), dependencies) }
                    .map_err(|_| RuntimeError::Unloadable)?;
                // SAFETY: una biblioteca de confianza cumple la interfaz de ONNX.
                let (version, api) = unsafe { read_api(&library) }?;
                // SAFETY: devuelve un puntero nulo o una cadena C válida
                // mientras la biblioteca siga cargada.
                let build_info = unsafe { read_text((api.GetBuildInfoString)()) }
                    .ok_or(RuntimeError::NotOnnxRuntime)?;
                if !ort::set_api(api) {
                    return Err(RuntimeError::LibraryConflict);
                }
                loaded.insert(Loaded {
                    file,
                    version,
                    build_info,
                    environment: None,
                    _library: library,
                })
            }
        };
        let environment = match &runtime.environment {
            Some((_, active)) if *active != threads => {
                return Err(RuntimeError::ThreadLimitConflict {
                    active: *active,
                    requested: threads,
                });
            }
            Some((environment, _)) => environment.clone(),
            None => {
                let environment =
                    create_environment(threads).map_err(|error| RuntimeError::Initialize {
                        message: describe(&error, None),
                    })?;
                runtime.environment.insert((environment, threads)).0.clone()
            }
        };
        Ok(Self {
            environment,
            version: runtime.version.clone(),
            build_info: runtime.build_info.clone(),
            threads,
        })
    }
}

/// Abre la biblioteca y comprueba su huella.
pub(crate) fn verify(path: &Path, expected: Option<&str>) -> Result<LocalFile, RuntimeError> {
    let expected = expected.ok_or(RuntimeError::UnsupportedPlatform)?;
    let file = LocalFile::open(path)?;
    if file.sha256()? != expected {
        return Err(RuntimeError::FingerprintMismatch);
    }
    Ok(file)
}

/// Los modelos se ejecutan en secuencia, así que basta un hilo entre
/// operaciones. Sin espera activa, el grupo no gasta CPU cuando no trabaja.
///
/// ONNX Runtime escribe rutas en su registro. Se descarta entero desde que se
/// crea el entorno, diga lo que diga `ORT_LOG`: los errores ya se devuelven. El
/// nivel se fija después solo para que no prepare mensajes que se descartan.
fn create_environment(threads: NonZeroU16) -> ort::Result<Environment> {
    let pool = GlobalThreadPoolOptions::default()
        .with_intra_threads(threads.get().into())?
        .with_inter_threads(1)?
        .with_spin_control(false)?;
    let environment = ort::init()
        .with_name("musubi")
        .with_telemetry(false)
        .with_global_thread_pool(pool)
        .with_logger(Arc::new(|_, _, _, _, _| {}))
        .build()?;
    environment.set_log_level(LogLevel::Fatal);
    Ok(environment)
}

#[cfg(windows)]
unsafe fn load_library(
    path: &Path,
    dependencies: Dependencies,
) -> Result<Library, libloading::Error> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library as WindowsLibrary,
    };

    let flags = match dependencies {
        Dependencies::System => LOAD_LIBRARY_SEARCH_SYSTEM32,
        Dependencies::Folder => LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    // SAFETY: quien llama confía en la biblioteca, y su ruta real es absoluta.
    unsafe { WindowsLibrary::load_with_flags(path, flags) }.map(Into::into)
}

#[cfg(not(windows))]
unsafe fn load_library(path: &Path, _: Dependencies) -> Result<Library, libloading::Error> {
    // SAFETY: quien llama confía en la biblioteca, y su ruta real es absoluta.
    unsafe { Library::new(path) }
}

/// # Safety
/// Si la biblioteca exporta `OrtGetApiBase`, debe cumplir la interfaz de ONNX.
unsafe fn read_api(library: &Library) -> Result<(String, OrtApi), RuntimeError> {
    type GetApiBase = unsafe extern "system" fn() -> *const OrtApiBase;
    // SAFETY: las cabeceras de ONNX Runtime definen el símbolo y su ABI. Los
    // punteros que devuelve son de la biblioteca, que sigue cargada al leerlos.
    let get_api_base = unsafe { library.get::<GetApiBase>(b"OrtGetApiBase\0") }
        .map_err(|_| RuntimeError::NotOnnxRuntime)?;
    let base = unsafe { get_api_base().as_ref() }.ok_or(RuntimeError::NotOnnxRuntime)?;

    // SAFETY: devuelve una cadena C de la biblioteca.
    let version = unsafe { read_text((base.GetVersionString)()) };
    let version = version.ok_or(RuntimeError::NotOnnxRuntime)?;
    if !is_supported(&version) {
        return Err(RuntimeError::Version { found: version });
    }

    // SAFETY: un puntero no nulo lleva a la tabla de la API de esa versión.
    let api = unsafe { (base.GetApi)(ORT_API_VERSION).as_ref() }.ok_or(RuntimeError::MissingApi)?;
    Ok((version, api.clone()))
}

pub(crate) fn is_supported(version: &str) -> bool {
    version
        .strip_prefix("1.31.")
        .is_some_and(|patch| patch.parse::<u32>().is_ok())
}

/// Copia un texto, o `None` si es nulo o no es UTF-8.
///
/// # Safety
/// `text` debe ser nulo o apuntar a una cadena C válida durante la llamada.
pub(crate) unsafe fn read_text(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: no es nulo y quien llama garantiza que la cadena es válida.
    let text = unsafe { CStr::from_ptr(text) };
    text.to_str().ok().map(str::to_owned)
}
