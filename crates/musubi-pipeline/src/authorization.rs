//! Autorización remota revocable durante una ejecución (§6.5).

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use musubi_domain::ChapterId;
use musubi_domain::stages::translation::{
    ProviderTarget, RemoteAuthorization, RemoteModality, check_consent,
};

use crate::config::PipelineConfig;

/// Consentimiento que comparte quien controla la ejecución con el
/// orquestador, que lo consulta antes de cada envío. Al revocarlo, las
/// unidades remotas que aún no se enviaron quedan pendientes de
/// consentimiento.
#[derive(Clone)]
pub struct AuthorizationHandle {
    current: Arc<Mutex<Option<RemoteAuthorization>>>,
}

impl AuthorizationHandle {
    pub fn new(authorization: RemoteAuthorization) -> Self {
        Self {
            current: Arc::new(Mutex::new(Some(authorization))),
        }
    }

    /// Retira el consentimiento. Es idempotente y se puede llamar desde
    /// cualquier hilo.
    pub fn revoke(&self) {
        *self.lock() = None;
    }

    pub fn is_granted(&self) -> bool {
        self.lock().is_some()
    }

    /// Autorización aplicable a un envío, o `None` si no se puede enviar:
    /// falta el consentimiento, es de otro capítulo o destino, no cubre las
    /// modalidades de la configuración o el proveedor es local, que no forma
    /// parte del MVP (D4).
    ///
    /// Sin imágenes en la configuración, el ejecutor no recibe permiso para
    /// enviarlas aunque el consentimiento lo incluya.
    pub(crate) fn effective(
        &self,
        config: &PipelineConfig,
        chapter: ChapterId,
    ) -> Option<RemoteAuthorization> {
        let target = config.remote_target()?;
        if *target == ProviderTarget::Local {
            return None;
        }
        let mut granted = self.lock().clone()?;
        check_consent(Some(&granted), chapter, target, RemoteModality::Text).ok()?;
        if config.remote_images() {
            check_consent(Some(&granted), chapter, target, RemoteModality::Images).ok()?;
        } else {
            granted.modalities.images = false;
        }
        Some(granted)
    }

    fn lock(&self) -> MutexGuard<'_, Option<RemoteAuthorization>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl From<RemoteAuthorization> for AuthorizationHandle {
    fn from(authorization: RemoteAuthorization) -> Self {
        Self::new(authorization)
    }
}

impl fmt::Debug for AuthorizationHandle {
    /// No muestra el destino ni el capítulo.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizationHandle")
            .field("granted", &self.is_granted())
            .finish()
    }
}
