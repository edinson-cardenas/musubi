//! Proveedores de ejecución y causa del respaldo en CPU.

use std::{fmt, str::FromStr};

use thiserror::Error;

use crate::known::Mismatch;
use crate::tensor::TensorProblem;

/// Proveedor de ejecución de ONNX Runtime.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    #[default]
    Cpu,
    DirectMl,
    Cuda,
}

impl Provider {
    /// Nombre con el que ONNX Runtime identifica al proveedor.
    pub(crate) const fn onnx_name(self) -> &'static str {
        match self {
            Self::Cpu => "CPUExecutionProvider",
            Self::DirectMl => "DmlExecutionProvider",
            Self::Cuda => "CUDAExecutionProvider",
        }
    }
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

/// Nombre de proveedor que no se reconoce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("el proveedor debe ser cpu, directml o cuda")]
pub struct UnknownProvider;

impl FromStr for Provider {
    type Err = UnknownProvider;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "cpu" => Ok(Self::Cpu),
            "directml" => Ok(Self::DirectMl),
            "cuda" => Ok(Self::Cuda),
            _ => Err(UnknownProvider),
        }
    }
}

/// Nodos del grafo que ejecuta un proveedor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignedNodes {
    /// Nombre en ONNX Runtime, como `CPUExecutionProvider`.
    pub provider: String,
    pub nodes: usize,
}

/// Proveedor de un modelo abierto.
#[derive(Debug, Clone)]
pub struct ProviderReport {
    pub requested: Provider,
    pub active: Provider,
    /// Por qué se usa CPU si se pidió un acelerador.
    pub fallback: Option<AttemptError>,
    /// Reparto en la sesión actual. Un modelo acelerado puede dejar nodos en
    /// CPU, pero no todos.
    pub nodes: Vec<AssignedNodes>,
}

/// Fallo al abrir o ejecutar un modelo con un proveedor.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum AttemptError {
    #[error("La plataforma no admite el proveedor {provider}")]
    UnsupportedPlatform { provider: Provider },
    #[error("La compilación requiere la feature '{provider}' para activar ese proveedor")]
    FeatureDisabled { provider: Provider },
    #[error("El runtime ONNX cargado no incluye el proveedor {provider}")]
    ProviderUnavailable { provider: Provider },
    #[error("El proveedor {provider} no ejecuta ningún nodo del modelo")]
    NoAssignedNodes { provider: Provider },
    /// `message` ya no contiene rutas.
    #[error("No se pudo {operation}: {message}")]
    Onnx {
        operation: &'static str,
        message: String,
    },
    #[error("La salida no cumple el contrato: {0}")]
    UnexpectedOutput(TensorProblem),
    #[error("El caso conocido no cuadra: {0}")]
    KnownCase(#[from] Mismatch),
}
