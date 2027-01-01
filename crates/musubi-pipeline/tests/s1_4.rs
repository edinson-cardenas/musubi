//! Pruebas de integración de S1.4: orquestación, caché, reanudación,
//! cancelación, edición concurrente, intento remoto incierto, tabla de
//! invalidación, concurrencia y entrada asíncrona.
//!
//! Cada prueba crea un proyecto real en un directorio temporal con dos
//! páginas, una región por página y un parche de limpieza, sin red ni
//! servicios externos. La tabla de §5.1 está en `tests/invalidation.rs`.

mod support;

use std::error::Error as StdError;

use support::*;

// ---------------------------------------------------------------------------
// 1. Interrupción controlada y reanudación tras reabrir

#[test]
fn interrupted_run_reuses_confirmed_unit_after_reopen() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());

    let first_driver = TestDriver::new(
        StageKind::Clean,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            let page_id = match &input.unit.scope {
                UnitScope::Page(page_id) => *page_id,
                _ => panic!("Clean debe planificarse por página"),
            };
            if page_id == p1 {
                Ok(Box::new(CleanArtOutcome {
                    page_id,
                    bytes: format!("clean-{page_id}").into_bytes(),
                }))
            } else {
                Err(StageError::Interrupted)
            }
        },
    );
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(first_driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert!(report.interrupted);
    assert_eq!(report.executed, 1);
    assert_eq!(first_driver.calls(), 2);
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Interrupted)
    );

    let outputs_1 = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p1))
        .expect("la primera unidad quedó confirmada")
        .outputs;
    assert_eq!(outputs_1.len(), 1);
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p2)),
        None,
        "la unidad interrumpida no se confirma"
    );
    assert!(
        fx.project()
            .assets()
            .verify(AssetKey::from(outputs_1[0]), None)
            .is_ok()
    );

    // Corte controlado: cerrar y reabrir el proyecto.
    fx.close();
    let reopened = fx.reopen();
    assert!(reopened.problems.is_empty());
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );

    let second_driver = clean_art_driver();
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(second_driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        second_driver.calls(),
        1,
        "solo se recalcula la unidad interrumpida"
    );
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Reused)
    );
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Executed)
    );
    let outputs_1_after = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p1))
        .unwrap()
        .outputs;
    assert_eq!(outputs_1_after, outputs_1);
    assert_eq!(
        fx.project().read_asset(&outputs_1_after[0]).unwrap(),
        format!("clean-{p1}").into_bytes()
    );
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p2)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 2. Cancelación

#[test]
fn cancel_between_units_keeps_confirmed_and_stops_admission() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = clean_art_driver();
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());

    let token = CancellationToken::new();
    let cancel_from_progress = token.clone();
    let events = Arc::new(Mutex::new(Vec::<ProgressEvent>::new()));
    let events_sink = Arc::clone(&events);
    let callback = CallbackProgress(move |event: ProgressEvent| {
        events_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event.clone());
        if event.state == UnitProgress::Confirmed && event.unit.scope == UnitScope::Page(p1) {
            cancel_from_progress.cancel();
        }
    });
    let options = RunOptions {
        cancel: token,
        ..RunOptions::default()
    };
    let sink: &dyn ProgressSink = &callback;
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, Some(sink))
        .unwrap();
    assert!(report.cancelled);
    assert_eq!(report.executed, 1);
    assert_eq!(driver.calls(), 1, "no se admite la unidad siguiente");
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );
    assert_eq!(fx.unit_status(StageKind::Clean, UnitScope::Page(p2)), None);
    let recorded = events.lock().unwrap();
    assert!(
        recorded
            .iter()
            .any(|event| event.state == UnitProgress::Confirmed
                && event.unit.scope == UnitScope::Page(p1))
    );
    assert!(
        !recorded
            .iter()
            .any(|event| event.state == UnitProgress::Confirmed
                && event.unit.scope == UnitScope::Page(p2))
    );
    for event in recorded.iter() {
        let debug = format!("{event:?}");
        assert!(!debug.contains("traducción"));
        assert!(!debug.contains("humano"));
        assert!(!debug.contains("texto"));
    }
}

#[test]
fn cancel_during_unit_discards_late_result() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let started = Gate::new();
    let release = Gate::new();
    let handler_started = Arc::clone(&started);
    let handler_release = Arc::clone(&release);
    let driver = TestDriver::new(
        StageKind::Clean,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            let page_id = match &input.unit.scope {
                UnitScope::Page(page_id) => *page_id,
                _ => panic!("Clean debe planificarse por página"),
            };
            if page_id == p1 {
                handler_started.release();
                assert!(
                    handler_release.wait(Duration::from_secs(5)),
                    "la prueba debe liberar la compuerta de la etapa"
                );
            }
            Ok(Box::new(CleanArtOutcome {
                page_id,
                bytes: format!("clean-{page_id}").into_bytes(),
            }))
        },
    );

    let events = Arc::new(Mutex::new(Vec::<ProgressEvent>::new()));
    let event_sink = Arc::clone(&events);
    let callback = CallbackProgress(move |event: ProgressEvent| {
        event_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event);
    });

    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());
    let token = CancellationToken::new();
    let options = RunOptions {
        cancel: token.clone(),
        ..RunOptions::default()
    };
    let project = fx.take_project();
    let run_thread = std::thread::spawn(move || {
        let mut project = project;
        let report = orchestrator
            .run_blocking(&mut project, &options, Some(&callback))
            .unwrap();
        (project, report, driver)
    });
    assert!(
        started.wait(Duration::from_secs(5)),
        "la unidad debe comenzar antes de cancelar"
    );
    token.cancel();
    release.release();
    let (project, report, driver) = run_thread.join().unwrap();
    assert!(report.cancelled);
    assert_eq!(driver.calls(), 1);
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Cancelled)
    );
    let units = project.unit_states().unwrap();
    assert!(
        units
            .iter()
            .all(|unit| unit.state.stage != StageKind::Clean),
        "el resultado tardío no se confirma ni cambia su estado"
    );
    let recorded = events.lock().unwrap();
    assert!(
        recorded.iter().any(|event| {
            event.unit.scope == UnitScope::Page(p1) && event.state == UnitProgress::Cancelled
        }),
        "la cancelación debe emitir UnitProgress::Cancelled"
    );
}

// ---------------------------------------------------------------------------
// 3. Edición posterior al inicio de la etapa

#[test]
fn an_input_edited_after_the_start_discards_the_late_result() {
    let mut fx = fixture();
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let root = fx.root.clone();
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let key = unit_key(StageKind::Ocr, UnitScope::Region(r2));
    let edited_box = RegionGeometry::from_bbox(rect(140.0, 140.0, 220.0, 140.0));
    let handler_box = edited_box.clone();
    let attempts = AtomicUsize::new(0);
    let driver = TestDriver::new(StageKind::Ocr, move |input| {
        if input.unit.scope != UnitScope::Region(r2) {
            return noop();
        }
        let text = if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            edit_from_another_opening(&root, |writer| {
                writer.update_region(r2, |region| {
                    region
                        .geometry_mut()
                        .set_by_human(handler_box.clone(), None);
                    Ok(())
                })
            });
            "propuesta atrasada"
        } else {
            // El resultado atrasado no dejó ni estado ni propuesta.
            let (other, _) = Project::open(&root).unwrap();
            let states = other.unit_states().unwrap();
            assert!(
                states
                    .iter()
                    .all(|unit| unit.state.scope != UnitScope::Region(r2))
            );
            let region = &input.chapter.pages[1].regions[0];
            assert_eq!(region.geometry().value(), &handler_box);
            assert_eq!(
                region.source_text().value().unwrap().as_str(),
                "texto fuente 2"
            );
            "propuesta vigente"
        };
        Ok(Box::new(ProposeSourceTextOutcome {
            region_id: r2,
            text: text.to_owned(),
            provenance: AutomaticProvenance::Model,
        }))
    });
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());
    let events = EventLog::default();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), Some(&events))
        .unwrap();
    assert_eq!(
        events.of(&key),
        [
            UnitProgress::Planned,
            UnitProgress::Started,
            UnitProgress::Discarded,
            UnitProgress::Started,
            UnitProgress::Confirmed,
        ]
    );
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Executed));
    assert_eq!(report.discarded, 0);
    assert_eq!(driver.calls(), 3);

    let region = fx.region(p2, r2);
    assert_eq!(region.geometry().value(), &edited_box);
    assert!(region.geometry().is_protected());
    assert_eq!(
        region.source_text().value().unwrap().as_str(),
        "propuesta vigente"
    );
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, key.stage, key.scope).state,
        PlanState::Current
    );
}

/// Traducir a mano no cambia lo que lee el OCR: el resultado se confirma sobre
/// la edición sin repetir la lectura y sin pisarla.
#[test]
fn an_edit_outside_the_inputs_keeps_the_result_and_the_human_text() {
    let mut fx = fixture();
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let root = fx.root.clone();
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = TestDriver::new(StageKind::Ocr, move |input| {
        if input.unit.scope != UnitScope::Region(r2) {
            return noop();
        }
        edit_from_another_opening(&root, |writer| {
            writer.update_region(r2, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("edición humana concurrente"), None);
                Ok(())
            })
        });
        Ok(Box::new(ProposeSourceTextOutcome {
            region_id: r2,
            text: "propuesta de la máquina".to_owned(),
            provenance: AutomaticProvenance::Model,
        }))
    });
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.executed, 2);
    assert_eq!(report.discarded, 0);
    assert_eq!(driver.calls(), 2);

    let region = fx.region(p2, r2);
    assert_eq!(
        region.source_text().value().unwrap().as_str(),
        "propuesta de la máquina"
    );
    assert_eq!(
        region.translation().value().unwrap().as_str(),
        "edición humana concurrente"
    );
    assert!(region.translation().is_human_decision());
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Ocr, UnitScope::Region(r2)).state,
        PlanState::Current
    );
}

// ---------------------------------------------------------------------------
// 4. Reanudación:Current, Skipped, MissingOutputs, Stale, Failed, Pending

#[test]
fn resume_reuses_current_and_recomputes_missing_or_stale_outputs() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = clean_art_driver();
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());

    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Clean, UnitScope::Page(p1)).state,
        PlanState::Pending
    );

    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.executed, 2);
    assert_eq!(driver.calls(), 2);
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p2)),
        Some(UnitStatus::Current)
    );

    // Segunda ejecución: todo vigente y con salidas presentes.
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.reused, 2);
    assert_eq!(driver.calls(), 2);

    // Omisión intencional vigente: se reutiliza sin ejecutar.
    let plan = plan_project(fx.project(), &config).unwrap();
    let p1_key = fingerprint_of(&plan, StageKind::Clean, UnitScope::Page(p1));
    let p1_outputs = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p1))
        .unwrap()
        .outputs;
    fx.set_unit_state(
        UnitState {
            stage: StageKind::Clean,
            scope: UnitScope::Page(p1),
            status: UnitStatus::Skipped,
            input_key: Some(p1_key),
        },
        &p1_outputs,
    );
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Skipped)
    );
    assert_eq!(report.skipped, 1);
    assert_eq!(report.reused, 1);
    assert_eq!(driver.calls(), 2);

    // Salida perdida: se recalcula la unidad afectada.
    let p2_outputs = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p2))
        .unwrap()
        .outputs;
    let output_path = asset_ref_path(&fx.root, &p2_outputs[0]);
    make_writable(&output_path);
    std::fs::remove_file(&output_path).unwrap();
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Clean, UnitScope::Page(p2)).state,
        PlanState::MissingOutputs
    );
    let before = driver.calls();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Skipped)
    );
    assert_eq!(driver.calls(), before + 1);
    let restored = fx
        .unit_state(StageKind::Clean, UnitScope::Page(p2))
        .unwrap()
        .outputs;
    assert!(
        fx.project()
            .assets()
            .verify(AssetKey::from(restored[0]), None)
            .is_ok()
    );

    // Salida dañada con el mismo tamaño: la verificación de huella la detecta.
    let corrupt_path = asset_ref_path(&fx.root, &restored[0]);
    make_writable(&corrupt_path);
    let length = std::fs::metadata(&corrupt_path).unwrap().len() as usize;
    std::fs::write(&corrupt_path, vec![b'x'; length]).unwrap();
    let before = driver.calls();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(driver.calls(), before + 1);

    // Huella distinta: cambiar la máscara de globo de la página 2 mantiene
    // intacta la unidad omitida de la página 1.
    fx.replace_region_mask(r2, p2, AssetRole::BubbleMask, b"bubble-mask-2-v2");
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Clean, UnitScope::Page(p2)).state,
        PlanState::Stale
    );
    assert_eq!(
        plan_entry(&plan, StageKind::Clean, UnitScope::Page(p1)).state,
        PlanState::Skipped
    );
    let before = driver.calls();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p2))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(driver.calls(), before + 1);

    // Fallida: se reintenta automáticamente.
    let plan = plan_project(fx.project(), &config).unwrap();
    let p1_key = fingerprint_of(&plan, StageKind::Clean, UnitScope::Page(p1));
    fx.set_unit_state(
        UnitState {
            stage: StageKind::Clean,
            scope: UnitScope::Page(p1),
            status: UnitStatus::Failed,
            input_key: Some(p1_key),
        },
        &[],
    );
    assert_eq!(
        plan_entry(
            &plan_project(fx.project(), &config).unwrap(),
            StageKind::Clean,
            UnitScope::Page(p1)
        )
        .state,
        PlanState::Failed
    );
    let before = driver.calls();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(p1))),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(driver.calls(), before + 1);
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 5. Intento remoto incierto

#[test]
fn uncertain_remote_attempt_is_not_retried_without_explicit_relaunch() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let root = fx.root.clone();
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let attempts = Arc::new(AtomicUsize::new(0));
    let uncertain_before_send = Arc::new(AtomicBool::new(false));
    let driver_attempts = Arc::clone(&attempts);
    let driver_observed = Arc::clone(&uncertain_before_send);
    let expected_key = unit_key(StageKind::Bible, UnitScope::Chapter(chapter));
    let expected_driver_key = expected_key.clone();
    let driver = TestDriver::new(StageKind::Bible, move |input| {
        assert_eq!(input.unit, &expected_driver_key);
        assert!(
            input.authorization.is_some(),
            "una etapa remota autorizada recibe la autorización"
        );
        let (other, _) = Project::open(&root).unwrap();
        let persisted = other
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| {
                unit.state.stage == StageKind::Bible
                    && unit.state.scope == UnitScope::Chapter(chapter)
            })
            .map(|unit| unit.state.status);
        if persisted == Some(UnitStatus::Uncertain) {
            driver_observed.store(true, Ordering::SeqCst);
        }
        assert_eq!(
            persisted,
            Some(UnitStatus::Uncertain),
            "el intento incierto debe persistirse antes de enviar"
        );
        let attempt = driver_attempts.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            Err(StageError::Adapter(AdapterFailure::Unavailable))
        } else {
            noop()
        }
    });
    fx.confirm_stages(&config, &BIBLE_INPUTS);
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());

    // Sin destino/autorización, la unidad remota queda pendiente y no se
    // llama ni se registra el intento.
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::PendingConsent)
    );
    assert_eq!(report.pending_consent, 1);
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        None
    );

    // Con consentimiento: se registra el intento incierto antes de invocar el envío.
    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::Uncertain)
    );
    assert_eq!(report.uncertain, 1);
    assert_eq!(driver.calls(), 1);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert!(uncertain_before_send.load(Ordering::SeqCst));
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Uncertain)
    );
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Bible, UnitScope::Chapter(chapter)).state,
        PlanState::Uncertain
    );

    // Reabrir el proyecto conserva el intento incierto.
    fx.close();
    let reopened = fx.reopen();
    assert!(reopened.problems.is_empty());
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Uncertain)
    );
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::Uncertain)
    );
    assert_eq!(driver.calls(), 1);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);

    // Relanzamiento explícito por clave: sí se llama y se confirma.
    let relaunch = options.clone().relaunch(expected_key.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &relaunch, None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(report.executed, 1);
    assert_eq!(driver.calls(), 2);
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Current)
    );

    // Relanzamiento explícito global de inciertas.
    let plan = plan_project(fx.project(), &config).unwrap();
    let bible_key = fingerprint_of(&plan, StageKind::Bible, UnitScope::Chapter(chapter));
    fx.set_unit_state(
        UnitState {
            stage: StageKind::Bible,
            scope: UnitScope::Chapter(chapter),
            status: UnitStatus::Uncertain,
            input_key: Some(bible_key),
        },
        &[],
    );
    let relaunch_uncertain = RunOptions::default()
        .with_authorization(authorization(chapter))
        .relaunch_uncertain();
    let report = orchestrator
        .run_blocking(fx.project_mut(), &relaunch_uncertain, None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::Executed)
    );
    assert_eq!(driver.calls(), 3);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Current)
    );

    // Una edición posterior invalida la unidad remota sin llamar al doble.
    let r1 = fx.region_ids[0];
    fx.edit_region(r1, |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("texto editado"), None);
    });
    let plan = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan, StageKind::Bible, UnitScope::Chapter(chapter)).state,
        PlanState::Stale
    );
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::local_only(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::DeferredRemote)
    );
    assert_eq!(report.deferred_remote, 1);
    assert_eq!(
        driver.calls(),
        3,
        "la invalidación no inicia llamadas remotas"
    );
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Stale)
    );

    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(
        report.outcome_for(&expected_key),
        Some(UnitOutcome::PendingConsent)
    );
    assert_eq!(driver.calls(), 3);
}

// ---------------------------------------------------------------------------
// 6. Invalidación de unidades remotas

#[test]
fn edit_marks_remote_units_stale_without_calling_drivers() {
    let mut fx = fixture();
    let ch = fx.chapter_id;
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    fx.confirm_stages(&config, &TRANSLATE_INPUTS);
    fx.confirm_stages(&config, &[StageKind::Translate]);
    let remote_units = [
        (StageKind::Bible, UnitScope::Chapter(ch)),
        (StageKind::Translate, UnitScope::Batch(vec![fx.page_ids[0]])),
        (StageKind::Translate, UnitScope::Batch(vec![fx.page_ids[1]])),
    ];
    let plan_current = plan_project(fx.project(), &config).unwrap();
    for (stage, scope) in &remote_units {
        assert_eq!(
            plan_entry(&plan_current, *stage, scope.clone()).state,
            PlanState::Current
        );
    }

    // Una edición de texto fuente cambia el prefijo y marca obsoletas las
    // unidades remotas sin ejecutarlas.
    let r1 = fx.region_ids[0];
    fx.edit_region(r1, |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("nuevo guion"), None);
    });
    let plan_after = plan_project(fx.project(), &config).unwrap();
    assert_eq!(
        plan_entry(&plan_after, StageKind::Bible, UnitScope::Chapter(ch)).state,
        PlanState::Stale
    );

    let bible_driver = TestDriver::new(StageKind::Bible, |_input| noop());
    let translate_driver = TestDriver::new(StageKind::Translate, |_input| noop());
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(bible_driver.clone());
    orchestrator.register_shared(translate_driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::local_only(), None)
        .unwrap();
    assert_eq!(bible_driver.calls(), 0);
    assert_eq!(translate_driver.calls(), 0);
    assert_eq!(report.deferred_remote, 3);
    for (stage, scope) in &remote_units {
        assert_eq!(
            fx.unit_status(*stage, scope.clone()),
            Some(UnitStatus::Stale)
        );
        assert_eq!(
            report.outcome_for(&unit_key(*stage, scope.clone())),
            Some(UnitOutcome::DeferredRemote)
        );
    }

    // Sin `local_only` pero sin consentimiento: tampoco se llama.
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(bible_driver.calls(), 0);
    assert_eq!(translate_driver.calls(), 0);
    assert_eq!(report.pending_consent, 3);
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Bible, UnitScope::Chapter(ch))),
        Some(UnitOutcome::PendingConsent)
    );
}

// ---------------------------------------------------------------------------
// 7. Concurrencia y entrada asíncrona

#[test]
fn concurrency_limits_bound_pages_in_flight_and_cpu_tasks() {
    // Límites (1,2) y (2,1): las dos unidades no deben solaparse.
    for (pages_limit, cpu_limit) in [(1usize, 2usize), (2, 1)] {
        let mut fx = fixture();
        let active = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(AtomicUsize::new(0));
        let started = Gate::new();
        let release = Gate::new();
        let second = Gate::new();
        let handler_active = Arc::clone(&active);
        let handler_max = Arc::clone(&max_seen);
        let handler_entered = Arc::clone(&entered);
        let handler_started = Arc::clone(&started);
        let handler_release = Arc::clone(&release);
        let handler_second = Arc::clone(&second);
        let driver = TestDriver::new(
            StageKind::Classify,
            move |input| -> Result<Box<dyn StageOutcome>, StageError> {
                match &input.unit.scope {
                    UnitScope::Region(_) => {}
                    _ => panic!("Classify debe planificarse por región"),
                }
                let call = handler_entered.fetch_add(1, Ordering::SeqCst);
                let now = handler_active.fetch_add(1, Ordering::SeqCst) + 1;
                handler_max.fetch_max(now, Ordering::SeqCst);
                if call == 0 {
                    handler_started.release();
                    assert!(
                        handler_release.wait(Duration::from_secs(5)),
                        "la prueba debe liberar la compuerta"
                    );
                } else {
                    handler_second.release();
                }
                handler_active.fetch_sub(1, Ordering::SeqCst);
                Ok(Box::new(NoopOutcome))
            },
        );
        let mut orchestrator = Orchestrator::new(PipelineConfig::new(
            ConcurrencyLimits::new(pages_limit, cpu_limit).unwrap(),
        ));
        orchestrator.register_shared(driver.clone());
        let project = fx.take_project();
        let run_thread = std::thread::spawn(move || {
            let mut project = project;
            let report = orchestrator
                .run_blocking(&mut project, &RunOptions::default(), None)
                .unwrap();
            (project, report, driver)
        });
        assert!(
            started.wait(Duration::from_secs(5)),
            "la primera unidad debe comenzar"
        );
        let overlapped = second.wait(Duration::from_millis(150));
        release.release();
        let (project, report, driver) = run_thread.join().unwrap();
        assert!(
            !overlapped,
            "los límites ({pages_limit},{cpu_limit}) no deben admitir dos unidades en paralelo"
        );
        assert_eq!(driver.calls(), 2);
        assert_eq!(report.executed, 2);
        assert_eq!(max_seen.load(Ordering::SeqCst), 1);
        drop(project);
    }

    // Con ambos límites en 2, las dos páginas avanzan en paralelo de forma
    // determinista: ambas deben encontrarse en el punto de rendezvous.
    let mut fx = fixture();
    let active = Arc::new(AtomicUsize::new(0));
    let max_seen = Arc::new(AtomicUsize::new(0));
    let rendezvous = Rendezvous::new(2);
    let handler_active = Arc::clone(&active);
    let handler_max = Arc::clone(&max_seen);
    let driver = TestDriver::new(
        StageKind::Classify,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            match &input.unit.scope {
                UnitScope::Region(_) => {}
                _ => panic!("Classify debe planificarse por región"),
            }
            let now = handler_active.fetch_add(1, Ordering::SeqCst) + 1;
            handler_max.fetch_max(now, Ordering::SeqCst);
            assert!(
                rendezvous.arrive(Duration::from_secs(5)),
                "ambas unidades deben ejecutarse en paralelo"
            );
            handler_active.fetch_sub(1, Ordering::SeqCst);
            Ok(Box::new(NoopOutcome))
        },
    );
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap()));
    orchestrator.register_shared(driver);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.failed, 0);
    assert_eq!(report.executed, 2);
    assert_eq!(max_seen.load(Ordering::SeqCst), 2);
}

#[test]
fn serializes_units_sharing_page_and_bounds_real_pages() {
    // (2,2): dos páginas en paralelo, pero las dos unidades de p1 se
    // serializan. Las dos primeras unidades (p1 y p2) se encuentran en un
    // rendezvous determinista.
    {
        let mut fx = fixture();
        let p1 = fx.page_ids[0];
        let p2 = fx.page_ids[1];
        let panel = fx.panel_ids[0];
        let region_1 = fx.region_ids[0];
        let region_2 = fx.region_ids[1];
        let extra = fx.add_region_to_page(p1, panel);
        assert_ne!(extra, region_1);

        let calls = Arc::new(AtomicUsize::new(0));
        let active_tasks = Arc::new(AtomicUsize::new(0));
        let max_tasks = Arc::new(AtomicUsize::new(0));
        let active_pages = Arc::new(Mutex::new(BTreeSet::<PageId>::new()));
        let max_pages = Arc::new(AtomicUsize::new(0));
        let rendezvous = Rendezvous::new(2);
        let handler_calls = Arc::clone(&calls);
        let handler_tasks = Arc::clone(&active_tasks);
        let handler_max_tasks = Arc::clone(&max_tasks);
        let handler_pages = Arc::clone(&active_pages);
        let handler_max_pages = Arc::clone(&max_pages);
        let driver = TestDriver::new(
            StageKind::Classify,
            move |input| -> Result<Box<dyn StageOutcome>, StageError> {
                let region_id = match &input.unit.scope {
                    UnitScope::Region(region_id) => *region_id,
                    _ => panic!("Classify debe planificarse por región"),
                };
                let page_id = input
                    .chapter
                    .pages
                    .iter()
                    .find(|page| page.regions.iter().any(|region| region.id() == region_id))
                    .map(|page| page.page.id())
                    .expect("la región debe estar en el capítulo");
                let call = handler_calls.fetch_add(1, Ordering::SeqCst);
                let now = handler_tasks.fetch_add(1, Ordering::SeqCst) + 1;
                handler_max_tasks.fetch_max(now, Ordering::SeqCst);
                {
                    let mut pages = handler_pages
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    assert!(
                        pages.insert(page_id),
                        "la misma página no debe estar dos veces en vuelo"
                    );
                    handler_max_pages.fetch_max(pages.len(), Ordering::SeqCst);
                }
                if call < 2 {
                    assert!(
                        rendezvous.arrive(Duration::from_secs(5)),
                        "las dos primeras unidades deben coincidir en el rendezvous"
                    );
                }
                {
                    let mut pages = handler_pages
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    pages.remove(&page_id);
                }
                handler_tasks.fetch_sub(1, Ordering::SeqCst);
                Ok(Box::new(ProposeKindOutcome {
                    region_id,
                    kind: RegionKind::NarrationBox,
                }))
            },
        );
        let mut orchestrator =
            Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap()));
        orchestrator.register_shared(driver);
        let report = orchestrator
            .run_blocking(fx.project_mut(), &RunOptions::default(), None)
            .unwrap();
        assert_eq!(report.executed, 3);
        assert_eq!(report.discarded, 0);
        assert_eq!(report.failed, 0);
        assert_eq!(max_tasks.load(Ordering::SeqCst), 2);
        assert_eq!(max_pages.load(Ordering::SeqCst), 2);
        for (page_id, region_id) in [(p1, region_1), (p1, extra), (p2, region_2)] {
            assert_eq!(
                fx.unit_status(StageKind::Classify, UnitScope::Region(region_id)),
                Some(UnitStatus::Current),
                "todas las unidades deben confirmarse con la instantánea refrescada"
            );
            assert_eq!(
                fx.region(page_id, region_id).kind().value(),
                &RegionKind::NarrationBox
            );
        }
    }

    // (1,2): una sola página en vuelo aunque haya dos tareas CPU. La primera
    // unidad se bloquea en una compuerta y se comprueba que no entra otra.
    {
        let mut fx = fixture();
        let p1 = fx.page_ids[0];
        let p2 = fx.page_ids[1];
        let panel = fx.panel_ids[0];
        let region_1 = fx.region_ids[0];
        let region_2 = fx.region_ids[1];
        let extra = fx.add_region_to_page(p1, panel);
        assert_ne!(extra, region_1);

        let entered = Arc::new(AtomicUsize::new(0));
        let started = Gate::new();
        let release = Gate::new();
        let second = Gate::new();
        let active_tasks = Arc::new(AtomicUsize::new(0));
        let max_tasks = Arc::new(AtomicUsize::new(0));
        let active_pages = Arc::new(Mutex::new(BTreeSet::<PageId>::new()));
        let max_pages = Arc::new(AtomicUsize::new(0));
        let handler_entered = Arc::clone(&entered);
        let handler_started = Arc::clone(&started);
        let handler_release = Arc::clone(&release);
        let handler_second = Arc::clone(&second);
        let handler_tasks = Arc::clone(&active_tasks);
        let handler_max_tasks = Arc::clone(&max_tasks);
        let handler_pages = Arc::clone(&active_pages);
        let handler_max_pages = Arc::clone(&max_pages);
        let driver = TestDriver::new(
            StageKind::Classify,
            move |input| -> Result<Box<dyn StageOutcome>, StageError> {
                let region_id = match &input.unit.scope {
                    UnitScope::Region(region_id) => *region_id,
                    _ => panic!("Classify debe planificarse por región"),
                };
                let page_id = input
                    .chapter
                    .pages
                    .iter()
                    .find(|page| page.regions.iter().any(|region| region.id() == region_id))
                    .map(|page| page.page.id())
                    .expect("la región debe estar en el capítulo");
                let call = handler_entered.fetch_add(1, Ordering::SeqCst);
                let now = handler_tasks.fetch_add(1, Ordering::SeqCst) + 1;
                handler_max_tasks.fetch_max(now, Ordering::SeqCst);
                {
                    let mut pages = handler_pages
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    assert!(
                        pages.insert(page_id),
                        "la misma página no debe estar dos veces en vuelo"
                    );
                    handler_max_pages.fetch_max(pages.len(), Ordering::SeqCst);
                }
                if call == 0 {
                    handler_started.release();
                    assert!(
                        handler_release.wait(Duration::from_secs(5)),
                        "la prueba debe liberar la compuerta"
                    );
                } else {
                    handler_second.release();
                }
                {
                    let mut pages = handler_pages
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    pages.remove(&page_id);
                }
                handler_tasks.fetch_sub(1, Ordering::SeqCst);
                Ok(Box::new(ProposeKindOutcome {
                    region_id,
                    kind: RegionKind::NarrationBox,
                }))
            },
        );
        let mut orchestrator =
            Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 2).unwrap()));
        orchestrator.register_shared(driver.clone());
        let project = fx.take_project();
        let run_thread = std::thread::spawn(move || {
            let mut project = project;
            let report = orchestrator
                .run_blocking(&mut project, &RunOptions::default(), None)
                .unwrap();
            (project, report, driver)
        });
        assert!(
            started.wait(Duration::from_secs(5)),
            "la primera unidad debe comenzar"
        );
        let overlapped = second.wait(Duration::from_millis(150));
        release.release();
        let (project, report, driver) = run_thread.join().unwrap();
        assert!(
            !overlapped,
            "pages_in_flight=1 no debe admitir otra página en paralelo"
        );
        assert_eq!(driver.calls(), 3);
        assert_eq!(report.executed, 3);
        assert_eq!(report.discarded, 0);
        assert_eq!(report.failed, 0);
        assert_eq!(max_tasks.load(Ordering::SeqCst), 1);
        assert_eq!(max_pages.load(Ordering::SeqCst), 1);
        for (page_id, region_id) in [(p1, region_1), (p1, extra), (p2, region_2)] {
            assert_eq!(
                project
                    .unit_states()
                    .unwrap()
                    .into_iter()
                    .find(|unit| {
                        unit.state.stage == StageKind::Classify
                            && unit.state.scope == UnitScope::Region(region_id)
                    })
                    .map(|unit| unit.state.status),
                Some(UnitStatus::Current),
                "todas las unidades deben confirmarse con la instantánea refrescada"
            );
            let (page, _) = project.page(page_id).unwrap();
            let region = page
                .regions
                .into_iter()
                .find(|region| region.id() == region_id)
                .expect("la región debe existir");
            assert_eq!(region.kind().value(), &RegionKind::NarrationBox);
        }
        drop(project);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn async_entry_does_not_block_worker_and_matches_blocking_result() {
    let config = PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap());

    // Ruta bloqueante.
    let mut fx_blocking = fixture();
    let blocking_driver = TestDriver::new(StageKind::Classify, |_input| noop());
    let mut blocking_orchestrator = Orchestrator::new(config.clone());
    blocking_orchestrator.register_shared(blocking_driver);
    let blocking_report = blocking_orchestrator
        .run_blocking(fx_blocking.project_mut(), &RunOptions::default(), None)
        .unwrap();

    // Ruta asíncrona: el trabajador bloqueante espera una compuerta que libera
    // un temporizador de Tokio. Si `run_async` bloqueara el trabajador async
    // del runtime `current_thread`, el temporizador no avanzaría.
    let mut fx_async = fixture();
    let gate = Gate::new();
    let timer_fired = Arc::new(AtomicBool::new(false));
    let observed_timer = Arc::new(AtomicBool::new(false));
    let handler_gate = Arc::clone(&gate);
    let handler_timer = Arc::clone(&timer_fired);
    let handler_observed = Arc::clone(&observed_timer);
    let async_driver = TestDriver::new(
        StageKind::Classify,
        move |_input| -> Result<Box<dyn StageOutcome>, StageError> {
            assert!(
                handler_gate.wait(Duration::from_secs(5)),
                "la prueba debe liberar la compuerta"
            );
            handler_observed.store(handler_timer.load(Ordering::SeqCst), Ordering::SeqCst);
            noop()
        },
    );
    let async_orchestrator = {
        let mut orchestrator = Orchestrator::new(config);
        orchestrator.register_shared(async_driver);
        orchestrator
    };
    let project = fx_async.take_project();
    let run_future = async_orchestrator.run_async(project, RunOptions::default(), None);
    let checker_gate = Arc::clone(&gate);
    let checker_timer = Arc::clone(&timer_fired);
    let checker = async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        checker_timer.store(true, Ordering::SeqCst);
        checker_gate.release();
    };
    let (async_result, _) = tokio::join!(run_future, checker);
    let (project_async, async_report) = async_result.unwrap();
    let async_report = async_report.unwrap();
    assert!(
        observed_timer.load(Ordering::SeqCst),
        "el temporizador async debe avanzar mientras la etapa bloqueante corre"
    );
    // Los dos proyectos temporales tienen IDs distintos: se comparan los
    // resultados normalizados (etapa, forma de alcance y resultado) y los
    // contadores, no los IDs ni las huellas.
    assert_eq!(
        normalized_outcomes(&async_report),
        normalized_outcomes(&blocking_report)
    );
    assert_eq!(async_report.executed, blocking_report.executed);
    assert_eq!(async_report.reused, blocking_report.reused);
    assert_eq!(async_report.failed, blocking_report.failed);
    assert_eq!(async_report.discarded, blocking_report.discarded);
    assert_eq!(async_report.uncertain, blocking_report.uncertain);
    assert_eq!(
        async_report.pending_consent,
        blocking_report.pending_consent
    );
    assert_eq!(async_report.executed, 2);
    assert_eq!(async_report.failed, 0);
    drop(project_async);
}

// ---------------------------------------------------------------------------
// 8. Protección de campos humanos y aprobaciones en la confirmación

#[test]
fn confirmation_preserves_human_fields_and_approvals() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r1 = fx.region_ids[0];
    let r2 = fx.region_ids[1];
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());

    let (_, revisions_before) = fx.project().page(p1).unwrap();
    let page_revision_before = revisions_before.page(p1).unwrap();

    let driver = TestDriver::new(
        StageKind::Ocr,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            let region_id = match &input.unit.scope {
                UnitScope::Region(region_id) => *region_id,
                _ => panic!("Ocr debe planificarse por región"),
            };
            let text = if region_id == r1 {
                "propuesta máquina 1"
            } else {
                "propuesta máquina 2"
            };
            Ok(Box::new(ProposeSourceTextOutcome {
                region_id,
                text: text.to_owned(),
                provenance: AutomaticProvenance::Model,
            }))
        },
    );
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.executed, 2);
    assert_eq!(driver.calls(), 2);

    let (page_1, revisions_after_1) = fx.project().page(p1).unwrap();
    let region_1 = page_1
        .regions
        .iter()
        .find(|region| region.id() == r1)
        .unwrap();
    assert_eq!(
        region_1.source_text().value().unwrap().as_str(),
        "texto humano 1"
    );
    assert!(region_1.source_text().tracked().unwrap().is_protected());
    assert_eq!(
        region_1.translation().value().unwrap().as_str(),
        "traducción humana 1"
    );
    assert_eq!(
        region_1.review().status(),
        ReviewStatus::Approved { revision: hash(5) }
    );
    assert_eq!(
        revisions_after_1.page(p1).unwrap(),
        page_revision_before,
        "una propuesta rechazada no cambia la página ni sus revisiones"
    );

    // La región de la página 2 no tenía decisión humana: la propuesta se aplica.
    let (page_2, revisions_after_2) = fx.project().page(p2).unwrap();
    let region_2 = page_2
        .regions
        .iter()
        .find(|region| region.id() == r2)
        .unwrap();
    assert_eq!(
        region_2.source_text().value().unwrap().as_str(),
        "propuesta máquina 2"
    );
    assert!(
        revisions_after_2.page(p2).unwrap() > page_revision_before,
        "una propuesta aplicada avanza la revisión de su página"
    );
    assert_eq!(
        fx.unit_status(StageKind::Ocr, UnitScope::Region(r1)),
        Some(UnitStatus::Current)
    );
    assert_eq!(
        fx.unit_status(StageKind::Ocr, UnitScope::Region(r2)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 9. Confirmación del pipeline: escrituras no permitidas

#[test]
fn pipeline_confirmation_rejects_forbidden_edits() {
    let edits = [
        ForbiddenEdit::SetByHumanProtected,
        ForbiddenEdit::SetByHumanAutomatic,
        ForbiddenEdit::ConfirmByHuman,
        ForbiddenEdit::Approve,
        ForbiddenEdit::MarkReviewed,
        ForbiddenEdit::PutRegion,
        ForbiddenEdit::RemoveRegion,
    ];
    for edit in edits {
        let mut fx = fixture();
        let p1 = fx.page_ids[0];
        let p2 = fx.page_ids[1];
        let r1 = fx.region_ids[0];
        let r2 = fx.region_ids[1];
        let chapter = fx.chapter_id;
        let rev_p1 = fx.page_revision(p1);
        let rev_p2 = fx.page_revision(p2);
        let region_p1_before = fx.region(p1, r1);
        let region_p2_before = fx.region(p2, r2);
        let scopes_before = fx.project().revisions().unwrap().scopes().clone();
        let driver = TestDriver::new(StageKind::ResolveNotes, move |_input| {
            Ok(Box::new(ForbiddenEditOutcome {
                region_id: r2,
                protected_region: r1,
                edit,
            }))
        });
        let mut orchestrator =
            Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
        orchestrator.register_shared(driver);
        let report = orchestrator
            .run_blocking(fx.project_mut(), &RunOptions::default(), None)
            .unwrap();
        assert_eq!(report.failed, 1, "{edit:?}");
        assert_eq!(
            fx.unit_status(StageKind::ResolveNotes, UnitScope::Chapter(chapter)),
            Some(UnitStatus::Failed),
            "la edición prohibida {edit:?} solo hace fallar su unidad"
        );
        assert_eq!(fx.page_revision(p1), rev_p1);
        assert_eq!(fx.page_revision(p2), rev_p2);
        assert_eq!(
            fx.project().revisions().unwrap().scopes(),
            &scopes_before,
            "la transacción fallida no avanza ningún alcance"
        );
        assert_eq!(fx.region(p1, r1), region_p1_before);
        assert_eq!(fx.region(p2, r2), region_p2_before);
    }
}

// ---------------------------------------------------------------------------
// 10. Vigencia coherente de entradas y alcances

#[test]
fn an_edit_between_plan_and_dispatch_is_never_confirmed_with_old_inputs() {
    let mut fx = fixture();
    let r1 = fx.region_ids[0];
    let root = fx.root.clone();
    // Su texto es del editor: sin liberarlo, el OCR la omitiría.
    edit_from_another_opening(&root, |writer| {
        writer.update_region(r1, |region| {
            let _ = region.source_text_mut().reenable_proposals();
            Ok(())
        })
    });
    let key = unit_key(StageKind::Ocr, UnitScope::Region(r1));
    let edited = AtomicBool::new(false);
    let log = EventLog::default();
    let events = log.clone();
    let planned = key.clone();
    let callback = CallbackProgress(move |event: ProgressEvent| {
        if event.state == UnitProgress::Planned
            && event.unit == planned
            && !edited.swap(true, Ordering::SeqCst)
        {
            edit_from_another_opening(&root, |writer| {
                writer.update_region(r1, |region| {
                    region.geometry_mut().set_by_human(
                        RegionGeometry::from_bbox(rect(130.0, 130.0, 200.0, 150.0)),
                        None,
                    );
                    Ok(())
                })
            });
        }
        events.emit(event);
    });
    let driver = TestDriver::new(StageKind::Ocr, |_input| noop());
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), Some(&callback))
        .unwrap();
    assert!(log.of(&key).contains(&UnitProgress::Discarded));
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Executed));
    let plan = plan_project(fx.project(), &config).unwrap();
    let entry = plan_entry(&plan, StageKind::Ocr, UnitScope::Region(r1));
    assert_eq!(entry.state, PlanState::Current);
    assert_eq!(
        report.unit(&key).unwrap().input_key,
        entry.unit.input_key,
        "solo se confirma el resultado calculado con la geometría nueva"
    );
}

#[test]
fn edit_outside_translate_batch_discards_late_result() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let chapter = fx.chapter_id;
    let root = fx.root.clone();
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = TestDriver::new(
        StageKind::Translate,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            if matches!(&input.unit.scope, UnitScope::Batch(pages) if pages.as_slice() == [p1].as_slice())
            {
                let (mut other, _) = Project::open(&root).unwrap();
                let command = CommandKind::new("test.outside-batch-edit").unwrap();
                let precondition = other.revisions().unwrap().expect_all();
                other
                    .commit(precondition, &command, |writer| {
                        writer.update_region(r2, |region| {
                            region
                                .source_text_mut()
                                .set_by_human(EditorialText::new("edición fuera del lote"), None);
                            Ok(())
                        })
                    })
                    .unwrap();
            }
            noop()
        },
    );
    fx.confirm_stages(&config, &TRANSLATE_INPUTS);
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());
    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    let discarded = report
        .unit(&unit_key(StageKind::Translate, UnitScope::Batch(vec![p1])))
        .unwrap();
    assert_eq!(discarded.outcome, UnitOutcome::Discarded);
    assert!(
        discarded.uncertain,
        "el informe avisa del envío sin resultado"
    );
    assert_eq!(report.uncertain, 1);
    // La edición dejó obsoleta la biblia: el lote siguiente no se envía.
    assert_eq!(
        report.outcome_for(&unit_key(StageKind::Translate, UnitScope::Batch(vec![p2]))),
        Some(UnitOutcome::Blocked)
    );
    assert_eq!(driver.calls(), 1);
    assert_eq!(
        fx.unit_status(StageKind::Translate, UnitScope::Batch(vec![p1])),
        Some(UnitStatus::Uncertain),
        "el intento remoto enviado sigue siendo incierto tras descartar su resultado"
    );
    let (page_2, _) = fx.project().page(p2).unwrap();
    let region_2 = page_2
        .regions
        .iter()
        .find(|region| region.id() == r2)
        .unwrap();
    assert_eq!(
        region_2.source_text().value().unwrap().as_str(),
        "edición fuera del lote"
    );
}

#[test]
fn a_guide_change_during_typeset_or_budget_only_discards_what_reads_it() {
    let larger_font = |style: &mut StyleGuide| {
        style.typography.font_size =
            Some(musubi_domain::style::FontSizeRange::new(8.0, 20.0).unwrap());
    };
    // El idioma de destino no cambia la tipografía ni las medidas.
    let other_target = |style: &mut StyleGuide| style.target = TargetLanguage::EuropeanSpanish;
    for stage in [StageKind::Typeset, StageKind::Budget] {
        for (discarded, change) in [
            (true, &larger_font as &dyn Fn(&mut StyleGuide)),
            (false, &other_target),
        ] {
            let mut fx = fixture();
            let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
            let first = plan_project(fx.project(), &config)
                .unwrap()
                .into_iter()
                .find(|entry| entry.unit.key.stage == stage)
                .expect("la etapa debe planificarse")
                .unit
                .key;
            let started = Gate::new();
            let release = Gate::new();
            let handler_started = Arc::clone(&started);
            let handler_release = Arc::clone(&release);
            let driver = TestDriver::new(stage, move |_input| {
                handler_started.release();
                assert!(handler_release.wait(Duration::from_secs(5)));
                noop()
            });
            let mut orchestrator = Orchestrator::new(config);
            orchestrator.register_shared(driver.clone());
            let events = EventLog::default();
            let sink = events.clone();
            let root = fx.root.clone();
            let series_path = fx.series_path.clone();
            let mut project = fx.take_project();
            let run = std::thread::spawn(move || {
                orchestrator
                    .run_blocking(&mut project, &RunOptions::default(), Some(&sink))
                    .unwrap()
            });
            assert!(started.wait(Duration::from_secs(5)));
            let (mut other, _) = Project::open(&root).unwrap();
            adopt_series(&mut other, &series_path, |writer| {
                let mut style = writer.current()?.series().style.clone();
                change(&mut style);
                writer.set_style(&style)
            });
            release.release();
            let report = run.join().unwrap();
            assert_eq!(
                events.of(&first).contains(&UnitProgress::Discarded),
                discarded,
                "{stage:?}"
            );
            assert_eq!(report.outcome_for(&first), Some(UnitOutcome::Executed));
            assert_eq!(driver.calls(), if discarded { 3 } else { 2 });
        }
    }
}

#[test]
fn typeset_page_discards_result_after_edit_on_other_page() {
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let r1 = fx.region_ids[0];
    let r2 = fx.region_ids[1];
    let root = fx.root.clone();
    // El tipo efectivo de p1 depende de la biblia, que lee el guion de p2.
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    fx.confirm_stages(
        &config,
        &[
            StageKind::Ocr,
            StageKind::Bible,
            StageKind::EffectiveClassification,
        ],
    );
    // Con un tipo propio, que se deja de usar al quedar obsoleto.
    let effective = StageKind::EffectiveClassification;
    let unit = fx.unit_state(effective, UnitScope::Region(r1)).unwrap();
    fx.project_mut()
        .commit(
            Precondition::CheckedByCaller,
            &CommandKind::new("test.own-kind").unwrap(),
            |writer| {
                writer.put_unit_state(&unit.state, &unit.outputs, UnitResult::Digest(hash(55)))
            },
        )
        .unwrap();
    let attempts = AtomicUsize::new(0);
    let started = Gate::new();
    let release = Gate::new();
    let handler_started = Arc::clone(&started);
    let handler_release = Arc::clone(&release);
    let driver = TestDriver::new(
        StageKind::Typeset,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            if input.unit.scope == UnitScope::Page(p1)
                && attempts.fetch_add(1, Ordering::SeqCst) == 0
            {
                handler_started.release();
                assert!(
                    handler_release.wait(Duration::from_secs(5)),
                    "la prueba debe liberar la compuerta de Typeset"
                );
                Ok(Box::new(ProposeKindOutcome {
                    region_id: r1,
                    kind: RegionKind::NarrationBox,
                }))
            } else {
                noop()
            }
        },
    );
    let p1_revision_before = fx.page_revision(p1);
    let kind_before = *fx.region(p1, r1).kind().value();
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());
    let events = EventLog::default();
    let sink = events.clone();
    let project = fx.take_project();
    let run_thread = std::thread::spawn(move || {
        let mut project = project;
        let report = orchestrator
            .run_blocking(&mut project, &RunOptions::default(), Some(&sink))
            .unwrap();
        (project, report, driver)
    });
    assert!(
        started.wait(Duration::from_secs(5)),
        "Typeset de p1 debe comenzar"
    );

    let (mut other, _) = Project::open(&root).unwrap();
    let command = CommandKind::new("test.edit-p2-during-typeset").unwrap();
    let precondition = other.revisions().unwrap().expect_all();
    other
        .commit(precondition, &command, |writer| {
            writer.update_region(r2, |region| {
                region
                    .source_text_mut()
                    .set_by_human(EditorialText::new("edición en p2"), None);
                Ok(())
            })
        })
        .unwrap();
    drop(other);
    release.release();

    let (project, report, _) = run_thread.join().unwrap();
    let key = unit_key(StageKind::Typeset, UnitScope::Page(p1));
    assert!(
        events.of(&key).contains(&UnitProgress::Discarded),
        "Typeset p1 debe descartarse si cambia una página de su huella"
    );
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Executed));
    let plan = plan_project(&project, &config).unwrap();
    assert_eq!(
        report.unit(&key).unwrap().input_key,
        fingerprint_of(&plan, StageKind::Typeset, UnitScope::Page(p1)),
        "solo se confirma la escena calculada con las entradas nuevas"
    );
    let (page_1, _) = project.page(p1).unwrap();
    assert_eq!(page_1.page.id(), p1);
    let region_1 = page_1
        .regions
        .iter()
        .find(|region| region.id() == r1)
        .expect("r1 debe existir");
    assert_eq!(
        region_1.kind().value(),
        &kind_before,
        "el resultado atrasado no aplica propuestas"
    );
    let (page_2, _) = project.page(p2).unwrap();
    let region_2 = page_2
        .regions
        .iter()
        .find(|region| region.id() == r2)
        .expect("r2 debe existir");
    assert_eq!(
        region_2.source_text().value().unwrap().as_str(),
        "edición en p2"
    );
    assert_eq!(
        project.page(p1).unwrap().1.page(p1),
        Some(p1_revision_before),
        "Typeset no avanza la revisión de p1"
    );
}

#[test]
fn ocr_discards_result_after_chapter_source_language_change() {
    let mut fx = fixture();
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let root = fx.root.clone();
    let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
    let attempts = AtomicUsize::new(0);
    let started = Gate::new();
    let release = Gate::new();
    let handler_started = Arc::clone(&started);
    let handler_release = Arc::clone(&release);
    let driver = TestDriver::new(
        StageKind::Ocr,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            if input.unit.scope == UnitScope::Region(r2)
                && attempts.fetch_add(1, Ordering::SeqCst) == 0
            {
                handler_started.release();
                assert!(
                    handler_release.wait(Duration::from_secs(5)),
                    "la prueba debe liberar la compuerta de Ocr"
                );
                Ok(Box::new(ProposeKindOutcome {
                    region_id: r2,
                    kind: RegionKind::NarrationBox,
                }))
            } else {
                noop()
            }
        },
    );
    let p2_revision_before = fx.page_revision(p2);
    let kind_before = *fx.region(p2, r2).kind().value();
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());
    let events = EventLog::default();
    let sink = events.clone();
    let project = fx.take_project();
    let run_thread = std::thread::spawn(move || {
        let mut project = project;
        let report = orchestrator
            .run_blocking(&mut project, &RunOptions::default(), Some(&sink))
            .unwrap();
        (project, report, driver)
    });
    assert!(
        started.wait(Duration::from_secs(5)),
        "Ocr de r2 debe comenzar"
    );

    let (mut other, _) = Project::open(&root).unwrap();
    let (content, _) = other.load().unwrap();
    let mut updated = content.chapter.clone();
    updated.source_language = SourceLanguage::English;
    let command = CommandKind::new("test.change-source-language").unwrap();
    let precondition = other.revisions().unwrap().expect_all();
    other
        .commit(precondition, &command, |writer| {
            writer.put_chapter(&updated)
        })
        .unwrap();
    drop(other);
    release.release();

    let (project, report, _) = run_thread.join().unwrap();
    let key = unit_key(StageKind::Ocr, UnitScope::Region(r2));
    assert!(
        events.of(&key).contains(&UnitProgress::Discarded),
        "Ocr debe descartarse si cambia el idioma de origen del capítulo"
    );
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Executed));
    let plan = plan_project(&project, &config).unwrap();
    assert_eq!(
        report.unit(&key).unwrap().input_key,
        fingerprint_of(&plan, StageKind::Ocr, UnitScope::Region(r2)),
        "solo se confirma la lectura hecha con el idioma nuevo"
    );
    let (page_2, _) = project.page(p2).unwrap();
    let region_2 = page_2
        .regions
        .iter()
        .find(|region| region.id() == r2)
        .expect("r2 debe existir");
    assert_eq!(
        region_2.kind().value(),
        &kind_before,
        "el resultado atrasado no aplica propuestas"
    );
    let (content, _) = project.load().unwrap();
    assert_eq!(content.chapter.source_language, SourceLanguage::English);
    assert_eq!(
        project.page(p2).unwrap().1.page(p2),
        Some(p2_revision_before),
        "Ocr no avanza la revisión de p2"
    );
}

#[test]
fn remote_interruption_leaves_uncertain_without_automatic_retry() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let key = unit_key(StageKind::Bible, UnitScope::Chapter(chapter));
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = TestDriver::new(
        StageKind::Bible,
        |_input| -> Result<Box<dyn StageOutcome>, StageError> { Err(StageError::Interrupted) },
    );
    fx.confirm_stages(&config, &BIBLE_INPUTS);
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());
    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert!(report.interrupted);
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Uncertain));
    assert_eq!(report.uncertain, 1);
    assert_eq!(driver.calls(), 1);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Uncertain)
    );

    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Uncertain));
    assert_eq!(driver.calls(), 1, "no se reintenta sin relanzamiento");
}

// ---------------------------------------------------------------------------
// 11. Consentimiento, destino y modalidad remotas

#[test]
fn remote_consent_checks_target_and_image_modality_before_uncertain() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let key = unit_key(StageKind::Bible, UnitScope::Chapter(chapter));
    let driver = TestDriver::new(StageKind::Bible, |_input| noop());

    fx.confirm_stages(&PipelineConfig::default(), &BIBLE_INPUTS);

    // Sin destino configurado no se despacha aunque haya autorización.
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register_shared(driver.clone());
    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingConsent));
    assert_eq!(report.pending_consent, 1);
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        None
    );

    // Destino distinto: tampoco se registra el intento incierto.
    let wrong_target = RemoteAuthorization {
        chapter_id: chapter,
        target: ProviderTarget::remote("otro", "https://otro.invalid").unwrap(),
        modalities: Modalities {
            text: true,
            images: true,
        },
    };
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let mut orchestrator = Orchestrator::new(config.clone());
    orchestrator.register_shared(driver.clone());
    let options = RunOptions::default().with_authorization(wrong_target);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingConsent));
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        None
    );

    // Imágenes activas sin permiso de imágenes: pendiente, no incierto.
    let mut config_images = config.clone();
    config_images.set_remote_images(true);
    let mut orchestrator = Orchestrator::new(config_images.clone());
    orchestrator.register_shared(driver.clone());
    let text_only = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &text_only, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::PendingConsent));
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        None
    );

    // Con texto e imágenes autorizados sí se ejecuta.
    let with_images =
        RunOptions::default().with_authorization(authorization_with(chapter, true, true));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &with_images, None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::Executed));
    assert_eq!(driver.calls(), 1);
    assert_eq!(
        fx.unit_status(StageKind::Bible, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 12. Entrada de etapa y alcance de --local-only

#[test]
fn local_only_rejects_authorization_and_local_stage_receives_none() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let series_fingerprint = fx.project().applied_series().unwrap().fingerprint();
    let series_id = fx.project().applied_series().unwrap().series().id;
    let expected_target = test_target();
    let config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    let driver = TestDriver::new(StageKind::Ocr, move |input| {
        assert_eq!(input.chapter.chapter.id, chapter);
        assert_eq!(input.series.series().id, series_id);
        assert_eq!(input.series.fingerprint(), series_fingerprint);
        assert_eq!(input.conflicts.len(), input.chapter.pages.len());
        assert!(input.conflicts.contains_key(&p1));
        assert!(input.conflicts.contains_key(&p2));
        assert_eq!(input.config.remote_target(), Some(&expected_target));
        assert!(input.config.version(StageKind::Ocr).is_some());
        assert!(!input.cancel.is_cancelled());
        assert!(
            input.authorization.is_none(),
            "una etapa local nunca recibe autorización remota"
        );
        noop()
    });
    let mut orchestrator = Orchestrator::new(config);
    orchestrator.register_shared(driver.clone());

    let invalid = RunOptions {
        local_only: true,
        authorization: Some(authorization(chapter).into()),
        ..RunOptions::default()
    };
    let result = orchestrator.run_blocking(fx.project_mut(), &invalid, None);
    assert!(matches!(result, Err(PipelineError::InvalidOptions(_))));
    assert_eq!(driver.calls(), 0);

    let options = RunOptions::default().with_authorization(authorization(chapter));
    let report = orchestrator
        .run_blocking(fx.project_mut(), &options, None)
        .unwrap();
    assert_eq!(report.executed, 2);
    assert_eq!(driver.calls(), 2);
}

// ---------------------------------------------------------------------------
// 13. Export diferido e Ingest fuera del plan

#[test]
fn export_driver_is_not_dispatched_without_snapshot_validation() {
    let mut fx = fixture();
    let chapter = fx.chapter_id;
    let key = unit_key(StageKind::Export, UnitScope::Chapter(chapter));
    let driver = TestDriver::new(StageKind::Export, |_input| noop());
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register_shared(driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.outcome_for(&key), Some(UnitOutcome::DeferredExport));
    assert_eq!(report.deferred_export, 1);
    assert_eq!(driver.calls(), 0);
    assert_eq!(
        fx.unit_status(StageKind::Export, UnitScope::Chapter(chapter)),
        None
    );
    let plan = plan_project(fx.project(), &PipelineConfig::default()).unwrap();
    assert!(
        plan.iter()
            .all(|entry| entry.unit.key.stage != StageKind::Ingest),
        "las unidades de Ingest las escribe la importación"
    );
}

// ---------------------------------------------------------------------------
// 14. Pánico en un trabajador

#[test]
fn worker_panic_marks_failed_without_deadlock() {
    let mut fx = fixture();
    let driver = TestDriver::new(
        StageKind::Classify,
        |_input| -> Result<Box<dyn StageOutcome>, StageError> {
            panic!("pánico de prueba");
        },
    );
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap()));
    orchestrator.register_shared(driver.clone());
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(driver.calls(), 2);
    assert_eq!(report.failed, 2);
    for region in fx.region_ids {
        assert_eq!(
            fx.unit_status(StageKind::Classify, UnitScope::Region(region)),
            Some(UnitStatus::Failed)
        );
    }
}

// ---------------------------------------------------------------------------
// 15. Fallos atómicos al publicar/confirmar

#[test]
fn publish_and_apply_failures_do_not_confirm_units() {
    // Fallo en `outcome.apply`: rollback completo de dominio y estado.
    let mut fx = fixture();
    let p2 = fx.page_ids[1];
    let r2 = fx.region_ids[1];
    let chapter = fx.chapter_id;
    let before_region = fx.region(p2, r2);
    let before_revision = fx.page_revision(p2);
    let driver = TestDriver::new(StageKind::ResolveNotes, move |_input| {
        Ok(Box::new(ProposeAndFailOutcome {
            region_id: r2,
            text: "propuesta que debe revertirse".to_owned(),
        }))
    });
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register_shared(driver);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.failed, 1);
    assert_eq!(
        fx.unit_status(StageKind::ResolveNotes, UnitScope::Chapter(chapter)),
        Some(UnitStatus::Failed)
    );
    assert_eq!(fx.region(p2, r2), before_region);
    assert_eq!(fx.page_revision(p2), before_revision);

    // Fallo de publicación: la unidad local queda Failed sin salida.
    let mut fx = fixture();
    let p1 = fx.page_ids[0];
    let p2 = fx.page_ids[1];
    let mut ids = SequentialIdGenerator::new(1_764_549_000_000);
    let blocked_page = PageId::generate(&mut ids);
    let pages_dir = fx.root.join("pages");
    std::fs::create_dir_all(&pages_dir).unwrap();
    std::fs::write(pages_dir.join(blocked_page.to_string()), b"bloqueo").unwrap();
    let driver = TestDriver::new(
        StageKind::Clean,
        move |input| -> Result<Box<dyn StageOutcome>, StageError> {
            let page_id = match &input.unit.scope {
                UnitScope::Page(page_id) => *page_id,
                _ => panic!("Clean debe planificarse por página"),
            };
            let target = if page_id == p1 { blocked_page } else { page_id };
            Ok(Box::new(CleanArtOutcome {
                page_id: target,
                bytes: format!("clean-{page_id}").into_bytes(),
            }))
        },
    );
    let mut orchestrator =
        Orchestrator::new(PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()));
    orchestrator.register_shared(driver);
    let report = orchestrator
        .run_blocking(fx.project_mut(), &RunOptions::default(), None)
        .unwrap();
    assert_eq!(report.failed, 1);
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p1)),
        Some(UnitStatus::Failed)
    );
    assert_eq!(
        fx.unit_state(StageKind::Clean, UnitScope::Page(p1))
            .unwrap()
            .outputs
            .len(),
        0
    );
    assert_eq!(
        fx.unit_status(StageKind::Clean, UnitScope::Page(p2)),
        Some(UnitStatus::Current)
    );
}

// ---------------------------------------------------------------------------
// 16. Huellas: budget, Tracked y remote_images

#[test]
fn budget_uses_source_dimensions_and_text_mask() {
    let base_fx = fixture();
    let config = PipelineConfig::default();
    let base = key_map(&plan_project(base_fx.project(), &config).unwrap());

    // Cambiar solo la imagen de origen con `remote_images = false` no
    // invalida los lotes remotos.
    let source_fx = fixture_with_parts(
        StyleGuide::default(),
        [dimensions(), dimensions()],
        b"source-1-distinta",
        b"source-2-distinta",
    );
    let source_plan = key_map(&plan_project(source_fx.project(), &config).unwrap());
    let source_changed = changed_keys(&base, &source_plan);
    for region in base_fx.region_ids {
        assert!(source_changed.contains(&unit_key(StageKind::Budget, UnitScope::Region(region))));
    }
    assert!(!source_changed.contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(base_fx.chapter_id)
    )));
    for batch in [
        UnitScope::Batch(vec![base_fx.page_ids[0]]),
        UnitScope::Batch(vec![base_fx.page_ids[1]]),
    ] {
        assert!(!source_changed.contains(&unit_key(StageKind::Translate, batch)));
    }

    // Cambiar solo las dimensiones de p1 invalida su presupuesto, pero no el
    // de p2. El lote depende del `max_chars` guardado, no de las dimensiones.
    let other_dimensions = PageDimensions::new(
        PixelSize::new(1200, 1800).unwrap(),
        PhysicalSize::new(600.0, 900.0).unwrap(),
    );
    let dimensions_fx = fixture_with_parts(
        StyleGuide::default(),
        [other_dimensions, dimensions()],
        b"source-1",
        b"source-2",
    );
    let dimensions_plan = key_map(&plan_project(dimensions_fx.project(), &config).unwrap());
    let dimensions_changed = changed_keys(&base, &dimensions_plan);
    assert!(dimensions_changed.contains(&unit_key(
        StageKind::Budget,
        UnitScope::Region(base_fx.region_ids[0])
    )));
    assert!(!dimensions_changed.contains(&unit_key(
        StageKind::Budget,
        UnitScope::Region(base_fx.region_ids[1])
    )));
    for page in base_fx.page_ids {
        assert!(!dimensions_changed.contains(&unit_key(
            StageKind::Translate,
            UnitScope::Batch(vec![page])
        )));
    }

    let mut fx = fixture();
    let r1 = fx.region_ids[0];
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.replace_region_mask(
        r1,
        fx.page_ids[0],
        AssetRole::TextMask,
        b"text-mask-1-budget",
    );
    let after = key_map(&plan_project(fx.project(), &config).unwrap());
    assert!(
        changed_keys(&before, &after).contains(&unit_key(StageKind::Budget, UnitScope::Region(r1)))
    );
}

#[test]
fn tracked_confidence_and_provenance_enter_fingerprints() {
    let mut fx = fixture();
    let r2 = fx.region_ids[1];
    let config = PipelineConfig::default();
    let before = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.edit_region(r2, |region| {
        let confidence = Confidence::new(0.25).unwrap();
        let _ = region.source_text_mut().propose(
            Proposal::new(
                EditorialText::new("texto automático"),
                AutomaticProvenance::Model,
            )
            .with_confidence(confidence),
        );
    });
    let after_low = key_map(&plan_project(fx.project(), &config).unwrap());
    assert!(changed_keys(&before, &after_low).contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(fx.chapter_id)
    )));
    fx.edit_region(r2, |region| {
        let confidence = Confidence::new(0.9).unwrap();
        let _ = region.source_text_mut().propose(
            Proposal::new(
                EditorialText::new("texto automático"),
                AutomaticProvenance::Model,
            )
            .with_confidence(confidence),
        );
    });
    let after_high = key_map(&plan_project(fx.project(), &config).unwrap());
    assert!(changed_keys(&after_low, &after_high).contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(fx.chapter_id)
    )));

    // Un valor humano liberado difiere de una decisión protegida.
    fx.edit_region(r2, |region| {
        region
            .source_text_mut()
            .set_by_human(EditorialText::new("humano"), None);
    });
    let protected = key_map(&plan_project(fx.project(), &config).unwrap());
    fx.edit_region(r2, |region| {
        let _previous = region.source_text_mut().reenable_proposals();
    });
    let released = key_map(&plan_project(fx.project(), &config).unwrap());
    assert!(changed_keys(&protected, &released).contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(fx.chapter_id)
    )));
}

#[test]
fn remote_images_are_hashed_only_when_enabled() {
    let mut config = PipelineConfig::default();
    config.set_remote_images(true);
    let base = fixture();
    let base_default = key_map(&plan_project(base.project(), &PipelineConfig::default()).unwrap());
    let base_images = key_map(&plan_project(base.project(), &config).unwrap());
    let images_changed = changed_keys(&base_default, &base_images);
    for key in expected_keys(&[
        (StageKind::Bible, UnitScope::Chapter(base.chapter_id)),
        (
            StageKind::Translate,
            UnitScope::Batch(vec![base.page_ids[0]]),
        ),
        (
            StageKind::Translate,
            UnitScope::Batch(vec![base.page_ids[1]]),
        ),
    ]) {
        assert!(images_changed.contains(&key), "debe cambiar {key:?}");
    }

    let other_source = fixture_with_parts(
        StyleGuide::default(),
        [dimensions(), dimensions()],
        b"source-1-remota",
        b"source-2-remota",
    );
    let default_changed = changed_keys(
        &base_default,
        &key_map(&plan_project(other_source.project(), &PipelineConfig::default()).unwrap()),
    );
    assert!(!default_changed.contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(base.chapter_id)
    )));
    for batch in [
        UnitScope::Batch(vec![base.page_ids[0]]),
        UnitScope::Batch(vec![base.page_ids[1]]),
    ] {
        assert!(!default_changed.contains(&unit_key(StageKind::Translate, batch)));
    }
    let images_source = key_map(&plan_project(other_source.project(), &config).unwrap());
    let source_changed = changed_keys(&base_images, &images_source);
    assert!(source_changed.contains(&unit_key(
        StageKind::Bible,
        UnitScope::Chapter(base.chapter_id)
    )));
    for batch in [
        UnitScope::Batch(vec![base.page_ids[0]]),
        UnitScope::Batch(vec![base.page_ids[1]]),
    ] {
        assert!(source_changed.contains(&unit_key(StageKind::Translate, batch)));
    }
}

// ---------------------------------------------------------------------------
// 17. Versiones y ajustes de etapa

#[test]
fn stage_version_and_settings_invalidate_only_their_units() {
    let fx = fixture();
    let r1 = fx.region_ids[0];
    let r2 = fx.region_ids[1];
    let config = PipelineConfig::default();
    let base = key_map(&plan_project(fx.project(), &config).unwrap());

    let version_variants = [
        StageVersion::new(StageKind::Ocr, "otra", "", "", ""),
        StageVersion::new(StageKind::Ocr, "1", "modelo-ocr", "", ""),
        StageVersion::new(StageKind::Ocr, "1", "", "prompt-ocr", ""),
        StageVersion::new(StageKind::Ocr, "1", "", "", "esquema-ocr"),
    ];
    for variant in version_variants {
        let mut versioned = config.clone();
        versioned.set_version(variant);
        let after_version = key_map(&plan_project(fx.project(), &versioned).unwrap());
        assert_eq!(
            changed_keys(&base, &after_version),
            expected_keys(&[
                (StageKind::Ocr, UnitScope::Region(r1)),
                (StageKind::Ocr, UnitScope::Region(r2)),
            ])
        );
    }

    let mut settings = config.clone();
    settings.set_stage_setting(StageKind::Ocr, "umbral", "0.7");
    let after_settings = key_map(&plan_project(fx.project(), &settings).unwrap());
    assert_eq!(
        changed_keys(&base, &after_settings),
        expected_keys(&[
            (StageKind::Ocr, UnitScope::Region(r1)),
            (StageKind::Ocr, UnitScope::Region(r2)),
        ])
    );
}

// ---------------------------------------------------------------------------
// 18. Redacción de Debug y errores seguros

#[test]
fn stage_settings_and_version_debug_redact_values() {
    let mut settings = StageSettings::new();
    settings.set("clave-secreto", "https://secreto.example/ruta-privada");
    let version = StageVersion::new(
        StageKind::Bible,
        "1",
        "modelo-secreto",
        "prompt-secreto",
        "esquema-secreto",
    );
    let mut config = remote_config(ConcurrencyLimits::new(1, 1).unwrap());
    config.set_stage_setting(
        StageKind::Bible,
        "clave-secreto",
        "https://secreto.example/ruta-privada",
    );
    config.set_version(version.clone());
    config.set_typography(TypographyConfig {
        font: Some(FontSpec {
            family: "familia-secreto".to_owned(),
            fingerprint: hash(77),
            face_index: 0,
        }),
        ..TypographyConfig::default()
    });
    for rendered in [
        format!("{settings:?}"),
        format!("{version:?}"),
        format!("{config:?}"),
    ] {
        assert!(
            !rendered.contains("secreto"),
            "Debug expone un valor: {rendered}"
        );
        assert!(
            !rendered.contains("example.invalid"),
            "Debug expone el destino: {rendered}"
        );
    }
}

fn rendered_error_chain(error: &PipelineError) -> String {
    let mut rendered = format!("{error} | {error:?} | {error:#}");
    let mut source: Option<&(dyn StdError + 'static)> = StdError::source(error);
    while let Some(cause) = source {
        rendered.push_str(&format!(" | {cause} | {cause:?} | {cause:#}"));
        source = StdError::source(cause);
    }
    rendered
}

#[test]
fn pipeline_error_formatting_and_source_do_not_expose_paths() {
    let secret = "ruta-privada-musubi";
    let missing = PathBuf::from(format!("/{secret}/inexistente"));
    let request = ImportRequest {
        project: missing.join("proyecto.musubi"),
        input: missing,
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let ingest_error = import_project(&request, &CancellationToken::new()).unwrap_err();
    assert!(matches!(ingest_error, PipelineError::Ingest(_)));
    assert!(!format!("{request:?}").contains(secret));
    assert!(!rendered_error_chain(&ingest_error).contains(secret));

    let draft_error = PipelineError::from(musubi_typeset::DraftError::InvalidOutput(
        PathBuf::from(format!("/{secret}/salida.pdf")),
    ));
    assert!(!rendered_error_chain(&draft_error).contains(secret));

    let io = std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("/{secret}/archivo"),
    );
    let project_error = PipelineError::from(io);
    assert!(!rendered_error_chain(&project_error).contains(secret));

    let store_error = PipelineError::Store(StoreError::Io {
        kind: std::io::ErrorKind::PermissionDenied,
    });
    assert!(!rendered_error_chain(&store_error).contains(secret));

    let variants = [
        PipelineError::Config(ConfigError::ZeroLimit { field: "cpu_tasks" }),
        PipelineError::BackgroundTask,
        PipelineError::InvalidOptions(OptionsError::ExportStage),
        PipelineError::UnstableSnapshot,
    ];
    for error in variants {
        let rendered = rendered_error_chain(&error);
        assert!(!rendered.contains(secret));
    }
}
