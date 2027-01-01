//! Trabajos largos. Como mucho hay uno en curso, y se puede cancelar.

use std::sync::{Mutex, MutexGuard, PoisonError};

use musubi_pipeline::CancellationToken;

use crate::error::{CommandError, ErrorCode};

/// Cómo cancelar el trabajo en curso, si lo hay.
#[derive(Default)]
pub struct Jobs(Mutex<Option<CancellationToken>>);

impl Jobs {
    pub fn start(&self) -> Result<Job<'_>, CommandError> {
        let mut current = self.lock();
        if current.is_some() {
            return Err(CommandError::new(
                ErrorCode::Busy,
                "Musubi ya está importando, detectando o instalando los modelos.",
            ));
        }
        let cancel = CancellationToken::new();
        *current = Some(cancel.clone());
        Ok(Job { jobs: self, cancel })
    }

    /// Pide al trabajo en curso que termine. Lo que ya se guardó se conserva.
    pub fn cancel(&self) {
        if let Some(cancel) = self.lock().as_ref() {
            cancel.cancel();
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<CancellationToken>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Trabajo en curso. Al soltarlo se puede empezar otro, también después de un
/// pánico.
pub struct Job<'a> {
    jobs: &'a Jobs,
    pub cancel: CancellationToken,
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        *self.jobs.lock() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_only_one_job_and_it_can_be_cancelled() {
        let jobs = Jobs::default();
        // Sin ninguno no pasa nada, y no afecta al siguiente.
        jobs.cancel();
        let job = jobs.start().unwrap();
        assert_eq!(jobs.start().err().unwrap().code, ErrorCode::Busy);
        assert!(!job.cancel.is_cancelled());
        jobs.cancel();
        assert!(job.cancel.is_cancelled());
        drop(job);
        assert!(!jobs.start().unwrap().cancel.is_cancelled());
    }
}
