//! Intervalo de etapas de una ejecución (S1.6; §5, §6.8).

mod support;

use musubi_domain::reconcile::RegionDetection;
use musubi_store::SystemIdGenerator;
use support::chain::*;
use support::*;

fn between(from: Option<StageKind>, until: Option<StageKind>) -> RunOptions {
    RunOptions::new().between(from, until)
}

/// Estados guardados, para comprobar que nada cambió.
fn saved(chain: &ChainProject) -> (musubi_store::Revisions, usize) {
    let units = chain.project.unit_states().unwrap().len();
    (chain.project.revisions().unwrap(), units)
}

fn try_run(chain: &mut ChainProject, options: &RunOptions) -> Result<RunReport, PipelineError> {
    support::chain::chain(&chain.config, &chain.log).run_blocking(&mut chain.project, options, None)
}

/// Error de entradas que faltan, tras comprobar que no se ejecutó ni se
/// guardó nada.
fn missing(chain: &mut ChainProject, options: &RunOptions) -> Vec<MissingStage> {
    let before = saved(chain);
    let error = try_run(chain, options).unwrap_err();
    let PipelineError::MissingInputs(inputs) = error else {
        panic!("se esperaban entradas que faltan: {error}");
    };
    assert_eq!(Some(inputs.from), options.from);
    assert!(chain.log.take().is_empty());
    assert_eq!(saved(chain), before);
    inputs.missing
}

fn stages(units: &[UnitKey]) -> BTreeSet<StageKind> {
    units.iter().map(|key| key.stage).collect()
}

#[test]
fn only_the_stages_of_the_interval_run_or_are_reported() {
    let mut chain = ChainProject::imported();
    let options = chain
        .authorized()
        .between(Some(StageKind::Detect), Some(StageKind::PanelsOrder));
    let report = chain.run(&options);
    let expected = BTreeSet::from([
        StageKind::Detect,
        StageKind::BubbleSeg,
        StageKind::PanelsOrder,
    ]);
    assert_eq!(stages(&chain.log.take()), expected);
    assert_eq!(
        report
            .units
            .iter()
            .map(|unit| unit.key.stage)
            .collect::<BTreeSet<_>>(),
        expected
    );
    // Lo que no se ejecutó sigue sin ningún estado guardado.
    let saved: BTreeSet<StageKind> = stage_units(&chain.project)
        .into_iter()
        .map(|unit| unit.state.stage)
        .collect();
    assert_eq!(saved, expected);

    // La siguiente parte continúa sin repetir la anterior.
    let one = Some(StageKind::Classify);
    chain.run(&between(one, one));
    assert_eq!(
        stages(&chain.log.take()),
        BTreeSet::from([StageKind::Classify])
    );
    chain.run(&chain.authorized());
    let executed = stages(&chain.log.take());
    assert!(executed.is_disjoint(&expected));
    assert!(!executed.contains(&StageKind::Classify));
}

/// Aquí no se importa nada: `ingest` solo es un extremo del intervalo.
#[test]
fn ingest_is_a_valid_limit_that_runs_no_stage_of_its_own() {
    let ingest = Some(StageKind::Ingest);
    let mut chain = ChainProject::imported();
    let imported = chain.project.unit_states().unwrap();
    assert_eq!(imported.len(), 2, "una unidad por página");
    for from in [None, ingest] {
        let before = chain.project.revisions().unwrap();
        let options = chain.authorized().between(from, ingest);
        let report = chain.run(&options);
        assert_eq!(report, RunReport::default());
        assert!(chain.log.take().is_empty());
        assert_eq!(chain.project.revisions().unwrap(), before);
    }

    // Empezar en `ingest` es no indicar dónde empezar.
    let mut reference = ChainProject::imported();
    let expected = reference.run(&reference.authorized());
    let options = chain.authorized().between(ingest, None);
    let report = chain.run(&options);
    assert_eq!(report.executed, expected.executed);
    assert_eq!(report.units.len(), expected.units.len());
    assert!(
        report
            .units
            .iter()
            .all(|unit| unit.key.stage != StageKind::Ingest)
    );
    // Y ninguna ejecución toca las unidades de la importación.
    let mut units = chain.project.unit_states().unwrap();
    units.retain(|unit| unit.state.stage == StageKind::Ingest);
    assert_eq!(units, imported);
}

#[test]
fn a_stage_that_is_current_is_not_repeated() {
    let mut chain = ChainProject::completed();
    chain.log.take();
    let report = chain.run(&chain.authorized().between(Some(StageKind::Ocr), None));
    assert!(chain.log.take().is_empty());
    assert!(
        report
            .units
            .iter()
            .filter(|unit| unit.key.stage != StageKind::Export)
            .all(|unit| unit.outcome == UnitOutcome::Reused && unit.key.stage >= StageKind::Ocr)
    );

    // Tras una edición solo se repite lo afectado.
    let bubble = chain.bubble(0);
    chain.edit_region(bubble, |region| {
        region.geometry_mut().set_by_human(
            RegionGeometry::from_bbox(rect(110.0, 110.0, 180.0, 130.0)),
            None,
        );
    });
    let ocr = Some(StageKind::Ocr);
    chain.run(&between(ocr, ocr));
    assert_eq!(
        chain.log.take(),
        [unit_key(StageKind::Ocr, UnitScope::Region(bubble))]
    );
}

#[test]
fn starting_without_the_previous_results_says_which_ones_are_missing() {
    let mut chain = ChainProject::imported();
    chain.run(&between(None, Some(StageKind::PanelsOrder)));
    chain.log.take();
    // La biblia también falta, pero §5 permite seguir sin ella.
    let effective = between(Some(StageKind::EffectiveClassification), None);
    assert_eq!(
        missing(&mut chain, &effective),
        [MissingStage {
            stage: StageKind::Classify,
            units: 4,
            pages: vec![1, 2],
        }]
    );
    let text = try_run(&mut chain, &effective).unwrap_err().to_string();
    assert_eq!(
        text,
        "no se puede empezar en effective_classification: faltan resultados vigentes de classify (4 unidades, \
         páginas 1, 2)"
    );
}

#[test]
fn a_page_without_detection_counts_as_missing_even_without_units() {
    // Sin detección no hay regiones, así que `ocr` no tiene ninguna unidad.
    let mut chain = ChainProject::imported();
    let detect = |units, pages| MissingStage {
        stage: StageKind::Detect,
        units,
        pages,
    };
    for from in [
        StageKind::BubbleSeg,
        StageKind::Ocr,
        StageKind::Clean,
        StageKind::Typeset,
    ] {
        let missing = missing(&mut chain, &between(Some(from), None));
        assert!(
            missing.contains(&detect(2, vec![1, 2])),
            "{from:?}: {missing:?}"
        );
    }

    // Con una sola página detectada falta la otra.
    let second = chain.pages[1];
    let mut orchestrator = support::chain::chain(&chain.config, &chain.log);
    orchestrator.register_shared(TestDriver::new(StageKind::Detect, move |input| {
        if input.unit.scope == UnitScope::Page(second) {
            return Err(StageError::Rejected);
        }
        simulate(input)
    }));
    let options = between(None, Some(StageKind::Classify));
    let report = orchestrator
        .run_blocking(&mut chain.project, &options, None)
        .unwrap();
    assert_eq!(report.failed, 1);
    chain.log.take();
    let ocr = between(Some(StageKind::Ocr), None);
    assert_eq!(missing(&mut chain, &ocr), [detect(1, vec![2])]);
}

#[test]
fn without_a_detector_only_the_pages_without_regions_are_missing() {
    // La primera página tiene regiones y ninguna de las dos está detectada.
    let mut chain = ChainProject::imported();
    let page = chain.pages[0];
    chain.edit(|writer| {
        let detection = RegionDetection {
            geometry: Proposal::new(
                RegionGeometry::from_bbox(rect(100.0, 100.0, 200.0, 150.0)),
                AutomaticProvenance::Model,
            ),
            kind: Proposal::new(RegionKind::DialogueBubble, AutomaticProvenance::Model),
        };
        writer.reconcile_regions(page, vec![detection], &mut SystemIdGenerator::new()?)?;
        Ok(())
    });
    let mut only_ocr = Orchestrator::new(chain.config.clone());
    only_ocr.register_shared(TestDriver::new(StageKind::Ocr, |_| noop()));
    let options = between(Some(StageKind::Ocr), None);
    let error = only_ocr
        .run_blocking(&mut chain.project, &options, None)
        .unwrap_err();
    let PipelineError::MissingInputs(inputs) = error else {
        panic!("se esperaban entradas que faltan: {error}");
    };
    assert_eq!(
        inputs.missing,
        [MissingStage {
            stage: StageKind::Detect,
            units: 1,
            pages: vec![2],
        }]
    );
}

#[test]
fn nothing_remote_is_sent_outside_the_interval() {
    let mut chain = ChainProject::imported();
    // Autorizada, pero los envíos quedan fuera.
    chain.run(&chain.authorized().between(None, Some(StageKind::Ocr)));
    assert!(chain.log.take().iter().all(|key| !key.stage.is_remote()));
    // Solo la biblia.
    let bible = Some(StageKind::Bible);
    let report = chain.run(&chain.authorized().between(bible, bible));
    assert_eq!(
        stages(&chain.log.take()),
        BTreeSet::from([StageKind::Bible])
    );
    assert!(
        report
            .units
            .iter()
            .all(|unit| unit.key.stage == StageKind::Bible)
    );
    // Un intervalo local posterior tampoco envía la traducción que falta, y
    // no reserva el proyecto para una ejecución remota.
    let (other, _) = Project::open(&chain.root).unwrap();
    let claim = other.begin_remote_run().unwrap();
    let options = chain.authorized().between(
        Some(StageKind::EffectiveClassification),
        Some(StageKind::Budget),
    );
    chain.run(&options);
    assert!(chain.log.take().iter().all(|key| !key.stage.is_remote()));
    let translate = Some(StageKind::Translate);
    let options = chain.authorized().between(translate, translate);
    let error = try_run(&mut chain, &options).unwrap_err();
    assert!(matches!(
        error,
        PipelineError::Store(StoreError::RemoteRunInProgress)
    ));
    drop(claim);
}

#[test]
fn a_local_interval_accepts_that_the_remote_results_are_missing() {
    let mut chain = ChainProject::imported();
    let local = RunOptions {
        local_only: true,
        ..RunOptions::new()
    };
    chain.run(&local.clone().between(None, Some(StageKind::Budget)));
    chain.log.take();
    // Falta la biblia, y la clasificación efectiva puede trabajar sin ella.
    assert!(chain.plan().iter().any(|unit| {
        unit.unit.key.stage == StageKind::Bible && unit.state == PlanState::Pending
    }));
    let from = StageKind::EffectiveClassification;
    try_run(
        &mut chain,
        &local.between(Some(from), Some(StageKind::Clean)),
    )
    .unwrap();
}

#[test]
fn an_uncertain_send_still_waits_for_its_relaunch_inside_the_interval() {
    let mut chain = ChainProject::imported();
    chain.run(&chain.authorized().between(None, Some(StageKind::Budget)));
    let translate = Some(StageKind::Translate);
    let mut failing = support::chain::chain(&chain.config, &chain.log);
    failing.register_shared(TestDriver::new(StageKind::Translate, |_| {
        Err(StageError::Adapter(AdapterFailure::InvalidData))
    }));
    let options = chain.authorized().between(translate, translate);
    let report = failing
        .run_blocking(&mut chain.project, &options, None)
        .unwrap();
    assert_eq!(report.uncertain, 2);
    chain.log.take();
    chain.run(&options);
    assert!(chain.log.take().is_empty());
}

#[test]
fn impossible_intervals_are_rejected_before_anything_changes() {
    let mut chain = ChainProject::imported();
    let local = RunOptions {
        local_only: true,
        ..RunOptions::new()
    };
    let foreign = ProviderTarget::remote("otro", "https://example.invalid").unwrap();
    let other_target = RemoteAuthorization {
        target: foreign,
        ..authorization(chain.chapter)
    };
    let [ocr, bible, export] = [StageKind::Ocr, StageKind::Bible, StageKind::Export].map(Some);
    let unauthorized = OptionsError::UnauthorizedStage {
        stage: StageKind::Bible,
    };
    let remote = OptionsError::RemoteStageInLocalRun {
        stage: StageKind::Bible,
    };
    for (options, expected) in [
        (
            between(ocr, Some(StageKind::Detect)),
            OptionsError::InvertedInterval {
                from: StageKind::Ocr,
                until: StageKind::Detect,
            },
        ),
        (between(None, export), OptionsError::ExportStage),
        (between(export, None), OptionsError::ExportStage),
        (
            between(ocr, Some(StageKind::Ingest)),
            OptionsError::InvertedInterval {
                from: StageKind::Ocr,
                until: StageKind::Ingest,
            },
        ),
        (local.clone().between(bible, None), remote),
        (local.clone().between(None, bible), remote),
        (between(bible, None), unauthorized),
        (between(None, bible), unauthorized),
        (
            local.with_authorization(authorization(chain.chapter)),
            OptionsError::AuthorizedLocalRun,
        ),
        // La autorización es para otro destino.
        (
            between(None, bible).with_authorization(other_target),
            unauthorized,
        ),
    ] {
        let before = saved(&chain);
        let error = try_run(&mut chain, &options).unwrap_err();
        assert!(
            matches!(error, PipelineError::InvalidOptions(found) if found == expected),
            "{error}"
        );
        assert!(chain.log.take().is_empty());
        assert_eq!(saved(&chain), before);
    }

    let empty = Orchestrator::new(chain.config.clone());
    let options = between(None, ocr);
    let error = empty.check_options(&options).unwrap_err();
    assert!(matches!(
        error,
        PipelineError::InvalidOptions(OptionsError::UnavailableStage {
            stage: StageKind::Ocr
        })
    ));
    assert_eq!(empty.unavailable_stages().len(), 14);
    assert_eq!(
        support::chain::chain(&chain.config, &chain.log).unavailable_stages(),
        [StageKind::Export]
    );
}
