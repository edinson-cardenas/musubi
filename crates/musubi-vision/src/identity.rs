//! Modelo mínimo que devuelve su entrada. Ensaya la biblioteca y los
//! proveedores sin depender de los modelos de producción.
//!
//! | Tensor | Tipo | Forma |
//! |---|---|---|
//! | `x` (entrada) | f32 | `[1, 1, 2, 2]` |
//! | `y` (salida) | f32 | `[1, 1, 2, 2]` |

use std::path::Path;

use crate::known::{CheckError, KnownCase, Mismatch, compare};
use crate::tensor::Dim::Fixed;
use crate::{
    Dim, ElementType, Input, Model, ModelError, ModelSpec, Provider, Runtime, Tensor, TensorSpec,
    TensorView,
};

const SHAPE: &[Dim] = &[Fixed(1), Fixed(1), Fixed(2), Fixed(2)];

pub static IDENTITY: ModelSpec = ModelSpec {
    id: "s0-inference-identity",
    sha256: "cee798fc84cc4a49233de96443dd0990881a9a5e0beb8d3a9c3257884c84ceed",
    inputs: &[TensorSpec {
        name: "x",
        element: ElementType::F32,
        limit: None,
        shape: SHAPE,
    }],
    outputs: &[TensorSpec {
        name: "y",
        element: ElementType::F32,
        limit: None,
        shape: SHAPE,
    }],
};

/// Entrada del caso conocido y salida exacta que le corresponde.
pub const KNOWN_VALUES: [f32; 4] = [-2.0, 0.5, 3.0, 8.0];

pub fn open(runtime: &Runtime, path: &Path, provider: Provider) -> Result<Model, ModelError> {
    Model::open(runtime, &IDENTITY, path, provider, &IdentityCase)
}

/// Comprueba el modelo con su caso conocido.
pub fn check(model: &Model) -> Result<(), CheckError> {
    model.check(&IdentityCase)
}

pub(crate) struct IdentityCase;

impl KnownCase for IdentityCase {
    fn check<E: From<Mismatch>>(
        &self,
        run: &mut impl FnMut(&[Input<'_>]) -> Result<Vec<Tensor>, E>,
    ) -> Result<(), E> {
        let input = TensorView::F32 {
            shape: &[1, 1, 2, 2],
            data: &KNOWN_VALUES,
        };
        let outputs = run(&[("x", input)])?;
        let found = outputs[0].f32().unwrap_or_default();
        for (index, expected) in KNOWN_VALUES.into_iter().enumerate() {
            compare("y", index, found.get(index).copied(), expected, 0.0)?;
        }
        Ok(())
    }
}
