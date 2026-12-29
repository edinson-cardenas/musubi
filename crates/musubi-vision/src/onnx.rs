//! Sesiones de ONNX Runtime.

use std::ptr;

use ort::AsPointer;
use ort::environment::Environment;
use ort::ep::{self, ExecutionProviderDispatch};
use ort::logging::LogLevel;
use ort::session::builder::SessionBuilder;
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Outlet, PrimitiveTensorElementType, TensorRef, ValueType};

use crate::model::InferenceBackend;
use crate::provider::{AssignedNodes, AttemptError, Provider};
use crate::resource::LocalFile;
use crate::runtime::{Runtime, read_text};
use crate::tensor::{
    DeclaredTensor, ElementType, Input, Tensor, TensorData, TensorProblem, TensorSpec, TensorView,
};

/// Abre sesiones de un archivo ya comprobado.
pub(crate) struct OnnxBackend {
    environment: Environment,
    id: &'static str,
    file: LocalFile,
}

impl OnnxBackend {
    pub(crate) fn new(runtime: &Runtime, id: &'static str, file: LocalFile) -> Self {
        Self {
            environment: runtime.environment.clone(),
            id,
            file,
        }
    }

    fn configure(&self, provider: Provider) -> ort::Result<SessionBuilder> {
        let builder = Session::builder(&self.environment)?
            .with_parallel_execution(false)?
            // DirectML no admite patrones de memoria.
            .with_memory_pattern(provider != Provider::DirectMl)?
            // Los errores ya se devuelven.
            .with_log_level(LogLevel::Fatal)?
            .with_config_entry("session.record_ep_graph_assignment_info", "1")?;
        Ok(builder)
    }

    fn error<R>(&self, operation: &'static str, source: &ort::Error<R>) -> AttemptError {
        AttemptError::Onnx {
            operation,
            message: describe(source, Some((&self.file.path().to_string_lossy(), self.id))),
        }
    }
}

impl InferenceBackend for OnnxBackend {
    type Session = Session;

    fn open(&self, provider: Provider) -> Result<Session, AttemptError> {
        let dispatch = provider_dispatch(provider)?.error_on_failure();
        let mut builder = self
            .configure(provider)
            .map_err(|source| self.error("configurar la sesión", &source))?
            .with_execution_providers([dispatch])
            .map_err(|source| self.error("registrar el proveedor", &source))?;
        builder
            .commit_from_file(self.file.path())
            .map_err(|source| self.error("abrir el modelo", &source))
    }

    fn declared(&self, session: &Session) -> (Vec<DeclaredTensor>, Vec<DeclaredTensor>) {
        let list = |outlets: &[Outlet]| outlets.iter().map(declared_tensor).collect();
        (list(session.inputs()), list(session.outputs()))
    }

    fn assigned_nodes(&self, session: &Session) -> Result<Vec<AssignedNodes>, AttemptError> {
        // SAFETY: la sesión está viva y se abrió con el registro del reparto.
        unsafe { read_assigned_nodes(session) }
            .map_err(|source| self.error("consultar el reparto de nodos", &source))
    }

    fn run(
        &self,
        session: &mut Session,
        inputs: &[Input<'_>],
        outputs: &[TensorSpec],
    ) -> Result<Vec<Tensor>, AttemptError> {
        let inputs = inputs
            .iter()
            .map(|(name, view)| Ok((*name, input_value(view)?)))
            .collect::<ort::Result<Vec<_>>>()
            .map_err(|source| self.error("preparar las entradas", &source))?;
        let values = session
            .run(inputs)
            .map_err(|source| self.error("ejecutar el modelo", &source))?;
        outputs
            .iter()
            .map(|spec| {
                let value = values.get(spec.name).ok_or_else(|| {
                    AttemptError::UnexpectedOutput(TensorProblem::Missing {
                        name: spec.name.to_owned(),
                    })
                })?;
                output_tensor(value, spec.element)
                    .map_err(|source| self.error("leer las salidas", &source))
            })
            .collect()
    }
}

fn declared_tensor(outlet: &Outlet) -> DeclaredTensor {
    let name = outlet.name().to_owned();
    match outlet.dtype() {
        ValueType::Tensor { ty, shape, .. } => DeclaredTensor {
            name,
            element: ty.to_string(),
            shape: shape.iter().map(|&dim| usize::try_from(dim).ok()).collect(),
        },
        _ => DeclaredTensor {
            name,
            element: "de otra clase".to_owned(),
            shape: Vec::new(),
        },
    }
}

fn input_value<'a>(view: &TensorView<'a>) -> ort::Result<SessionInputValue<'a>> {
    Ok(match *view {
        TensorView::F32 { shape, data } => TensorRef::from_array_view((shape, data))?.into(),
        TensorView::I64 { shape, data } => TensorRef::from_array_view((shape, data))?.into(),
    })
}

fn output_tensor(value: &DynValue, element: ElementType) -> ort::Result<Tensor> {
    fn copy<T: PrimitiveTensorElementType + Clone>(
        value: &DynValue,
    ) -> ort::Result<(Vec<usize>, Vec<T>)> {
        let (shape, data) = value.try_extract_tensor::<T>()?;
        // Un tensor real no tiene dimensiones negativas.
        Ok((
            shape.iter().map(|&dim| dim as usize).collect(),
            data.to_vec(),
        ))
    }
    Ok(match element {
        ElementType::F32 => {
            let (shape, data) = copy(value)?;
            Tensor {
                shape,
                data: TensorData::F32(data),
            }
        }
        ElementType::I64 => {
            let (shape, data) = copy(value)?;
            Tensor {
                shape,
                data: TensorData::I64(data),
            }
        }
    })
}

/// Cuenta los nodos por proveedor.
///
/// # Safety
/// La sesión tiene que haberse abierto con
/// `session.record_ep_graph_assignment_info`.
unsafe fn read_assigned_nodes(session: &Session) -> ort::Result<Vec<AssignedNodes>> {
    let api = ort::api();
    let mut subgraphs = ptr::null();
    let mut count = 0;
    let mut groups: Vec<AssignedNodes> = Vec::new();
    // SAFETY: los punteros de salida son válidos. Las listas y los nombres son
    // de la sesión, que sigue viva; solo se leen si la llamada tuvo éxito.
    unsafe {
        ort::Error::result_from_status((api.Session_GetEpGraphAssignmentInfo)(
            session.ptr(),
            &mut subgraphs,
            &mut count,
        ))?;
        for i in 0..count {
            let subgraph = *subgraphs.add(i);
            let mut name = ptr::null();
            ort::Error::result_from_status((api.EpAssignedSubgraph_GetEpName)(
                subgraph, &mut name,
            ))?;
            let mut nodes = ptr::null();
            let mut length = 0;
            ort::Error::result_from_status((api.EpAssignedSubgraph_GetNodes)(
                subgraph,
                &mut nodes,
                &mut length,
            ))?;
            let provider = read_text(name).unwrap_or_default();
            match groups.iter_mut().find(|group| group.provider == provider) {
                Some(group) => group.nodes += length,
                None => groups.push(AssignedNodes {
                    provider,
                    nodes: length,
                }),
            }
        }
    }
    Ok(groups)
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
    let available = E::is_available().map_err(|source| AttemptError::Onnx {
        operation: "consultar los proveedores disponibles",
        message: describe(&source, None),
    })?;
    if !available {
        return Err(AttemptError::ProviderUnavailable { provider });
    }
    Ok(dispatch)
}

/// Código y mensaje de un error de ONNX Runtime, sin rutas. `resource` es la
/// ruta que se sustituye por el identificador del recurso.
pub(crate) fn describe<R>(error: &ort::Error<R>, resource: Option<(&str, &str)>) -> String {
    let message = without_paths(error.message(), resource);
    if message.is_empty() {
        format!("{:?}", error.code())
    } else {
        format!("{:?}: {message}", error.code())
    }
}

/// Primera línea del mensaje. Se corta donde empieza una ruta: puede contener
/// espacios, así que no se sabe dónde termina.
pub(crate) fn without_paths(message: &str, resource: Option<(&str, &str)>) -> String {
    let mut message = message.lines().next().unwrap_or_default().to_owned();
    if let Some((path, id)) = resource {
        message = message.replace(path, id);
    }
    let bytes = message.as_bytes();
    // `/` también aparece en los nombres de los nodos, que van entre comillas
    // simples: solo empieza una ruta tras un espacio o una comilla doble.
    let start = (0..bytes.len()).find(|&i| match bytes[i] {
        b'\\' => true,
        b':' => matches!(bytes.get(i + 1), Some(b'/')),
        b'/' => i == 0 || matches!(bytes[i - 1], b' ' | b'"' | b'('),
        _ => false,
    });
    if let Some(start) = start {
        // La unidad y el primer nombre van antes de la barra.
        let word = message[..start].rfind([' ', '"', '\'', '(']);
        message.truncate(word.map_or(0, |space| space + 1));
    }
    message.trim_end().to_owned()
}
