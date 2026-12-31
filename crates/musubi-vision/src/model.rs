//! Modelo abierto: contrato, sesión reutilizada y respaldo en CPU.

use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use musubi_domain::stages::AdapterFailure;
use thiserror::Error;

use crate::known::{CheckError, KnownCase};
use crate::onnx::OnnxBackend;
use crate::provider::{AssignedNodes, AttemptError, Provider, ProviderReport};
use crate::resource::{FileFailure, LocalFile};
use crate::runtime::Runtime;
use crate::tensor::{
    DeclaredTensor, Input, Sizes, Tensor, TensorProblem, TensorSpec, check_declared, check_values,
};

/// Modelo admitido. Su huella está en el programa y no se lee de
/// `models/manifest.toml`, que acompaña a los archivos y podría cambiarse con
/// ellos.
#[derive(Debug, PartialEq, Eq)]
pub struct ModelSpec {
    /// Identificador en `models/manifest.toml` y nombre del archivo instalado.
    pub id: &'static str,
    /// SHA-256 en hexadecimal.
    pub sha256: &'static str,
    pub inputs: &'static [TensorSpec],
    pub outputs: &'static [TensorSpec],
}

/// Error al abrir o ejecutar un modelo. Los mensajes no llevan rutas.
#[derive(Debug, Error)]
pub enum ModelError {
    #[error("falta el recurso {id}. Ejecuta `musubi init-models` para instalarlo")]
    Missing { id: &'static str },
    #[error("el recurso {id} tiene que indicarse con una ruta absoluta de un disco de este equipo")]
    NotLocal { id: &'static str },
    #[error("no se pudo leer el recurso {id} ({kind})")]
    Unreadable {
        id: &'static str,
        kind: io::ErrorKind,
    },
    #[error(
        "el recurso {id} no es el esperado: su SHA-256 no coincide. Ejecuta `musubi init-models` \
         para reponerlo"
    )]
    FingerprintMismatch { id: &'static str },
    /// El archivo es el fijado, así que reinstalarlo no lo resuelve.
    #[error("el modelo {id} no es compatible con esta versión de Musubi: {problem}")]
    IncompatibleContract {
        id: &'static str,
        problem: TensorProblem,
    },
    #[error("la entrada no es válida para el modelo {id}: {problem}")]
    InvalidInput {
        id: &'static str,
        problem: TensorProblem,
    },
    #[error("falló el modelo {id} en CPU: {cause}")]
    Cpu {
        id: &'static str,
        #[source]
        cause: AttemptError,
    },
    #[error("falló el modelo {id} con {provider} ({accelerator}) y también en CPU ({cpu})")]
    Fallback {
        id: &'static str,
        provider: Provider,
        accelerator: Box<AttemptError>,
        #[source]
        cpu: AttemptError,
    },
}

impl ModelError {
    /// Diagnóstico del dominio.
    pub(crate) fn failure(&self) -> AdapterFailure {
        match self {
            Self::InvalidInput { .. } | Self::IncompatibleContract { .. } => {
                AdapterFailure::InvalidData
            }
            Self::Cpu { .. } | Self::Fallback { .. } => AdapterFailure::Runtime,
            Self::Missing { .. }
            | Self::NotLocal { .. }
            | Self::Unreadable { .. }
            | Self::FingerprintMismatch { .. } => AdapterFailure::Unavailable,
        }
    }
}

impl FileFailure {
    /// Error del recurso `id`.
    pub(crate) fn of(self, id: &'static str) -> ModelError {
        match self {
            Self::Missing => ModelError::Missing { id },
            Self::NotLocal => ModelError::NotLocal { id },
            Self::Unreadable(kind) => ModelError::Unreadable { id, kind },
        }
    }
}

/// Motor que abre sesiones de un modelo. Aísla ONNX Runtime (§6.4).
pub(crate) trait InferenceBackend {
    type Session;

    fn open(&self, provider: Provider) -> Result<Self::Session, AttemptError>;

    /// Entradas y salidas que declara el archivo.
    fn declared(&self, session: &Self::Session) -> (Vec<DeclaredTensor>, Vec<DeclaredTensor>);

    fn assigned_nodes(&self, session: &Self::Session) -> Result<Vec<AssignedNodes>, AttemptError>;

    /// Devuelve las salidas en el orden de `outputs`.
    fn run(
        &self,
        session: &mut Self::Session,
        inputs: &[Input<'_>],
        outputs: &[TensorSpec],
    ) -> Result<Vec<Tensor>, AttemptError>;
}

/// Modelo listo para ejecutarse desde cualquier hilo.
///
/// Conserva una sesión y atiende las ejecuciones de una en una. El archivo
/// sigue bloqueado mientras exista, para poder volver a abrirlo en CPU.
///
/// Abrirlo, [`run`](Self::run) y [`providers`](Self::providers) bloquean el hilo
/// que llama: fuera de los trabajadores asíncronos.
pub struct Model(Engine<OnnxBackend>);

impl Model {
    /// Comprueba la huella, abre la sesión y contrasta el contrato. Con un
    /// acelerador, también ejecuta el caso conocido; si algo falla, usa CPU. La
    /// primera vez con un acelerador puede tardar decenas de segundos.
    pub(crate) fn open(
        runtime: &Runtime,
        spec: &'static ModelSpec,
        path: &Path,
        provider: Provider,
        case: &impl KnownCase,
    ) -> Result<Self, ModelError> {
        let id = spec.id;
        let file = LocalFile::open(path).map_err(|failure| failure.of(id))?;
        if file.sha256().map_err(|failure| failure.of(id))? != spec.sha256 {
            return Err(ModelError::FingerprintMismatch { id });
        }
        let backend = OnnxBackend::new(runtime, id, file);
        Engine::open(backend, spec, provider, case).map(Self)
    }

    pub fn spec(&self) -> &'static ModelSpec {
        self.0.spec
    }

    /// Proveedor actual. Cambia si una ejecución acelerada falla, así que espera
    /// a que termine la que esté en curso.
    pub fn providers(&self) -> ProviderReport {
        self.0.providers()
    }

    /// Ejecuta el modelo con todas sus entradas, en cualquier orden, y devuelve
    /// las salidas en el orden de [`ModelSpec::outputs`].
    ///
    /// Bloquea mientras termina la ejecución en curso de otro hilo y la propia.
    /// Si falla el acelerador, repite la ejecución en CPU y sigue en CPU.
    pub fn run(&self, inputs: &[Input<'_>]) -> Result<Vec<Tensor>, ModelError> {
        self.0.run(inputs)
    }

    pub(crate) fn check(&self, case: &impl KnownCase) -> Result<(), CheckError> {
        case.check(&mut |inputs: &[Input<'_>]| Ok(self.run(inputs)?))
    }
}

/// Política de apertura y respaldo, independiente del motor.
pub(crate) struct Engine<B: InferenceBackend> {
    spec: &'static ModelSpec,
    backend: B,
    state: Mutex<State<B::Session>>,
}

struct State<S> {
    /// `None` si falló el acelerador y tampoco se pudo abrir en CPU; la
    /// ejecución siguiente vuelve a intentarlo.
    session: Option<S>,
    providers: ProviderReport,
}

enum OpenFailure {
    Attempt(AttemptError),
    Contract(TensorProblem),
}

impl From<AttemptError> for OpenFailure {
    fn from(error: AttemptError) -> Self {
        Self::Attempt(error)
    }
}

impl<B: InferenceBackend> Engine<B> {
    pub(crate) fn open(
        backend: B,
        spec: &'static ModelSpec,
        requested: Provider,
        case: &impl KnownCase,
    ) -> Result<Self, ModelError> {
        let engine = Self {
            spec,
            backend,
            state: Mutex::new(State {
                session: None,
                providers: ProviderReport {
                    requested,
                    active: requested,
                    fallback: None,
                    nodes: Vec::new(),
                },
            }),
        };
        let mut state = engine.state();
        if requested != Provider::Cpu {
            match engine.open_accelerated(requested, case) {
                Ok((session, nodes)) => {
                    state.session = Some(session);
                    state.providers.nodes = nodes;
                }
                Err(OpenFailure::Attempt(cause)) => state.fall_back(cause),
                Err(OpenFailure::Contract(problem)) => return Err(engine.incompatible(problem)),
            }
        }
        engine.session(&mut state)?;
        let providers = &state.providers;
        tracing::info!(
            model = spec.id,
            requested = %providers.requested,
            active = %providers.active,
            nodes = ?providers.nodes,
            cause = providers.fallback.as_ref().map(tracing::field::display),
            "modelo cargado"
        );
        drop(state);
        Ok(engine)
    }

    pub(crate) fn run(&self, inputs: &[Input<'_>]) -> Result<Vec<Tensor>, ModelError> {
        // Se comprueba aquí para que una entrada incorrecta no se tome por un
        // fallo del acelerador.
        let mut sizes = Sizes::new();
        check_values(self.spec.inputs, inputs, &mut sizes).map_err(|problem| {
            ModelError::InvalidInput {
                id: self.spec.id,
                problem,
            }
        })?;
        let mut state = self.state();
        let first = self.attempt(self.session(&mut state)?, inputs, &sizes);
        match first {
            Ok(outputs) => return Ok(outputs),
            Err(cause) if state.providers.active == Provider::Cpu => {
                return Err(self.cpu_failure(&state.providers, cause));
            }
            Err(cause) => {
                tracing::warn!(
                    model = self.spec.id,
                    requested = %state.providers.requested,
                    active = %Provider::Cpu,
                    %cause,
                    "falló el acelerador y el modelo pasa a CPU"
                );
                state.fall_back(cause);
            }
        }
        let second = self.attempt(self.session(&mut state)?, inputs, &sizes);
        second.map_err(|cause| self.cpu_failure(&state.providers, cause))
    }

    pub(crate) fn providers(&self) -> ProviderReport {
        self.state().providers.clone()
    }

    fn state(&self) -> MutexGuard<'_, State<B::Session>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sesión actual; si no hay, la abre en CPU.
    fn session<'s>(
        &self,
        state: &'s mut State<B::Session>,
    ) -> Result<&'s mut B::Session, ModelError> {
        if state.session.is_none() {
            let session = match self.open_session(Provider::Cpu) {
                Ok(session) => session,
                Err(OpenFailure::Attempt(cause)) => {
                    return Err(self.cpu_failure(&state.providers, cause));
                }
                Err(OpenFailure::Contract(problem)) => return Err(self.incompatible(problem)),
            };
            // El reparto solo informa: en CPU no hace falta para ejecutar.
            state.providers.nodes = self.backend.assigned_nodes(&session).unwrap_or_default();
            state.session = Some(session);
        }
        Ok(state.session.as_mut().expect("la sesión se acaba de abrir"))
    }

    fn open_session(&self, provider: Provider) -> Result<B::Session, OpenFailure> {
        let session = self.backend.open(provider)?;
        let (inputs, outputs) = self.backend.declared(&session);
        check_declared(self.spec.inputs, &inputs)
            .and_then(|()| check_declared(self.spec.outputs, &outputs))
            .map_err(OpenFailure::Contract)?;
        Ok(session)
    }

    fn open_accelerated(
        &self,
        provider: Provider,
        case: &impl KnownCase,
    ) -> Result<(B::Session, Vec<AssignedNodes>), OpenFailure> {
        let mut session = self.open_session(provider)?;
        let nodes = self.backend.assigned_nodes(&session)?;
        // Un proveedor registrado puede no aceptar ningún nodo.
        let assigned =
            |group: &AssignedNodes| group.provider == provider.onnx_name() && group.nodes > 0;
        if !nodes.iter().any(assigned) {
            return Err(AttemptError::NoAssignedNodes { provider }.into());
        }
        case.check(&mut |inputs: &[Input<'_>]| {
            let mut sizes = Sizes::new();
            check_values(self.spec.inputs, inputs, &mut sizes)
                .expect("el caso conocido cumple el contrato");
            self.attempt(&mut session, inputs, &sizes)
        })?;
        Ok((session, nodes))
    }

    /// Ejecuta y comprueba las salidas. `sizes` son las dimensiones libres de
    /// las entradas.
    fn attempt(
        &self,
        session: &mut B::Session,
        inputs: &[Input<'_>],
        sizes: &Sizes,
    ) -> Result<Vec<Tensor>, AttemptError> {
        let specs = self.spec.outputs;
        let outputs = self.backend.run(session, inputs, specs)?;
        let views: Vec<_> = specs
            .iter()
            .zip(&outputs)
            .map(|(spec, output)| (spec.name, output.view()))
            .collect();
        check_values(specs, &views, &mut sizes.clone()).map_err(AttemptError::UnexpectedOutput)?;
        Ok(outputs)
    }

    fn incompatible(&self, problem: TensorProblem) -> ModelError {
        ModelError::IncompatibleContract {
            id: self.spec.id,
            problem,
        }
    }

    fn cpu_failure(&self, providers: &ProviderReport, cpu: AttemptError) -> ModelError {
        let id = self.spec.id;
        match &providers.fallback {
            None => ModelError::Cpu { id, cause: cpu },
            Some(accelerator) => ModelError::Fallback {
                id,
                provider: providers.requested,
                accelerator: Box::new(accelerator.clone()),
                cpu,
            },
        }
    }
}

impl<S> State<S> {
    /// Cierra la sesión acelerada, antes de abrir otra para no sumar memoria.
    fn fall_back(&mut self, cause: AttemptError) {
        self.session = None;
        self.providers.active = Provider::Cpu;
        self.providers.fallback = Some(cause);
        self.providers.nodes.clear();
    }
}
