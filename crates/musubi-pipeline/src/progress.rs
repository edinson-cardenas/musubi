//! Eventos de progreso por unidad, sin contenido editorial (§3.2, §5).
//!
//! La API acepta un callback o un canal mediante [`ProgressSink`]. Los
//! eventos solo llevan etapa, unidad, estado y contadores.

use std::collections::BTreeSet;
use std::sync::mpsc::Sender;

use musubi_domain::StageKind;

use crate::unit::UnitKey;

/// Estado de una unidad en el flujo de progreso.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnitProgress {
    /// Unidad planificada para esta ejecución.
    Planned,
    /// Unidad reutilizada sin ejecutarse.
    Reused,
    /// Ejecución iniciada (para las remotas, tras registrar el intento incierto).
    Started,
    /// Resultado confirmado en la base.
    Confirmed,
    Failed,
    Uncertain,
    /// Resultado descartado por interrupción o conflicto de alcance. La
    /// cancelación usa [`UnitProgress::Cancelled`].
    Discarded,
    /// Omisión intencional vigente.
    Skipped,
    /// No se despachó ([`crate::UnitOutcome::Blocked`]).
    Blocked,
    /// No se pudo ejecutar porque falta su modelo.
    ModelUnavailable,
    /// Pendiente: una remota sin consentimiento o sin relanzar.
    Pending,
    /// Etapa remota diferida por `--local-only`.
    Deferred,
    Cancelled,
    Interrupted,
}

/// Evento de progreso de una unidad. `total` cuenta las unidades conocidas de
/// la etapa, que puede crecer si la propia etapa crea regiones; `completed`,
/// las que ya tienen resultado, incluida la del evento.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressEvent {
    pub sequence: u64,
    pub stage: StageKind,
    pub unit: UnitKey,
    pub state: UnitProgress,
    pub completed: usize,
    pub total: usize,
}

/// Destino de los eventos de progreso.
pub trait ProgressSink: Send + Sync {
    fn emit(&self, event: ProgressEvent);
}

/// Adaptador para funciones y closures `Fn(ProgressEvent)`.
pub struct CallbackProgress<F>(pub F);

impl<F> ProgressSink for CallbackProgress<F>
where
    F: Fn(ProgressEvent) + Send + Sync,
{
    fn emit(&self, event: ProgressEvent) {
        (self.0)(event);
    }
}

impl ProgressSink for Sender<ProgressEvent> {
    fn emit(&self, event: ProgressEvent) {
        let _ = self.send(event);
    }
}

impl ProgressSink for tokio::sync::mpsc::UnboundedSender<ProgressEvent> {
    fn emit(&self, event: ProgressEvent) {
        let _ = self.send(event);
    }
}

/// Emisor interno: asigna la secuencia, lleva la cuenta de la etapa en curso y
/// omite el envío si no hay destino.
pub(crate) struct Emitter<'a> {
    sink: Option<&'a dyn ProgressSink>,
    sequence: u64,
    known: BTreeSet<UnitKey>,
    settled: BTreeSet<UnitKey>,
}

impl<'a> Emitter<'a> {
    pub(crate) fn new(sink: Option<&'a dyn ProgressSink>) -> Self {
        Self {
            sink,
            sequence: 0,
            known: BTreeSet::new(),
            settled: BTreeSet::new(),
        }
    }

    pub(crate) fn begin_stage(&mut self) {
        self.known.clear();
        self.settled.clear();
    }

    /// Anuncia las unidades que aún no se conocían.
    pub(crate) fn planned<'k>(&mut self, units: impl Iterator<Item = &'k UnitKey>) {
        let new: Vec<&UnitKey> = units
            .filter(|unit| self.known.insert((*unit).clone()))
            .collect();
        for unit in new {
            self.emit(unit, UnitProgress::Planned);
        }
    }

    pub(crate) fn started(&mut self, unit: &UnitKey) {
        self.emit(unit, UnitProgress::Started);
    }

    /// Anuncia el resultado de una unidad, ya contado en `completed`. Una
    /// unidad que se repite no se cuenta dos veces.
    pub(crate) fn settled(&mut self, unit: &UnitKey, state: UnitProgress) {
        self.settled.insert(unit.clone());
        self.emit(unit, state);
    }

    fn emit(&mut self, unit: &UnitKey, state: UnitProgress) {
        let Some(sink) = self.sink else {
            return;
        };
        self.sequence += 1;
        sink.emit(ProgressEvent {
            sequence: self.sequence,
            stage: unit.stage,
            unit: unit.clone(),
            state,
            completed: self.settled.len(),
            total: self.known.len(),
        });
    }
}
