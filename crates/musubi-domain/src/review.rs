//! Estado de revisión ligado a la revisión vista por el editor (§4.3, §4.4).
//!
//! [`Review`] es opaco: una aprobación solo se obtiene con
//! [`Review::approve`] sobre la revisión vigente o al reconstruirla desde
//! persistencia con [`Review::from_persisted`]. Tanto `Reviewed` como
//! `Approved` guardan la revisión vista y vuelven a `Pending` cuando cambia.

use crate::fingerprint::Fingerprint;

/// Lectura del estado de revisión de una región o nota.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ReviewStatus {
    #[default]
    Pending,
    /// El editor revisó esta revisión sin aprobarla.
    Reviewed { revision: Fingerprint },
    /// Aprobado para la revisión exacta que el editor comprobó.
    Approved { revision: Fingerprint },
}

/// Revisión de una región o de una nota.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Review(ReviewStatus);

/// Error de una acción de revisión.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReviewError {
    #[error("la revisión vista ({seen}) ya no es la vigente ({current})")]
    StaleRevision {
        seen: Fingerprint,
        current: Fingerprint,
    },
}

/// Comprueba que el editor actúa sobre la revisión vigente.
pub fn ensure_current(seen: Fingerprint, current: Fingerprint) -> Result<(), ReviewError> {
    if seen == current {
        Ok(())
    } else {
        Err(ReviewError::StaleRevision { seen, current })
    }
}

impl Review {
    pub const fn pending() -> Self {
        Self(ReviewStatus::Pending)
    }

    /// Reconstrucción desde persistencia.
    pub const fn from_persisted(status: ReviewStatus) -> Self {
        Self(status)
    }

    pub const fn status(&self) -> ReviewStatus {
        self.0
    }

    /// Aprueba la revisión vista. Se rechaza si ya no coincide con la vigente,
    /// para que una aprobación nunca cubra contenido que el editor no vio.
    pub fn approve(&mut self, seen: Fingerprint, current: Fingerprint) -> Result<(), ReviewError> {
        ensure_current(seen, current)?;
        self.0 = ReviewStatus::Approved { revision: seen };
        Ok(())
    }

    /// Marca como revisada la revisión vista, sin aprobarla.
    pub fn mark_reviewed(
        &mut self,
        seen: Fingerprint,
        current: Fingerprint,
    ) -> Result<(), ReviewError> {
        ensure_current(seen, current)?;
        self.0 = ReviewStatus::Reviewed { revision: seen };
        Ok(())
    }

    /// Devuelve el elemento a `Pending` porque cambió algo de lo que depende.
    pub fn withdraw(&mut self) {
        self.0 = ReviewStatus::Pending;
    }

    pub fn is_approved_for(&self, current: Fingerprint) -> bool {
        matches!(self.0, ReviewStatus::Approved { revision } if revision == current)
    }

    /// Retira una revisión o aprobación cuya revisión ya no es la vigente.
    /// Devuelve `true` si la retiró.
    pub fn withdraw_if_outdated(&mut self, current: Fingerprint) -> bool {
        match self.0 {
            ReviewStatus::Reviewed { revision } | ReviewStatus::Approved { revision }
                if revision != current =>
            {
                self.withdraw();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rev(byte: u8) -> Fingerprint {
        Fingerprint::from_bytes([byte; 32])
    }

    #[test]
    fn approval_is_bound_to_the_seen_revision() {
        let mut review = Review::default();
        assert_eq!(
            review.approve(rev(1), rev(2)),
            Err(ReviewError::StaleRevision {
                seen: rev(1),
                current: rev(2)
            })
        );
        assert_eq!(review.status(), ReviewStatus::Pending);

        review.approve(rev(2), rev(2)).unwrap();
        assert!(review.is_approved_for(rev(2)));
        assert!(!review.is_approved_for(rev(3)));
    }

    #[test]
    fn a_new_revision_returns_reviewed_and_approved_to_pending() {
        let mut review = Review::from_persisted(ReviewStatus::Approved { revision: rev(1) });
        assert!(!review.withdraw_if_outdated(rev(1)));
        assert!(review.withdraw_if_outdated(rev(2)));
        assert_eq!(review.status(), ReviewStatus::Pending);

        review.mark_reviewed(rev(2), rev(2)).unwrap();
        assert!(!review.withdraw_if_outdated(rev(2)));
        assert!(review.withdraw_if_outdated(rev(3)));
        assert_eq!(review.status(), ReviewStatus::Pending);

        assert!(review.mark_reviewed(rev(1), rev(3)).is_err());
        assert_eq!(review.status(), ReviewStatus::Pending);
    }
}
