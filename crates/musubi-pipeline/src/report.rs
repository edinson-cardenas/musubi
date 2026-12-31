//! Informe de una ejecución, sin contenido editorial ni rutas (§5, §6.7).

use std::collections::BTreeMap;

use musubi_domain::Fingerprint;

use crate::progress::UnitProgress;
use crate::unit::{PlannedUnit, UnitKey};

/// Resultado final de una unidad en una ejecución.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnitOutcome {
    /// Vigente y reutilizada sin ejecutar.
    Reused,
    /// Ejecutada y confirmada.
    Executed,
    /// Omisión intencional: ya estaba vigente o la declaró su ejecutor.
    Skipped,
    /// El intento falló y quedó registrado como `Failed`.
    Failed,
    /// Intento remoto incierto, de esta ejecución o de una anterior que no se
    /// relanzó.
    Uncertain,
    /// Resultado descartado porque cambiaron sus entradas o se interrumpió la
    /// ejecución.
    Discarded,
    /// No se despachó: una dependencia no está vigente o, en una remota, sus
    /// entradas siguieron cambiando antes de cada envío.
    Blocked,
    /// Falta el modelo de su etapa o no hay ninguno para el idioma. La unidad queda como
    /// estaba y se ejecuta cuando esté disponible.
    ModelUnavailable,
    /// Etapa remota sin consentimiento; queda pendiente.
    PendingConsent,
    /// Unidad remota obsoleta o con salidas perdidas. El consentimiento no
    /// basta: hay que relanzarla con [`crate::RunOptions::relaunch`] o
    /// [`crate::RunOptions::relaunch_stale`].
    PendingRelaunch,
    /// Etapa remota diferida por `local_only`.
    DeferredRemote,
    /// `Export` no se despacha hasta que S6.4 valide la instantánea
    /// aprobada y la página sin rotulación.
    DeferredExport,
    /// Resultado descartado porque la ejecución se canceló.
    Cancelled,
    /// Ejecución detenida por una interrupción controlada.
    Interrupted,
}

impl UnitOutcome {
    pub(crate) const fn progress(self) -> UnitProgress {
        match self {
            Self::Reused => UnitProgress::Reused,
            Self::Executed => UnitProgress::Confirmed,
            Self::Skipped => UnitProgress::Skipped,
            Self::Failed => UnitProgress::Failed,
            Self::Uncertain => UnitProgress::Uncertain,
            Self::Discarded => UnitProgress::Discarded,
            Self::Blocked => UnitProgress::Blocked,
            Self::ModelUnavailable => UnitProgress::ModelUnavailable,
            Self::PendingConsent | Self::PendingRelaunch => UnitProgress::Pending,
            Self::DeferredRemote | Self::DeferredExport => UnitProgress::Deferred,
            Self::Cancelled => UnitProgress::Cancelled,
            Self::Interrupted => UnitProgress::Interrupted,
        }
    }
}

/// Resultado por unidad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitReport {
    pub key: UnitKey,
    pub input_key: Fingerprint,
    pub outcome: UnitOutcome,
    /// La unidad queda `Uncertain`: se envió una petición sin un resultado
    /// confirmado. Acompaña también a un resultado remoto que llegó y se
    /// descartó o canceló, porque su coste pudo producirse.
    pub uncertain: bool,
    /// Falló porque la imagen de la página supera el tamaño que admite la etapa
    /// ([`crate::StageError::ImageTooLarge`]): repetirla no lo resuelve.
    pub too_large: bool,
}

/// Informe de una ejecución. Cada unidad aparece una vez, con su resultado
/// final.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunReport {
    pub units: Vec<UnitReport>,
    pub executed: usize,
    pub reused: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Unidades que quedan inciertas, con cualquier resultado
    /// ([`UnitReport::uncertain`]).
    pub uncertain: usize,
    pub discarded: usize,
    pub blocked: usize,
    pub model_unavailable: usize,
    pub pending_consent: usize,
    pub pending_relaunch: usize,
    pub deferred_remote: usize,
    pub deferred_export: usize,
    pub cancelled: bool,
    pub interrupted: bool,
}

impl RunReport {
    /// Resultado registrado para una unidad, si participó en la ejecución.
    pub fn outcome_for(&self, key: &UnitKey) -> Option<UnitOutcome> {
        self.unit(key).map(|entry| entry.outcome)
    }

    pub fn unit(&self, key: &UnitKey) -> Option<&UnitReport> {
        self.units.iter().find(|entry| &entry.key == key)
    }
}

/// Resultados de una ejecución en curso.
#[derive(Default)]
pub(crate) struct ReportBuilder {
    units: Vec<UnitReport>,
    index: BTreeMap<UnitKey, usize>,
}

impl ReportBuilder {
    pub(crate) fn outcome(&self, key: &UnitKey) -> Option<UnitOutcome> {
        self.index.get(key).map(|index| self.units[*index].outcome)
    }

    /// Registra el resultado de una unidad y sustituye el anterior.
    pub(crate) fn record(&mut self, unit: &PlannedUnit, outcome: UnitOutcome, uncertain: bool) {
        let entry = UnitReport {
            key: unit.key.clone(),
            input_key: unit.input_key,
            outcome,
            uncertain,
            too_large: false,
        };
        match self.index.get(&unit.key) {
            Some(index) => self.units[*index] = entry,
            None => {
                self.index.insert(unit.key.clone(), self.units.len());
                self.units.push(entry);
            }
        }
    }

    /// Anota la causa del fallo que se acaba de registrar.
    pub(crate) fn mark_too_large(&mut self, key: &UnitKey) {
        if let Some(index) = self.index.get(key) {
            self.units[*index].too_large = true;
        }
    }

    pub(crate) fn finish(self, cancelled: bool, interrupted: bool) -> RunReport {
        let count = |outcome| {
            self.units
                .iter()
                .filter(|entry| entry.outcome == outcome)
                .count()
        };
        RunReport {
            executed: count(UnitOutcome::Executed),
            reused: count(UnitOutcome::Reused),
            skipped: count(UnitOutcome::Skipped),
            failed: count(UnitOutcome::Failed),
            uncertain: self.units.iter().filter(|entry| entry.uncertain).count(),
            discarded: count(UnitOutcome::Discarded),
            blocked: count(UnitOutcome::Blocked),
            model_unavailable: count(UnitOutcome::ModelUnavailable),
            pending_consent: count(UnitOutcome::PendingConsent),
            pending_relaunch: count(UnitOutcome::PendingRelaunch),
            deferred_remote: count(UnitOutcome::DeferredRemote),
            deferred_export: count(UnitOutcome::DeferredExport),
            cancelled,
            interrupted,
            units: self.units,
        }
    }
}
