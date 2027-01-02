//! Motor de una ejecución (§5, §6.7).
//!
//! El motor conserva el [`Project`] en su propio hilo. Los trabajadores solo
//! calculan con datos del dominio y devuelven un [`StageOutcome`]; el motor
//! publica los recursos y confirma cada unidad en una transacción corta.
//!
//! **Rondas.** Cada etapa se planifica, ejecuta lo que está listo y vuelve a
//! planificarse hasta que no queda nada que ejecutar. Así entran las regiones
//! que crea `detect` y se repite lo que una edición dejó atrasado. Dentro de
//! una ronda solo se admiten unidades cuyos alcances no cambiaron desde la
//! lectura; las demás esperan a la siguiente, que lee los datos nuevos. Las
//! repeticiones están acotadas: [`MAX_ADMISSIONS`] por unidad y un solo envío
//! por unidad remota.
//!
//! **Páginas.** En las etapas que solo leen su página ([`reads_own_page`]) y en
//! `clean`, que solo escribe en la suya, confirmar una unidad relee esa página y
//! vuelve a planificar sus unidades en la misma ronda, por delante de las de otras
//! páginas. Así se terminan las regiones de una página, también las que acaba de
//! crear `detect`, antes de soltar su imagen decodificada. Se quedan para la ronda siguiente, que puede
//! volver a decodificarla, las que antes necesitan guardar un estado, como la
//! máscara de una caja que mueve una detección repetida, y todo lo pendiente si
//! hay que volver a leer el capítulo.
//!
//! **Entradas vigentes.** Una confirmación comprueba, dentro de la
//! transacción, la cancelación, las revisiones de los alcances que lee la
//! unidad y sus dependencias directas. Si algo cambió, se recalcula la huella:
//! con la misma se repite la confirmación sin volver a ejecutar la etapa; con
//! otra, el resultado se descarta.
//!
//! **Revisiones.** La misma transacción marca los campos que el cambio deja
//! obsoletos y retira las revisiones afectadas (§4.4). Al confirmar una escena
//! se comparan las aprobaciones que la esperaban. Al confirmar una biblia con
//! otro contenido se marcan todas las traducciones automáticas del capítulo.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Display;
use std::mem::{Discriminant, discriminant};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;

use musubi_domain::stages::translation::RemoteAuthorization;
use musubi_domain::{
    AssetRef, ChapterContent, Fingerprint, PageId, RegionId, StageKind, UnitResult, UnitScope,
    UnitStatus,
};
use musubi_store::{
    ChapterWriter, CommandKind, Committed, EntityKind, ErrorOrigin, Precondition, Project,
    ProjectRevision, RevisionScope, StoreError, StoredUnit,
};

use crate::PipelineError;
use crate::clean::Cleaning;
use crate::config::{ConcurrencyLimits, PipelineConfig};
use crate::editorial::inputs::{Settings, unit_content};
use crate::editorial::review::{
    ReviewTarget, Reviewer, SceneOutput, Scenes, reviewed_targets, scene_units, withdraw,
};
use crate::editorial::settle::{NetChanges, outdated_marks, settle, settle_marks};
use crate::error::OptionsError;
use crate::fingerprint::Planner;
use crate::images::PageImages;
use crate::interval::{missing_inputs, unmet_requirements};
use crate::orchestrator::RunOptions;
use crate::progress::{Emitter, ProgressSink};
use crate::report::{ReportBuilder, RunReport, UnitOutcome};
use crate::stages::{
    DependencyResult, ProducedAsset, StageDriver, StageError, StageInput, StageOutcome,
    StageRegistry,
};
use crate::unit::{PlanState, PlannedUnit, UnitKey, UnitPlan, UnitStates};
use crate::view::{ChapterSnapshot, ChapterView, Wrote};

/// Veces que se admite una unidad en una ejecución. Una local se repite si sus
/// entradas cambian mientras se calcula; una remota, solo si cambian antes de
/// enviarla.
const MAX_ADMISSIONS: usize = 3;

/// Veces que se intenta confirmar un mismo resultado si otros cambios avanzan
/// las revisiones sin alterar sus entradas.
const CONFIRM_ATTEMPTS: usize = 4;

/// Motivo por el que la ejecución deja de admitir y confirmar unidades.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Cancelled,
    Interrupted,
}

/// Lo que ya se hizo con una unidad en esta ejecución.
#[derive(Default)]
struct Attempts {
    admitted: usize,
    /// Se envió al proveedor: no se repite en la misma ejecución.
    sent: bool,
    /// Entradas con las que falló: repetirlas daría el mismo fallo.
    failed: Option<Fingerprint>,
}

/// Dependencia directa con lo que había persistido de ella al planificar.
struct Dependency {
    key: UnitKey,
    stored: Option<StoredUnit>,
    /// Lo que recibe el ejecutor.
    result: Option<DependencyResult>,
}

/// Unidad planificada con lo necesario para admitirla y confirmarla.
struct Candidate {
    plan: UnitPlan,
    blocked: bool,
    /// Se puede despachar aunque falte el modelo de la etapa.
    skips_model: bool,
    dependencies: Vec<Dependency>,
    cleaning: Vec<(RegionId, Cleaning)>,
}

/// Unidad lista para admitirse o en vuelo.
struct Task {
    plan: UnitPlan,
    dependencies: Vec<Dependency>,
    cleaning: Vec<(RegionId, Cleaning)>,
    pages: Vec<PageId>,
    /// Alcances que lee la unidad. Dos unidades que comparten alguno no se
    /// ejecutan a la vez.
    scopes: BTreeSet<RevisionScope>,
    precondition: Precondition,
}

/// Trabajo para un hilo.
struct Job {
    unit: PlannedUnit,
    snapshot: Arc<ChapterSnapshot>,
    dependencies: Vec<DependencyResult>,
    cleaning: Vec<(RegionId, Cleaning)>,
    authorization: Option<RemoteAuthorization>,
}

/// Qué hacer con la ronda tras procesar una unidad.
enum Next {
    /// Terminar lo que hay en vuelo y volver a planificar: se actualizó la
    /// lectura del capítulo o falta un modelo.
    Replan,
    /// Seguir. Son los alcances que la unidad cambió y que la lectura ya
    /// incorpora.
    Continue(BTreeSet<RevisionScope>),
}

enum Disposition {
    Ready,
    /// Espera a otra unidad.
    Blocked,
    Settled(UnitOutcome),
    /// Conserva el resultado que ya tiene en esta ejecución.
    Keep,
}

pub(crate) struct Run<'a> {
    project: &'a mut Project,
    config: &'a PipelineConfig,
    registry: &'a StageRegistry,
    options: &'a RunOptions,
    view: ChapterView,
    emitter: Emitter<'a>,
    report: ReportBuilder,
    attempts: BTreeMap<UnitKey, Attempts>,
    /// Etapa y forma de alcance de las unidades a las que les falta el modelo.
    /// Las que comparten ambas hacen el mismo trabajo y fallarían igual, salvo las que
    /// se omiten ([`Planner::skips_model`]). Otra forma puede no necesitarlo, como la
    /// máscara de texto en `detect`. Las de `clean` no se anotan aquí.
    without_model: Vec<(StageKind, Discriminant<UnitScope>)>,
    images: Arc<PageImages>,
    stop: Option<Stop>,
    unit_command: CommandKind,
    state_command: CommandKind,
    review_command: CommandKind,
}

impl<'a> Run<'a> {
    pub(crate) fn new(
        project: &'a mut Project,
        config: &'a PipelineConfig,
        registry: &'a StageRegistry,
        options: &'a RunOptions,
        progress: Option<&'a dyn ProgressSink>,
    ) -> Result<Self, PipelineError> {
        let view = ChapterView::load(project)?;
        let images = PageImages::new(project.asset_reader()?, config.limits().pages_in_flight());
        Ok(Self {
            project,
            config,
            registry,
            options,
            view,
            emitter: Emitter::new(progress),
            report: ReportBuilder::default(),
            attempts: BTreeMap::new(),
            without_model: Vec::new(),
            images: Arc::new(images),
            stop: None,
            unit_command: CommandKind::new("pipeline.units")?,
            state_command: CommandKind::new("pipeline.invalidate")?,
            review_command: CommandKind::new("pipeline.reviews")?,
        })
    }

    pub(crate) fn finish(self) -> RunReport {
        self.report.finish(
            self.stop == Some(Stop::Cancelled),
            self.stop == Some(Stop::Interrupted),
        )
    }

    /// Comprueba, sin escribir nada, que el intervalo pedido se puede ejecutar
    /// en este proyecto: sus extremos remotos están autorizados y la primera
    /// etapa tiene las entradas que esta ejecución no va a producir.
    pub(crate) fn check_interval(&self) -> Result<(), PipelineError> {
        let RunOptions { from, until, .. } = *self.options;
        let remote = from
            .into_iter()
            .chain(until)
            .find(|stage| stage.is_remote());
        if let Some(stage) = remote
            && self.authorization().is_none()
        {
            return Err(OptionsError::UnauthorizedStage { stage }.into());
        }
        let missing = from
            .and_then(|from| missing_inputs(&self.view.planner(self.config), self.registry, from));
        missing.map_or(Ok(()), |missing| Err(PipelineError::MissingInputs(missing)))
    }

    /// Ejecuta una etapa hasta que no quede ninguna unidad lista.
    pub(crate) fn stage(
        &mut self,
        stage: StageKind,
        driver: &Arc<dyn StageDriver>,
    ) -> Result<(), PipelineError> {
        let _span = tracing::debug_span!(
            "pipeline.stage",
            chapter = %self.view.snapshot.content.chapter.id,
            stage = ?stage
        )
        .entered();
        self.emitter.begin_stage();
        loop {
            if self.is_stopped() {
                return Ok(());
            }
            self.view.refresh(self.project)?;
            let mut candidates = self.plan(stage);
            self.emitter
                .planned(candidates.iter().map(|candidate| &candidate.plan.unit.key));
            self.save_states(&mut candidates)?;
            let ready = self.triage(candidates);
            if ready.is_empty() {
                return Ok(());
            }
            self.execute(stage, driver.as_ref(), ready)?;
        }
    }

    /// Observa la cancelación y devuelve si la ejecución ya no admite ni
    /// confirma nada.
    fn is_stopped(&mut self) -> bool {
        if self.stop.is_none() && self.options.cancel.is_cancelled() {
            self.stop = Some(Stop::Cancelled);
        }
        self.stop.is_some()
    }

    fn authorization(&self) -> Option<RemoteAuthorization> {
        effective_authorization(self.options, self.config, &self.view.snapshot.content)
    }

    // -- Revisiones --------------------------------------------------------

    /// Repite [`Self::settle_reviews`] al terminar si la ejecución escribió
    /// algo desde la revisión `since`. Una escena obsoleta puede volver a
    /// estar vigente sin recomponerse, y entonces ninguna confirmación comparó
    /// las aprobaciones que la esperaban.
    ///
    /// Las unidades ya están confirmadas: un conflicto con otra apertura no
    /// hace perder el informe. Lo que quede por comparar no se da por válido y
    /// se retira en la siguiente ejecución.
    pub(crate) fn settle_since(&mut self, since: ProjectRevision) -> Result<(), PipelineError> {
        ignore_conflict(self.compare_since(since))
    }

    fn compare_since(&mut self, since: ProjectRevision) -> Result<(), PipelineError> {
        if self.is_stopped() {
            return Ok(());
        }
        self.view.refresh(self.project)?;
        // Si ninguna aprobación cambió, lo que otra apertura haya dejado sin
        // marcar entre medias espera a la siguiente ejecución.
        if self.revision() == since || self.outdated_reviews(&self.view.states, None).is_empty() {
            return Ok(());
        }
        self.settle_reviews()
    }

    /// Última revisión del proyecto que conoce la ejecución.
    pub(crate) fn revision(&self) -> ProjectRevision {
        self.view.synced()
    }

    /// Al empezar, pone al día las marcas de obsolescencia y retira las
    /// revisiones que ya no corresponden a su escena, por si algo cambió sin
    /// pasar por el orquestador (§4.4), como una versión nueva de la serie. Si
    /// no hay nada que cambiar, no escribe.
    pub(crate) fn settle_reviews(&mut self) -> Result<(), PipelineError> {
        for _ in 0..CONFIRM_ATTEMPTS {
            if self.is_stopped() {
                return Ok(());
            }
            let snapshot = Arc::clone(&self.view.snapshot);
            let marks = outdated_marks(&snapshot.content, self.view.settings(), false);
            let outdated = self.outdated_reviews(&self.view.states, None);
            if marks.is_empty() && outdated.is_empty() {
                return Ok(());
            }
            let committed = self.project.commit(
                snapshot.revisions.expect_all_pipeline(),
                &self.review_command,
                |writer| {
                    settle_marks(writer, &marks)?;
                    for target in &outdated {
                        withdraw(writer, *target)?;
                    }
                    Ok(())
                },
            );
            match committed {
                Ok(_) => return self.view.refresh(self.project),
                Err(error) if error.origin() == ErrorOrigin::Conflict => {
                    self.view.refresh(self.project)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        // Otra apertura no deja de editar. Ninguna aprobación se da por válida
        // sin volver a calcular su revisión.
        Ok(())
    }

    /// Elementos con una revisión distinta de la vigente según `states`. Con
    /// `confirmed`, una escena que se está confirmando y sus recursos, solo
    /// cuentan los que dependen de ella.
    fn outdated_reviews(
        &self,
        states: &UnitStates,
        confirmed: Option<(&StoredUnit, &[SceneOutput])>,
    ) -> Vec<ReviewTarget> {
        let Some(reader) = self.registry.scene_reader() else {
            return Vec::new();
        };
        let ChapterSnapshot {
            content, series, ..
        } = &*self.view.snapshot;
        let mut targets = reviewed_targets(content);
        if targets.is_empty() {
            return Vec::new();
        }
        let planner = Planner::new(content, series, self.config, states);
        let is_confirmed = |key: &UnitKey| {
            confirmed
                .filter(|(unit, _)| unit.state.stage == key.stage && unit.state.scope == key.scope)
        };
        let mut keys: BTreeSet<UnitKey> = BTreeSet::new();
        let mut affected = Vec::with_capacity(targets.len());
        for (target, scenes) in scene_units(&planner, &targets) {
            if confirmed.is_none() || scenes.iter().any(|key| is_confirmed(key).is_some()) {
                affected.push(target);
                keys.extend(scenes);
            }
        }
        targets = affected;
        let mut scenes = Scenes::new(Some(reader));
        for key in &keys {
            if let Some((unit, outputs)) = is_confirmed(key) {
                scenes.read_outputs(reader, key, outputs, unit.result);
            } else if let Some(unit) = planner.stored(key) {
                scenes.read_stored(reader, self.project, key, unit);
            }
        }
        Reviewer::new(&planner, &scenes).outdated(targets)
    }

    /// Revisiones que deja sin valor la escena que se va a confirmar.
    fn reviews_outdated_by(
        &self,
        unit: &StoredUnit,
        produced: &[ProducedAsset],
    ) -> Vec<ReviewTarget> {
        if unit.state.stage != StageKind::Typeset
            || self.registry.scene_reader().is_none()
            || reviewed_targets(&self.view.snapshot.content).is_empty()
        {
            return Vec::new();
        }
        let outputs: Vec<SceneOutput> = unit
            .outputs
            .iter()
            .zip(produced)
            .map(|(asset, produced)| SceneOutput {
                asset: *asset,
                bytes: produced.bytes.clone(),
            })
            .collect();
        let mut states = self.view.states.clone();
        states.insert(unit.clone(), false);
        self.outdated_reviews(&states, Some((unit, &outputs)))
    }

    // -- Planificación -----------------------------------------------------

    fn plan(&self, stage: StageKind) -> Vec<Candidate> {
        let planner = self.view.planner(self.config);
        planner
            .units(stage)
            .iter()
            .filter_map(|key| self.candidate(&planner, key))
            .collect()
    }

    fn candidate(&self, planner: &Planner<'_>, key: &UnitKey) -> Option<Candidate> {
        let plan = planner.plan(key)?;
        if plan.state.is_reusable() {
            return Some(Candidate {
                plan,
                blocked: false,
                skips_model: false,
                dependencies: Vec::new(),
                cleaning: Vec::new(),
            });
        }
        let blocked = unmet_requirements(planner, self.registry, key)
            .next()
            .is_some();
        let dependencies = planner
            .dependencies(key)
            .into_iter()
            .map(|dependency| Dependency {
                result: planner
                    .dependency_result(key.stage, &dependency)
                    .map(|(unit, current)| DependencyResult {
                        key: dependency.clone(),
                        current,
                        outputs: unit.outputs.clone(),
                        result: unit.result,
                    }),
                stored: self.view.states.get(&dependency).cloned(),
                key: dependency,
            })
            .collect();
        Some(Candidate {
            plan,
            blocked,
            skips_model: planner.skips_model(key),
            dependencies,
            cleaning: planned_cleaning(planner, key),
        })
    }

    /// Guarda como `Stale` lo que dejó de estar vigente y como `Current` lo
    /// que volvió a estarlo, con sus salidas y su resultado. Una omisión no se
    /// toca: como `Stale` no se distinguiría de un resultado, y su huella ya
    /// indica que no está vigente (§5 «Caché»). Relee cada unidad en la
    /// transacción: si otra conexión la cambió, por ejemplo al registrar un
    /// intento incierto, no la toca. Los candidatos quedan con el estado
    /// guardado, que es el que se compara al admitirlos.
    fn save_states(&mut self, candidates: &mut [Candidate]) -> Result<(), PipelineError> {
        let changes: Vec<(&UnitKey, &StoredUnit, UnitStatus)> = candidates
            .iter()
            .filter_map(|candidate| {
                let (stored, status) = unsaved_status(&candidate.plan)?;
                Some((&candidate.plan.unit.key, stored, status))
            })
            .collect();
        if changes.is_empty() {
            return Ok(());
        }
        let committed = self.project.commit(
            Precondition::CheckedByCaller,
            &self.state_command,
            |writer| {
                let mut saved = Vec::with_capacity(changes.len());
                for (key, stored, status) in &changes {
                    let persisted = writer.unit(key.stage, &key.scope)?;
                    if !same_unit(persisted.as_ref(), Some(stored)) {
                        continue;
                    }
                    let unit = StoredUnit {
                        state: key.state(*status, stored.state.input_key),
                        outputs: stored.outputs.clone(),
                        result: stored.result,
                        revision: writer.revision(),
                    };
                    writer.put_unit_state(&unit.state, &unit.outputs, unit.result)?;
                    saved.push(unit);
                }
                Ok(saved)
            },
        )?;
        for unit in &committed.value {
            let saved = candidates.iter_mut().find(|candidate| {
                let key = &candidate.plan.unit.key;
                key.stage == unit.state.stage && key.scope == unit.state.scope
            });
            if let Some(candidate) = saved {
                candidate.plan.stored = Some(unit.clone());
            }
        }
        self.view.confirmed(committed, Wrote::States);
        Ok(())
    }

    /// Registra el resultado de las unidades que no se ejecutan y devuelve las
    /// que están listas. Las bloqueadas solo se registran cuando ya no queda
    /// nada que pueda desbloquearlas.
    fn triage(&mut self, candidates: Vec<Candidate>) -> Vec<Candidate> {
        let mut ready = Vec::new();
        let mut blocked = Vec::new();
        for candidate in candidates {
            match self.disposition(&candidate) {
                Disposition::Ready => ready.push(candidate),
                Disposition::Blocked => blocked.push(candidate.plan),
                Disposition::Settled(outcome) => self.settle_planned(&candidate.plan, outcome),
                Disposition::Keep => {}
            }
        }
        if ready.is_empty() {
            for plan in &blocked {
                self.settle_planned(plan, UnitOutcome::Blocked);
            }
        }
        ready
    }

    fn disposition(&self, candidate: &Candidate) -> Disposition {
        let UnitPlan { unit, state, .. } = &candidate.plan;
        let previous = self.report.outcome(&unit.key);
        let done = matches!(previous, Some(UnitOutcome::Executed | UnitOutcome::Skipped));
        if state.is_reusable() {
            return if done {
                Disposition::Keep
            } else if *state == PlanState::Skipped {
                Disposition::Settled(UnitOutcome::Skipped)
            } else {
                Disposition::Settled(UnitOutcome::Reused)
            };
        }
        if unit.key.stage == StageKind::Export {
            return Disposition::Settled(UnitOutcome::DeferredExport);
        }
        let attempts = self.attempts.get(&unit.key);
        if attempts.is_some_and(|attempts| attempts.sent) {
            // Un solo envío por ejecución, sea cual sea el estado que tenga
            // ahora, también si lo cambió otra apertura.
            return if matches!(state, PlanState::Stale | PlanState::MissingOutputs) {
                Disposition::Settled(UnitOutcome::PendingRelaunch)
            } else {
                Disposition::Keep
            };
        }
        let relaunch = |all: bool| all || self.options.relaunch.contains(&unit.key);
        if *state == PlanState::Uncertain && !relaunch(self.options.relaunch_uncertain) {
            return Disposition::Settled(UnitOutcome::Uncertain);
        }
        if unit.key.stage.is_remote() {
            if self.options.local_only {
                return Disposition::Settled(UnitOutcome::DeferredRemote);
            }
            if self.authorization().is_none() {
                return Disposition::Settled(UnitOutcome::PendingConsent);
            }
            // Repetir un envío puede cobrarse otra vez: el consentimiento no
            // basta (decisión del 2026-12-22).
            if !matches!(state, PlanState::Pending | PlanState::Uncertain)
                && !relaunch(self.options.relaunch_stale)
            {
                return Disposition::Settled(UnitOutcome::PendingRelaunch);
            }
        }
        if let Some(attempts) = attempts {
            if attempts.failed == Some(unit.input_key) {
                return Disposition::Keep;
            }
            if attempts.admitted >= MAX_ADMISSIONS {
                if unit.key.stage.is_remote() {
                    // Nunca se envió: no hay ningún resultado que descartar.
                    return Disposition::Settled(UnitOutcome::Blocked);
                }
                return if done || previous.is_none() {
                    Disposition::Settled(UnitOutcome::Discarded)
                } else {
                    Disposition::Keep
                };
            }
        }
        if candidate.blocked {
            Disposition::Blocked
        } else if !candidate.skips_model && self.without_model.contains(&model_user(&unit.key)) {
            Disposition::Settled(UnitOutcome::ModelUnavailable)
        } else {
            Disposition::Ready
        }
    }

    // -- Resultados --------------------------------------------------------

    /// Resultado de una unidad que no se ejecuta. Una ronda posterior no lo
    /// repite si es el mismo.
    fn settle_planned(&mut self, plan: &UnitPlan, outcome: UnitOutcome) {
        if self.report.outcome(&plan.unit.key) != Some(outcome) {
            self.settle(&plan.unit, outcome, plan.state == PlanState::Uncertain);
        }
    }

    fn settle(&mut self, unit: &PlannedUnit, outcome: UnitOutcome, uncertain: bool) {
        self.report.record(unit, outcome, uncertain);
        self.emitter.settled(&unit.key, outcome.progress());
    }

    /// Registra el fallo de una unidad. Una remota ya consta como incierta y
    /// así se queda; una local pasa a `Failed` y conserva lo que tuviera
    /// guardado de una ejecución anterior. Si otra apertura cambió la unidad
    /// desde el plan, conserva lo que haya escrito.
    fn fail(&mut self, plan: &UnitPlan, cause: &dyn Display) -> Result<(), PipelineError> {
        let unit = &plan.unit;
        tracing::warn!(
            stage = ?unit.key.stage,
            scope = ?unit.key.scope,
            cause = %cause,
            "falló una unidad"
        );
        if unit.key.stage.is_remote() {
            self.settle(unit, UnitOutcome::Uncertain, true);
            return Ok(());
        }
        let committed = self.project.commit(
            Precondition::CheckedByCaller,
            &self.unit_command,
            |writer| {
                let stored = writer.unit(unit.key.stage, &unit.key.scope)?;
                if !same_unit(stored.as_ref(), plan.stored.as_ref()) {
                    return Ok(Vec::new());
                }
                let (outputs, result) = previous_result(stored.as_ref());
                let failed = StoredUnit {
                    state: unit.key.state(UnitStatus::Failed, Some(unit.input_key)),
                    outputs,
                    result,
                    revision: writer.revision(),
                };
                writer.put_unit_state(&failed.state, &failed.outputs, failed.result)?;
                Ok(vec![failed])
            },
        )?;
        self.view.confirmed(committed, Wrote::States);
        self.attempts.entry(unit.key.clone()).or_default().failed = Some(unit.input_key);
        self.settle(unit, UnitOutcome::Failed, false);
        Ok(())
    }

    // -- Ejecución ---------------------------------------------------------

    /// Ejecuta una ronda: lo que se puede admitir con la lectura actual.
    fn execute(
        &mut self,
        stage: StageKind,
        driver: &dyn StageDriver,
        ready: Vec<Candidate>,
    ) -> Result<(), PipelineError> {
        let limits = self.config.limits();
        let workers = worker_count(limits, ready.len());
        let max_pages = limits.pages_in_flight().get();
        let config = self.config;
        let options = self.options;
        let images = Arc::clone(&self.images);
        let mut pending = ready
            .into_iter()
            .map(|candidate| self.task(candidate))
            .collect::<Result<VecDeque<Task>, PipelineError>>()?;

        thread::scope(|scope| {
            // Al salir, también con error, se cierra la cola y los hilos
            // terminan.
            let (job_tx, job_rx) = mpsc::channel::<Job>();
            let job_rx = Arc::new(Mutex::new(job_rx));
            let (result_tx, result_rx) = mpsc::channel();
            for _ in 0..workers {
                let jobs = Arc::clone(&job_rx);
                let results = result_tx.clone();
                let images = &images;
                scope.spawn(move || {
                    loop {
                        let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
                        let Ok(job) = job else {
                            break;
                        };
                        // Solo se captura un pánico de `execute`: los de
                        // `StageOutcome` son errores internos del ejecutor.
                        let result = catch_unwind(AssertUnwindSafe(|| {
                            execute_job(driver, &job, config, options, images)
                        }))
                        .unwrap_or(Err(StageError::Panicked));
                        if results.send((job.unit.key, result)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(result_tx);

            let mut active: BTreeMap<UnitKey, Task> = BTreeMap::new();
            let mut changed: BTreeSet<RevisionScope> = BTreeSet::new();
            // Los datos de los pendientes están atrasados: se termina lo que
            // hay en vuelo y se vuelve a planificar.
            let mut replan = false;
            loop {
                while !replan && active.len() < workers && !self.is_stopped() {
                    let Some(task) = next_task(&mut pending, &active, &changed, max_pages) else {
                        break;
                    };
                    let Some(job) = self.admit(&task)? else {
                        replan = true;
                        break;
                    };
                    self.emitter.started(&job.unit.key);
                    active.insert(job.unit.key.clone(), task);
                    if job_tx.send(job).is_err() {
                        return Err(PipelineError::BackgroundTask);
                    }
                }
                if active.is_empty() {
                    return Ok(());
                }
                let (key, result) = result_rx
                    .recv()
                    .map_err(|_| PipelineError::BackgroundTask)?;
                let Some(task) = active.remove(&key) else {
                    continue;
                };
                let pages = task.pages.clone();
                match self.complete(task, result)? {
                    Next::Replan => replan = true,
                    Next::Continue(reread) => {
                        if !replan && !reread.is_empty() {
                            self.renew(stage, &reread, &active, &mut pending)?;
                        }
                        self.finish_pages(&pages, &active, &pending);
                        if !pending.is_empty() {
                            match self.view.changed_scopes(self.project)? {
                                Some(scopes) => changed = scopes,
                                None => replan = true,
                            }
                        }
                    }
                }
            }
        })
    }

    /// Avisa de las páginas de una unidad terminada que ya no usa ninguna otra.
    fn finish_pages(
        &self,
        pages: &[PageId],
        active: &BTreeMap<UnitKey, Task>,
        pending: &VecDeque<Task>,
    ) {
        for content in &self.view.snapshot.content.pages {
            let id = content.page.id();
            if pages.contains(&id)
                && !active
                    .values()
                    .chain(pending)
                    .any(|task| task.pages.contains(&id))
            {
                self.images.finished(&content.page);
            }
        }
    }

    /// Vuelve a planificar las unidades pendientes que leen `reread`, y añade
    /// las que hayan aparecido, con el contenido que acaba de releerse. Las que
    /// no están listas, o tienen un estado por guardar, quedan para la ronda
    /// siguiente.
    fn renew(
        &mut self,
        stage: StageKind,
        reread: &BTreeSet<RevisionScope>,
        active: &BTreeMap<UnitKey, Task>,
        pending: &mut VecDeque<Task>,
    ) -> Result<(), PipelineError> {
        let is_reread = |task: &Task| !task.scopes.is_disjoint(reread);
        let position = pending.iter().position(is_reread).unwrap_or(0);
        pending.retain(|task| !is_reread(task));
        let planner = self.view.planner(self.config);
        let ready: Vec<Candidate> = planner
            .units_in_pages(stage, |page| reread.contains(&RevisionScope::Page(page)))
            .iter()
            .filter(|key| !active.contains_key(key))
            .filter_map(|key| self.candidate(&planner, key))
            .filter(|candidate| {
                unsaved_status(&candidate.plan).is_none()
                    && matches!(self.disposition(candidate), Disposition::Ready)
            })
            .collect();
        self.emitter
            .planned(ready.iter().map(|candidate| &candidate.plan.unit.key));
        for (offset, candidate) in ready.into_iter().enumerate() {
            pending.insert(position + offset, self.task(candidate)?);
        }
        Ok(())
    }

    fn task(&self, candidate: Candidate) -> Result<Task, PipelineError> {
        let snapshot = &self.view.snapshot;
        let key = &candidate.plan.unit.key;
        let scopes = unit_revision_scopes(key, &snapshot.content);
        Ok(Task {
            pages: unit_pages(key, &snapshot.content),
            // Las marcas de obsolescencia dependen del idioma y la guía del
            // capítulo. Exigirlo aquí no cuenta como alcance compartido: solo los de
            // `scopes` impiden ejecutar dos unidades a la vez.
            precondition: snapshot
                .revisions
                .expect_pipeline(scopes.iter().copied().chain([RevisionScope::Chapter]))?,
            scopes,
            plan: candidate.plan,
            dependencies: candidate.dependencies,
            cleaning: candidate.cleaning,
        })
    }

    /// Admite una unidad. Una remota registra antes el intento incierto.
    /// Devuelve `None` si la unidad, sus entradas o el consentimiento
    /// cambiaron, o si la ejecución se canceló: no se envía nada y hay que
    /// volver a planificar.
    fn admit(&mut self, task: &Task) -> Result<Option<Job>, PipelineError> {
        let unit = &task.plan.unit;
        let attempts = self.attempts.entry(unit.key.clone()).or_default();
        attempts.admitted += 1;
        let mut authorization = None;
        if unit.key.stage.is_remote() {
            let content = &self.view.snapshot.content;
            let committed =
                self.project
                    .commit(task.precondition.clone(), &self.unit_command, |writer| {
                        // El consentimiento se consulta con el bloqueo de
                        // escritura ya tomado, justo antes del envío.
                        let granted = effective_authorization(self.options, self.config, content)
                            .filter(|_| !self.options.cancel.is_cancelled())
                            .ok_or(StoreError::Abandoned)?;
                        let stored = writer.unit(unit.key.stage, &unit.key.scope)?;
                        if !same_unit(stored.as_ref(), task.plan.stored.as_ref())
                            || !unchanged(writer, &task.dependencies)?
                        {
                            return Err(StoreError::Abandoned);
                        }
                        let (outputs, result) = previous_result(stored.as_ref());
                        let intent = StoredUnit {
                            state: unit.key.state(UnitStatus::Uncertain, Some(unit.input_key)),
                            outputs,
                            result,
                            revision: writer.revision(),
                        };
                        writer.put_unit_state(&intent.state, &intent.outputs, intent.result)?;
                        Ok((vec![intent], granted))
                    });
            match committed {
                Ok(committed) => {
                    let (intent, granted) = committed.value;
                    let committed = Committed {
                        version: committed.version,
                        changed: committed.changed,
                        value: intent,
                    };
                    self.view.confirmed(committed, Wrote::States);
                    attempts.sent = true;
                    authorization = Some(granted);
                }
                Err(error)
                    if matches!(
                        error.origin(),
                        ErrorOrigin::Abandoned | ErrorOrigin::Conflict
                    ) =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(Some(Job {
            unit: unit.clone(),
            snapshot: Arc::clone(&self.view.snapshot),
            dependencies: task
                .dependencies
                .iter()
                .filter_map(|dependency| dependency.result.clone())
                .collect(),
            cleaning: task.cleaning.clone(),
            authorization,
        }))
    }

    /// Procesa el resultado de una unidad.
    fn complete(
        &mut self,
        task: Task,
        result: Result<Box<dyn StageOutcome>, StageError>,
    ) -> Result<Next, PipelineError> {
        let unchanged = Next::Continue(BTreeSet::new());
        let unit = task.plan.unit.clone();
        let remote = unit.key.stage.is_remote();
        let _span = tracing::debug_span!(
            "pipeline.unit",
            chapter = %self.view.snapshot.content.chapter.id,
            stage = ?unit.key.stage,
            scope = ?unit.key.scope
        )
        .entered();
        if self.is_stopped() {
            // Los resultados tardíos no se confirman.
            let outcome = if self.stop == Some(Stop::Cancelled) {
                UnitOutcome::Cancelled
            } else {
                UnitOutcome::Discarded
            };
            self.settle(&unit, outcome, remote);
            return Ok(unchanged);
        }
        match result {
            Err(StageError::Interrupted) => {
                self.stop = Some(Stop::Interrupted);
                let outcome = if remote {
                    UnitOutcome::Uncertain
                } else {
                    UnitOutcome::Interrupted
                };
                self.settle(&unit, outcome, remote);
                Ok(unchanged)
            }
            // En `clean`, que lo necesite depende de los píxeles: solo se sabe de esta página,
            // y las demás se intentan.
            Err(StageError::ModelUnavailable) if unit.key.stage == StageKind::Clean => {
                let attempts = self.attempts.entry(unit.key.clone()).or_default();
                attempts.failed = Some(unit.input_key);
                self.settle(&unit, UnitOutcome::ModelUnavailable, false);
                Ok(unchanged)
            }
            // Una remota ya consta como enviada: sigue el camino de los fallos.
            Err(StageError::ModelUnavailable) if !remote => {
                let user = model_user(&unit.key);
                if !self.without_model.contains(&user) {
                    // Quien ejecuta explica la causa: que falte puede ser normal.
                    tracing::info!(stage = ?unit.key.stage, "falta el modelo de una etapa");
                    self.without_model.push(user);
                }
                self.settle(&unit, UnitOutcome::ModelUnavailable, false);
                Ok(Next::Replan)
            }
            Err(error) => {
                self.fail(&task.plan, &error)?;
                if error == StageError::ImageTooLarge {
                    self.report.mark_too_large(&unit.key);
                }
                Ok(unchanged)
            }
            Ok(outcome) => self.confirm(task, outcome.as_ref()),
        }
    }

    /// Publica los recursos de una unidad y la confirma.
    fn confirm(
        &mut self,
        mut task: Task,
        outcome: &dyn StageOutcome,
    ) -> Result<Next, PipelineError> {
        let unit = task.plan.unit.clone();
        let remote = unit.key.stage.is_remote();
        let produced = outcome.produced_assets();
        let pages = &self.view.snapshot.content.pages;
        if produced
            .iter()
            .any(|asset| !pages.iter().any(|page| page.page.id() == asset.page_id))
        {
            self.fail(
                &task.plan,
                &"un recurso producido no es de una página del capítulo",
            )?;
            return Ok(Next::Continue(BTreeSet::new()));
        }
        let mut published = Vec::with_capacity(produced.len());
        let mut outputs = Vec::with_capacity(produced.len());
        for asset in &produced {
            let stored = self.project.assets().publish(asset.page_id, &asset.bytes)?;
            outputs.push(AssetRef {
                page_id: stored.page_id(),
                role: asset.role,
                fingerprint: stored.fingerprint(),
            });
            published.push(stored);
        }
        let (status, settled) = if outcome.is_skipped() {
            (UnitStatus::Skipped, UnitOutcome::Skipped)
        } else {
            (UnitStatus::Current, UnitOutcome::Executed)
        };
        let result = outcome.result();
        let cancel = &self.options.cancel;
        let check_cancelled = || {
            if cancel.is_cancelled() {
                Err(StoreError::Abandoned)
            } else {
                Ok(())
            }
        };

        // `clean` depende de todo el capítulo, pero solo escribe en su página. Si la cambia,
        // las demás unidades esperan a otra ronda: se planifica una vez por cada página
        // con una incidencia nueva.
        let rereads = reads_own_page(unit.key.stage) || unit.key.stage == StageKind::Clean;
        let mut next = Next::Continue(BTreeSet::new());
        for _ in 0..CONFIRM_ATTEMPTS {
            let mut inputs_changed = false;
            let snapshot = &self.view.snapshot;
            let mut confirmed = StoredUnit {
                state: unit.key.state(status, Some(unit.input_key)),
                outputs: outputs.clone(),
                result,
                revision: snapshot.revisions.commit(),
            };
            // Una biblia con otro contenido deja obsoletas las traducciones
            // automáticas de todo el capítulo (§4.4). Se marcan aquí, sin
            // esperar a que se relancen sus lotes.
            let new_context = (unit.key.stage == StageKind::Bible)
                .then(|| {
                    let content = &snapshot.content;
                    let bible = Some(unit_content(&confirmed));
                    Settings::new(&content.chapter, &snapshot.series, bible)
                })
                .filter(|new| new.context != self.view.settings().context);
            let outdated = self.reviews_outdated_by(&confirmed, &produced);
            let committed =
                self.project
                    .commit(task.precondition.clone(), &self.unit_command, |writer| {
                        check_cancelled()?;
                        if !unchanged(writer, &task.dependencies)? {
                            inputs_changed = true;
                            return Err(StoreError::Abandoned);
                        }
                        for asset in &published {
                            writer.confirm_asset(asset)?;
                        }
                        outcome.apply(writer, &published)?;
                        confirmed.revision = writer.revision();
                        writer.put_unit_state(
                            &confirmed.state,
                            &confirmed.outputs,
                            confirmed.result,
                        )?;
                        let changes = writer.changes()?;
                        if !changes.is_empty() {
                            let settings = self.view.settings();
                            settle(writer, &NetChanges::new(&changes), settings)?;
                        }
                        if let Some(settings) = new_context {
                            let content = writer.content()?;
                            settle_marks(writer, &outdated_marks(&content, settings, true))?;
                        }
                        for target in &outdated {
                            withdraw(writer, *target)?;
                        }
                        // `apply` puede tardar: se comprueba también al final.
                        check_cancelled()?;
                        let only_pages = writer.changes()?.iter().all(|change| {
                            matches!(
                                change.entity,
                                EntityKind::Page | EntityKind::Panel | EntityKind::Region
                            )
                        });
                        Ok((vec![confirmed], only_pages))
                    });
            let error = match committed {
                Ok(committed) => {
                    let (units, only_pages) = committed.value;
                    let committed = Committed {
                        version: committed.version,
                        changed: committed.changed,
                        value: units,
                    };
                    self.view.confirmed(committed, Wrote::Unit { only_pages });
                    self.settle(&unit, settled, false);
                    if rereads && matches!(next, Next::Continue(_)) {
                        next = Next::Continue(self.view.reread_pages(self.project)?);
                    }
                    return Ok(next);
                }
                Err(error) => error,
            };
            match error.origin() {
                ErrorOrigin::Abandoned if self.is_stopped() => {
                    self.settle(&unit, UnitOutcome::Cancelled, remote);
                    return Ok(next);
                }
                // El propio ejecutor renunció a escribir.
                ErrorOrigin::Abandoned if !inputs_changed => break,
                ErrorOrigin::Abandoned | ErrorOrigin::Conflict => {
                    self.view.refresh(self.project)?;
                    next = Next::Replan;
                    let current = self.candidate(&self.view.planner(self.config), &unit.key);
                    match current {
                        Some(current) if current.plan.unit == unit => {
                            // Un estado que otra conexión ya dejó vigente no
                            // trae dependencias; el resultado es el mismo.
                            task = self.task(current)?;
                        }
                        _ => break,
                    }
                }
                ErrorOrigin::Content => {
                    self.fail(&task.plan, &error)?;
                    return Ok(next);
                }
                ErrorOrigin::Store => return Err(error.into()),
            }
        }
        self.settle(&unit, UnitOutcome::Discarded, remote);
        Ok(next)
    }
}

/// Un conflicto con otra apertura se puede reintentar más adelante. Los demás
/// errores se conservan.
fn ignore_conflict(result: Result<(), PipelineError>) -> Result<(), PipelineError> {
    match result {
        Err(PipelineError::UnstableSnapshot) => Ok(()),
        Err(PipelineError::Store(error)) if error.origin() == ErrorOrigin::Conflict => Ok(()),
        other => other,
    }
}

fn model_user(key: &UnitKey) -> (StageKind, Discriminant<UnitScope>) {
    (key.stage, discriminant(&key.scope))
}

/// Hilos de una ronda: los que permite la configuración, sin crear más que
/// unidades hay por ejecutar.
fn worker_count(limits: ConcurrencyLimits, units: usize) -> usize {
    limits.cpu_tasks().get().min(units)
}

fn execute_job(
    driver: &dyn StageDriver,
    job: &Job,
    config: &PipelineConfig,
    options: &RunOptions,
    images: &PageImages,
) -> Result<Box<dyn StageOutcome>, StageError> {
    if options.cancel.is_cancelled() {
        return Err(StageError::Interrupted);
    }
    let _span = tracing::debug_span!(
        "pipeline.worker.unit",
        chapter = %job.snapshot.content.chapter.id,
        stage = ?job.unit.key.stage,
        scope = ?job.unit.key.scope
    )
    .entered();
    driver.execute(&StageInput {
        unit: &job.unit.key,
        input_key: job.unit.input_key,
        chapter: &job.snapshot.content,
        conflicts: &job.snapshot.conflicts,
        series: &job.snapshot.series,
        config,
        dependencies: &job.dependencies,
        cancel: &options.cancel,
        authorization: job.authorization.as_ref(),
        cleaning: &job.cleaning,
        images,
    })
}

/// Qué hará `clean` con las regiones de su página. Las demás etapas no lo leen.
pub(crate) fn planned_cleaning(planner: &Planner<'_>, key: &UnitKey) -> Vec<(RegionId, Cleaning)> {
    let page = match (key.stage, &key.scope) {
        (StageKind::Clean, UnitScope::Page(id)) => planner.page(*id),
        _ => None,
    };
    page.into_iter()
        .flat_map(|page| planner.cleaning(page))
        .map(|(region, cleaning)| (region.id(), cleaning))
        .collect()
}

/// Autorización aplicable ahora mismo a un envío de este capítulo.
fn effective_authorization(
    options: &RunOptions,
    config: &PipelineConfig,
    content: &ChapterContent,
) -> Option<RemoteAuthorization> {
    if options.local_only {
        return None;
    }
    options
        .authorization
        .as_ref()?
        .effective(config, content.chapter.id)
}

/// Estado que hay que guardar de una unidad porque el persistido ya no
/// corresponde a sus entradas o a sus salidas.
fn unsaved_status(plan: &UnitPlan) -> Option<(&StoredUnit, UnitStatus)> {
    let stored = plan.stored.as_ref()?;
    let status = match (plan.state, stored.state.status) {
        (PlanState::Stale | PlanState::MissingOutputs, UnitStatus::Current) => UnitStatus::Stale,
        (PlanState::Current, UnitStatus::Stale) => UnitStatus::Current,
        _ => return None,
    };
    Some((stored, status))
}

/// Mismo estado, salidas y resultado. La revisión no cuenta.
fn same_unit(left: Option<&StoredUnit>, right: Option<&StoredUnit>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            left.state == right.state
                && left.outputs == right.outputs
                && left.result == right.result
        }
        (None, None) => true,
        _ => false,
    }
}

/// Las dependencias siguen como al planificar.
fn unchanged(writer: &ChapterWriter<'_>, dependencies: &[Dependency]) -> Result<bool, StoreError> {
    for dependency in dependencies {
        let stored = writer.unit(dependency.key.stage, &dependency.key.scope)?;
        if !same_unit(stored.as_ref(), dependency.stored.as_ref()) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Salidas y resultado que se conservan de una unidad que no llega a
/// confirmarse: `translate` lee el último `max_chars` guardado.
fn previous_result(stored: Option<&StoredUnit>) -> (Vec<AssetRef>, UnitResult) {
    stored.map_or_else(
        || (Vec::new(), UnitResult::None),
        |stored| (stored.outputs.clone(), stored.result),
    )
}

/// Primera unidad pendiente que se puede admitir: no comparte alcances con las
/// que están en vuelo, sus datos no cambiaron desde la lectura y cabe en el
/// límite de páginas.
fn next_task(
    pending: &mut VecDeque<Task>,
    active: &BTreeMap<UnitKey, Task>,
    changed: &BTreeSet<RevisionScope>,
    max_pages: usize,
) -> Option<Task> {
    // Dos unidades en vuelo nunca comparten página: basta con sumar.
    let pages_in_flight: usize = active.values().map(|task| task.pages.len()).sum();
    let index = pending.iter().position(|task| {
        // Una unidad que abarca más páginas que el límite se ejecuta sola: el
        // límite acota la concurrencia, no el tamaño de una unidad.
        (active.is_empty() || pages_in_flight + task.pages.len() <= max_pages)
            && task.scopes.is_disjoint(changed)
            && active
                .values()
                .all(|running| task.scopes.is_disjoint(&running.scopes))
    })?;
    pending.remove(index)
}

pub(crate) fn unit_pages(key: &UnitKey, content: &ChapterContent) -> Vec<PageId> {
    match &key.scope {
        UnitScope::Page(page_id) => vec![*page_id],
        UnitScope::Region(region_id) => content
            .pages
            .iter()
            .find(|page| page.regions.iter().any(|region| region.id() == *region_id))
            .map(|page| page.page.id())
            .into_iter()
            .collect(),
        UnitScope::Batch(pages) => pages.clone(),
        // Un alcance de capítulo cuenta todas las páginas.
        UnitScope::Chapter(_) => content.pages.iter().map(|page| page.page.id()).collect(),
    }
}

/// Las unidades de la etapa solo leen su página y, como mucho, ajustes del
/// capítulo. Son las que recorren la imagen de trabajo.
const fn reads_own_page(stage: StageKind) -> bool {
    matches!(
        stage,
        StageKind::Ingest
            | StageKind::Detect
            | StageKind::BubbleSeg
            | StageKind::PanelsOrder
            | StageKind::Classify
            | StageKind::Ocr
    )
}

/// Alcances de revisión de los que depende la huella de una unidad, también a
/// través de sus dependencias. Una edición concurrente en cualquiera de ellos
/// obliga a recalcular la huella antes de confirmar.
///
/// * `Detect`, `BubbleSeg`, `PanelsOrder` y `Classify` leen su página.
/// * `Ocr` lee además el idioma de origen del capítulo. Como comparten ese alcance, sus
///   unidades van de una en una. Es intencional: cada modelo atiende sus ejecuciones de
///   una en una, así que otro hilo esperaría casi siempre.
/// * El resto lee el guion de todas las páginas, o depende de la biblia, que
///   lo lee: todas las páginas y el capítulo.
fn unit_revision_scopes(key: &UnitKey, content: &ChapterContent) -> BTreeSet<RevisionScope> {
    let pages = if reads_own_page(key.stage) {
        unit_pages(key, content)
    } else {
        content.pages.iter().map(|page| page.page.id()).collect()
    };
    let reads_chapter = key.stage == StageKind::Ocr || !reads_own_page(key.stage);
    pages
        .into_iter()
        .map(RevisionScope::Page)
        .chain(reads_chapter.then_some(RevisionScope::Chapter))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_never_more_threads_than_units_or_cpu_tasks() {
        let limits = ConcurrencyLimits::new(8, 3).unwrap();
        for (units, workers) in [(1, 1), (2, 2), (3, 3), (4, 3), (100, 3)] {
            assert_eq!(worker_count(limits, units), workers);
        }
    }

    #[test]
    fn only_a_conflict_with_another_opening_is_ignored() {
        let conflict = StoreError::ScopeConflict {
            scope: RevisionScope::Chapter,
            expected: 1,
            current: 2,
        };
        assert_eq!(
            ignore_conflict(Err(PipelineError::UnstableSnapshot)).ok(),
            Some(())
        );
        assert_eq!(ignore_conflict(Err(conflict.into())).ok(), Some(()));
        assert!(ignore_conflict(Err(StoreError::IntegrityCheckFailed.into())).is_err());
        assert!(ignore_conflict(Err(PipelineError::BackgroundTask)).is_err());
    }
}
