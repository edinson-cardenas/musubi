//! Unidad de trabajo, alcance y estado del plan (§5, §5.1).
//!
//! Una unidad se identifica por [`UnitKey`] (etapa y alcance). Su huella
//! canónica `input_key` se calcula en [`crate::fingerprint`] a partir de las
//! entradas efectivas. El estado del plan distingue una unidad pendiente,
//! vigente, omitida, obsoleta, fallida, con salidas perdidas o con un intento
//! remoto incierto.

use musubi_domain::{AssetRef, Fingerprint, StageKind, UnitScope, UnitState, UnitStatus};

/// Identidad de una unidad de trabajo.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnitKey {
    pub stage: StageKind,
    pub scope: UnitScope,
}

impl UnitKey {
    pub fn new(stage: StageKind, scope: UnitScope) -> Self {
        Self { stage, scope }
    }

    pub fn state(&self, status: UnitStatus, input_key: Option<Fingerprint>) -> UnitState {
        UnitState {
            stage: self.stage,
            scope: self.scope.clone(),
            status,
            input_key,
        }
    }
}

/// Unidad planificada con la huella canónica de sus entradas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedUnit {
    pub key: UnitKey,
    pub input_key: Fingerprint,
}

/// Estado de una unidad al comparar el plan con lo persistido.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanState {
    /// No hay estado persistido para sus entradas.
    Pending,
    /// Resultado vigente: misma huella y salidas presentes y válidas.
    Current,
    /// Omisión intencional vigente.
    Skipped,
    /// Resultado conservado con una huella distinta, o marcado obsoleto.
    Stale,
    /// Último intento fallido.
    Failed,
    /// La huella coincide pero falta o está dañada una salida.
    MissingOutputs,
    /// Intento remoto incierto; no se reintenta sin relanzamiento explícito.
    Uncertain,
}

impl PlanState {
    /// La unidad debe ejecutarse para obtener un resultado vigente.
    pub const fn needs_run(self) -> bool {
        matches!(
            self,
            Self::Pending | Self::Stale | Self::Failed | Self::MissingOutputs
        )
    }

    /// La unidad se reutiliza sin ejecutarse.
    pub const fn is_reusable(self) -> bool {
        matches!(self, Self::Current | Self::Skipped)
    }

    /// El estado persistido debe marcarse como obsoleto para reflejar la
    /// invalidación sin ejecutar la unidad (por ejemplo, una etapa remota).
    pub const fn should_mark_stale(self) -> bool {
        matches!(self, Self::Stale | Self::MissingOutputs)
    }
}

/// Entrada del plan con el estado persistido y la decisión para la ejecución.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitPlan {
    pub unit: PlannedUnit,
    pub state: PlanState,
    pub stored_status: Option<UnitStatus>,
    pub stored_input_key: Option<Fingerprint>,
    pub outputs: Vec<AssetRef>,
}
