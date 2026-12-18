//! Orquestación compartida por la CLI y Desktop (§3.2, §5, §6.7).
//!
//! [`Orchestrator::run_blocking`] es el motor bloqueante que usa la CLI y que
//! la entrada asíncrona llama dentro de `tokio::task::spawn_blocking`. Ambos
//! reutilizan exactamente la misma orquestación: lecturas de SQLite, E/S de
//! archivos y ejecución de las etapas ocurren fuera de los trabajadores
//! asíncronos.
//!
//! El motor mantiene el [`Project`] en su propio hilo. Los trabajadores solo
//! calculan con datos del dominio y devuelven un [`StageOutcome`]; el motor
//! publica los recursos, abre la transacción corta de confirmación con la
//! revisión de partida capturada al admitir la unidad y descarta el resultado
//! si el alcance cambió entretanto (`StoreError::ScopeConflict`).
//!
//! **Invalidación.** Al planificar una etapa se comparan las huellas con los
//! estados persistidos. Solo se marcan como `Stale` las unidades vigentes
//! cuya huella cambió o cuyas salidas faltan; no se ejecuta ninguna etapa
//! remota por ese motivo. Las remotas solo se despachan con consentimiento y,
//! antes de enviarse, se persiste `Uncertain`. Tras un fallo o una
//! interrupción, una unidad remota queda `Uncertain` y no se reintenta sin
//! relanzamiento explícito ([`RunOptions::relaunch_uncertain`] o
//! [`RunOptions::relaunch`]).
//!
//! **Cancelación.** El token impide admitir unidades nuevas y hace que los
//! resultados que terminen después se descarten. Las unidades ya confirmadas
//! se conservan.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;

use musubi_domain::stages::translation::{RemoteAuthorization, RemoteModality, check_consent};
use musubi_domain::{
    AssetRef, ChapterContent, ChapterId, Fingerprint, PageId, StageKind, UnitScope, UnitState,
    UnitStatus,
};
use musubi_store::{
    AssetKey, AssetStore, CommandKind, PageConflicts, Precondition, Project, PublishedAsset,
    RevisionScope, Revisions, SeriesSnapshot, StoreError, StoredUnit,
};

use crate::PipelineError;
use crate::cancel::CancellationToken;
use crate::config::PipelineConfig;
use crate::fingerprint::compute_plan;
use crate::progress::{Emitter, ProgressSink, UnitProgress};
use crate::stages::{StageDriver, StageError, StageInput, StageOutcome, StageRegistry};
use crate::unit::{PlanState, PlannedUnit, UnitKey, UnitPlan};

/// Orden de etapas del §5 para las etapas modelables en S1.4.
const STAGE_ORDER: [StageKind; 14] = [
    StageKind::Detect,
    StageKind::BubbleSeg,
    StageKind::PanelsOrder,
    StageKind::Classify,
    StageKind::Ocr,
    StageKind::Bible,
    StageKind::EffectiveClassification,
    StageKind::Clean,
    StageKind::Budget,
    StageKind::Translate,
    StageKind::ResolveNotes,
    StageKind::SfxAnchor,
    StageKind::Typeset,
    StageKind::Export,
];

// ---------------------------------------------------------------------------
// Opciones y resultado

/// Opciones de una ejecución.
#[derive(Clone, Default)]
pub struct RunOptions {
    /// Limita la ejecución al trabajo local: no se despachan etapas remotas
    /// (`bible` y `translate`).
    pub local_only: bool,
    /// Autorización vigente para llamadas remotas de texto (§6.5).
    pub authorization: Option<RemoteAuthorization>,
    /// Relanza explícitamente todas las unidades remotas en estado
    /// `Uncertain`.
    pub relaunch_uncertain: bool,
    /// Relanza explícitamente unidades concretas en estado `Uncertain`.
    pub relaunch: BTreeSet<UnitKey>,
    /// Señal de cancelación cooperativa.
    pub cancel: CancellationToken,
}

impl fmt::Debug for RunOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunOptions")
            .field("local_only", &self.local_only)
            .field("authorized", &self.authorization.is_some())
            .field("relaunch_uncertain", &self.relaunch_uncertain)
            .field("relaunch", &self.relaunch.len())
            .field("cancel", &self.cancel)
            .finish()
    }
}

impl RunOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn local_only() -> Self {
        Self {
            local_only: true,
            ..Self::default()
        }
    }

    pub fn with_authorization(mut self, authorization: RemoteAuthorization) -> Self {
        self.authorization = Some(authorization);
        self
    }

    pub fn relaunch_uncertain(mut self) -> Self {
        self.relaunch_uncertain = true;
        self
    }

    pub fn relaunch(mut self, key: UnitKey) -> Self {
        self.relaunch.insert(key);
        self
    }

    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }

    fn should_relaunch(&self, key: &UnitKey) -> bool {
        self.relaunch_uncertain || self.relaunch.contains(key)
    }
}

/// Resultado de una unidad en el informe de ejecución.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnitOutcome {
    /// Vigente y reutilizada sin ejecutar.
    Reused,
    /// Ejecutada y confirmada.
    Executed,
    /// Omisión intencional vigente.
    Skipped,
    /// El intento falló y quedó registrado como `Failed`.
    Failed,
    /// Intento remoto incierto o no relanzado.
    Uncertain,
    /// Resultado atrasado descartado por conflicto de alcance o interrupción.
    Discarded,
    /// Etapa remota sin consentimiento; queda pendiente.
    PendingConsent,
    /// Etapa remota diferida por `local_only`.
    DeferredRemote,
    /// `Export` no se despacha hasta que S1.5/S6.6 validen la instantánea
    /// aprobada y la página sin rotulación.
    DeferredExport,
    /// Resultado descartado porque la ejecución se canceló.
    Cancelled,
    /// Ejecución detenida por una interrupción controlada.
    Interrupted,
}

/// Resultado por unidad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitReport {
    pub key: UnitKey,
    pub input_key: Fingerprint,
    pub outcome: UnitOutcome,
}

/// Informe de una ejecución, sin contenido editorial ni rutas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunReport {
    pub units: Vec<UnitReport>,
    pub executed: usize,
    pub reused: usize,
    pub skipped: usize,
    pub failed: usize,
    pub uncertain: usize,
    pub discarded: usize,
    pub pending_consent: usize,
    pub deferred_remote: usize,
    pub deferred_export: usize,
    pub cancelled: bool,
    pub interrupted: bool,
}

impl RunReport {
    fn record(&mut self, unit: &PlannedUnit, outcome: UnitOutcome) {
        match outcome {
            UnitOutcome::Reused => self.reused += 1,
            UnitOutcome::Executed => self.executed += 1,
            UnitOutcome::Skipped => self.skipped += 1,
            UnitOutcome::Failed => self.failed += 1,
            UnitOutcome::Uncertain => self.uncertain += 1,
            UnitOutcome::Discarded => self.discarded += 1,
            UnitOutcome::PendingConsent => self.pending_consent += 1,
            UnitOutcome::DeferredRemote => self.deferred_remote += 1,
            UnitOutcome::DeferredExport => self.deferred_export += 1,
            UnitOutcome::Cancelled | UnitOutcome::Interrupted => {}
        }
        self.units.push(UnitReport {
            key: unit.key.clone(),
            input_key: unit.input_key,
            outcome,
        });
    }

    /// Resultado registrado para una unidad, si participó en la ejecución.
    pub fn outcome_for(&self, key: &UnitKey) -> Option<UnitOutcome> {
        self.units
            .iter()
            .find(|entry| &entry.key == key)
            .map(|entry| entry.outcome)
    }
}

// ---------------------------------------------------------------------------
// Clasificación del plan

/// Clasifica las unidades planificadas frente a los estados persistidos y
/// verifica que las salidas de las unidades vigentes sigan presentes y
/// válidas. No modifica nada.
pub fn classify_plan(
    planned: &[PlannedUnit],
    stored: &[StoredUnit],
    assets: &AssetStore,
) -> Vec<UnitPlan> {
    let mut index: BTreeMap<(StageKind, UnitScope), &StoredUnit> = BTreeMap::new();
    for unit in stored {
        index.insert((unit.state.stage, unit.state.scope.clone()), unit);
    }
    planned
        .iter()
        .map(|unit| {
            let found = index.get(&(unit.key.stage, unit.key.scope.clone()));
            let state = match found {
                None => PlanState::Pending,
                Some(stored_unit) => classify_state(unit, stored_unit, assets),
            };
            UnitPlan {
                unit: unit.clone(),
                state,
                stored_status: found.map(|unit| unit.state.status),
                stored_input_key: found.and_then(|unit| unit.state.input_key),
                outputs: found.map(|unit| unit.outputs.clone()).unwrap_or_default(),
            }
        })
        .collect()
}

fn classify_state(planned: &PlannedUnit, stored: &StoredUnit, assets: &AssetStore) -> PlanState {
    match stored.state.status {
        UnitStatus::Pending => PlanState::Pending,
        UnitStatus::Stale => PlanState::Stale,
        UnitStatus::Failed => PlanState::Failed,
        UnitStatus::Uncertain => PlanState::Uncertain,
        UnitStatus::Current | UnitStatus::Skipped => {
            if stored.state.input_key != Some(planned.input_key) {
                return PlanState::Stale;
            }
            if !outputs_valid(&stored.outputs, assets) {
                return PlanState::MissingOutputs;
            }
            if stored.state.status == UnitStatus::Skipped {
                PlanState::Skipped
            } else {
                PlanState::Current
            }
        }
    }
}

fn outputs_valid(outputs: &[AssetRef], assets: &AssetStore) -> bool {
    outputs
        .iter()
        .all(|output| assets.verify(AssetKey::from(*output), None).is_ok())
}

/// Planifica y clasifica el capítulo actual de un proyecto abierto.
pub fn plan_project(
    project: &Project,
    config: &PipelineConfig,
) -> Result<Vec<UnitPlan>, PipelineError> {
    let snapshot = load_stage_snapshot(project, config, None)?;
    let stored = project.unit_states()?;
    let planned = compute_plan(&snapshot.content, &snapshot.series, config);
    Ok(classify_plan(&planned, &stored, project.assets()))
}

/// Lee en una instantánea coherente el contenido, la serie aplicada, los
/// conflictos persistidos y las revisiones de los alcances. Si una
/// confirmación ajena se intercala entre lecturas, repite la lectura.
fn load_stage_snapshot(
    project: &Project,
    config: &PipelineConfig,
    authorization: Option<RemoteAuthorization>,
) -> Result<StageSnapshot, PipelineError> {
    for _ in 0..8 {
        let (content, revisions) = project.load()?;
        let series = project.applied_series()?;
        let mut conflicts = BTreeMap::new();
        let mut consistent = true;
        for page in &content.pages {
            let (page_conflicts, page_revisions) = project.conflicts(page.page.id())?;
            if page_revisions.commit() != revisions.commit()
                || page_revisions.page(page.page.id()) != revisions.page(page.page.id())
            {
                consistent = false;
            }
            conflicts.insert(page.page.id(), page_conflicts);
        }
        let final_revisions = project.revisions()?;
        if final_revisions != revisions {
            consistent = false;
        }
        if consistent {
            return Ok(StageSnapshot {
                content,
                conflicts,
                series,
                revisions,
                config: config.clone(),
                authorization,
            });
        }
    }
    Err(PipelineError::UnstableSnapshot)
}

// ---------------------------------------------------------------------------
// Orquestador

/// Orquestador compartido entre la CLI y Desktop.
#[derive(Clone)]
pub struct Orchestrator {
    config: PipelineConfig,
    registry: StageRegistry,
}

impl Orchestrator {
    pub fn new(config: PipelineConfig) -> Self {
        Self {
            config,
            registry: StageRegistry::new(),
        }
    }

    pub fn with_registry(config: PipelineConfig, registry: StageRegistry) -> Self {
        Self { config, registry }
    }

    pub fn config(&self) -> &PipelineConfig {
        &self.config
    }

    pub fn registry(&self) -> &StageRegistry {
        &self.registry
    }

    pub fn register<D>(&mut self, driver: D) -> &mut Self
    where
        D: StageDriver + 'static,
    {
        self.registry.register(driver);
        self
    }

    pub fn register_shared(&mut self, driver: Arc<dyn StageDriver>) -> &mut Self {
        self.registry.register_shared(driver);
        self
    }

    /// Planifica y clasifica el proyecto sin ejecutar ninguna unidad.
    pub fn plan(&self, project: &Project) -> Result<Vec<UnitPlan>, PipelineError> {
        plan_project(project, &self.config)
    }

    /// Entrada bloqueante compartida por la CLI y por la entrada asíncrona.
    #[allow(clippy::too_many_lines)]
    pub fn run_blocking(
        &self,
        project: &mut Project,
        options: &RunOptions,
        progress: Option<&dyn ProgressSink>,
    ) -> Result<RunReport, PipelineError> {
        if options.local_only && options.authorization.is_some() {
            return Err(PipelineError::InvalidOptions(
                "--local-only no admite autorización remota",
            ));
        }
        let mut report = RunReport::default();
        let mut emitter = Emitter::new(progress);
        let cancel = &options.cancel;
        let command = CommandKind::new("pipeline.units")?;
        let invalidate_command = CommandKind::new("pipeline.invalidate")?;

        for stage in STAGE_ORDER {
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            if report.interrupted {
                break;
            }
            let Some(driver) = self.registry.driver(stage).cloned() else {
                continue;
            };
            let mut snapshot = load_stage_snapshot(project, &self.config, None)?;
            let authorized = stage.is_remote()
                && remote_consent_granted(options, &self.config, snapshot.content.chapter.id);
            snapshot.authorization = if authorized {
                options.authorization.clone()
            } else {
                None
            };
            let _stage_span = tracing::debug_span!(
                "pipeline.stage",
                chapter = %snapshot.content.chapter.id,
                stage = ?stage
            )
            .entered();
            let stored = project.unit_states()?;
            let planned_all = compute_plan(&snapshot.content, &snapshot.series, &self.config);
            let planned: Vec<PlannedUnit> = planned_all
                .into_iter()
                .filter(|unit| unit.key.stage == stage)
                .collect();
            if planned.is_empty() {
                continue;
            }
            let entries = classify_plan(&planned, &stored, project.assets());
            let total = entries.len();
            let mut completed = 0usize;
            for entry in &entries {
                emitter.emit(
                    stage,
                    &entry.unit.key,
                    UnitProgress::Planned,
                    completed,
                    total,
                );
            }

            // Invalidación: solo marca estados, nunca ejecuta ni llama a un
            // proveedor remoto.
            let to_mark: Vec<(UnitState, Vec<AssetRef>)> = entries
                .iter()
                .filter(|entry| {
                    entry.state.should_mark_stale()
                        && matches!(
                            entry.stored_status,
                            Some(UnitStatus::Current | UnitStatus::Skipped)
                        )
                })
                .map(|entry| {
                    (
                        UnitState {
                            stage: entry.unit.key.stage,
                            scope: entry.unit.key.scope.clone(),
                            status: UnitStatus::Stale,
                            input_key: entry.stored_input_key,
                        },
                        entry.outputs.clone(),
                    )
                })
                .collect();
            if !to_mark.is_empty() {
                project.commit(
                    Precondition::CheckedByCaller,
                    &invalidate_command,
                    |writer| {
                        for (state, outputs) in &to_mark {
                            writer.put_unit_state(state, outputs)?;
                        }
                        Ok(())
                    },
                )?;
            }

            let mut runnable: Vec<PlannedUnit> = Vec::new();
            for entry in &entries {
                let unit = &entry.unit;
                if entry.state.is_reusable() {
                    let outcome = if entry.state == PlanState::Skipped {
                        UnitOutcome::Skipped
                    } else {
                        UnitOutcome::Reused
                    };
                    let progress_state = if outcome == UnitOutcome::Skipped {
                        UnitProgress::Skipped
                    } else {
                        UnitProgress::Reused
                    };
                    report.record(unit, outcome);
                    emitter.emit(stage, &unit.key, progress_state, completed, total);
                    completed += 1;
                    continue;
                }
                if stage == StageKind::Export {
                    report.record(unit, UnitOutcome::DeferredExport);
                    emitter.emit(stage, &unit.key, UnitProgress::Deferred, completed, total);
                    completed += 1;
                    continue;
                }
                if entry.state == PlanState::Uncertain && !options.should_relaunch(&unit.key) {
                    report.record(unit, UnitOutcome::Uncertain);
                    emitter.emit(stage, &unit.key, UnitProgress::Uncertain, completed, total);
                    completed += 1;
                    continue;
                }
                if stage.is_remote() {
                    if options.local_only {
                        report.record(unit, UnitOutcome::DeferredRemote);
                        emitter.emit(stage, &unit.key, UnitProgress::Deferred, completed, total);
                        completed += 1;
                        continue;
                    }
                    if !authorized {
                        report.record(unit, UnitOutcome::PendingConsent);
                        emitter.emit(stage, &unit.key, UnitProgress::Pending, completed, total);
                        completed += 1;
                        continue;
                    }
                }
                runnable.push(unit.clone());
            }

            if runnable.is_empty() {
                continue;
            }
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            let limits = self.config.limits();
            let runner = StageJobRunner {
                driver,
                stage,
                snapshot: Arc::new(snapshot),
                cancel: cancel.clone(),
                command: &command,
                emitter: &mut emitter,
                report: &mut report,
                completed: &mut completed,
                total,
                worker_count: limits.cpu_tasks().get(),
                max_pages: limits.pages_in_flight().get(),
            };
            let loop_outcome = runner.run(project, runnable)?;
            match loop_outcome {
                StageLoop::Finished => {}
                StageLoop::Cancelled => {
                    report.cancelled = true;
                    break;
                }
                StageLoop::Interrupted => {
                    report.interrupted = true;
                    break;
                }
            }
        }
        Ok(report)
    }

    /// Entrada asíncrona para Desktop. El motor bloqueante se ejecuta en
    /// `tokio::task::spawn_blocking` para no bloquear el trabajador async.
    /// Devuelve el proyecto abierto junto al informe.
    pub async fn run_async(
        &self,
        project: Project,
        options: RunOptions,
        progress: Option<Arc<dyn ProgressSink>>,
    ) -> Result<(Project, RunReport), PipelineError> {
        let orchestrator = self.clone();
        let handle = tokio::task::spawn_blocking(move || {
            let mut project = project;
            let sink: Option<&dyn ProgressSink> = progress.as_deref();
            let report = orchestrator.run_blocking(&mut project, &options, sink)?;
            Ok::<_, PipelineError>((project, report))
        });
        match handle.await {
            Ok(result) => result,
            Err(_) => Err(PipelineError::BackgroundTask),
        }
    }
}

/// Comprueba el consentimiento remoto contra el destino efectivo de la
/// configuración, el capítulo y las modalidades efectivas. El adaptador de
/// `agents-llm` volverá a comprobarlo antes de cada envío en S5.
fn remote_consent_granted(
    options: &RunOptions,
    config: &PipelineConfig,
    chapter_id: ChapterId,
) -> bool {
    if options.local_only {
        return false;
    }
    let Some(target) = config.remote_target() else {
        return false;
    };
    let Some(authorization) = options.authorization.as_ref() else {
        return false;
    };
    if check_consent(
        Some(authorization),
        chapter_id,
        target,
        RemoteModality::Text,
    )
    .is_err()
    {
        return false;
    }
    if config.remote_images()
        && check_consent(
            Some(authorization),
            chapter_id,
            target,
            RemoteModality::Images,
        )
        .is_err()
    {
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// Ejecución por trabajadores acotados

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageLoop {
    Finished,
    Cancelled,
    Interrupted,
}

struct StageSnapshot {
    content: ChapterContent,
    conflicts: BTreeMap<PageId, PageConflicts>,
    series: SeriesSnapshot,
    /// Revisiones leídas en la misma instantánea que el contenido.
    revisions: Revisions,
    config: PipelineConfig,
    authorization: Option<RemoteAuthorization>,
}

struct Job {
    unit: PlannedUnit,
    snapshot: Arc<StageSnapshot>,
    cancel: CancellationToken,
}

struct JobQueueState {
    jobs: VecDeque<Job>,
    closed: bool,
}

struct JobQueue {
    state: Mutex<JobQueueState>,
    ready: Condvar,
}

impl JobQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(JobQueueState {
                jobs: VecDeque::new(),
                closed: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, JobQueueState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn push(&self, job: Job) {
        let mut state = self.lock();
        state.jobs.push_back(job);
        self.ready.notify_one();
    }

    fn pop(&self) -> Option<Job> {
        let mut state = self.lock();
        loop {
            if let Some(job) = state.jobs.pop_front() {
                return Some(job);
            }
            if state.closed {
                return None;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        self.ready.notify_all();
    }
}

struct QueueCloser {
    queue: Arc<JobQueue>,
}

impl Drop for QueueCloser {
    fn drop(&mut self) {
        self.queue.close();
    }
}

struct ActiveInfo {
    unit: PlannedUnit,
    pages: Vec<PageId>,
    /// Alcances de revisión que la unidad bloquea mientras está en vuelo.
    scopes: Vec<RevisionScope>,
    precondition: Precondition,
}

struct StageJobRunner<'a, 'p> {
    driver: Arc<dyn StageDriver>,
    stage: StageKind,
    snapshot: Arc<StageSnapshot>,
    cancel: CancellationToken,
    command: &'a CommandKind,
    emitter: &'a mut Emitter<'p>,
    report: &'a mut RunReport,
    completed: &'a mut usize,
    total: usize,
    worker_count: usize,
    max_pages: usize,
}

impl StageJobRunner<'_, '_> {
    #[allow(clippy::too_many_lines)]
    fn run(
        self,
        project: &mut Project,
        runnable: Vec<PlannedUnit>,
    ) -> Result<StageLoop, PipelineError> {
        let StageJobRunner {
            driver,
            stage,
            snapshot,
            cancel,
            command,
            emitter,
            report,
            completed,
            total,
            worker_count,
            max_pages,
        } = self;
        let mut snapshot = snapshot;

        let queue = Arc::new(JobQueue::new());
        let (result_tx, result_rx) =
            mpsc::channel::<(UnitKey, Result<Box<dyn StageOutcome>, StageError>)>();

        let stop = thread::scope(|scope| -> Result<StageLoop, PipelineError> {
            let _closer = QueueCloser {
                queue: Arc::clone(&queue),
            };
            for _ in 0..worker_count {
                let worker_queue = Arc::clone(&queue);
                let worker_tx = result_tx.clone();
                let worker_driver = Arc::clone(&driver);
                scope.spawn(move || {
                    while let Some(job) = worker_queue.pop() {
                        // Solo se captura el pánico de `StageDriver::execute`
                        // (contrato documentado en `StageDriver`); los pánicos
                        // de `StageOutcome` no se capturan aquí.
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            execute_job(&worker_driver, &job)
                        }))
                        .unwrap_or(Err(StageError::Panicked));
                        let _ = worker_tx.send((job.unit.key.clone(), result));
                    }
                });
            }
            drop(result_tx);

            let mut pending: VecDeque<PlannedUnit> = runnable.into_iter().collect();
            let mut active: BTreeMap<UnitKey, ActiveInfo> = BTreeMap::new();
            let mut page_counts: BTreeMap<PageId, usize> = BTreeMap::new();
            let mut active_scopes: BTreeSet<RevisionScope> = BTreeSet::new();
            let mut stop: Option<StageLoop> = None;

            loop {
                if stop.is_none() && cancel.is_cancelled() {
                    stop = Some(StageLoop::Cancelled);
                    pending.clear();
                }
                if stop.is_none() {
                    while active.len() < worker_count {
                        if cancel.is_cancelled() {
                            stop = Some(StageLoop::Cancelled);
                            pending.clear();
                            break;
                        }
                        let Some(index) = dispatchable_index(
                            &pending,
                            &page_counts,
                            &active_scopes,
                            max_pages,
                            &snapshot.content,
                        ) else {
                            break;
                        };
                        let Some(unit) = pending.remove(index) else {
                            break;
                        };
                        let pages = unit_pages(&unit.key, &snapshot.content);
                        let scopes = unit_revision_scopes(&unit.key, &snapshot.content);
                        let precondition =
                            snapshot.revisions.expect_pipeline(scopes.iter().copied())?;
                        if stage.is_remote() {
                            project.commit(Precondition::CheckedByCaller, command, |writer| {
                                writer.put_unit_state(
                                    &UnitState {
                                        stage: unit.key.stage,
                                        scope: unit.key.scope.clone(),
                                        status: UnitStatus::Uncertain,
                                        input_key: Some(unit.input_key),
                                    },
                                    &[],
                                )
                            })?;
                        }
                        for page in &pages {
                            *page_counts.entry(*page).or_insert(0) += 1;
                        }
                        for scope in &scopes {
                            active_scopes.insert(*scope);
                        }
                        active.insert(
                            unit.key.clone(),
                            ActiveInfo {
                                unit: unit.clone(),
                                pages,
                                scopes,
                                precondition,
                            },
                        );
                        emitter.emit(stage, &unit.key, UnitProgress::Started, *completed, total);
                        queue.push(Job {
                            unit,
                            snapshot: Arc::clone(&snapshot),
                            cancel: cancel.clone(),
                        });
                    }
                }
                if active.is_empty() {
                    break;
                }
                let (key, result) = match result_rx.recv() {
                    Ok(value) => value,
                    Err(_) => break,
                };
                let Some(ActiveInfo {
                    unit: active_unit,
                    pages,
                    scopes,
                    precondition,
                }) = active.remove(&key)
                else {
                    continue;
                };
                for page in &pages {
                    if let Some(count) = page_counts.get_mut(page) {
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            page_counts.remove(page);
                        }
                    }
                }
                for scope in &scopes {
                    active_scopes.remove(scope);
                }
                let unit = &active_unit;
                let chapter_id = snapshot.content.chapter.id;
                let _unit_span = tracing::debug_span!(
                    "pipeline.unit",
                    chapter = %chapter_id,
                    stage = ?stage,
                    scope = ?unit.key.scope
                )
                .entered();
                if stop.is_none() && cancel.is_cancelled() {
                    stop = Some(StageLoop::Cancelled);
                    pending.clear();
                }
                if let Some(reason) = stop {
                    // Los resultados tardíos de una ejecución cancelada o
                    // interrumpida no se confirman.
                    let (outcome, progress_state) = match reason {
                        StageLoop::Cancelled => (UnitOutcome::Cancelled, UnitProgress::Cancelled),
                        StageLoop::Interrupted | StageLoop::Finished => {
                            (UnitOutcome::Discarded, UnitProgress::Discarded)
                        }
                    };
                    report.record(unit, outcome);
                    emitter.emit(stage, &key, progress_state, *completed, total);
                    *completed += 1;
                    continue;
                }
                match result {
                    Err(StageError::Interrupted) => {
                        if stage.is_remote() {
                            report.record(unit, UnitOutcome::Uncertain);
                            emitter.emit(stage, &key, UnitProgress::Uncertain, *completed, total);
                        } else {
                            report.record(unit, UnitOutcome::Interrupted);
                            emitter.emit(stage, &key, UnitProgress::Interrupted, *completed, total);
                        }
                        *completed += 1;
                        stop = Some(StageLoop::Interrupted);
                        pending.clear();
                    }
                    Err(_) => {
                        if stage.is_remote() {
                            report.record(unit, UnitOutcome::Uncertain);
                            emitter.emit(stage, &key, UnitProgress::Uncertain, *completed, total);
                        } else {
                            persist_unit_status(project, command, unit, UnitStatus::Failed)?;
                            report.record(unit, UnitOutcome::Failed);
                            emitter.emit(stage, &key, UnitProgress::Failed, *completed, total);
                        }
                        *completed += 1;
                    }
                    Ok(outcome) => {
                        let produced = outcome.produced_assets();
                        let mut published: Vec<PublishedAsset> = Vec::with_capacity(produced.len());
                        let mut publish_failed = false;
                        for asset in &produced {
                            match project.assets().publish(asset.page_id, &asset.bytes) {
                                Ok(published_asset) => published.push(published_asset),
                                Err(_) => {
                                    publish_failed = true;
                                    break;
                                }
                            }
                        }
                        if publish_failed {
                            if stage.is_remote() {
                                report.record(unit, UnitOutcome::Uncertain);
                                emitter.emit(
                                    stage,
                                    &key,
                                    UnitProgress::Uncertain,
                                    *completed,
                                    total,
                                );
                            } else {
                                persist_unit_status(project, command, unit, UnitStatus::Failed)?;
                                report.record(unit, UnitOutcome::Failed);
                                emitter.emit(stage, &key, UnitProgress::Failed, *completed, total);
                            }
                            *completed += 1;
                            continue;
                        }
                        let outputs: Vec<AssetRef> = produced
                            .iter()
                            .zip(published.iter())
                            .map(|(asset, published_asset)| AssetRef {
                                page_id: published_asset.page_id(),
                                role: asset.role,
                                fingerprint: published_asset.fingerprint(),
                            })
                            .collect();
                        let state = UnitState {
                            stage: unit.key.stage,
                            scope: unit.key.scope.clone(),
                            status: UnitStatus::Current,
                            input_key: Some(unit.input_key),
                        };
                        let commit = project.commit(precondition, command, |writer| {
                            for asset in &published {
                                writer.confirm_asset(asset)?;
                            }
                            outcome.apply(writer, &published)?;
                            writer.put_unit_state(&state, &outputs)?;
                            Ok(())
                        });
                        match commit {
                            Ok(committed) => {
                                report.record(unit, UnitOutcome::Executed);
                                emitter.emit(
                                    stage,
                                    &key,
                                    UnitProgress::Confirmed,
                                    *completed,
                                    total,
                                );
                                if committed.changed && !pending.is_empty() {
                                    // Otra unidad de la misma página pudo
                                    // avanzar la revisión al confirmar: se
                                    // refresca la instantánea coherente para
                                    // las siguientes admisiones.
                                    let fresh = load_stage_snapshot(
                                        project,
                                        &snapshot.config,
                                        snapshot.authorization.clone(),
                                    )?;
                                    let planned_fresh: Vec<PlannedUnit> =
                                        compute_plan(&fresh.content, &fresh.series, &fresh.config)
                                            .into_iter()
                                            .filter(|unit| unit.key.stage == stage)
                                            .collect();
                                    let pending_keys: BTreeSet<UnitKey> =
                                        pending.iter().map(|unit| unit.key.clone()).collect();
                                    pending = planned_fresh
                                        .into_iter()
                                        .filter(|unit| pending_keys.contains(&unit.key))
                                        .collect();
                                    snapshot = Arc::new(fresh);
                                }
                            }
                            Err(StoreError::ScopeConflict { .. }) => {
                                // Una edición posterior al inicio invalida la
                                // confirmación: se descarta el resultado sin
                                // confirmar ni refrescar entradas viejas.
                                report.record(unit, UnitOutcome::Discarded);
                                emitter.emit(
                                    stage,
                                    &key,
                                    UnitProgress::Discarded,
                                    *completed,
                                    total,
                                );
                            }
                            Err(other) => return Err(PipelineError::Store(other)),
                        }
                        *completed += 1;
                    }
                }
            }
            Ok(stop.unwrap_or(StageLoop::Finished))
        })?;
        Ok(stop)
    }
}

fn execute_job(
    driver: &Arc<dyn StageDriver>,
    job: &Job,
) -> Result<Box<dyn StageOutcome>, StageError> {
    if job.cancel.is_cancelled() {
        return Err(StageError::Interrupted);
    }
    let _unit_span = tracing::debug_span!(
        "pipeline.worker.unit",
        chapter = %job.snapshot.content.chapter.id,
        stage = ?job.unit.key.stage,
        scope = ?job.unit.key.scope
    )
    .entered();
    let input = StageInput {
        unit: &job.unit.key,
        input_key: job.unit.input_key,
        chapter: &job.snapshot.content,
        conflicts: &job.snapshot.conflicts,
        series: &job.snapshot.series,
        config: &job.snapshot.config,
        cancel: &job.cancel,
        authorization: job.snapshot.authorization.as_ref(),
    };
    driver.execute(&input)
}

fn persist_unit_status(
    project: &mut Project,
    command: &CommandKind,
    unit: &PlannedUnit,
    status: UnitStatus,
) -> Result<(), PipelineError> {
    let state = UnitState {
        stage: unit.key.stage,
        scope: unit.key.scope.clone(),
        status,
        input_key: Some(unit.input_key),
    };
    project.commit(Precondition::CheckedByCaller, command, |writer| {
        writer.put_unit_state(&state, &[])
    })?;
    Ok(())
}

fn dispatchable_index(
    pending: &VecDeque<PlannedUnit>,
    active_pages: &BTreeMap<PageId, usize>,
    active_scopes: &BTreeSet<RevisionScope>,
    max_pages: usize,
    content: &ChapterContent,
) -> Option<usize> {
    for (index, unit) in pending.iter().enumerate() {
        let scopes = unit_revision_scopes(&unit.key, content);
        if scopes.iter().any(|scope| active_scopes.contains(scope)) {
            // Serializa las unidades que comparten página o alcance.
            continue;
        }
        let pages = unit_pages(&unit.key, content);
        let mut new_pages = BTreeSet::new();
        for page in &pages {
            if !active_pages.contains_key(page) {
                new_pages.insert(*page);
            }
        }
        if active_pages.len() + new_pages.len() <= max_pages {
            return Some(index);
        }
        // Una unidad indivisible que abarca más páginas que el límite se
        // ejecuta sola: `pages_in_flight` acota la concurrencia entre
        // unidades, no el tamaño de una unidad individual.
        if active_pages.is_empty() && pages.len() > max_pages {
            return Some(index);
        }
    }
    None
}

fn unit_pages(key: &UnitKey, content: &ChapterContent) -> Vec<PageId> {
    match &key.scope {
        UnitScope::Page(page_id) => vec![*page_id],
        UnitScope::Region(region_id) => content
            .pages
            .iter()
            .find_map(|page| {
                page.regions
                    .iter()
                    .any(|region| region.id() == *region_id)
                    .then_some(page.page.id())
            })
            .into_iter()
            .collect(),
        UnitScope::Batch(pages) => pages.clone(),
        // Un alcance de capítulo cuenta todas las páginas reales.
        UnitScope::Chapter(_) => content.pages.iter().map(|page| page.page.id()).collect(),
    }
}

/// Alcances de revisión de los que depende la huella de una unidad.
///
/// **Regla:** los alcances de una unidad son exactamente las dependencias
/// efectivas de su huella, no solo las entidades que escribe. Así, una
/// edición concurrente en cualquier entrada de la huella hace fallar la
/// precondición y descarta el resultado atrasado.
///
/// * `Bible`, `Translate`, `ResolveNotes` y `Export` leen el guion de todas
///   las páginas, la guía y la serie: todas las páginas + capítulo.
/// * `EffectiveClassification` y `Clean` dependen de la biblia vigente y de
///   la clasificación efectiva: todas las páginas + capítulo.
/// * `Budget`, `SfxAnchor` y `Typeset` (página y capítulo) incluyen la
///   clasificación efectiva y/o el arte limpio, que dependen de la biblia y
///   del guion de todas las páginas: todas las páginas + capítulo.
/// * `Ocr` incluye `chapter.source_language`: las páginas de la unidad +
///   capítulo.
/// * Las etapas puramente locales (`Detect`, `BubbleSeg`, `PanelsOrder`,
///   `Classify`) dependen solo de las páginas de la unidad.
fn unit_revision_scopes(key: &UnitKey, content: &ChapterContent) -> Vec<RevisionScope> {
    let mut scopes = BTreeSet::new();
    let unit_page_scopes = unit_pages(key, content);
    let all_pages = || {
        content
            .pages
            .iter()
            .map(|page| RevisionScope::Page(page.page.id()))
    };
    match key.stage {
        StageKind::Bible
        | StageKind::Translate
        | StageKind::EffectiveClassification
        | StageKind::Clean
        | StageKind::ResolveNotes
        | StageKind::Export
        | StageKind::Typeset
        | StageKind::Budget
        | StageKind::SfxAnchor => {
            scopes.insert(RevisionScope::Chapter);
            scopes.extend(all_pages());
        }
        StageKind::Ocr => {
            scopes.insert(RevisionScope::Chapter);
            scopes.extend(
                unit_page_scopes
                    .iter()
                    .map(|page| RevisionScope::Page(*page)),
            );
        }
        _ => {
            scopes.extend(
                unit_page_scopes
                    .iter()
                    .map(|page| RevisionScope::Page(*page)),
            );
        }
    }
    scopes.into_iter().collect()
}
