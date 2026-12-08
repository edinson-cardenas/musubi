//! Huella de contenido de 32 bytes.
//!
//! Corresponde al tipo `Hash` del esbozo de §4.3. El dominio no calcula
//! huellas: las recibe ya calculadas (por ejemplo SHA-256 de un recurso o de
//! una codificación canónica de entradas) y solo las compara y formatea.

use std::fmt;
use std::str::FromStr;

/// Huella de 32 bytes de un recurso, de unas entradas o de una revisión.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint([u8; 32]);

/// Error al interpretar una huella hexadecimal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FingerprintParseError {
    #[error("la huella debe tener 64 dígitos hexadecimales")]
    InvalidLength,
    #[error("la huella contiene caracteres no hexadecimales")]
    InvalidDigit,
}

impl Fingerprint {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Representación hexadecimal en minúsculas, apta para nombres de archivo.
    pub fn to_hex(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

impl FromStr for Fingerprint {
    type Err = FingerprintParseError;

    /// Acepta 64 dígitos hexadecimales en mayúsculas o minúsculas.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let digits = value.as_bytes();
        if digits.len() != 64 {
            return Err(FingerprintParseError::InvalidLength);
        }
        let mut bytes = [0_u8; 32];
        let (pairs, _) = digits.as_chunks::<2>();
        for (byte, pair) in bytes.iter_mut().zip(pairs) {
            *byte = (hex_value(pair[0])? << 4) | hex_value(pair[1])?;
        }
        Ok(Self(bytes))
    }
}

fn hex_value(digit: u8) -> Result<u8, FingerprintParseError> {
    match digit {
        b'0'..=b'9' => Ok(digit - b'0'),
        b'a'..=b'f' => Ok(digit - b'a' + 10),
        b'A'..=b'F' => Ok(digit - b'A' + 10),
        _ => Err(FingerprintParseError::InvalidDigit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn rejects_wrong_length_and_digits() {
        assert_eq!(
            "ab".parse::<Fingerprint>(),
            Err(FingerprintParseError::InvalidLength)
        );
        assert_eq!(
            "g".repeat(64).parse::<Fingerprint>(),
            Err(FingerprintParseError::InvalidDigit)
        );
    }

    proptest! {
        #[test]
        fn hex_round_trips(bytes in any::<[u8; 32]>()) {
            let fingerprint = Fingerprint::from_bytes(bytes);
            let text = fingerprint.to_hex();
            prop_assert_eq!(text.len(), 64);
            prop_assert_eq!(text.parse::<Fingerprint>(), Ok(fingerprint));
            prop_assert_eq!(text.to_uppercase().parse::<Fingerprint>(), Ok(fingerprint));
        }
    }
}
