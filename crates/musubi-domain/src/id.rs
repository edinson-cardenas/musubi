//! Identificadores ULID tipados (§4.2).
//!
//! El dominio solo construye, valida, compara y formatea identificadores. La
//! generación de un ULID nuevo necesita reloj y aleatoriedad, que son E/S del
//! sistema; por eso la aporta quien llama mediante [`IdGenerator`]. El
//! almacén o el pipeline implementan el generador real. Con la feature
//! `test-util`, las pruebas disponen de `SequentialIdGenerator`, que es
//! determinista.
//!
//! [`RawUlid`] envuelve la implementación de ULID para que su crate no forme
//! parte de la API pública.

use std::fmt;
use std::str::FromStr;

/// Error al interpretar un identificador textual.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdParseError {
    #[error("el identificador {kind} debe tener 26 caracteres ULID")]
    InvalidLength { kind: &'static str },
    #[error("el identificador {kind} contiene caracteres fuera de Crockford Base32")]
    InvalidChar { kind: &'static str },
}

/// Valor ULID de 128 bits sin tipo de entidad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RawUlid(ulid::Ulid);

impl RawUlid {
    /// Marca de tiempo en milisegundos (48 bits) y parte aleatoria (80 bits).
    /// Los bits que exceden cada parte se descartan.
    pub const fn from_parts(timestamp_ms: u64, random: u128) -> Self {
        Self(ulid::Ulid::from_parts(timestamp_ms, random))
    }

    pub const fn from_u128(value: u128) -> Self {
        Self(ulid::Ulid(value))
    }

    pub const fn to_u128(self) -> u128 {
        self.0.0
    }

    pub const fn timestamp_ms(self) -> u64 {
        self.0.timestamp_ms()
    }

    fn parse(value: &str, kind: &'static str) -> Result<Self, IdParseError> {
        ulid::Ulid::from_string(value)
            .map(Self)
            .map_err(|error| match error {
                ulid::DecodeError::InvalidLength => IdParseError::InvalidLength { kind },
                _ => IdParseError::InvalidChar { kind },
            })
    }
}

impl fmt::Display for RawUlid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl FromStr for RawUlid {
    type Err = IdParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value, "RawUlid")
    }
}

/// Fuente de ULID nuevos. La implementación decide reloj, aleatoriedad y
/// monotonía. El dominio nunca la invoca por su cuenta.
pub trait IdGenerator {
    fn next_ulid(&mut self) -> RawUlid;
}

/// Generador determinista para pruebas y datos sintéticos.
///
/// Usa una marca de tiempo fija y un contador como parte aleatoria, de modo
/// que los ID generados son únicos y crecientes dentro de la instancia.
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug, Clone)]
pub struct SequentialIdGenerator {
    timestamp_ms: u64,
    next: u128,
}

#[cfg(any(test, feature = "test-util"))]
impl SequentialIdGenerator {
    pub const fn new(timestamp_ms: u64) -> Self {
        Self {
            timestamp_ms,
            next: 1,
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl IdGenerator for SequentialIdGenerator {
    fn next_ulid(&mut self) -> RawUlid {
        let ulid = RawUlid::from_parts(self.timestamp_ms, self.next);
        self.next += 1;
        ulid
    }
}

macro_rules! typed_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(RawUlid);

        impl $name {
            pub const fn from_raw(raw: RawUlid) -> Self {
                Self(raw)
            }

            pub const fn raw(self) -> RawUlid {
                self.0
            }

            /// Obtiene un ID nuevo de la fuente inyectada.
            pub fn generate(ids: &mut (impl IdGenerator + ?Sized)) -> Self {
                Self(ids.next_ulid())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                RawUlid::parse(value, stringify!($name)).map(Self)
            }
        }
    };
}

typed_id!(
    /// Serie que comparte glosario, personajes y guía de estilo.
    SeriesId
);
typed_id!(
    /// Capítulo, unidad de proyecto de trabajo.
    ChapterId
);
typed_id!(
    /// Página de un capítulo.
    PageId
);
typed_id!(
    /// Viñeta de una página.
    PanelId
);
typed_id!(
    /// Región de texto de una página.
    RegionId
);
typed_id!(
    /// Nota cultural (N. del T.) de un capítulo.
    NoteId
);
typed_id!(
    /// Parche de limpieza de una página.
    PatchId
);
typed_id!(
    /// Personaje de la serie o de la biblia del capítulo.
    CharacterId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_the_canonical_ulid_text() {
        let text = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let id: RegionId = text.parse().unwrap();
        assert_eq!(id.to_string(), text);
        assert_eq!(RegionId::from_raw(id.raw()), id);
        assert_eq!(RawUlid::from_u128(id.raw().to_u128()), id.raw());
    }

    #[test]
    fn rejects_malformed_identifiers() {
        assert_eq!(
            "01ARZ".parse::<PageId>(),
            Err(IdParseError::InvalidLength { kind: "PageId" })
        );
        assert_eq!(
            "01ARZ3NDEKTSV4RRFFQ69G5FAU".parse::<PageId>(),
            Err(IdParseError::InvalidChar { kind: "PageId" })
        );
    }

    #[test]
    fn the_sequential_generator_is_deterministic_and_unique() {
        let mut first = SequentialIdGenerator::new(1_700_000_000_000);
        let mut second = SequentialIdGenerator::new(1_700_000_000_000);
        let a = RegionId::generate(&mut first);
        let b = RegionId::generate(&mut first);
        assert_ne!(a, b);
        assert!(a < b);
        assert_eq!(a, RegionId::generate(&mut second));
        assert_eq!(a.raw().timestamp_ms(), 1_700_000_000_000);
    }
}
