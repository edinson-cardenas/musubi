//! Ejecución de unidades: dependencias, repetición, envíos remotos,
//! cancelación e interrupción (§5, §5.1, §6.5).

mod support;

use std::process::Command;

use support::chain::*;
use support::*;

const WAIT: Duration = Duration::from_secs(10);

fn serial() -> ConcurrencyLimits {
    ConcurrencyLimits::new(1, 1).unwrap()
}

fn chapter_key(stage: StageKind, chapter: ChapterId) -> UnitKey {
    unit_key(stage, UnitScope::Chapter(chapter))
}

fn batch_key(page: PageId) -> UnitKey {
    unit_key(StageKind::Translate, UnitScope::Batch(vec![page]))
}

fn orchestrator(config: &PipelineConfig, drivers: &[&Arc<TestDriver>]) -> Orchestrator {
    let mut orchestrator = Orchestrator::new(config.clone());
    for driver in drivers {
        let driver: Arc<dyn StageDriver> = Arc::<TestDriver>::clone(driver);
        orchestrator.register_shared(driver);
    }
    orchestrator
}

fn run(fx: &mut Fixture, orchestrator: &Orchestrator, options: &RunOptions) -> RunReport {
    orchestrator
        .run_blocking(fx.project_mut(), options, None)
        .unwrap()
}

fn set_source_text(
    region: RegionId,
    text: &'static str,
) -> impl Fn(&mut ChapterWriter<'_>) -> Result<(), StoreError> {
    move |writer| {
        writer.update_region(region, |region| {
            region
                .source_text_mut()
                .set_by_human(EditorialText::new(text), None);
            Ok(())
        })
    }
}

/// Resultado con un cierre como `apply`.
struct Applied<F>(F);

impl<F> StageOutcome for Applied<F>
where
    F: Fn(&mut ChapterWriter<'_>) -> Result<(), StoreError> + Send,
{
    fn apply(
        &self,
        writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        (self.0)(writer)
    }
}

fn applied<F>(apply: F) -> Result<Box<dyn StageOutcome>, StageError>
where
    F: Fn(&mut ChapterWriter<'_>) -> Result<(), StoreError> + Send + 'static,
{
    Ok(Box::new(Applied(apply)))
}

// ---------------------------------------------------------------------------
// Dependencias y rondas

#[test]
fn translate_waits_for_the_bible() {
    let mut fx = fixture();
    let config = remote_config(serial());
    let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
    fx.confirm_stages(&config, &BIBLE_INPUTS);
    let bible = TestDriver::new(StageKind::Bible, |_| panic!("fallo simulado"));
    let effective = TestDriver::new(StageKind::EffectiveClassification, |_| noop());
    let budget = TestDriver::new(StageKind::Budget, |_| noop());
    let translate = TestDriver::new(StageKind::Translate, |_| noop());
    let all = orchestrator(&config, &[&bible, &effective, &budget, &translate]);
    let report = run(&mut fx, &all, &options);
    assert_eq!(translate.calls(), 0, "se tradujo sin biblia vigente");
    assert_eq!(report.blocked, 2);
    assert_eq!(budget.calls(), 2, "el trabajo local sigue sin la biblia");
    for page in fx.page_ids {
        assert_eq!(
            fx.unit_status(StageKind::Translate, UnitScope::Batch(vec![page])),
            None,
            "una unidad bloqueada no registra ningún envío"
        );
    }
}

/// Cada dependencia de una pasada remota bloquea su envío, también si ningún
/// ejecutor de esta ejecución puede calcularla.
#[test]
fn remote_stages_are_never_sent_without_their_inputs() {
    let sent_without = |stage: StageKind, missing: StageKind, inputs: &[StageKind]| {
        let mut fx = fixture();
        let config = remote_config(serial());
        let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
        let available: Vec<StageKind> = inputs
            .iter()
            .copied()
            .filter(|input| *input != missing)
            .collect();
        for input in available {
            let driver = TestDriver::new(input, |_| noop());
            run(&mut fx, &orchestrator(&config, &[&driver]), &options);
        }
        let driver = TestDriver::new(stage, |_| noop());
        let report = run(&mut fx, &orchestrator(&config, &[&driver]), &options);
        assert!(report.blocked > 0, "{stage:?} sin {missing:?}");
        driver.calls()
    };
    assert_eq!(
        sent_without(StageKind::Bible, StageKind::Ocr, &BIBLE_INPUTS),
        0
    );
    for missing in [
        StageKind::Bible,
        StageKind::EffectiveClassification,
        StageKind::Budget,
    ] {
        assert_eq!(
            sent_without(StageKind::Translate, missing, &TRANSLATE_INPUTS),
            0
        );
    }
}

/// Un lote sin resultado no detiene la composición de lo confirmado (§6.5).
#[test]
fn local_stages_never_wait_for_a_remote_one() {
    let mut chain = ChainProject::imported();
    let [p1, p2] = chain.pages;
    let mut all = support::chain::chain(&chain.config, &chain.log);
    all.register_shared(TestDriver::new(StageKind::Translate, move |input| {
        if input.unit == &batch_key(p2) {
            return Err(StageError::Rejected);
        }
        simulate(input)
    }));
    let options = chain.authorized();
    let report = all
        .run_blocking(&mut chain.project, &options, None)
        .unwrap();
    let locals = [
        chapter_key(StageKind::ResolveNotes, chain.chapter),
        unit_key(StageKind::SfxAnchor, UnitScope::Page(p1)),
        unit_key(StageKind::SfxAnchor, UnitScope::Page(p2)),
        unit_key(StageKind::Typeset, UnitScope::Page(p1)),
        unit_key(StageKind::Typeset, UnitScope::Page(p2)),
    ];
    assert_eq!(
        report.outcome_for(&batch_key(p2)),
        Some(UnitOutcome::Uncertain)
    );
    for key in &locals {
        assert_eq!(report.outcome_for(key), Some(UnitOutcome::Executed));
    }
    assert_eq!(report.blocked, 0);

    // Sin relanzarlo no se repite nada.
    chain.log.take();
    chain.run(&options);
    assert_eq!(chain.log.take(), []);

    // Al recuperarse solo cambian las notas y su página.
    chain.run(&options.relaunch(batch_key(p2)));
    let executed: BTreeSet<UnitKey> = chain.log.take().into_iter().collect();
    let expected = BTreeSet::from([
        batch_key(p2),
        chapter_key(StageKind::ResolveNotes, chain.chapter),
        unit_key(StageKind::SfxAnchor, UnitScope::Page(p2)),
        unit_key(StageKind::Typeset, UnitScope::Page(p2)),
    ]);
    assert_eq!(executed, expected);

    // Tampoco esperan a una biblia y unos lotes pendientes de relanzar, cuyo
    // resultado obsoleto no reciben.
    let bubble = chain.bubble(0);
    chain.edit(set_source_text(bubble, "otro"));
    let resolve = TestDriver::new(StageKind::ResolveNotes, |input| {
        assert_eq!(input.dependencies, []);
        simulate(input)
    });
    let mut all = support::chain::chain(&chain.config, &chain.log);
    all.register_shared(resolve.clone());
    let options = chain.authorized();
    let report = all
        .run_blocking(&mut chain.project, &options, None)
        .unwrap();
    assert_eq!(report.pending_relaunch, 3);
    assert_eq!(report.blocked, 0);
    assert_eq!(resolve.calls(), 1);
    assert_eq!(report.outcome_for(&locals[0]), Some(UnitOutcome::Executed));
}

/// Una sugerencia obsoleta que señalaba arte protegido aún impide limpiar: la
/// clasificación efectiva distingue la biblia vigente, la obsoleta y la
/// ausente (§5).
#[test]
fn the_effective_classification_sees_an_outdated_bible_as_such() {
    let mut fx = fixture();
    let config = remote_config(serial());
    let authorized = RunOptions::default().with_authorization(authorization(fx.chapter_id));
    let bible_key = chapter_key(StageKind::Bible, fx.chapter_id);
    fx.confirm_stages(&config, &BIBLE_INPUTS);
    let run_all = |fx: &mut Fixture, answer: Option<u8>, options: &RunOptions| {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let bible = TestDriver::new(StageKind::Bible, move |_| match answer {
            Some(value) => Ok(Box::new(Declared {
                result: UnitResult::Digest(hash(value)),
                skipped: false,
            })),
            None => Err(StageError::Rejected),
        });
        let effective = TestDriver::new(StageKind::EffectiveClassification, move |input| {
            let bible = input.dependencies.first();
            sink.lock()
                .unwrap()
                .push(bible.map(|bible| (bible.current, bible.result)));
            noop()
        });
        let budget = TestDriver::new(StageKind::Budget, |_| noop());
        let translated = Arc::new(Mutex::new(Vec::new()));
        let bibles = Arc::clone(&translated);
        let translate = TestDriver::new(StageKind::Translate, move |input| {
            bibles.lock().unwrap().extend(
                input
                    .dependencies
                    .iter()
                    .filter(|dependency| dependency.key.stage == StageKind::Bible)
                    .map(|dependency| dependency.current),
            );
            noop()
        });
        run(
            fx,
            &orchestrator(&config, &[&bible, &effective, &budget, &translate]),
            options,
        );
        assert!(translated.lock().unwrap().iter().all(|current| *current));
        let seen = seen.lock().unwrap().clone();
        (seen, translate.calls())
    };
    let keys = |fx: &Fixture| {
        let plan = plan_project(fx.project(), &config).unwrap();
        fingerprint_of(
            &plan,
            StageKind::EffectiveClassification,
            UnitScope::Region(fx.region_ids[0]),
        )
    };
    let first = UnitResult::Digest(hash(1));
    let second = UnitResult::Digest(hash(2));

    // Nunca hubo biblia, tampoco tras un primer envío sin resultado.
    let absent = keys(&fx);
    let (seen, _) = run_all(&mut fx, None, &RunOptions::default());
    assert_eq!(seen, [None, None]);
    let (seen, _) = run_all(&mut fx, None, &authorized);
    assert_eq!(seen, []);
    assert_eq!(keys(&fx), absent);

    let relaunch = authorized.clone().relaunch(bible_key.clone());
    let (seen, translated) = run_all(&mut fx, Some(1), &relaunch);
    assert_eq!(seen, [Some((true, first)); 2]);
    assert_eq!(translated, 2);
    let current = keys(&fx);

    let r1 = fx.region_ids[0];
    fx.edit_region(r1, |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("otro"), None);
    });
    let (seen, translated) = run_all(&mut fx, Some(2), &RunOptions::local_only());
    assert_eq!(seen, [Some((false, first)); 2]);
    assert_eq!(translated, 0);
    let outdated = keys(&fx);
    assert_eq!(BTreeSet::from([absent, current, outdated]).len(), 3);

    // Un relanzamiento sin resultado conserva la biblia anterior.
    let (seen, _) = run_all(&mut fx, None, &relaunch);
    assert_eq!(seen, []);
    assert_eq!(
        fx.unit_status(bible_key.stage, bible_key.scope),
        Some(UnitStatus::Uncertain)
    );
    assert_eq!(keys(&fx), outdated);

    let (seen, _) = run_all(&mut fx, Some(2), &relaunch);
    assert_eq!(seen, [Some((true, second)); 2]);
}

/// Las entradas de una omisión cambian y vuelven a su valor: sigue siendo una
/// omisión (§5 «Caché»).
#[test]
fn an_omission_survives_a_reverted_edit() {
    let mut fx = fixture();
    let [r1, r2] = fx.region_ids;
    let p1 = fx.page_ids[0];
    let config = PipelineConfig::new(serial());
    let classify = |skipped: bool| {
        TestDriver::new(StageKind::Classify, move |_| {
            Ok(Box::new(Declared {
                result: UnitResult::None,
                skipped,
            }))
        })
    };
    let skips = classify(true);
    let options = RunOptions::default();
    let report = run(&mut fx, &orchestrator(&config, &[&skips]), &options);
    assert_eq!(report.skipped, 2);

    let original = fx.region(p1, r1);
    let key = unit_key(StageKind::Classify, UnitScope::Region(r1));
    let move_region = |region: &mut TextRegion| {
        region.geometry_mut().set_by_human(
            RegionGeometry::from_bbox(rect(130.0, 90.0, 80.0, 70.0)),
            None,
        );
    };
    let state = |fx: &Fixture| {
        let plan = plan_project(fx.project(), &config).unwrap();
        plan_entry(&plan, key.stage, key.scope.clone()).state
    };
    fx.edit_region(r1, move_region);
    // Una cancelación anterior al cálculo: la unidad se planifica como
    // obsoleta, pero no se llega a repetir.
    let cancelled = RunOptions::default();
    let token = cancelled.cancellation();
    let sink = CallbackProgress(move |_| token.cancel());
    orchestrator(&config, &[&skips])
        .run_blocking(fx.project_mut(), &cancelled, Some(&sink))
        .unwrap();
    assert_eq!(skips.calls(), 2);
    assert_eq!(state(&fx), PlanState::Stale);

    fx.edit_region(r1, |region| *region = original);
    assert_eq!(state(&fx), PlanState::Skipped);
    let report = run(&mut fx, &orchestrator(&config, &[&skips]), &options);
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Skipped));
    assert_eq!(skips.calls(), 2);

    // Con otras entradas se vuelve a ejecutar y puede dejar de omitirse.
    fx.edit_region(r1, move_region);
    let executes = classify(false);
    run(&mut fx, &orchestrator(&config, &[&executes]), &options);
    assert_eq!(executes.calls(), 1);
    assert_eq!(state(&fx), PlanState::Current);
    assert_eq!(
        fx.unit_status(StageKind::Classify, UnitScope::Region(r2)),
        Some(UnitStatus::Skipped)
    );
}

/// Unidades en vuelo a la vez, con más y con menos unidades que `cpu_tasks`.
/// El motor emite los eventos en orden: si admitiera de más, constaría antes
/// del primer resultado.
#[test]
fn simultaneous_units_are_bounded_by_cpu_tasks_and_by_the_work() {
    for (units, cpu_tasks) in [(5, 3), (2, 8)] {
        let expected = usize::min(units, cpu_tasks);
        let config = PipelineConfig::new(ConcurrencyLimits::new(8, cpu_tasks).unwrap());
        let mut chain = ChainProject::with_pages(u32::try_from(units).unwrap(), config);
        let together = Rendezvous::new(expected);
        let active = AtomicUsize::new(0);
        let most = Arc::new(AtomicUsize::new(0));
        let handler_most = Arc::clone(&most);
        let order = TestDriver::new(StageKind::PanelsOrder, move |_| {
            handler_most.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            assert!(together.arrive(WAIT));
            active.fetch_sub(1, Ordering::SeqCst);
            noop()
        });
        let events = EventLog::default();
        let report = orchestrator(&chain.config, &[&order])
            .run_blocking(&mut chain.project, &RunOptions::default(), Some(&events))
            .unwrap();
        assert_eq!(report.executed, units);
        assert_eq!(most.load(Ordering::SeqCst), expected);
        let mut in_flight = 0_usize;
        let mut admitted = 0;
        for event in events.events() {
            match event.state {
                UnitProgress::Started => in_flight += 1,
                UnitProgress::Confirmed => in_flight -= 1,
                _ => {}
            }
            admitted = admitted.max(in_flight);
        }
        assert_eq!(admitted, expected);
    }
}

/// Confirmar unidades que no escriben contenido no vuelve a leer el capítulo:
/// todas reciben la misma lectura. Lo que escribe una sí lo ven las siguientes.
#[test]
fn the_chapter_is_read_again_only_when_its_content_changes() {
    let reads = |writes: bool| {
        let mut fx = fixture();
        let panel = fx.panel_ids[0];
        let seen = Arc::new(Mutex::new(Vec::new()));
        let drivers = [
            StageKind::BubbleSeg,
            StageKind::PanelsOrder,
            StageKind::Classify,
            StageKind::Ocr,
        ]
        .map(|stage| {
            let seen = Arc::clone(&seen);
            TestDriver::new(stage, move |input| {
                let order = input.chapter.pages[0]
                    .panels
                    .iter()
                    .find(|other| other.id() == panel)
                    .unwrap()
                    .reading_order();
                let read = std::ptr::from_ref(input.chapter).addr();
                seen.lock().unwrap().push((stage, read, order));
                if !writes || stage != StageKind::PanelsOrder {
                    return noop();
                }
                applied(move |writer| {
                    writer.update_panel(panel, |panel| {
                        panel.set_reading_order(3);
                        Ok(())
                    })
                })
            })
        });
        let drivers: Vec<&Arc<TestDriver>> = drivers.iter().collect();
        let report = run(
            &mut fx,
            &orchestrator(&PipelineConfig::new(serial()), &drivers),
            &RunOptions::default(),
        );
        assert_eq!(report.executed, 8);
        let seen = seen.lock().unwrap();
        seen.clone()
    };
    let same: BTreeSet<_> = reads(false).into_iter().map(|(_, read, _)| read).collect();
    assert_eq!(same.len(), 1);
    // La primera página ve el orden anterior; la segunda, el que acaba de
    // escribir la primera.
    let orders: Vec<_> = reads(true)
        .into_iter()
        .map(|(stage, _, order)| (stage, order))
        .collect();
    let expected = [
        (StageKind::BubbleSeg, [0, 0]),
        (StageKind::PanelsOrder, [0, 3]),
        (StageKind::Classify, [3, 3]),
        (StageKind::Ocr, [3, 3]),
    ];
    let expected: Vec<_> = expected
        .into_iter()
        .flat_map(|(stage, orders)| orders.map(|order| (stage, order)))
        .collect();
    assert_eq!(orders, expected);
}

/// Un resultado obsoleto tampoco vale, aunque el valor que dejó en la región
/// sea el mismo. El texto del editor no necesita OCR.
#[test]
fn a_batch_needs_every_input_of_its_regions_to_be_current() {
    for (missing, sent) in [
        // La región de la página 1 tiene texto del editor; la de la 2, no.
        (StageKind::Ocr, 1),
        (StageKind::Bible, 0),
        (StageKind::EffectiveClassification, 0),
        (StageKind::Budget, 0),
    ] {
        let mut fx = fixture();
        let mut config = remote_config(serial());
        fx.confirm_stages(&config, &TRANSLATE_INPUTS);
        config.set_version(StageVersion::new(missing, "otra", "", "", ""));
        let p1 = batch_key(fx.page_ids[0]);
        let translate = TestDriver::new(StageKind::Translate, move |input| {
            assert_eq!(input.unit, &p1);
            noop()
        });
        let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
        let report = run(&mut fx, &orchestrator(&config, &[&translate]), &options);
        assert_eq!(translate.calls(), sent, "{missing:?}");
        assert_eq!(report.blocked, 2 - sent, "{missing:?}");
    }
}

/// Una etapa espera a la que produce lo que lee, si se puede calcular.
#[test]
fn stages_wait_for_the_producers_of_their_fields() {
    for (producer, consumer) in [
        (StageKind::PanelsOrder, StageKind::Bible),
        (StageKind::PanelsOrder, StageKind::Translate),
        (StageKind::Classify, StageKind::Bible),
        (StageKind::Classify, StageKind::Translate),
        (StageKind::Detect, StageKind::Clean),
        (StageKind::BubbleSeg, StageKind::Clean),
        (StageKind::BubbleSeg, StageKind::Budget),
        (StageKind::BubbleSeg, StageKind::SfxAnchor),
        (StageKind::SfxAnchor, StageKind::Typeset),
    ] {
        let mut chain = ChainProject::completed();
        for stage in [producer, consumer] {
            chain
                .config
                .set_version(StageVersion::new(stage, "otra", "", "", ""));
        }
        if producer == StageKind::Detect {
            chain.config.set_text_mask_version(OTHER_TEXT_MASK);
        }
        // De la detección solo falla la máscara de cada región.
        let failing = TestDriver::new(producer, |input| match input.unit.scope {
            UnitScope::Page(_) if input.unit.stage == StageKind::Detect => noop(),
            _ => Err(StageError::Rejected),
        });
        let waiting = TestDriver::new(consumer, |_| noop());
        let options = chain.authorized().relaunch_stale();
        let report = orchestrator(&chain.config, &[&failing, &waiting])
            .run_blocking(&mut chain.project, &options, None)
            .unwrap();
        assert_eq!(waiting.calls(), 0, "{producer:?} → {consumer:?}");
        let units = report
            .units
            .iter()
            .filter(|unit| unit.key.stage == consumer);
        for unit in units.clone() {
            assert_eq!(unit.outcome, UnitOutcome::Blocked);
        }
        assert_eq!(report.blocked, units.count());
        assert!(report.blocked > 0, "{producer:?} → {consumer:?}");
    }
}

/// El texto que escribió el editor sustituye al OCR, y una región descartada
/// no se envía.
#[test]
fn the_bible_accepts_human_text_and_ignored_regions_without_ocr() {
    for ignore in [false, true] {
        let mut fx = fixture();
        let r2 = fx.region_ids[1];
        fx.edit_region(r2, |region| {
            if ignore {
                region.kind_mut().set_by_human(RegionKind::Ignore, None);
            } else {
                region
                    .source_text_mut()
                    .set_by_human(EditorialText::new("texto"), None);
            }
        });
        let bible = TestDriver::new(StageKind::Bible, |_| noop());
        let config = remote_config(serial());
        let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
        run(&mut fx, &orchestrator(&config, &[&bible]), &options);
        assert_eq!(bible.calls(), 1);
    }
}

#[test]
fn a_scene_waits_for_clean_art_and_is_redone_when_it_recovers() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let config = PipelineConfig::new(serial());
    let typeset = |fx: &mut Fixture, clean: &Arc<TestDriver>| {
        let driver = TestDriver::new(StageKind::Typeset, |_| noop());
        let report = run(
            fx,
            &orchestrator(&config, &[clean, &driver]),
            &RunOptions::default(),
        );
        (driver.calls(), report)
    };

    // Sin ejecutor de limpieza, la escena se compone sobre el original.
    let alone = TestDriver::new(StageKind::Typeset, |_| noop());
    run(
        &mut fx,
        &orchestrator(&config, &[&alone]),
        &RunOptions::default(),
    );
    assert_eq!(alone.calls(), 2);
    fx.edit_region(fx.region_ids[0], |region| {
        region
            .translation_mut()
            .set_by_human(EditorialText::new("otra"), None);
    });

    // Con uno que falla, espera.
    let failing = TestDriver::new(StageKind::Clean, |_| panic!("fallo simulado"));
    let (calls, report) = typeset(&mut fx, &failing);
    assert_eq!(calls, 0);
    assert_eq!(report.failed, 2);
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Typeset, UnitScope::Page(p1))),
        Some(UnitOutcome::Blocked)
    );
    assert_eq!(
        fx.unit_status(StageKind::Typeset, UnitScope::Page(p1)),
        Some(UnitStatus::Stale)
    );

    let (calls, _) = typeset(&mut fx, &clean_art_driver());
    assert_eq!(
        calls, 2,
        "la escena hecha sin arte limpio se dio por vigente"
    );
    let (calls, _) = typeset(&mut fx, &clean_art_driver());
    assert_eq!(calls, 0);
}

#[test]
fn a_unit_that_writes_its_output_is_reused() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let panel = fx.panel_ids[0];
    let config = PipelineConfig::new(serial());
    let order = || {
        TestDriver::new(StageKind::PanelsOrder, move |input| {
            if input.unit.scope != UnitScope::Page(p1) {
                return noop();
            }
            applied(move |writer| {
                writer.update_panel(panel, |panel| {
                    panel.set_reading_order(3);
                    Ok(())
                })
            })
        })
    };
    let first = order();
    run(
        &mut fx,
        &orchestrator(&config, &[&first]),
        &RunOptions::default(),
    );
    assert_eq!(first.calls(), 2);
    fx.close();
    fx.reopen();
    let second = order();
    run(
        &mut fx,
        &orchestrator(&config, &[&second]),
        &RunOptions::default(),
    );
    assert_eq!(second.calls(), 0, "se repitió una unidad ya confirmada");
}

#[test]
fn regions_created_by_detection_get_their_unit_in_the_same_run() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let known = fx.region_ids;
    let fresh = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&fresh);
    let detect = TestDriver::new(StageKind::Detect, move |input| match input.unit.scope {
        UnitScope::Page(page) if page == p1 => applied(move |writer| {
            let mut ids = SequentialIdGenerator::new(1_799_000_000_000);
            let region = TextRegion::new(
                RegionId::generate(&mut ids),
                p1,
                Tracked::from_proposal(Proposal::new(
                    RegionGeometry::from_bbox(rect(600.0, 500.0, 80.0, 60.0)),
                    AutomaticProvenance::Heuristic,
                )),
                Tracked::from_proposal(Proposal::new(
                    RegionKind::DialogueBubble,
                    AutomaticProvenance::Heuristic,
                )),
                1,
            )?;
            writer.put_region(&region)
        }),
        UnitScope::Region(region) if !known.contains(&region) => {
            seen.fetch_add(1, Ordering::SeqCst);
            noop()
        }
        _ => noop(),
    });
    let config = PipelineConfig::new(serial());
    let events = EventLog::default();
    let report = orchestrator(&config, &[&detect])
        .run_blocking(fx.project_mut(), &RunOptions::default(), Some(&events))
        .unwrap();
    let (page, _) = fx.project().page(p1).unwrap();
    assert_eq!(page.regions.len(), 2, "la detección creó la región");
    assert_eq!(
        fresh.load(Ordering::SeqCst),
        1,
        "la región nueva no tuvo su unidad"
    );
    assert_eq!(report.executed, 5);
    let last = events.events().pop().unwrap();
    assert_eq!((last.completed, last.total), (5, 5));
}

/// Una edición que llega siempre durante el cálculo no repite la unidad sin
/// fin.
#[test]
fn a_local_unit_has_a_bounded_number_of_attempts() {
    let mut fx = fixture();
    let r2 = fx.region_ids[1];
    let root = fx.root.clone();
    let attempts = AtomicUsize::new(0);
    let ocr = TestDriver::new(StageKind::Ocr, move |input| {
        if input.unit.scope == UnitScope::Region(r2) {
            let attempt = attempts.fetch_add(1, Ordering::SeqCst);
            edit_from_another_opening(&root, |writer| {
                writer.update_region(r2, |region| {
                    region.geometry_mut().set_by_human(
                        RegionGeometry::from_bbox(rect(100.0 + attempt as f32, 90.0, 80.0, 70.0)),
                        None,
                    );
                    Ok(())
                })
            });
        }
        noop()
    });
    let config = PipelineConfig::new(serial());
    let report = run(
        &mut fx,
        &orchestrator(&config, &[&ocr]),
        &RunOptions::default(),
    );
    assert_eq!(ocr.calls(), 4, "tres intentos y la otra región");
    assert_eq!(report.discarded, 1);
    assert_eq!(report.units.len(), 2, "un resultado por unidad");
    assert_eq!(fx.unit_status(StageKind::Ocr, UnitScope::Region(r2)), None);
}

/// La detección de una página archiva una nota anclada en otra y avanza su
/// revisión mientras esa otra también se detecta. El resultado sigue siendo
/// válido: se confirma sin repetir la detección.
#[test]
fn a_commit_that_touches_another_page_does_not_repeat_its_unit() {
    let mut chain = ChainProject::completed();
    let [p1, p2] = chain.pages;
    let origin = chain.label(0);
    let anchored = chain.bubble(1);
    let chapter = chain.chapter;
    chain.edit(|writer| {
        let automatic = |value: &str| {
            Tracked::from_proposal(Proposal::new(
                EditorialText::new(value),
                AutomaticProvenance::Model,
            ))
        };
        let note = CulturalNote::new(
            NoteId::generate(&mut SequentialIdGenerator::new(1_799_000_000_000)),
            chapter,
            origin,
            automatic("término"),
            automatic("N. del T.: nota"),
            Tracked::from_proposal(Proposal::new(
                NoteAnchor::Text {
                    region_id: anchored,
                    text_hash: hash(1),
                    byte_range: 0..4,
                },
                AutomaticProvenance::Model,
            )),
            Tracked::from_proposal(Proposal::new(
                NoteDisposition::Included,
                AutomaticProvenance::Model,
            )),
        )?;
        writer.put_note(&note)
    });
    chain
        .config
        .set_version(StageVersion::new(StageKind::Detect, "otra", "", "", ""))
        .set_text_mask_version(OTHER_TEXT_MASK);

    // Las dos páginas se detectan a la vez y p2 termina después de confirmar
    // p1.
    let both = Rendezvous::new(2);
    let confirmed = Gate::new();
    let handler_confirmed = Arc::clone(&confirmed);
    let detect = TestDriver::new(StageKind::Detect, move |input| match input.unit.scope {
        UnitScope::Page(page) => {
            assert!(both.arrive(WAIT));
            if page == p2 {
                assert!(handler_confirmed.wait(WAIT));
                return noop();
            }
            applied(move |writer| {
                writer.reconcile_regions(
                    p1,
                    Vec::new(),
                    &mut SequentialIdGenerator::new(1_799_100_000_000),
                )?;
                Ok(())
            })
        }
        _ => noop(),
    });
    let sink = CallbackProgress(move |event: ProgressEvent| {
        if event.state == UnitProgress::Confirmed && event.unit.scope == UnitScope::Page(p1) {
            confirmed.release();
        }
    });
    let revision = |chain: &ChainProject| chain.project.revisions().unwrap().page(p2);
    let before = revision(&chain);
    let report = orchestrator(&chain.config, &[&detect])
        .run_blocking(&mut chain.project, &RunOptions::default(), Some(&sink))
        .unwrap();
    assert_ne!(revision(&chain), before, "p1 avanzó la revisión de p2");
    assert_eq!(report.discarded, 0);
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Detect, UnitScope::Page(p2))),
        Some(UnitOutcome::Executed)
    );
    // Dos páginas y las dos regiones que quedan en p2.
    assert_eq!(detect.calls(), 4);
}

/// Capítulo de tres páginas con dos textos cada una y notas que nacen en el
/// primero.
struct Notes {
    chain: ChainProject,
    pages: [PageId; 3],
    /// Dos regiones por página: `reconcile_regions` archiva las dos.
    regions: Vec<[RegionId; 2]>,
}

/// Lo que hace `detect` en una página: esperar, editar y si archiva o no.
type OnPage = Box<dyn Fn(usize) -> bool + Send + Sync>;

impl Notes {
    /// Una nota por cada par de páginas: la del origen y la del anclaje.
    fn new(limits: [usize; 2], notes: &[[usize; 2]]) -> Self {
        let config = PipelineConfig::new(ConcurrencyLimits::new(limits[0], limits[1]).unwrap());
        let mut chain = ChainProject::with_pages(3, config);
        let content = chain.project.load().unwrap().0;
        let pages = [0, 1, 2].map(|page| content.pages[page].page.id());
        let mut ids = SequentialIdGenerator::new(1_799_000_000_000);
        let mut regions = Vec::new();
        let chapter = chain.chapter;
        chain.edit(|writer| {
            for page in pages {
                let pair = [100.0, 300.0].map(|y| (RegionId::generate(&mut ids), y));
                for (id, y) in pair {
                    let geometry = RegionGeometry::from_bbox(rect(100.0, y, 120.0, 90.0));
                    let source = AutomaticProvenance::Model;
                    writer.put_region(
                        &TextRegion::new(
                            id,
                            page,
                            Tracked::from_proposal(Proposal::new(geometry, source)),
                            Tracked::from_proposal(Proposal::new(
                                RegionKind::DialogueBubble,
                                source,
                            )),
                            1,
                        )
                        .unwrap(),
                    )?;
                }
                regions.push(pair.map(|(id, _)| id));
            }
            for [origin, anchor] in notes {
                let source = AutomaticProvenance::Model;
                let text = |value| {
                    Tracked::from_proposal(Proposal::new(EditorialText::new(value), source))
                };
                let anchor = NoteAnchor::Text {
                    region_id: regions[*anchor][0],
                    text_hash: hash(1),
                    byte_range: 0..4,
                };
                writer.put_note(&CulturalNote::new(
                    NoteId::generate(&mut ids),
                    chapter,
                    regions[*origin][0],
                    text("término"),
                    text("N. del T.: nota"),
                    Tracked::from_proposal(Proposal::new(anchor, source)),
                    Tracked::from_proposal(Proposal::new(NoteDisposition::Included, source)),
                )?)?;
            }
            Ok(())
        });
        Self {
            chain,
            pages,
            regions,
        }
    }

    /// Detecta el capítulo y comprueba que la etapa siguiente no ve ninguna
    /// nota en ninguna página.
    fn detect(mut self, on_page: OnPage, sink: impl Fn(usize, UnitProgress) + Send + Sync) {
        let pages = self.pages;
        let detect = TestDriver::new(StageKind::Detect, move |input| {
            let UnitScope::Page(page) = input.unit.scope else {
                return noop();
            };
            if !on_page(pages.iter().position(|id| *id == page).unwrap()) {
                return noop();
            }
            applied(move |writer| {
                writer.reconcile_regions(
                    page,
                    Vec::new(),
                    &mut SequentialIdGenerator::new(1_799_100_000_000),
                )?;
                Ok(())
            })
        });
        let seen = Arc::new(Mutex::new(Vec::new()));
        let handler_seen = Arc::clone(&seen);
        let next = TestDriver::new(StageKind::PanelsOrder, move |input| {
            handler_seen.lock().unwrap().push(input.chapter.notes.len());
            noop()
        });
        let sink = CallbackProgress(move |event: ProgressEvent| {
            if event.unit.stage == StageKind::Detect
                && let UnitScope::Page(page) = event.unit.scope
            {
                sink(
                    pages.iter().position(|id| *id == page).unwrap(),
                    event.state,
                );
            }
        });
        let report = orchestrator(&self.chain.config, &[&detect, &next])
            .run_blocking(&mut self.chain.project, &RunOptions::default(), Some(&sink))
            .unwrap();
        assert_eq!((report.failed, report.discarded), (0, 0));
        assert_eq!(self.chain.project.load().unwrap().0.notes, []);
        assert_eq!(*seen.lock().unwrap(), [0; 3]);
    }
}

/// La página 1 archiva una nota anclada en la 2 y la 3 se confirma en la misma
/// ronda: releer solo sus páginas dejaría la nota en la lectura.
#[test]
fn a_note_archived_on_another_page_does_not_reach_the_next_stage() {
    Notes::new([1, 1], &[[0, 1]]).detect(Box::new(|page| page == 0), |_, _| {});
}

/// La página 1 repite su confirmación, porque otra conexión la editó, y archiva
/// una nota. La 2 sigue en vuelo y termina después.
#[test]
fn a_note_archived_after_a_concurrent_edit_does_not_reach_the_next_stage() {
    let notes = Notes::new([2, 2], &[[0, 0]]);
    let (root, edited) = (notes.chain.root.clone(), notes.regions[0][1]);
    let both = Rendezvous::new(2);
    let confirmed = Gate::new();
    let release = Arc::clone(&confirmed);
    notes.detect(
        Box::new(move |page| {
            if page < 2 {
                assert!(both.arrive(WAIT));
            }
            match page {
                0 => edit_from_another_opening(&root, set_source_text(edited, "editado")),
                1 => assert!(confirmed.wait(WAIT)),
                _ => {}
            }
            page == 0
        }),
        move |page, state| {
            if (page, state) == (0, UnitProgress::Confirmed) {
                release.release();
            }
        },
    );
}

/// Como la anterior, sin otra conexión: la página 1 repite su confirmación
/// porque la 2 archivó una nota anclada en ella. La que sigue en vuelo es la 3.
#[test]
fn a_note_archived_after_a_conflict_between_pages_does_not_reach_the_next_stage() {
    let notes = Notes::new([2, 2], &[[0, 0], [1, 0]]);
    let gates = [Gate::new(), Gate::new()];
    let [confirmed, started] = gates.clone();
    notes.detect(
        Box::new(move |page| {
            match page {
                0 => assert!(started.wait(WAIT)),
                2 => assert!(confirmed.wait(WAIT)),
                _ => {}
            }
            page < 2
        }),
        move |page, state| match (page, state) {
            (0, UnitProgress::Confirmed) => gates[0].release(),
            (2, UnitProgress::Started) => gates[1].release(),
            _ => {}
        },
    );
}

/// Una edición del guion en la página 2 cambia lo que leen las unidades de la
/// página 1 de estas etapas: su resultado no se confirma.
#[test]
fn an_edit_on_another_page_discards_every_stage_that_reads_the_chapter() {
    for stage in [
        StageKind::Bible,
        StageKind::EffectiveClassification,
        StageKind::Clean,
        StageKind::Budget,
        StageKind::Translate,
        StageKind::ResolveNotes,
        StageKind::SfxAnchor,
        StageKind::Typeset,
    ] {
        let mut chain = ChainProject::completed();
        // Con un tipo sugerido por la biblia, perderla cambia el tipo
        // utilizable.
        chain.config.set_stage_setting(
            StageKind::EffectiveClassification,
            "sugerencia",
            "NarrationBox",
        );
        chain.run(&chain.authorized().relaunch_stale());
        chain
            .config
            .set_version(StageVersion::new(stage, "otra", "", "", ""));
        let edited = chain.bubble(1);
        let root = chain.root.clone();
        let first = Arc::new(Mutex::new(None::<UnitKey>));
        let handler_first = Arc::clone(&first);
        let driver = TestDriver::new(stage, move |input| {
            let mut first = handler_first.lock().unwrap();
            if first.is_none() {
                *first = Some(input.unit.clone());
                edit_from_another_opening(&root, set_source_text(edited, "editado"));
            }
            noop()
        });
        let events = EventLog::default();
        let options = chain.authorized().relaunch_stale();
        orchestrator(&chain.config, &[&driver])
            .run_blocking(&mut chain.project, &options, Some(&events))
            .unwrap();
        let first = first.lock().unwrap().clone().unwrap();
        assert!(
            events.of(&first).contains(&UnitProgress::Discarded),
            "{stage:?}"
        );
    }
}

/// Cambia desde otra apertura lo guardado de una unidad vigente. No avanza la
/// revisión de ninguna página ni la del capítulo.
fn replace_unit(root: &Path, key: &UnitKey, change: impl FnOnce(&mut StoredUnit)) {
    let (mut other, _) = Project::open(root).unwrap();
    let before = other.revisions().unwrap();
    let mut unit = other
        .unit_states()
        .unwrap()
        .into_iter()
        .find(|unit| unit.state.stage == key.stage && unit.state.scope == key.scope)
        .unwrap();
    change(&mut unit);
    other
        .commit(
            Precondition::CheckedByCaller,
            &command("test.other-run"),
            |writer| writer.put_unit_state(&unit.state, &unit.outputs, unit.result),
        )
        .unwrap();
    let after = other.revisions().unwrap();
    assert_eq!(after.scopes(), before.scopes());
    assert_ne!(after.commit(), before.commit());
}

/// El resultado de una dependencia cambia durante el cálculo sin avanzar
/// ninguna revisión: lo calculado con el anterior no se confirma.
#[test]
fn a_dependency_result_that_changes_during_the_work_discards_it() {
    for (stage, before) in [
        (StageKind::Clean, UnitResult::None),
        (
            StageKind::EffectiveClassification,
            UnitResult::CleaningDoubt(false),
        ),
    ] {
        let mut chain = ChainProject::completed();
        chain
            .config
            .set_version(StageVersion::new(StageKind::Typeset, "otra", "", "", ""));
        let p1 = chain.pages[0];
        let scope = match stage {
            StageKind::Clean => UnitScope::Page(p1),
            _ => UnitScope::Region(chain.bubble(0)),
        };
        let dependency = unit_key(stage, scope);
        let changed = UnitResult::Digest(hash(55));
        let root = chain.root.clone();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let handler_seen = Arc::clone(&seen);
        let handler_dependency = dependency.clone();
        let typeset = TestDriver::new(StageKind::Typeset, move |input| {
            if input.unit.scope != UnitScope::Page(p1) {
                return noop();
            }
            let result = input
                .dependencies
                .iter()
                .find(|unit| unit.key == handler_dependency)
                .map(|unit| unit.result);
            let mut seen = handler_seen.lock().unwrap();
            seen.push(result);
            if seen.len() == 1 {
                replace_unit(&root, &handler_dependency, |unit| unit.result = changed);
            }
            noop()
        });
        let events = EventLog::default();
        orchestrator(&chain.config, &[&typeset])
            .run_blocking(&mut chain.project, &RunOptions::default(), Some(&events))
            .unwrap();
        assert_eq!(
            events.of(&unit_key(StageKind::Typeset, UnitScope::Page(p1))),
            [
                UnitProgress::Planned,
                UnitProgress::Started,
                UnitProgress::Discarded,
                UnitProgress::Started,
                UnitProgress::Confirmed,
            ],
            "{stage:?}"
        );
        assert_eq!(*seen.lock().unwrap(), [Some(before), Some(changed)]);
    }
}

/// Mientras se envía un lote, otra apertura puede recalcular en local su
/// presupuesto. Con otro `max_chars`, la respuesta no se confirma ni se vuelve
/// a pedir; con el mismo, se confirma sin repetir el envío.
#[test]
fn a_budget_recomputed_during_a_send_matters_only_if_its_value_changes() {
    for (max_chars, outcome) in [(9, UnitOutcome::Discarded), (7, UnitOutcome::Executed)] {
        let mut chain = ChainProject::completed();
        let p1 = chain.pages[0];
        let budget = unit_key(StageKind::Budget, UnitScope::Region(chain.bubble(0)));
        let value = |max_chars| UnitResult::MaxChars(NonZeroU32::new(max_chars));
        replace_unit(&chain.root, &budget, |unit| unit.result = value(7));
        let root = chain.root.clone();
        let translate = TestDriver::new(StageKind::Translate, move |input| {
            assert_eq!(input.unit, &batch_key(p1));
            replace_unit(&root, &budget, |unit| {
                unit.result = value(max_chars);
                unit.state.input_key = Some(hash(9));
            });
            noop()
        });
        let options = chain.authorized().relaunch(batch_key(p1));
        let report = orchestrator(&chain.config, &[&translate])
            .run_blocking(&mut chain.project, &options, None)
            .unwrap();
        assert_eq!(translate.calls(), 1);
        let unit = report.unit(&batch_key(p1)).unwrap();
        assert_eq!(unit.outcome, outcome);
        let uncertain = outcome == UnitOutcome::Discarded;
        assert_eq!(unit.uncertain, uncertain);
        assert_eq!(
            chain.status(&batch_key(p1)),
            Some(if uncertain {
                UnitStatus::Uncertain
            } else {
                UnitStatus::Current
            })
        );
    }
}

/// El presupuesto cambia entre el plan y el envío: el lote se envía una sola
/// vez y con el valor nuevo.
#[test]
fn a_budget_recomputed_before_a_send_is_the_one_sent() {
    let mut chain = ChainProject::completed();
    let p1 = chain.pages[0];
    let budget = unit_key(StageKind::Budget, UnitScope::Region(chain.bubble(0)));
    let value = |max_chars| UnitResult::MaxChars(NonZeroU32::new(max_chars));
    replace_unit(&chain.root, &budget, |unit| unit.result = value(7));
    // El lote ya consta como obsoleto: esta ejecución no cambia su estado y
    // solo la dependencia delata que el plan está atrasado.
    chain.run(&RunOptions::default());
    assert_eq!(chain.status(&batch_key(p1)), Some(UnitStatus::Stale));
    let sent = Arc::new(Mutex::new(Vec::new()));
    let handler_sent = Arc::clone(&sent);
    let handler_budget = budget.clone();
    let translate = TestDriver::new(StageKind::Translate, move |input| {
        let max_chars = input
            .dependencies
            .iter()
            .find(|unit| unit.key == handler_budget)
            .map(|unit| unit.result);
        handler_sent.lock().unwrap().push(max_chars);
        noop()
    });
    let root = chain.root.clone();
    let done = AtomicBool::new(false);
    let sink = CallbackProgress(move |event: ProgressEvent| {
        if event.state == UnitProgress::Planned && !done.swap(true, Ordering::SeqCst) {
            replace_unit(&root, &budget, |unit| unit.result = value(9));
        }
    });
    let options = chain.authorized().relaunch(batch_key(p1));
    let report = orchestrator(&chain.config, &[&translate])
        .run_blocking(&mut chain.project, &options, Some(&sink))
        .unwrap();
    assert_eq!(*sent.lock().unwrap(), [Some(value(9))]);
    assert_eq!(
        report.outcome_for(&batch_key(p1)),
        Some(UnitOutcome::Executed)
    );
}

/// Las etapas de página no dependen de las demás páginas.
#[test]
fn an_edit_on_another_page_does_not_disturb_page_stages() {
    for stage in [
        StageKind::Detect,
        StageKind::BubbleSeg,
        StageKind::PanelsOrder,
        StageKind::Classify,
        StageKind::Ocr,
    ] {
        let mut chain = ChainProject::completed();
        chain
            .config
            .set_version(StageVersion::new(stage, "otra", "", "", ""));
        let edited = chain.bubble(1);
        let root = chain.root.clone();
        let done = AtomicBool::new(false);
        let driver = TestDriver::new(stage, move |_| {
            if !done.swap(true, Ordering::SeqCst) {
                edit_from_another_opening(&root, set_source_text(edited, "editado"));
            }
            noop()
        });
        let events = EventLog::default();
        orchestrator(&chain.config, &[&driver])
            .run_blocking(&mut chain.project, &RunOptions::default(), Some(&events))
            .unwrap();
        assert!(
            events
                .events()
                .iter()
                .all(|event| event.state != UnitProgress::Discarded),
            "{stage:?}"
        );
    }
}

/// Un presupuesto que falla al recalcularse conserva el `max_chars` anterior:
/// el lote ya pagado no queda obsoleto por eso.
#[test]
fn a_failed_budget_keeps_the_translation() {
    let mut chain = ChainProject::completed();
    chain
        .config
        .set_version(StageVersion::new(StageKind::Budget, "otra", "", "", ""));
    let budget = TestDriver::new(StageKind::Budget, |_| Err(StageError::Rejected));
    let report = orchestrator(&chain.config, &[&budget])
        .run_blocking(&mut chain.project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.failed, 4);
    let plan = chain.plan();
    for page in chain.pages {
        let entry = plan_entry(&plan, StageKind::Translate, UnitScope::Batch(vec![page]));
        assert_eq!(entry.state, PlanState::Current);
    }
}

// ---------------------------------------------------------------------------
// Envíos remotos

#[test]
fn an_edit_during_a_remote_run_stops_the_outdated_sends() {
    let mut fx = fixture();
    let [p1, p2] = fx.page_ids;
    let r2 = fx.region_ids[1];
    let root = fx.root.clone();
    let config = remote_config(serial());
    let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
    fx.confirm_stages(&config, &TRANSLATE_INPUTS);
    let outdated = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&outdated);
    let translate = TestDriver::new(StageKind::Translate, move |input| {
        if input.unit == &batch_key(p1) {
            edit_from_another_opening(&root, set_source_text(r2, "corregido"));
        } else {
            let text = input.chapter.pages[1].regions[0].source_text().value();
            if text.map(EditorialText::as_str) != Some("corregido") {
                seen.store(true, Ordering::SeqCst);
            }
        }
        noop()
    });
    // La edición deja obsoleta la biblia, que espera un relanzamiento: el lote
    // siguiente no se envía.
    let report = run(&mut fx, &orchestrator(&config, &[&translate]), &options);
    assert!(
        !outdated.load(Ordering::SeqCst),
        "se envió un lote con el texto anterior"
    );
    assert_eq!(translate.calls(), 1);
    let first = report.unit(&batch_key(p1)).unwrap();
    assert_eq!(first.outcome, UnitOutcome::Discarded);
    assert!(first.uncertain);
    assert_eq!(report.uncertain, 1);
    assert_eq!(
        report.outcome_for(&batch_key(p2)),
        Some(UnitOutcome::Blocked)
    );

    // El trabajo pendiente se completa al relanzar la biblia; el lote incierto
    // sigue esperando.
    let bible = TestDriver::new(StageKind::Bible, |_| noop());
    let effective = TestDriver::new(StageKind::EffectiveClassification, |_| noop());
    let all = orchestrator(&config, &[&bible, &effective, &translate]);
    let relaunch = options.relaunch(chapter_key(StageKind::Bible, fx.chapter_id));
    let report = run(&mut fx, &all, &relaunch);
    assert!(!outdated.load(Ordering::SeqCst));
    assert_eq!(
        report.outcome_for(&batch_key(p1)),
        Some(UnitOutcome::Uncertain)
    );
    assert_eq!(
        report.outcome_for(&batch_key(p2)),
        Some(UnitOutcome::Executed)
    );
}

/// D-3: mientras dura una ejecución remota, otra apertura no puede iniciar la
/// suya. El trabajo local sigue permitido.
#[test]
fn two_openings_send_a_batch_once() {
    let mut fx = fixture();
    let p2 = fx.page_ids[1];
    let chapter = fx.chapter_id;
    let root = fx.root.clone();
    let config = remote_config(serial());
    let options = RunOptions::default().with_authorization(authorization(chapter));
    fx.confirm_stages(&config, &TRANSLATE_INPUTS);
    let sends_p2 = Arc::new(AtomicUsize::new(0));
    let sends = Arc::clone(&sends_p2);
    let inner_config = config.clone();
    let inner_options = options.clone();
    let translate = TestDriver::new(StageKind::Translate, move |input| {
        if input.unit == &batch_key(p2) {
            sends.fetch_add(1, Ordering::SeqCst);
        } else {
            let (mut other, _) = Project::open(&root).unwrap();
            let inner_sends = Arc::clone(&sends);
            let inner = TestDriver::new(StageKind::Translate, move |_| {
                inner_sends.fetch_add(1, Ordering::SeqCst);
                noop()
            });
            let result = orchestrator(&inner_config, &[&inner]).run_blocking(
                &mut other,
                &inner_options,
                None,
            );
            assert!(matches!(
                result,
                Err(PipelineError::Store(StoreError::RemoteRunInProgress))
            ));
            // Una de la que no dependa ningún lote.
            let local = TestDriver::new(StageKind::PanelsOrder, |_| noop());
            let report = orchestrator(&inner_config, &[&local])
                .run_blocking(&mut other, &RunOptions::local_only(), None)
                .unwrap();
            assert_eq!(report.executed, 2);
        }
        noop()
    });
    let report = run(&mut fx, &orchestrator(&config, &[&translate]), &options);
    assert_eq!(report.executed, 2);
    assert_eq!(
        sends_p2.load(Ordering::SeqCst),
        1,
        "el lote p2 se envió más de una vez"
    );
    // Al terminar, el proyecto queda libre para otra ejecución remota.
    assert_eq!(
        run(&mut fx, &orchestrator(&config, &[&translate]), &options).reused,
        2
    );
}

/// También si, mientras duró la edición, el trabajo local se recalculó sin la
/// biblia obsoleta.
#[test]
fn reverting_an_edit_reuses_the_paid_translation() {
    let locals = [StageKind::EffectiveClassification, StageKind::Budget];
    for recompute in [false, true] {
        let mut fx = fixture();
        let r1 = fx.region_ids[0];
        let p1 = fx.page_ids[0];
        let config = remote_config(serial());
        let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
        let result = UnitResult::Digest(hash(42));
        let run_all = |fx: &mut Fixture, recompute: bool, options: &RunOptions| {
            let bible = TestDriver::new(StageKind::Bible, move |_| {
                Ok(Box::new(Declared {
                    result,
                    skipped: false,
                }))
            });
            let translate = TestDriver::new(StageKind::Translate, |_| noop());
            let mut drivers = vec![Arc::clone(&bible), Arc::clone(&translate)];
            if recompute {
                drivers.extend(locals.map(|stage| TestDriver::new(stage, |_| noop())));
            }
            let drivers: Vec<&Arc<TestDriver>> = drivers.iter().collect();
            run(fx, &orchestrator(&config, &drivers), options);
            bible.calls() + translate.calls()
        };
        fx.confirm_stages(&config, &BIBLE_INPUTS);
        assert_eq!(run_all(&mut fx, true, &options), 3);
        let keys = |fx: &Fixture| -> Vec<Fingerprint> {
            plan_project(fx.project(), &config)
                .unwrap()
                .into_iter()
                .filter(|entry| entry.unit.key.stage.is_remote())
                .map(|entry| entry.unit.input_key)
                .collect()
        };
        let paid = keys(&fx);
        let original = fx.region(p1, r1);
        fx.edit_region(r1, |region| {
            region
                .source_text_mut()
                .set_by_human(EditorialText::new("otro"), None);
        });
        assert_ne!(keys(&fx), paid);
        assert_eq!(run_all(&mut fx, recompute, &RunOptions::default()), 0);
        let bible = chapter_key(StageKind::Bible, fx.chapter_id);
        let stored = fx.unit_state(bible.stage, bible.scope.clone()).unwrap();
        assert_eq!(stored.state.status, UnitStatus::Stale);
        assert_eq!(stored.result, result, "la propuesta obsoleta se conserva");

        fx.edit_region(r1, |region| *region = original);
        if !recompute {
            assert_eq!(keys(&fx), paid, "la huella vuelve a coincidir");
        }
        assert_eq!(
            run_all(&mut fx, recompute, &options),
            0,
            "se volvió a pagar con la misma huella"
        );
        assert_eq!(keys(&fx), paid);
        let stored = fx.unit_state(bible.stage, bible.scope).unwrap();
        assert_eq!(stored.state.status, UnitStatus::Current);
        assert_eq!(stored.result, result);
    }
}

/// D-1: autorizar el envío permite enviar lo pendiente. Lo obsoleto exige
/// pedir su relanzamiento.
#[test]
fn authorization_alone_does_not_resend_stale_units() {
    let relaunches: [fn(RunOptions, UnitKey) -> RunOptions; 2] = [
        |options, key| options.relaunch(key),
        |options, _| options.relaunch_stale(),
    ];
    for relaunch in relaunches {
        let mut fx = fixture();
        let config = remote_config(serial());
        let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
        fx.confirm_stages(&config, &BIBLE_INPUTS);
        let bible = TestDriver::new(StageKind::Bible, |_| noop());
        let bible_only = orchestrator(&config, &[&bible]);
        run(&mut fx, &bible_only, &options);
        assert_eq!(bible.calls(), 1);

        fx.edit_region(fx.region_ids[0], |region| {
            region
                .source_text_mut()
                .set_by_human(EditorialText::new("otro"), None);
        });
        let key = chapter_key(StageKind::Bible, fx.chapter_id);
        // `relaunch_uncertain` no cubre las obsoletas.
        for options in [options.clone(), options.clone().relaunch_uncertain()] {
            let report = run(&mut fx, &bible_only, &options);
            assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingRelaunch));
            assert_eq!(report.pending_relaunch, 1);
        }
        assert_eq!(bible.calls(), 1);

        let report = run(&mut fx, &bible_only, &relaunch(options, key.clone()));
        assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Executed));
        assert_eq!(bible.calls(), 2);
    }
}

/// Un envío sin resultado sigue siendo incierto aunque cambien sus entradas:
/// no pasa a obsoleto ni se relanza como tal.
#[test]
fn an_uncertain_attempt_stays_uncertain_after_an_edit() {
    let mut fx = fixture();
    let config = remote_config(serial());
    let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
    fx.confirm_stages(&config, &BIBLE_INPUTS);
    let bible = TestDriver::new(StageKind::Bible, |_| Err(StageError::Rejected));
    let bible_only = orchestrator(&config, &[&bible]);
    let key = chapter_key(StageKind::Bible, fx.chapter_id);
    run(&mut fx, &bible_only, &options);
    let sent = fx.unit_state(key.stage, key.scope.clone()).unwrap().state;
    assert_eq!(sent.status, UnitStatus::Uncertain);

    fx.edit_region(fx.region_ids[0], |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("otro"), None);
    });
    let plan = plan_project(fx.project(), &config).unwrap();
    let entry = plan_entry(&plan, key.stage, key.scope.clone());
    assert_ne!(Some(entry.unit.input_key), sent.input_key);
    assert_eq!(entry.state, PlanState::Uncertain);
    for options in [
        RunOptions::default(),
        options.clone(),
        options.clone().relaunch_stale(),
    ] {
        let report = run(&mut fx, &bible_only, &options);
        assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Uncertain));
        assert_eq!(report.uncertain, 1);
        assert_eq!(
            fx.unit_state(key.stage, key.scope.clone()).unwrap().state,
            sent
        );
    }
    assert_eq!(bible.calls(), 1);
    run(&mut fx, &bible_only, &options.relaunch(key));
    assert_eq!(bible.calls(), 2);
}

/// Otra apertura cambia el estado de la unidad entre el plan y el envío.
#[test]
fn a_state_written_by_another_opening_is_not_overwritten() {
    for (status, expected) in [
        (UnitStatus::Uncertain, UnitOutcome::Uncertain),
        (UnitStatus::Current, UnitOutcome::Reused),
    ] {
        let mut fx = fixture();
        let config = remote_config(serial());
        let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
        fx.confirm_stages(&config, &BIBLE_INPUTS);
        let key = chapter_key(StageKind::Bible, fx.chapter_id);
        let plan = plan_project(fx.project(), &config).unwrap();
        let input_key = fingerprint_of(&plan, key.stage, key.scope.clone());
        let written = key.state(status, Some(input_key));
        let bible = TestDriver::new(StageKind::Bible, |_| noop());
        let root = fx.root.clone();
        let state = written.clone();
        let done = AtomicBool::new(false);
        let sink = CallbackProgress(move |event: ProgressEvent| {
            if event.state == UnitProgress::Planned && !done.swap(true, Ordering::SeqCst) {
                let (mut other, _) = Project::open(&root).unwrap();
                other
                    .commit(
                        Precondition::CheckedByCaller,
                        &command("test.other-run"),
                        |writer| writer.put_unit_state(&state, &[], UnitResult::None),
                    )
                    .unwrap();
            }
        });
        let report = orchestrator(&config, &[&bible])
            .run_blocking(fx.project_mut(), &options, Some(&sink))
            .unwrap();
        assert_eq!(bible.calls(), 0);
        assert_eq!(report.outcome_for(&key), Some(expected));
        assert_eq!(fx.unit_state(key.stage, key.scope).unwrap().state, written);
    }
}

/// Mientras se marca lo obsoleto, otra apertura registra un envío.
#[test]
fn invalidation_never_overwrites_an_uncertain_attempt() {
    let mut fx = fixture();
    let config = remote_config(serial());
    fx.confirm_stages(&config, &BIBLE_INPUTS);
    fx.confirm_stages(&config, &[StageKind::Bible]);
    fx.edit_region(fx.region_ids[0], |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("otro"), None);
    });
    let key = chapter_key(StageKind::Bible, fx.chapter_id);
    let attempt = key.state(UnitStatus::Uncertain, Some(hash(9)));
    let state = attempt.clone();
    let root = fx.root.clone();
    let done = AtomicBool::new(false);
    // Entre leer el plan y guardar los estados.
    let sink = CallbackProgress(move |event: ProgressEvent| {
        if event.state == UnitProgress::Planned && !done.swap(true, Ordering::SeqCst) {
            let (mut other, _) = Project::open(&root).unwrap();
            other
                .commit(
                    Precondition::CheckedByCaller,
                    &command("test.other-run"),
                    |writer| writer.put_unit_state(&state, &[], UnitResult::None),
                )
                .unwrap();
        }
    });
    let bible = TestDriver::new(StageKind::Bible, |_| noop());
    orchestrator(&config, &[&bible])
        .run_blocking(fx.project_mut(), &RunOptions::default(), Some(&sink))
        .unwrap();
    assert_eq!(fx.unit_state(key.stage, key.scope).unwrap().state, attempt);
}

#[test]
fn revoking_the_authorization_stops_the_next_send() {
    let mut fx = fixture();
    let [p1, p2] = fx.page_ids;
    let config = remote_config(serial());
    fx.confirm_stages(&config, &TRANSLATE_INPUTS);
    let authorization = AuthorizationHandle::new(authorization(fx.chapter_id));
    let revoked = authorization.clone();
    let translate = TestDriver::new(StageKind::Translate, move |_| {
        revoked.revoke();
        noop()
    });
    let options = RunOptions::default().with_authorization(authorization);
    let report = run(&mut fx, &orchestrator(&config, &[&translate]), &options);
    assert_eq!(translate.calls(), 1);
    assert_eq!(
        report.outcome_for(&batch_key(p1)),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(
        report.outcome_for(&batch_key(p2)),
        Some(UnitOutcome::PendingConsent)
    );
    assert_eq!(
        fx.unit_status(StageKind::Translate, UnitScope::Batch(vec![p2])),
        None
    );
}

#[test]
fn the_driver_only_receives_the_configured_modalities() {
    for images in [false, true] {
        let mut fx = fixture();
        fx.confirm_stages(&PipelineConfig::default(), &BIBLE_INPUTS);
        let mut config = remote_config(serial());
        config.set_remote_images(images);
        let bible = TestDriver::new(StageKind::Bible, move |input| {
            let granted = input.authorization.unwrap().modalities;
            assert_eq!(granted, Modalities { text: true, images });
            noop()
        });
        let options =
            RunOptions::default().with_authorization(authorization_with(fx.chapter_id, true, true));
        let report = run(&mut fx, &orchestrator(&config, &[&bible]), &options);
        assert_eq!(report.executed, 1);
    }
}

/// Un consentimiento de otro capítulo o sin permiso de texto no envía nada.
#[test]
fn a_consent_that_does_not_cover_the_send_is_not_enough() {
    let other = ChapterId::generate(&mut SequentialIdGenerator::new(1_799_000_000_000));
    for (chapter, text) in [(Some(other), true), (None, false)] {
        let mut chain = ChainProject::imported();
        let consent = authorization_with(chapter.unwrap_or(chain.chapter), text, true);
        let report = chain.run(&RunOptions::default().with_authorization(consent));
        assert!(chain.log.take().iter().all(|key| !key.stage.is_remote()));
        // La biblia y los dos lotes.
        assert_eq!(report.pending_consent, 3);
        assert_eq!(
            chain.status(&chapter_key(StageKind::Bible, chain.chapter)),
            None
        );
    }
}

/// Una biblia que perdió un recurso no se vuelve a pagar sin pedirlo, y sus
/// lotes la esperan (§5.1).
#[test]
fn a_remote_unit_with_lost_outputs_is_sent_only_on_request() {
    let relaunches: [fn(RunOptions, UnitKey) -> RunOptions; 2] = [
        |options, key| options.relaunch(key),
        |options, _| options.relaunch_stale(),
    ];
    for relaunch in relaunches {
        let mut chain = ChainProject::imported();
        let p1 = chain.pages[0];
        let bible = TestDriver::new(StageKind::Bible, move |_| {
            Ok(Box::new(CleanArtOutcome {
                page_id: p1,
                bytes: b"biblia".to_vec(),
            }))
        });
        let mut all = support::chain::chain(&chain.config, &chain.log);
        all.register_shared(bible.clone());
        let options = chain.authorized();
        all.run_blocking(&mut chain.project, &options, None)
            .unwrap();
        assert_eq!(bible.calls(), 1);

        let key = chapter_key(StageKind::Bible, chain.chapter);
        let asset = chain
            .project
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| unit.state.stage == key.stage)
            .unwrap()
            .outputs[0];
        let path = asset_ref_path(&chain.root, &asset);
        make_writable(&path);
        std::fs::remove_file(&path).unwrap();
        chain.log.take();
        for _ in 0..2 {
            let report = all
                .run_blocking(&mut chain.project, &options, None)
                .unwrap();
            assert_eq!(bible.calls(), 1, "se volvió a pagar sin pedirlo");
            for key in [key.clone(), batch_key(p1), batch_key(chain.pages[1])] {
                assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingRelaunch));
            }
        }

        let report = all
            .run_blocking(&mut chain.project, &relaunch(options, key.clone()), None)
            .unwrap();
        assert_eq!(bible.calls(), 2);
        assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Executed));
        assert!(path.exists());
        // La biblia es la misma: los lotes vuelven a estar vigentes.
        assert!(
            chain
                .log
                .take()
                .iter()
                .all(|key| key.stage != StageKind::Translate)
        );
    }
}

/// Otra apertura devuelve a `Pending` un lote ya enviado: no se envía otra vez
/// en la misma ejecución.
#[test]
fn a_unit_is_sent_once_per_run_whatever_its_state() {
    let mut fx = fixture();
    let config = remote_config(serial());
    fx.confirm_stages(&config, &TRANSLATE_INPUTS);
    let key = batch_key(fx.page_ids[0]);
    let root = fx.root.clone();
    let hook_key = key.clone();
    let done = AtomicBool::new(false);
    let sink = CallbackProgress(move |event: ProgressEvent| {
        if event.state == UnitProgress::Confirmed
            && event.unit == hook_key
            && !done.swap(true, Ordering::SeqCst)
        {
            replace_unit(&root, &hook_key, |unit| {
                unit.state.status = UnitStatus::Pending;
                unit.state.input_key = None;
            });
        }
    });
    let translate = TestDriver::new(StageKind::Translate, |_| noop());
    let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
    orchestrator(&config, &[&translate])
        .run_blocking(fx.project_mut(), &options, Some(&sink))
        .unwrap();
    assert_eq!(translate.calls(), 2, "un envío por lote");
    assert_eq!(
        fx.unit_status(key.stage, key.scope),
        Some(UnitStatus::Pending)
    );
}

/// Valor del presupuesto de una región.
fn max_chars(value: u32) -> UnitResult {
    UnitResult::MaxChars(NonZeroU32::new(value))
}

/// Capítulo con el lote 1 vigente y el 2 guardado como vigente, pero con otro
/// `max_chars`. Devuelve los presupuestos de sus globos y el valor del
/// primero.
fn outdated_second_batch() -> (ChainProject, [UnitKey; 2], UnitResult) {
    let chain = ChainProject::completed();
    let budgets =
        [0, 1].map(|page| unit_key(StageKind::Budget, UnitScope::Region(chain.bubble(page))));
    let original = chain
        .project
        .unit_states()
        .unwrap()
        .into_iter()
        .find(|unit| unit.state.stage == budgets[0].stage && unit.state.scope == budgets[0].scope)
        .unwrap()
        .result;
    replace_unit(&chain.root, &budgets[1], |unit| unit.result = max_chars(7));
    (chain, budgets, original)
}

/// Las entradas de un lote cambian justo antes de cada envío. No se envía
/// nada, así que no hay ningún resultado descartado.
#[test]
fn a_batch_that_never_gets_sent_is_not_reported_as_discarded() {
    let (mut chain, [first, second], original) = outdated_second_batch();
    let [p1, p2] = chain.pages.map(batch_key);
    let sender = TestDriver::new(StageKind::Translate, |_| noop());

    // El lote 1 alterna entre vigente y obsoleto y avisa en cada ronda.
    let root = chain.root.clone();
    let hook_p1 = p1.clone();
    let rounds = Arc::new(AtomicUsize::new(0));
    let handler_rounds = Arc::clone(&rounds);
    let sink = CallbackProgress(move |event: ProgressEvent| {
        let value = match event.state {
            UnitProgress::Reused => max_chars(8),
            UnitProgress::Pending => original,
            _ => return,
        };
        if event.unit == hook_p1 {
            let round = handler_rounds.fetch_add(1, Ordering::SeqCst);
            replace_unit(&root, &first, |unit| unit.result = value);
            replace_unit(&root, &second, |unit| {
                unit.result = max_chars(100 + u32::try_from(round).unwrap());
            });
        }
    });
    let options = chain.authorized().relaunch(p2.clone());
    let report = orchestrator(&chain.config, &[&sender])
        .run_blocking(&mut chain.project, &options, Some(&sink))
        .unwrap();
    assert_eq!(sender.calls(), 0);
    assert_eq!(rounds.load(Ordering::SeqCst), 4);
    assert_eq!(report.outcome_for(&p2), Some(UnitOutcome::Blocked));
    assert_eq!(report.discarded, 0);
    assert_eq!(report.uncertain, 0);
    assert_eq!(chain.status(&p2), Some(UnitStatus::Stale));
}

/// Marcar una unidad como obsoleta no gasta un intento: se envía en la misma
/// ronda.
#[test]
fn a_relaunch_is_sent_in_the_first_round() {
    let (mut chain, [first, _], _) = outdated_second_batch();
    let [p1, p2] = chain.pages.map(batch_key);
    let sender = TestDriver::new(StageKind::Translate, |_| noop());

    // Un cambio en el lote 1 delata el comienzo de la segunda ronda.
    let root = chain.root.clone();
    let hook_p1 = p1.clone();
    let events = Arc::new(EventLog::default());
    let log = Arc::clone(&events);
    let sink = CallbackProgress(move |event: ProgressEvent| {
        if event.unit == hook_p1 && event.state == UnitProgress::Reused {
            replace_unit(&root, &first, |unit| unit.result = max_chars(8));
        }
        log.emit(event);
    });
    let options = chain.authorized().relaunch(p2.clone());
    orchestrator(&chain.config, &[&sender])
        .run_blocking(&mut chain.project, &options, Some(&sink))
        .unwrap();
    let order: Vec<(UnitKey, UnitProgress)> = events
        .events()
        .into_iter()
        .filter(|event| event.state != UnitProgress::Planned)
        .map(|event| (event.unit, event.state))
        .collect();
    assert_eq!(
        order,
        [
            (p1.clone(), UnitProgress::Reused),
            (p2.clone(), UnitProgress::Started),
            (p2, UnitProgress::Confirmed),
            (p1, UnitProgress::Pending),
        ]
    );
}

/// Un proveedor local queda fuera del MVP (D4).
#[test]
fn a_local_provider_is_not_dispatched() {
    let mut fx = fixture();
    let mut config = PipelineConfig::new(serial());
    config.set_remote_target(Some(ProviderTarget::Local));
    fx.confirm_stages(&config, &BIBLE_INPUTS);
    let bible = TestDriver::new(StageKind::Bible, |_| noop());
    let options = RunOptions::default().with_authorization(RemoteAuthorization {
        chapter_id: fx.chapter_id,
        target: ProviderTarget::Local,
        modalities: Modalities {
            text: true,
            images: true,
        },
    });
    let report = run(&mut fx, &orchestrator(&config, &[&bible]), &options);
    assert_eq!(bible.calls(), 0);
    assert_eq!(report.pending_consent, 1);
}

// ---------------------------------------------------------------------------
// Confirmación, fallos y cancelación

#[test]
fn a_rejected_remote_result_stays_uncertain_and_a_store_failure_stops_the_run() {
    let mut fx = fixture();
    let config = remote_config(serial());
    let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
    fx.confirm_stages(&config, &TRANSLATE_INPUTS);
    let rejected = TestDriver::new(StageKind::Translate, |_| {
        applied(|_| {
            Err(StoreError::NotFound {
                entity: "la región",
            })
        })
    });
    let report = run(&mut fx, &orchestrator(&config, &[&rejected]), &options);
    assert_eq!(rejected.calls(), 2, "la ejecución sigue con el otro lote");
    assert_eq!(report.uncertain, 2);
    assert_eq!(report.failed, 0);

    let mut fx = fixture();
    let failing = TestDriver::new(StageKind::Classify, |_| {
        applied(|_| {
            Err(StoreError::Io {
                kind: std::io::ErrorKind::StorageFull,
            })
        })
    });
    let result = orchestrator(&config, &[&failing]).run_blocking(
        fx.project_mut(),
        &RunOptions::default(),
        None,
    );
    assert!(matches!(
        result,
        Err(PipelineError::Store(StoreError::Io { .. }))
    ));
    assert_eq!(failing.calls(), 1);
    assert!(stage_units(fx.project()).is_empty());
}

/// La cancelación llega cuando la transacción ya está abierta.
#[test]
fn cancelling_inside_the_transaction_writes_nothing() {
    let mut fx = fixture();
    let r2 = fx.region_ids[1];
    let p2 = fx.page_ids[1];
    let before = fx.region(p2, r2);
    let options = RunOptions::default();
    let token = options.cancellation();
    let ocr = TestDriver::new(StageKind::Ocr, move |input| {
        if input.unit.scope != UnitScope::Region(r2) {
            return noop();
        }
        let token = token.clone();
        applied(move |writer| {
            writer.update_region(r2, |region| {
                let _ = region.source_text_mut().propose(Proposal::new(
                    EditorialText::new("tardío"),
                    AutomaticProvenance::Model,
                ));
                Ok(())
            })?;
            token.cancel();
            Ok(())
        })
    });
    let config = PipelineConfig::new(serial());
    let report = run(&mut fx, &orchestrator(&config, &[&ocr]), &options);
    assert!(report.cancelled);
    let scope = UnitScope::Region(r2);
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Ocr, scope.clone())),
        Some(UnitOutcome::Cancelled)
    );
    assert_eq!(fx.region(p2, r2), before);
    assert_eq!(fx.unit_status(StageKind::Ocr, scope), None);
}

/// Omisión que publica un recurso.
struct SkippedWithAsset(PageId);

impl StageOutcome for SkippedWithAsset {
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        vec![ProducedAsset {
            page_id: self.0,
            role: AssetRole::CleanArt,
            bytes: b"motivo".to_vec(),
        }]
    }

    fn is_skipped(&self) -> bool {
        true
    }

    fn apply(
        &self,
        _writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        Ok(())
    }
}

/// Volver a publicar los recursos de una omisión no cambia nada en la base. No
/// se repite, y tampoco oculta lo que otra apertura confirmó entretanto.
#[test]
fn an_omission_with_lost_outputs_is_published_again_once() {
    let mut fx = fixture();
    let keys = fx
        .region_ids
        .map(|region| unit_key(StageKind::Classify, UnitScope::Region(region)));
    let [p1, _] = fx.page_ids;
    let config = PipelineConfig::new(serial());
    let options = RunOptions::default();
    let skips = TestDriver::new(StageKind::Classify, move |_| {
        Ok(Box::new(SkippedWithAsset(p1)))
    });
    run(&mut fx, &orchestrator(&config, &[&skips]), &options);
    assert_eq!(skips.calls(), 2);
    let lose_asset = |fx: &Fixture| {
        let unit = fx.unit_state(keys[0].stage, keys[0].scope.clone()).unwrap();
        let path = asset_ref_path(&fx.root, &unit.outputs[0]);
        make_writable(&path);
        std::fs::remove_file(&path).unwrap();
    };
    // Las dos comparten el recurso.
    lose_asset(&fx);
    let report = run(&mut fx, &orchestrator(&config, &[&skips]), &options);
    assert_eq!(skips.calls(), 4);
    assert_eq!(report.skipped, 2);
    run(&mut fx, &orchestrator(&config, &[&skips]), &options);
    assert_eq!(skips.calls(), 4);

    // La segunda pasa a no tener recursos y, mientras se repite la primera,
    // otra apertura la deja obsoleta.
    replace_unit(&fx.root, &keys[1], |unit| unit.outputs.clear());
    lose_asset(&fx);
    let root = fx.root.clone();
    let [first, second] = keys.clone();
    let executed = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&executed);
    let skips = TestDriver::new(StageKind::Classify, move |input| {
        log.lock().unwrap().push(input.unit.clone());
        if input.unit == &first {
            replace_unit(&root, &second, |unit| {
                unit.state.input_key = Some(hash(9));
            });
        }
        Ok(Box::new(SkippedWithAsset(p1)))
    });
    run(&mut fx, &orchestrator(&config, &[&skips]), &options);
    assert_eq!(*executed.lock().unwrap(), keys);
}

/// Otra apertura confirma la unidad mientras aquí falla: su resultado se
/// conserva.
#[test]
fn a_failure_does_not_overwrite_what_another_opening_wrote() {
    let mut fx = fixture();
    let r1 = fx.region_ids[0];
    let key = unit_key(StageKind::Classify, UnitScope::Region(r1));
    let config = PipelineConfig::new(serial());
    let root = fx.root.clone();
    let failing = TestDriver::new(StageKind::Classify, move |input| {
        if input.unit.scope == UnitScope::Region(r1) {
            let (mut other, _) = Project::open(&root).unwrap();
            let state = input.unit.state(UnitStatus::Current, Some(input.input_key));
            other
                .commit(
                    Precondition::CheckedByCaller,
                    &command("test.other-run"),
                    |writer| writer.put_unit_state(&state, &[], UnitResult::Digest(hash(3))),
                )
                .unwrap();
        }
        Err(StageError::Rejected)
    });
    let report = run(
        &mut fx,
        &orchestrator(&config, &[&failing]),
        &RunOptions::default(),
    );
    assert_eq!(failing.calls(), 2);
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Reused));
    assert_eq!(report.failed, 1);
    let stored = fx.unit_state(key.stage, key.scope).unwrap();
    assert_eq!(stored.state.status, UnitStatus::Current);
    assert_eq!(stored.result, UnitResult::Digest(hash(3)));
}

#[test]
fn a_cancelled_remote_result_is_reported_as_uncertain() {
    let mut fx = fixture();
    let config = remote_config(serial());
    fx.confirm_stages(&config, &BIBLE_INPUTS);
    let options = RunOptions::default().with_authorization(authorization(fx.chapter_id));
    let token = options.cancellation();
    let bible = TestDriver::new(StageKind::Bible, move |_| {
        token.cancel();
        noop()
    });
    let report = run(&mut fx, &orchestrator(&config, &[&bible]), &options);
    let key = chapter_key(StageKind::Bible, fx.chapter_id);
    let unit = report.unit(&key).unwrap();
    assert_eq!(unit.outcome, UnitOutcome::Cancelled);
    assert!(unit.uncertain);
    assert_eq!(report.uncertain, 1);
    assert_eq!(
        fx.unit_status(key.stage, key.scope),
        Some(UnitStatus::Uncertain)
    );
}

struct Declared {
    result: UnitResult,
    skipped: bool,
}

impl StageOutcome for Declared {
    fn result(&self) -> UnitResult {
        self.result
    }

    fn is_skipped(&self) -> bool {
        self.skipped
    }

    fn apply(
        &self,
        _writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        Ok(())
    }
}

#[test]
fn declared_results_and_omissions_reach_their_consumers() {
    let mut fx = fixture();
    let [r1, r2] = fx.region_ids;
    let page = fx.page_ids[0];
    let suggested = UnitResult::Digest(hash(33));
    let effective = TestDriver::new(StageKind::EffectiveClassification, move |input| {
        let skipped = input.unit.scope == UnitScope::Region(r2);
        Ok(Box::new(Declared {
            result: if skipped { UnitResult::None } else { suggested },
            skipped,
        }))
    });
    let clean = clean_art_driver();
    let received = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&received);
    let typeset = TestDriver::new(StageKind::Typeset, move |input| {
        if input.unit.scope == UnitScope::Page(page) {
            sink.lock().unwrap().extend_from_slice(input.dependencies);
        }
        noop()
    });
    let config = PipelineConfig::new(serial());
    let all = orchestrator(&config, &[&effective, &clean, &typeset]);
    let report = run(&mut fx, &all, &RunOptions::default());
    assert_eq!(report.skipped, 1);
    assert_eq!(
        fx.unit_status(StageKind::EffectiveClassification, UnitScope::Region(r2)),
        Some(UnitStatus::Skipped)
    );
    // La resolución de notas no está vigente: no se entrega.
    let clean = fx
        .unit_state(StageKind::Clean, UnitScope::Page(page))
        .unwrap();
    let received = received.lock().unwrap();
    assert_eq!(received.len(), 2);
    assert_eq!(
        received[0].key,
        unit_key(StageKind::Clean, UnitScope::Page(page))
    );
    assert_eq!(received[0].outputs, clean.outputs);
    assert_eq!(
        received[1].key,
        unit_key(StageKind::EffectiveClassification, UnitScope::Region(r1))
    );
    assert_eq!(received[1].result, suggested);
}

#[test]
fn progress_counts_the_unit_that_finishes() {
    let mut fx = fixture();
    let classify = TestDriver::new(StageKind::Classify, |_| noop());
    let events = EventLog::default();
    let config = PipelineConfig::new(serial());
    orchestrator(&config, &[&classify])
        .run_blocking(fx.project_mut(), &RunOptions::default(), Some(&events))
        .unwrap();
    let counts: Vec<_> = events
        .events()
        .iter()
        .map(|event| (event.sequence, event.state, event.completed, event.total))
        .collect();
    assert_eq!(
        counts,
        [
            (1, UnitProgress::Planned, 0, 2),
            (2, UnitProgress::Planned, 0, 2),
            (3, UnitProgress::Started, 0, 2),
            (4, UnitProgress::Confirmed, 1, 2),
            (5, UnitProgress::Started, 1, 2),
            (6, UnitProgress::Confirmed, 2, 2),
        ]
    );
}

// ---------------------------------------------------------------------------
// Entrada asíncrona

#[tokio::test(flavor = "current_thread")]
async fn dropping_the_future_cancels_the_run() {
    let mut fx = fixture();
    let started = Gate::new();
    let release = Gate::new();
    let handler_started = Arc::clone(&started);
    let handler_release = Arc::clone(&release);
    let classify = TestDriver::new(StageKind::Classify, move |_| {
        handler_started.release();
        assert!(handler_release.wait(WAIT));
        noop()
    });
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    let options = RunOptions::default();
    let token = options.cancellation();
    let project = fx.take_project();
    let orchestrator = orchestrator(&PipelineConfig::new(serial()), &[&classify]);
    // El motor suelta el destino de progreso al terminar.
    let finished = Mutex::new(Some(done_tx));
    let sink: Arc<dyn ProgressSink> = Arc::new(CallbackProgress(move |_| {
        assert!(finished.lock().unwrap().is_some());
    }));
    let future = orchestrator.run_async(project, options, Some(sink));
    let waiting = tokio::task::spawn_blocking(move || started.wait(WAIT));
    tokio::select! {
        biased;
        _ = future => panic!("la etapa sigue en marcha"),
        started = waiting => assert!(started.unwrap()),
    }
    assert!(token.is_cancelled());
    release.release();
    assert!(done_rx.await.is_err(), "el motor termina en segundo plano");
    assert_eq!(classify.calls(), 1);
    fx.reopen();
    assert!(stage_units(fx.project()).is_empty());
}

#[tokio::test]
async fn the_async_entry_returns_the_project_with_the_error() {
    let mut fx = fixture();
    let config = PipelineConfig::new(serial());
    let project = fx.take_project();
    let invalid = RunOptions {
        local_only: true,
        ..RunOptions::default().with_authorization(authorization(fx.chapter_id))
    };
    let (project, result) = orchestrator(&config, &[])
        .run_async(project, invalid, None)
        .await
        .unwrap();
    assert!(matches!(result, Err(PipelineError::InvalidOptions(_))));

    // Un pánico en `apply` tampoco pierde el proyecto.
    let classify = TestDriver::new(StageKind::Classify, |_| {
        applied(|_| panic!("pánico de prueba"))
    });
    let options = RunOptions::default();
    let token = options.cancellation();
    let (project, result) = orchestrator(&config, &[&classify])
        .run_async(project, options, None)
        .await
        .unwrap();
    assert!(matches!(result, Err(PipelineError::BackgroundTask)));
    assert!(!token.is_cancelled(), "terminar no cancela el token");
    assert!(stage_units(&project).is_empty());
}

// ---------------------------------------------------------------------------
// Interrupción real

const CHILD_ROOT: &str = "MUSUBI_TEST_CHILD_ROOT";
const CHILD_STAGE: &str = "MUSUBI_TEST_CHILD_STAGE";

/// Etapa en la que muere el proceso hijo, durante su segunda unidad.
const CHILD_STAGES: [StageKind; 2] = [StageKind::Clean, StageKind::Translate];

/// Cuerpo del proceso hijo de la prueba siguiente. Sin sus variables de
/// entorno no hace nada.
#[test]
#[ignore = "proceso hijo de la prueba de interrupción; lo lanza el padre"]
fn child_process_that_dies_inside_a_stage() {
    let (Ok(root), Ok(stage)) = (std::env::var(CHILD_ROOT), std::env::var(CHILD_STAGE)) else {
        return;
    };
    let stage = CHILD_STAGES[stage.parse::<usize>().unwrap()];
    let config = remote_config(serial());
    let (mut project, _) = Project::open(&root).unwrap();
    let chapter = project.chapter().unwrap().id;
    let mut orchestrator = chain(&config, &ChainLog::default());
    let calls = AtomicUsize::new(0);
    orchestrator.register_shared(TestDriver::new(stage, move |_| {
        if calls.fetch_add(1, Ordering::SeqCst) == 1 {
            std::process::abort();
        }
        noop()
    }));
    let options = RunOptions::default().with_authorization(authorization(chapter));
    let _ = orchestrator.run_blocking(&mut project, &options, None);
    unreachable!("el proceso termina antes");
}

#[test]
fn a_killed_process_resumes_without_repeating_confirmed_or_paid_work() {
    for (index, stage) in CHILD_STAGES.into_iter().enumerate() {
        let ChainProject {
            directory,
            root,
            series_path,
            project,
            chapter,
            pages,
            log,
            ..
        } = ChainProject::imported();
        drop(project);
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "child_process_that_dies_inside_a_stage",
                "--ignored",
            ])
            .env(CHILD_ROOT, &root)
            .env(CHILD_STAGE, index.to_string())
            .output()
            .unwrap();
        assert!(!output.status.success());

        let (project, problems) = Project::open(&root).unwrap();
        assert!(problems.problems.is_empty());
        let mut chain = ChainProject {
            directory,
            root,
            series_path,
            project,
            chapter,
            pages,
            config: remote_config(serial()),
            log,
        };
        let keys = pages.map(|page| match stage {
            StageKind::Translate => batch_key(page),
            _ => unit_key(stage, UnitScope::Page(page)),
        });
        assert_eq!(chain.status(&keys[0]), Some(UnitStatus::Current));
        let confirmed: Vec<UnitKey> = chain
            .project
            .unit_states()
            .unwrap()
            .into_iter()
            .filter(|unit| unit.state.status == UnitStatus::Current)
            .map(|unit| UnitKey::new(unit.state.stage, unit.state.scope))
            .collect();
        let remote = stage.is_remote();
        assert_eq!(
            chain.status(&keys[1]),
            remote.then_some(UnitStatus::Uncertain)
        );

        let report = chain.run(&chain.authorized());
        let executed = chain.log.take();
        for key in &confirmed {
            assert!(!executed.contains(key), "se repitió {key:?}");
        }
        assert_eq!(executed.contains(&keys[1]), !remote);
        assert_eq!(report.uncertain, usize::from(remote));
        if remote {
            chain.run(&chain.authorized().relaunch(keys[1].clone()));
            assert!(chain.log.take().contains(&keys[1]));
        }
        assert!(
            chain
                .plan()
                .iter()
                .filter(|entry| entry.unit.key.stage != StageKind::Export)
                .all(|entry| entry.state == PlanState::Current)
        );
    }
}
