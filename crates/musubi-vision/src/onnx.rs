use std::{
    ffi::{CStr, c_char},
    path::{Path, PathBuf},
    sync::Mutex,
};

use libloading::Library;
use ort::{
    environment::Environment,
    ep::{self, ExecutionProviderDispatch},
    session::{Session, builder::GraphOptimizationLevel},
    sys::{ORT_API_VERSION, OrtApi, OrtApiBase},
    value::Tensor,
};
use thiserror::Error;

use crate::{
    AttemptError, IDENTITY_INPUT, IDENTITY_SHAPE, InferenceBackend, Provider, VisionError,
};

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("No se pudo resolver la ruta del runtime ONNX {path}: {source}")]
    Path {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("No se pudo cargar el runtime ONNX {path}: {source}")]
    Load {
        path: PathBuf,
        #[source]
        source: libloading::Error,
    },
    #[error("El runtime ONNX {path} no exporta OrtGetApiBase: {source}")]
    EntryPoint {
        path: PathBuf,
        #[source]
        source: libloading::Error,
    },
    #[error("El runtime ONNX {path} devolvió una versión inválida")]
    InvalidVersion { path: PathBuf },
    #[error("El runtime ONNX {path} tiene versión {found} y se requiere 1.31.x")]
    Version { path: PathBuf, found: String },
    #[error("El runtime ONNX {path} no ofrece la API {ORT_API_VERSION}")]
    MissingApi { path: PathBuf },
    #[error("El runtime ONNX {path} devolvió información de compilación inválida")]
    InvalidBuildInfo { path: PathBuf },
    #[error("El proceso ya cargó el runtime ONNX {active}; se solicitó {requested}")]
    RuntimeConflict { active: PathBuf, requested: PathBuf },
    #[error("La API de ONNX Runtime ya fue configurada en este proceso")]
    ApiConflict,
    #[error("El registro del runtime ONNX quedó en estado inválido")]
    State,
}

struct Runtime {
    path: PathBuf,
    version: String,
    build_info: String,
    environment: Option<Environment>,
    // ort conserva punteros a la biblioteca incluso si la creación del entorno falla.
    _library: Library,
}

static RUNTIME: Mutex<Option<Runtime>> = Mutex::new(None);

pub(crate) struct OnnxBackend {
    environment: Environment,
    pub(crate) runtime_version: String,
    pub(crate) runtime_build: String,
}

impl OnnxBackend {
    /// El llamador debe confiar en la biblioteca y sus dependencias nativas.
    pub(crate) unsafe fn new(runtime_path: &Path) -> Result<Self, VisionError> {
        let path = runtime_path
            .canonicalize()
            .map_err(|source| RuntimeError::Path {
                path: runtime_path.to_owned(),
                source,
            })?;
        let mut loaded = RUNTIME.lock().map_err(|_| RuntimeError::State)?;
        let runtime = match loaded.as_mut() {
            Some(runtime) => {
                ensure_same_runtime(&runtime.path, &path)?;
                runtime
            }
            None => {
                // SAFETY: El llamador proporciona una biblioteca y dependencias de confianza.
                let library =
                    unsafe { load_library(&path) }.map_err(|source| RuntimeError::Load {
                        path: path.clone(),
                        source,
                    })?;
                // SAFETY: La biblioteca de confianza implementa la interfaz nativa de ONNX.
                let (version, api) = unsafe { read_api(&library, &path) }?;
                // SAFETY: GetBuildInfoString devuelve un puntero nulo o una cadena C
                // válida mientras la biblioteca siga cargada.
                let build_info = unsafe { read_build_info((api.GetBuildInfoString)(), &path) }?;
                if !ort::set_api(api) {
                    return Err(RuntimeError::ApiConflict.into());
                }
                loaded.insert(Runtime {
                    path,
                    version,
                    build_info,
                    environment: None,
                    _library: library,
                })
            }
        };

        let environment = match &runtime.environment {
            Some(environment) => environment,
            None => runtime.environment.insert(
                ort::init()
                    .with_name("musubi")
                    .with_telemetry(false)
                    .build()
                    .map_err(|source| VisionError::Initialize {
                        message: source.to_string(),
                    })?,
            ),
        };

        Ok(Self {
            environment: environment.clone(),
            runtime_version: runtime.version.clone(),
            runtime_build: runtime.build_info.clone(),
        })
    }
}

fn ensure_same_runtime(active: &Path, requested: &Path) -> Result<(), RuntimeError> {
    if active != requested {
        return Err(RuntimeError::RuntimeConflict {
            active: active.to_owned(),
            requested: requested.to_owned(),
        });
    }
    Ok(())
}

/// `build_info` debe ser nulo o apuntar a una cadena C válida para esta llamada.
unsafe fn read_build_info(build_info: *const c_char, path: &Path) -> Result<String, RuntimeError> {
    let invalid = || RuntimeError::InvalidBuildInfo {
        path: path.to_owned(),
    };
    if build_info.is_null() {
        return Err(invalid());
    }
    // SAFETY: El puntero no es nulo y el llamador garantiza que la cadena C es válida.
    unsafe { CStr::from_ptr(build_info) }
        .to_str()
        .map(str::to_owned)
        .map_err(|_| invalid())
}

#[cfg(windows)]
unsafe fn load_library(path: &Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library as WindowsLibrary,
    };

    // SAFETY: The caller supplies a trusted runtime. Its canonical path is absolute,
    // and the loader searches its directory and System32 for imported libraries.
    unsafe {
        WindowsLibrary::load_with_flags(
            path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map(Into::into)
}

#[cfg(not(windows))]
unsafe fn load_library(path: &Path) -> Result<Library, libloading::Error> {
    // SAFETY: The caller supplies a trusted runtime at a canonical, absolute path.
    unsafe { Library::new(path) }
}

unsafe fn read_api(library: &Library, path: &Path) -> Result<(String, OrtApi), RuntimeError> {
    type GetApiBase = unsafe extern "system" fn() -> *const OrtApiBase;
    // SAFETY: The ONNX Runtime C headers specify the symbol and its ABI. The library
    // owns all returned pointers and stays loaded while we read them.
    let get_api_base =
        unsafe { library.get::<GetApiBase>(b"OrtGetApiBase\0") }.map_err(|source| {
            RuntimeError::EntryPoint {
                path: path.to_owned(),
                source,
            }
        })?;
    let base = unsafe { get_api_base().as_ref() }.ok_or_else(|| RuntimeError::MissingApi {
        path: path.to_owned(),
    })?;

    // SAFETY: GetVersionString returns a runtime-owned, NUL-terminated UTF-8 string.
    let version = unsafe { (base.GetVersionString)() };
    let invalid_version = || RuntimeError::InvalidVersion {
        path: path.to_owned(),
    };
    if version.is_null() {
        return Err(invalid_version());
    }
    let version = unsafe { CStr::from_ptr(version) }
        .to_str()
        .map_err(|_| invalid_version())?;
    if !version
        .strip_prefix("1.31.")
        .is_some_and(|patch| patch.parse::<u32>().is_ok())
    {
        return Err(RuntimeError::Version {
            path: path.to_owned(),
            found: version.to_owned(),
        });
    }

    // SAFETY: A non-null result points to the C API table for the requested header version.
    let api = unsafe { (base.GetApi)(ORT_API_VERSION).as_ref() }.ok_or_else(|| {
        RuntimeError::MissingApi {
            path: path.to_owned(),
        }
    })?;
    Ok((version.to_owned(), api.clone()))
}

impl InferenceBackend for OnnxBackend {
    fn run_identity(&self, model: &Path, provider: Provider) -> Result<[f32; 4], AttemptError> {
        let dispatch = provider_dispatch(provider)?.error_on_failure();
        let mut options = Session::builder(&self.environment)
            .map_err(|source| ort_error("crear las opciones de sesión", source))?
            // Conservar el nodo Identity permite comprobar la asignación del proveedor.
            .with_optimization_level(GraphOptimizationLevel::Disable)
            .map_err(|source| ort_error("desactivar la optimización del grafo", source))?;
        if provider != Provider::Cpu {
            options = options.with_disable_cpu_fallback().map_err(|source| {
                ort_error("exigir el proveedor sin respaldo CPU interno", source)
            })?;
        }
        if provider == Provider::DirectMl {
            options = options
                .with_parallel_execution(false)
                .map_err(|source| ort_error("configurar ejecución secuencial", source))?
                .with_memory_pattern(false)
                .map_err(|source| ort_error("desactivar patrones de memoria", source))?;
        }
        let mut session = options
            .with_execution_providers([dispatch])
            .map_err(|source| ort_error("registrar el proveedor", source))?
            .commit_from_file(model)
            .map_err(|source| ort_error("crear la sesión del modelo Identity", source))?;

        if !matches!((session.inputs(), session.outputs()), ([input], [output])
            if input.name() == "x" && output.name() == "y")
        {
            return Err(AttemptError::UnexpectedModelInterface);
        }
        let input = Tensor::from_array((IDENTITY_SHAPE, IDENTITY_INPUT.to_vec()))
            .map_err(|source| ort_error("crear la entrada Identity", source))?;
        let outputs = session
            .run(ort::inputs!["x" => input])
            .map_err(|source| ort_error("ejecutar Identity", source))?;
        let (shape, values) = outputs
            .get("y")
            .ok_or(AttemptError::UnexpectedModelInterface)?
            .try_extract_tensor::<f32>()
            .map_err(|source| ort_error("leer la salida Identity", source))?;

        if shape.as_ref() == IDENTITY_SHAPE
            && values
                .iter()
                .map(|value| value.to_bits())
                .eq(IDENTITY_INPUT.map(f32::to_bits))
            && let Ok(output) = values.try_into()
        {
            return Ok(output);
        }
        Err(AttemptError::UnexpectedOutput {
            shape: shape.to_vec(),
            data: values.to_vec(),
        })
    }
}

fn provider_dispatch(provider: Provider) -> Result<ExecutionProviderDispatch, AttemptError> {
    match provider {
        Provider::Cpu => Ok(ep::CPU::default().build()),
        #[cfg(all(windows, feature = "directml"))]
        Provider::DirectMl => {
            require_provider::<ep::DirectML>(provider, ep::DirectML::default().build())
        }
        #[cfg(all(any(target_os = "windows", target_os = "linux"), feature = "cuda"))]
        Provider::Cuda => require_provider::<ep::CUDA>(provider, ep::CUDA::default().build()),
        #[cfg(not(all(windows, feature = "directml")))]
        Provider::DirectMl if !cfg!(windows) => Err(AttemptError::UnsupportedPlatform { provider }),
        #[cfg(not(all(any(target_os = "windows", target_os = "linux"), feature = "cuda")))]
        Provider::Cuda if !cfg!(any(target_os = "windows", target_os = "linux")) => {
            Err(AttemptError::UnsupportedPlatform { provider })
        }
        #[cfg(not(all(windows, feature = "directml")))]
        Provider::DirectMl => Err(AttemptError::FeatureDisabled { provider }),
        #[cfg(not(all(any(target_os = "windows", target_os = "linux"), feature = "cuda")))]
        Provider::Cuda => Err(AttemptError::FeatureDisabled { provider }),
    }
}

#[cfg(any(
    all(windows, feature = "directml"),
    all(any(target_os = "windows", target_os = "linux"), feature = "cuda"),
))]
fn require_provider<E: ep::ExecutionProvider>(
    provider: Provider,
    dispatch: ExecutionProviderDispatch,
) -> Result<ExecutionProviderDispatch, AttemptError> {
    if !E::is_available()
        .map_err(|source| ort_error("consultar los proveedores disponibles", source))?
    {
        return Err(AttemptError::ProviderUnavailable { provider });
    }
    Ok(dispatch)
}

fn ort_error<R>(operation: &'static str, source: ort::Error<R>) -> AttemptError {
    AttemptError::Onnx {
        operation,
        message: format!("{:?}: {}", source.code(), source.message()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_or_non_utf8_build_info() {
        let path = Path::new("onnxruntime.dll");
        for build_info in [std::ptr::null(), c"\xff".as_ptr()] {
            // SAFETY: Se pasa un puntero nulo o una cadena C estática.
            let error = unsafe { read_build_info(build_info, path) }.unwrap_err();
            assert!(
                matches!(error, RuntimeError::InvalidBuildInfo { path: actual } if actual == path)
            );
        }
    }

    #[test]
    fn rejects_a_different_runtime_after_initialization() {
        let active = Path::new("cpu/onnxruntime.dll");
        let requested = Path::new("gpu/onnxruntime.dll");

        ensure_same_runtime(active, active).unwrap();
        let error = ensure_same_runtime(active, requested).unwrap_err();
        assert!(matches!(error, RuntimeError::RuntimeConflict {
            active: actual_active,
            requested: actual_requested,
        } if actual_active == active && actual_requested == requested));
    }
}
