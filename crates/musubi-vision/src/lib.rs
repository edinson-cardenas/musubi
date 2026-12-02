//! Inferencia local con ONNX Runtime.

mod onnx;

use std::{fmt, path::Path, str::FromStr};

use thiserror::Error;

use onnx::OnnxBackend;

/// Proveedores de ejecución admitidos para la comprobación de inferencia.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    #[default]
    Cpu,
    DirectMl,
    Cuda,
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cpu => "cpu",
            Self::DirectMl => "directml",
            Self::Cuda => "cuda",
        })
    }
}

impl FromStr for Provider {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "cpu" => Ok(Self::Cpu),
            "directml" => Ok(Self::DirectMl),
            "cuda" => Ok(Self::Cuda),
            _ => Err("El proveedor debe ser cpu, directml o cuda"),
        }
    }
}

/// Evidencia de la ejecución del modelo `s0-inference-identity`.
#[derive(Debug)]
pub struct IdentityReport {
    pub runtime_version: String,
    pub runtime_build: String,
    pub requested_provider: Provider,
    pub active_provider: Provider,
    pub fallback: Option<AttemptError>,
    pub output_shape: [i64; 4],
    pub output: [f32; 4],
}

#[derive(Debug, Error)]
pub enum VisionError {
    #[error(transparent)]
    LoadRuntime(#[from] RuntimeError),
    #[error("No se pudo iniciar el entorno ONNX: {message}")]
    Initialize { message: String },
    #[error("Falló la ejecución en CPU: {0}")]
    Cpu(#[source] AttemptError),
    #[error("Falló {provider} ({accelerator}) y también el reintento en CPU ({cpu})")]
    Fallback {
        provider: Provider,
        accelerator: AttemptError,
        #[source]
        cpu: AttemptError,
    },
}

pub use onnx::RuntimeError;

#[derive(Debug, Error)]
pub enum AttemptError {
    #[error("La plataforma no admite el proveedor {provider}")]
    UnsupportedPlatform { provider: Provider },
    #[error("La compilación requiere la feature '{provider}' para activar ese proveedor")]
    FeatureDisabled { provider: Provider },
    #[error("El runtime ONNX cargado no incluye el proveedor {provider}")]
    ProviderUnavailable { provider: Provider },
    #[error("No se pudo {operation}: {message}")]
    Onnx {
        operation: &'static str,
        message: String,
    },
    #[error("Se esperaba un modelo con solo la entrada 'x' y la salida 'y'")]
    UnexpectedModelInterface,
    #[error("Identity devolvió forma {shape:?} y datos {data:?}")]
    UnexpectedOutput { shape: Vec<i64>, data: Vec<f32> },
}

const IDENTITY_SHAPE: [i64; 4] = [1, 1, 2, 2];
const IDENTITY_INPUT: [f32; 4] = [-2.0, 0.5, 3.0, 8.0];

trait InferenceBackend {
    fn run_identity(&self, model: &Path, provider: Provider) -> Result<[f32; 4], AttemptError>;
}

/// Ejecuta y comprueba el modelo `s0-inference-identity` verificado por el manifiesto.
///
/// `runtime` señala la biblioteca ONNX Runtime 1.31.x local de una distribución
/// de confianza. El proceso conserva esa misma biblioteca para llamadas posteriores.
/// Si falla el proveedor acelerado, se ejecuta una sesión CPU y se devuelve la causa.
///
/// # Safety
/// El llamador debe confiar en la biblioteca y sus dependencias nativas. Cargarlas
/// puede ejecutar su código antes de comprobar la versión y los símbolos exportados.
pub unsafe fn verify_identity(
    runtime: &Path,
    model: &Path,
    provider: Provider,
) -> Result<IdentityReport, VisionError> {
    // SAFETY: El llamador garantiza la procedencia de la biblioteca y sus dependencias.
    let backend = unsafe { OnnxBackend::new(runtime) }?;
    let (active_provider, fallback, output) = run_with_fallback(&backend, model, provider)?;
    Ok(IdentityReport {
        runtime_version: backend.runtime_version,
        runtime_build: backend.runtime_build,
        requested_provider: provider,
        active_provider,
        fallback,
        output_shape: IDENTITY_SHAPE,
        output,
    })
}

fn run_with_fallback(
    backend: &impl InferenceBackend,
    model: &Path,
    provider: Provider,
) -> Result<(Provider, Option<AttemptError>, [f32; 4]), VisionError> {
    match backend.run_identity(model, provider) {
        Ok(output) => Ok((provider, None, output)),
        Err(error) if provider == Provider::Cpu => Err(VisionError::Cpu(error)),
        Err(accelerator) => match backend.run_identity(model, Provider::Cpu) {
            Ok(output) => Ok((Provider::Cpu, Some(accelerator), output)),
            Err(cpu) => Err(VisionError::Fallback {
                provider,
                accelerator,
                cpu,
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::VecDeque};

    use super::*;

    type Attempt = (Provider, Result<[f32; 4], AttemptError>);

    struct ScriptedBackend(RefCell<VecDeque<Attempt>>);

    impl InferenceBackend for ScriptedBackend {
        fn run_identity(&self, _: &Path, provider: Provider) -> Result<[f32; 4], AttemptError> {
            let (expected, result) = self
                .0
                .borrow_mut()
                .pop_front()
                .expect("esperaba una llamada");
            assert_eq!(provider, expected);
            result
        }
    }

    #[test]
    fn keeps_the_successful_accelerator() {
        let backend = ScriptedBackend(RefCell::new(
            [(Provider::DirectMl, Ok(IDENTITY_INPUT))].into(),
        ));

        let (active, fallback, output) =
            run_with_fallback(&backend, Path::new("model.onnx"), Provider::DirectMl).unwrap();

        assert_eq!(active, Provider::DirectMl);
        assert!(fallback.is_none());
        assert_eq!(output, IDENTITY_INPUT);
        assert!(backend.0.borrow().is_empty());
    }

    #[test]
    fn preserves_the_cause_for_cpu_fallback() {
        let unavailable = AttemptError::ProviderUnavailable {
            provider: Provider::Cuda,
        };
        let backend = ScriptedBackend(RefCell::new(
            [
                (Provider::Cuda, Err(unavailable)),
                (Provider::Cpu, Ok(IDENTITY_INPUT)),
            ]
            .into(),
        ));

        let (active, fallback, output) =
            run_with_fallback(&backend, Path::new("model.onnx"), Provider::Cuda).unwrap();

        assert_eq!(active, Provider::Cpu);
        assert!(matches!(
            fallback,
            Some(AttemptError::ProviderUnavailable {
                provider: Provider::Cuda
            })
        ));
        assert_eq!(output, IDENTITY_INPUT);
        assert!(backend.0.borrow().is_empty());
    }

    #[test]
    fn reports_both_failed_attempts() {
        let unavailable = AttemptError::ProviderUnavailable {
            provider: Provider::Cuda,
        };
        let backend = ScriptedBackend(RefCell::new(
            [
                (Provider::Cuda, Err(unavailable)),
                (Provider::Cpu, Err(AttemptError::UnexpectedModelInterface)),
            ]
            .into(),
        ));

        let error =
            run_with_fallback(&backend, Path::new("model.onnx"), Provider::Cuda).unwrap_err();

        assert!(matches!(
            error,
            VisionError::Fallback {
                provider: Provider::Cuda,
                accelerator: AttemptError::ProviderUnavailable {
                    provider: Provider::Cuda
                },
                cpu: AttemptError::UnexpectedModelInterface,
            }
        ));
        assert!(backend.0.borrow().is_empty());
    }
}
