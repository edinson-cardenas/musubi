//! Tensores de entrada y salida y su contrato.

use std::fmt;

use thiserror::Error;

/// Tipo de los elementos de un tensor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementType {
    F32,
    I64,
}

impl fmt::Display for ElementType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::F32 => "f32",
            Self::I64 => "i64",
        })
    }
}

/// Dimensión de un tensor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dim {
    /// Único tamaño que se admite, aunque el archivo deje la dimensión libre.
    Fixed(usize),
    /// Tamaño que elige quien llama, desde 1. En una misma ejecución, las
    /// dimensiones con el mismo nombre miden lo mismo.
    Free(&'static str),
    /// Como [`Dim::Free`], pero desde 0 hasta el máximo indicado.
    UpTo(&'static str, usize),
}

/// Entrada o salida de un modelo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TensorSpec {
    pub name: &'static str,
    pub element: ElementType,
    /// Los valores `i64` van de 0 al anterior a este.
    pub limit: Option<i64>,
    pub shape: &'static [Dim],
}

/// Datos prestados, por filas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TensorView<'a> {
    F32 { shape: &'a [usize], data: &'a [f32] },
    I64 { shape: &'a [usize], data: &'a [i64] },
}

impl TensorView<'_> {
    fn describe(&self) -> (ElementType, &[usize], usize) {
        match self {
            Self::F32 { shape, data } => (ElementType::F32, shape, data.len()),
            Self::I64 { shape, data } => (ElementType::I64, shape, data.len()),
        }
    }
}

/// Entrada con su nombre en el modelo.
pub type Input<'a> = (&'a str, TensorView<'a>);

/// Tensor de salida, por filas.
#[derive(Debug, Clone, PartialEq)]
pub struct Tensor {
    pub shape: Vec<usize>,
    pub data: TensorData,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TensorData {
    F32(Vec<f32>),
    I64(Vec<i64>),
}

impl Tensor {
    pub fn view(&self) -> TensorView<'_> {
        let shape = &self.shape;
        match &self.data {
            TensorData::F32(data) => TensorView::F32 { shape, data },
            TensorData::I64(data) => TensorView::I64 { shape, data },
        }
    }

    /// Datos `f32`, o `None` si son de otro tipo.
    pub fn f32(&self) -> Option<&[f32]> {
        match &self.data {
            TensorData::F32(data) => Some(data),
            TensorData::I64(_) => None,
        }
    }

    /// Datos `i64`, o `None` si son de otro tipo.
    pub fn i64(&self) -> Option<&[i64]> {
        match &self.data {
            TensorData::I64(data) => Some(data),
            TensorData::F32(_) => None,
        }
    }
}

/// Diferencia entre un tensor y su contrato.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TensorProblem {
    #[error("falta el tensor '{name}'")]
    Missing { name: String },
    #[error("sobra el tensor '{name}'")]
    Unexpected { name: String },
    #[error("el tensor '{name}' es {found} y se esperaba {expected}")]
    Element {
        name: String,
        expected: ElementType,
        found: String,
    },
    #[error("el tensor '{name}' tiene forma {found} y se esperaba {expected}")]
    Shape {
        name: String,
        expected: String,
        found: String,
    },
    #[error("el tensor '{name}' tiene {found} elementos y su forma no corresponde")]
    Length { name: String, found: usize },
    #[error("la dimensión {dim} del tensor '{name}' no puede ser 0")]
    Empty { name: String, dim: &'static str },
    #[error("la dimensión {dim} del tensor '{name}' es {found} y como máximo puede ser {max}")]
    TooLong {
        name: String,
        dim: &'static str,
        found: usize,
        max: usize,
    },
    #[error("el tensor '{name}' contiene {found} y sus valores van de 0 a {max}")]
    Value { name: String, found: i64, max: i64 },
}

/// Tensor que declara un archivo ONNX.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeclaredTensor {
    pub(crate) name: String,
    pub(crate) element: String,
    /// `None` en las dimensiones libres.
    pub(crate) shape: Vec<Option<usize>>,
}

/// Comprueba lo que declara el archivo. Puede dejar libre una dimensión que el
/// contrato fija, pero no fijar una que el contrato deja libre.
pub(crate) fn check_declared(
    specs: &[TensorSpec],
    declared: &[DeclaredTensor],
) -> Result<(), TensorProblem> {
    for spec in specs {
        let tensor = declared
            .iter()
            .find(|tensor| tensor.name == spec.name)
            .ok_or_else(|| missing(spec))?;
        if tensor.element != spec.element.to_string() {
            return Err(TensorProblem::Element {
                name: spec.name.to_owned(),
                expected: spec.element,
                found: tensor.element.clone(),
            });
        }
        let fits = |(dim, found): (&Dim, &Option<usize>)| match (dim, found) {
            (_, None) => true,
            (Dim::Fixed(expected), Some(found)) => expected == found,
            (Dim::Free(_) | Dim::UpTo(..), Some(_)) => false,
        };
        if spec.shape.len() != tensor.shape.len() || !spec.shape.iter().zip(&tensor.shape).all(fits)
        {
            let found = tensor.shape.iter().map(|dim| match dim {
                Some(size) => size.to_string(),
                None => "?".to_owned(),
            });
            return Err(wrong_shape(spec, found));
        }
    }
    let names = declared.iter().map(|tensor| tensor.name.as_str());
    check_extra(specs, names)
}

/// Dimensiones libres ya medidas en una ejecución.
pub(crate) type Sizes = Vec<(&'static str, usize)>;

/// Comprueba los tensores de una ejecución. `sizes` pasa de las entradas a las
/// salidas.
pub(crate) fn check_values(
    specs: &[TensorSpec],
    values: &[Input<'_>],
    sizes: &mut Sizes,
) -> Result<(), TensorProblem> {
    for spec in specs {
        let (_, value) = values
            .iter()
            .find(|(name, _)| *name == spec.name)
            .ok_or_else(|| missing(spec))?;
        let (element, shape, length) = value.describe();
        if element != spec.element {
            return Err(TensorProblem::Element {
                name: spec.name.to_owned(),
                expected: spec.element,
                found: element.to_string(),
            });
        }
        let mut fits = |(dim, &found): (&Dim, &usize)| match *dim {
            Dim::Fixed(expected) => expected == found,
            Dim::Free(name) | Dim::UpTo(name, _) => {
                match sizes.iter().find(|(known, _)| *known == name) {
                    Some((_, size)) => *size == found,
                    None => {
                        sizes.push((name, found));
                        true
                    }
                }
            }
        };
        if spec.shape.len() != shape.len() || !spec.shape.iter().zip(shape).all(&mut fits) {
            return Err(wrong_shape(spec, shape.iter().map(usize::to_string)));
        }
        check_range(spec, value)?;
        let elements = shape
            .iter()
            .try_fold(1_usize, |total, &size| total.checked_mul(size));
        if elements != Some(length) {
            return Err(TensorProblem::Length {
                name: spec.name.to_owned(),
                found: length,
            });
        }
    }
    check_extra(specs, values.iter().map(|(name, _)| *name))
}

/// Comprueba los límites de las dimensiones libres y de los valores.
fn check_range(spec: &TensorSpec, value: &TensorView<'_>) -> Result<(), TensorProblem> {
    let name = || spec.name.to_owned();
    let (_, shape, _) = value.describe();
    for (dim, &found) in spec.shape.iter().zip(shape) {
        match *dim {
            Dim::Free(dim) if found == 0 => return Err(TensorProblem::Empty { name: name(), dim }),
            Dim::UpTo(dim, max) if found > max => {
                return Err(TensorProblem::TooLong {
                    name: name(),
                    dim,
                    found,
                    max,
                });
            }
            _ => {}
        }
    }
    if let (Some(limit), TensorView::I64 { data, .. }) = (spec.limit, value)
        && let Some(&found) = data.iter().find(|value| !(0..limit).contains(*value))
    {
        return Err(TensorProblem::Value {
            name: name(),
            found,
            max: limit - 1,
        });
    }
    Ok(())
}

/// Cada tensor del contrato ya se ha encontrado, así que con más nombres sobra
/// o se repite alguno.
fn check_extra<'a>(
    specs: &[TensorSpec],
    names: impl Iterator<Item = &'a str>,
) -> Result<(), TensorProblem> {
    let mut pending: Vec<_> = specs.iter().map(|spec| spec.name).collect();
    for name in names {
        match pending.iter().position(|expected| *expected == name) {
            Some(index) => {
                pending.swap_remove(index);
            }
            None => {
                return Err(TensorProblem::Unexpected {
                    name: name.to_owned(),
                });
            }
        }
    }
    Ok(())
}

fn missing(spec: &TensorSpec) -> TensorProblem {
    TensorProblem::Missing {
        name: spec.name.to_owned(),
    }
}

fn wrong_shape(spec: &TensorSpec, found: impl Iterator<Item = String>) -> TensorProblem {
    let expected = spec.shape.iter().map(|dim| match dim {
        Dim::Fixed(size) => size.to_string(),
        Dim::Free(name) | Dim::UpTo(name, _) => (*name).to_owned(),
    });
    let list = |dims: Vec<String>| format!("[{}]", dims.join(", "));
    TensorProblem::Shape {
        name: spec.name.to_owned(),
        expected: list(expected.collect()),
        found: list(found.collect()),
    }
}
