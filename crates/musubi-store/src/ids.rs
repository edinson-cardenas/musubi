//! Generador de ULID con reloj y aleatoriedad del sistema (§4.2).
//!
//! El dominio no lee relojes ni entropía; este generador los aporta para los
//! binarios. Los 80 bits aleatorios de cada ULID se piden al sistema
//! operativo con `getrandom`. Los ULID no son secretos: solo deben ser
//! únicos, y el generador además es monótono dentro del proceso
//! (especificación ULID): si el reloj no avanza o retrocede, incrementa el
//! valor anterior.
//!
//! [`SystemIdGenerator::new`] exige entropía del sistema y falla si no la
//! hay. Como [`IdGenerator::next_ulid`] no puede fallar, si una petición
//! posterior fallara, los bits se derivan con SHA-256 de la semilla inicial
//! y un contador: siguen siendo impredecibles entre procesos y distintos
//! dentro del proceso.

use musubi_domain::{IdGenerator, RawUlid};
use sha2::{Digest, Sha256};

use crate::error::StoreError;
use crate::time::unix_ms;

const TIMESTAMP_MAX: u64 = (1 << 48) - 1;
const RANDOM_BYTES: usize = 10;
const RANDOM_MASK: u128 = (1 << (RANDOM_BYTES * 8)) - 1;

/// Generador de ULID para producción.
pub struct SystemIdGenerator {
    last: Option<u128>,
    seed: [u8; 32],
    counter: u64,
}

impl std::fmt::Debug for SystemIdGenerator {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // La semilla no se muestra.
        formatter
            .debug_struct("SystemIdGenerator")
            .field("last", &self.last.map(RawUlid::from_u128))
            .finish_non_exhaustive()
    }
}

impl SystemIdGenerator {
    pub fn new() -> Result<Self, StoreError> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).map_err(|_| StoreError::EntropyUnavailable)?;
        Ok(Self {
            last: None,
            seed,
            counter: 0,
        })
    }

    fn random_bits(&mut self) -> u128 {
        let mut bytes = [0; 16];
        if getrandom::fill(&mut bytes[..RANDOM_BYTES]).is_err() {
            return self.derived_bits();
        }
        u128::from_le_bytes(bytes) & RANDOM_MASK
    }

    /// Bits derivados de la semilla si el sistema deja de dar entropía.
    fn derived_bits(&mut self) -> u128 {
        self.counter = self.counter.wrapping_add(1);
        let digest = Sha256::new()
            .chain_update(self.seed)
            .chain_update(self.counter.to_le_bytes())
            .finalize();
        let mut bytes = [0; 16];
        bytes[..RANDOM_BYTES].copy_from_slice(&digest[..RANDOM_BYTES]);
        u128::from_le_bytes(bytes)
    }
}

/// Siguiente ULID tras `last` para la marca `now_ms` y los bits `random`.
fn next_after(last: Option<u128>, now_ms: u64, random: u128) -> u128 {
    let fresh = RawUlid::from_parts(now_ms.min(TIMESTAMP_MAX), random & RANDOM_MASK).to_u128();
    match last {
        Some(last) if fresh <= last => {
            // Mismo milisegundo o reloj atrasado: se incrementa el anterior.
            // El incremento desborda la parte aleatoria hacia la marca de
            // tiempo, como prevé la especificación ULID. Agotar los 128 bits
            // exigiría la marca máxima (año 10889); en ese caso se satura.
            last.saturating_add(1)
        }
        _ => fresh,
    }
}

impl IdGenerator for SystemIdGenerator {
    fn next_ulid(&mut self) -> RawUlid {
        let random = self.random_bits();
        let next = next_after(self.last, unix_ms().min(TIMESTAMP_MAX), random);
        self.last = Some(next);
        RawUlid::from_u128(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use musubi_domain::RegionId;
    use std::collections::BTreeSet;

    #[test]
    fn generated_ids_are_unique_and_increasing() {
        let mut ids = SystemIdGenerator::new().unwrap();
        let generated: Vec<RegionId> = (0..10_000).map(|_| RegionId::generate(&mut ids)).collect();
        assert!(generated.windows(2).all(|pair| pair[0] < pair[1]));
        let unique: BTreeSet<_> = generated.iter().collect();
        assert_eq!(unique.len(), generated.len());
        let now = unix_ms();
        let first = generated[0].raw().timestamp_ms();
        assert!(first <= now && now - first < 60_000);
    }

    #[test]
    fn a_clock_going_backwards_keeps_monotonicity() {
        let first = next_after(None, 1_000, 5);
        let second = next_after(Some(first), 999, 1);
        assert_eq!(second, first + 1);
        let third = next_after(Some(second), 1_001, 0);
        assert!(third > second);
        assert_eq!(RawUlid::from_u128(third).timestamp_ms(), 1_001);
    }

    #[test]
    fn the_random_part_differs_between_generators() {
        let mut a = SystemIdGenerator::new().unwrap();
        let mut b = SystemIdGenerator::new().unwrap();
        assert_ne!(a.random_bits(), b.random_bits());
    }

    #[test]
    fn derived_bits_change_on_every_call_and_between_seeds() {
        let mut a = SystemIdGenerator::new().unwrap();
        let mut b = SystemIdGenerator::new().unwrap();
        let first = a.derived_bits();
        assert_ne!(first, a.derived_bits());
        assert_ne!(first, b.derived_bits());
        assert_eq!(first & !RANDOM_MASK, 0);
    }
}
