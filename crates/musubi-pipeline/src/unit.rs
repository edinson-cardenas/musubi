//! Unidad de trabajo, alcance y estado del plan (§5, §5.1).
//!
//! Una unidad se identifica por [`UnitKey`] (etapa y alcance). Su huella
//! canónica `input_key` se calcula en [`crate::fingerprint`] a partir de las
//! entradas efectivas. El estado del plan distingue una unidad pendiente,
//! vigente, omitida, obsoleta, fallida, con salidas perdidas o con un intento
//! remoto incierto.

use std::collections::{BTreeMap, BTreeSet};

use musubi_domain::{
    AssetRef, Fingerprint, StageKind, UnitResult, UnitScope, UnitState, UnitStatus,
};
use musubi_store::{AssetKey, AssetStore, StoredUnit};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PlanState {
    /// No hay estado persistido para sus entradas.
    Pending,
    /// Resultado vigente: misma huella y salidas presentes y válidas. Incluye
    /// una unidad guardada como `Stale` cuyas entradas volvieron al valor que
    /// produjo el resultado; la siguiente ejecución la guarda como `Current`.
    Current,
    /// Omisión intencional vigente.
    Skipped,
    /// Resultado conservado con una huella distinta. Una omisión sigue
    /// guardada como `Skipped`: basta su huella para saber que no está
    /// vigente, y así no se pierde si las entradas vuelven a su valor.
    Stale,
    /// Último intento fallido.
    Failed,
    /// La huella coincide pero falta o está dañada una salida.
    MissingOutputs,
    /// Intento remoto incierto, aunque sus entradas hayan cambiado; no se
    /// reintenta sin relanzamiento explícito.
    Uncertain,
}

impl PlanState {
    /// La unidad se reutiliza sin ejecutarse.
    pub const fn is_reusable(self) -> bool {
        matches!(self, Self::Current | Self::Skipped)
    }
}

/// Entrada del plan: la unidad, su estado y lo que hay persistido de ella.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitPlan {
    pub unit: PlannedUnit,
    pub state: PlanState,
    pub stored: Option<StoredUnit>,
}

/// Estados persistidos de las unidades de un capítulo, con las que tienen
/// alguna salida perdida o dañada.
#[derive(Debug, Clone, Default)]
pub struct UnitStates {
    units: BTreeMap<UnitKey, StoredUnit>,
    damaged: BTreeSet<UnitKey>,
}

impl UnitStates {
    /// `is_valid` indica si un recurso sigue presente y coincide con su
    /// huella. Solo se consulta para las unidades con un resultado.
    pub fn new(stored: Vec<StoredUnit>, mut is_valid: impl FnMut(&AssetRef) -> bool) -> Self {
        let mut states = Self::default();
        for unit in stored {
            let key = UnitKey::new(unit.state.stage, unit.state.scope.clone());
            let has_result = matches!(
                unit.state.status,
                UnitStatus::Current | UnitStatus::Skipped | UnitStatus::Stale
            );
            if has_result && !unit.outputs.iter().all(&mut is_valid) {
                states.damaged.insert(key.clone());
            }
            states.units.insert(key, unit);
        }
        states
    }

    pub fn get(&self, key: &UnitKey) -> Option<&StoredUnit> {
        self.units.get(key)
    }

    /// Lo guardado de una unidad si conserva el resultado de una ejecución
    /// confirmada, vigente o no. Un intento incierto o fallido lo conserva si
    /// ya había uno con contenido; el primer intento no tiene ninguno.
    pub(crate) fn with_result(&self, key: &UnitKey) -> Option<&StoredUnit> {
        self.units.get(key).filter(|unit| match unit.state.status {
            UnitStatus::Current | UnitStatus::Skipped | UnitStatus::Stale => true,
            UnitStatus::Pending | UnitStatus::Failed | UnitStatus::Uncertain => {
                unit.result != UnitResult::None || !unit.outputs.is_empty()
            }
        })
    }

    /// Sustituye el estado de una unidad por uno recién confirmado.
    pub(crate) fn insert(&mut self, unit: StoredUnit, damaged: bool) {
        let key = UnitKey::new(unit.state.stage, unit.state.scope.clone());
        if damaged {
            self.damaged.insert(key.clone());
        } else {
            self.damaged.remove(&key);
        }
        self.units.insert(key, unit);
    }

    pub(crate) fn is_damaged(&self, key: &UnitKey) -> bool {
        self.damaged.contains(key)
    }

    /// Compara lo persistido de una unidad con la huella vigente de sus
    /// entradas.
    pub(crate) fn classify(&self, key: &UnitKey, input_key: Fingerprint) -> PlanState {
        let Some(stored) = self.units.get(key) else {
            return PlanState::Pending;
        };
        match stored.state.status {
            UnitStatus::Pending => PlanState::Pending,
            UnitStatus::Failed => PlanState::Failed,
            // Un envío sin resultado sigue siendo incierto aunque cambien las
            // entradas: el cargo pudo producirse (§5 «Reanudación»).
            UnitStatus::Uncertain => PlanState::Uncertain,
            UnitStatus::Current | UnitStatus::Skipped | UnitStatus::Stale => {
                if stored.state.input_key != Some(input_key) {
                    PlanState::Stale
                } else if self.is_damaged(key) {
                    PlanState::MissingOutputs
                } else if stored.state.status == UnitStatus::Skipped {
                    PlanState::Skipped
                } else {
                    PlanState::Current
                }
            }
        }
    }
}

/// Comprobación de salidas que recuerda las que ya encontró válidas, para no
/// volver a leer archivos grandes en cada planificación de una ejecución.
#[derive(Default)]
pub(crate) struct OutputChecks {
    valid: BTreeSet<AssetKey>,
}

impl OutputChecks {
    pub(crate) fn is_valid(&mut self, assets: &AssetStore, output: &AssetRef) -> bool {
        let key = AssetKey::from(*output);
        if self.valid.contains(&key) {
            return true;
        }
        let valid = assets.verify(key, None).is_ok();
        if valid {
            self.valid.insert(key);
        }
        valid
    }

    /// Se leyó y era válido.
    #[cfg(test)]
    pub(crate) fn has_read(&self, output: &AssetRef) -> bool {
        self.valid.contains(&AssetKey::from(*output))
    }
}
