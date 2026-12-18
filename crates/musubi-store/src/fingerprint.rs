//! Cálculo de huellas SHA-256.
//!
//! El dominio compara y formatea [`Fingerprint`], pero no la calcula. El
//! almacén la calcula para los recursos (sus bytes) y ofrece
//! [`FingerprintHasher`] para claves de entradas canónicas: cada campo lleva
//! una etiqueta de tipo y su longitud, de modo que dos secuencias distintas de
//! campos nunca producen la misma entrada al resumen.

use std::io::{Read, Write};

use musubi_domain::Fingerprint;
use sha2::{Digest, Sha256};

/// Huella SHA-256 de unos bytes.
pub fn sha256(bytes: &[u8]) -> Fingerprint {
    Fingerprint::from_bytes(Sha256::digest(bytes).into())
}

/// Huella SHA-256 de un flujo y número de bytes leídos.
pub fn sha256_reader(reader: impl Read) -> std::io::Result<(Fingerprint, u64)> {
    copy_hashing(reader, std::io::sink())
}

/// Copia un flujo en `writer` y calcula a la vez su huella y su longitud.
pub(crate) fn copy_hashing(
    mut reader: impl Read,
    mut writer: impl Write,
) -> std::io::Result<(Fingerprint, u64)> {
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        digest.update(&buffer[..count]);
        writer.write_all(&buffer[..count])?;
        total = total.saturating_add(count as u64);
    }
    Ok((Fingerprint::from_bytes(digest.finalize().into()), total))
}

/// Resumen canónico de una secuencia de campos tipados.
///
/// El contexto inicial separa dominios de uso (por ejemplo, la clave de una
/// etapa frente a la instantánea de una serie). Cada escritura añade una
/// etiqueta de un byte y, para datos de longitud variable, la longitud en
/// 8 bytes *little-endian*.
#[derive(Clone)]
pub struct FingerprintHasher(Sha256);

impl FingerprintHasher {
    pub fn new(context: &str) -> Self {
        let mut hasher = Self(Sha256::new());
        hasher.write_tagged(b'C', context.as_bytes());
        hasher
    }

    fn write_tagged(&mut self, tag: u8, bytes: &[u8]) {
        self.0.update([tag]);
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }

    pub fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.write_tagged(b'B', bytes);
        self
    }

    pub fn text(&mut self, text: &str) -> &mut Self {
        self.write_tagged(b'S', text.as_bytes());
        self
    }

    pub fn u64(&mut self, value: u64) -> &mut Self {
        self.0.update(b"U");
        self.0.update(value.to_le_bytes());
        self
    }

    pub fn fingerprint(&mut self, value: Fingerprint) -> &mut Self {
        self.0.update(b"F");
        self.0.update(value.as_bytes());
        self
    }

    /// `None` y `Some` se distinguen por su etiqueta.
    pub fn optional_fingerprint(&mut self, value: Option<Fingerprint>) -> &mut Self {
        match value {
            Some(value) => self.fingerprint(value),
            None => {
                self.0.update(b"N");
                self
            }
        }
    }

    pub fn finish(self) -> Fingerprint {
        Fingerprint::from_bytes(self.0.finalize().into())
    }
}

impl std::fmt::Debug for FingerprintHasher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FingerprintHasher")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_published_sha256_vector() {
        assert_eq!(
            sha256(b"abc").to_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let (streamed, length) = sha256_reader(&b"abc"[..]).unwrap();
        assert_eq!(streamed, sha256(b"abc"));
        assert_eq!(length, 3);
    }

    #[test]
    fn field_boundaries_change_the_fingerprint() {
        let finish = |parts: &[&str]| {
            let mut hasher = FingerprintHasher::new("prueba");
            for part in parts {
                hasher.text(part);
            }
            hasher.finish()
        };
        assert_ne!(finish(&["ab", "c"]), finish(&["a", "bc"]));
        assert_eq!(finish(&["ab", "c"]), finish(&["ab", "c"]));
        let mut none = FingerprintHasher::new("prueba");
        none.optional_fingerprint(None);
        let mut zero = FingerprintHasher::new("prueba");
        zero.optional_fingerprint(Some(Fingerprint::from_bytes([0; 32])));
        assert_ne!(none.finish(), zero.finish());
        assert_ne!(
            FingerprintHasher::new("a").finish(),
            FingerprintHasher::new("b").finish()
        );
    }
}
