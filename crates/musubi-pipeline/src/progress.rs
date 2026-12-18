//! Eventos de progreso por unidad, sin contenido editorial (§3.2, §5).
//!
//! La API acepta un callback o un canal mediante [`ProgressSink`]. Los
//! eventos solo llevan etapa, unidad, estado y contadores.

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
    /// Pendiente (por ejemplo, una remota sin consentimiento).
    Pending,
    /// Etapa remota diferida por `--local-only`.
    Deferred,
    Cancelled,
    Interrupted,
}

/// Evento de progreso de una unidad.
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

/// Emisor interno que asigna la secuencia y omite el envío si no hay destino.
pub(crate) struct Emitter<'a> {
    sink: Option<&'a dyn ProgressSink>,
    sequence: u64,
}

impl<'a> Emitter<'a> {
    pub(crate) fn new(sink: Option<&'a dyn ProgressSink>) -> Self {
        Self { sink, sequence: 0 }
    }

    pub(crate) fn emit(
        &mut self,
        stage: StageKind,
        unit: &UnitKey,
        state: UnitProgress,
        completed: usize,
        total: usize,
    ) {
        let Some(sink) = self.sink else {
            return;
        };
        self.sequence += 1;
        sink.emit(ProgressEvent {
            sequence: self.sequence,
            stage,
            unit: unit.clone(),
            state,
            completed,
            total,
        });
    }
}
