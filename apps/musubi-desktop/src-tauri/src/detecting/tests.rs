use std::fs;
use std::sync::Arc;

use musubi_pipeline::{
    ModelFailure, ModelFailureKind, NoopOutcome, SourceLanguage, StageDriver, StageError,
    StageInput, StageOutcome, UnitKey,
};

use super::*;
use crate::dto::{Bounds, EditRequest, PageEdit, RegionKind, Shape, SourceText};
use crate::error::ErrorCode;
use crate::workspace::Workspace;
use crate::workspace::tests::{Folder, png};

type Answer = Box<dyn Fn(u32) -> Result<(), StageError> + Send + Sync>;

/// Etapa que contesta lo que diga `answer` según el alto de la página de cada
/// unidad.
struct Fake {
    stage: StageKind,
    answer: Answer,
    failure: Option<ModelFailure>,
}

impl StageDriver for Fake {
    fn stage(&self) -> StageKind {
        self.stage
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        let scope = &input.unit.scope;
        let mut pages = input.chapter.pages.iter();
        let page = pages.find(|page| match scope {
            UnitScope::Region(id) => page.regions.iter().any(|region| region.id() == *id),
            scope => *scope == UnitScope::Page(page.page.id()),
        });
        let page = page.ok_or(StageError::Rejected)?;
        (self.answer)(page.page.dimensions().work().height())?;
        Ok(Box::new(NoopOutcome))
    }

    fn model_failure(&self, _: SourceLanguage) -> Option<ModelFailure> {
        self.failure.clone()
    }
}

fn fake(
    stage: StageKind,
    answer: impl Fn(u32) -> Result<(), StageError> + Send + Sync + 'static,
) -> Fake {
    Fake {
        stage,
        answer: Box::new(answer),
        failure: None,
    }
}

fn detecting(
    answer: impl Fn(u32) -> Result<(), StageError> + Send + Sync + 'static,
) -> Orchestrator {
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    orchestrator
        .register(fake(StageKind::Detect, answer))
        .register(fake(StageKind::EffectiveClassification, |_| Ok(())));
    orchestrator
}

fn run(orchestrator: &Orchestrator, project: &Path) -> Report {
    detect_with(orchestrator, project, &CancellationToken::new(), |_| ())
}

#[test]
fn a_page_that_fails_is_named_and_the_others_are_kept() {
    let folder = Folder::new();
    let project = folder.project("cap", &[Some((20, 30)), Some((20, 31)), Some((20, 32))]);
    let orchestrator = detecting(|height| match height {
        30 => Ok(()),
        31 => Err(StageError::Rejected),
        _ => Err(StageError::ImageTooLarge),
    });
    let expected = Report {
        changed: true,
        failed: vec![2],
        too_large: vec![3],
        ..Report::default()
    };
    assert_eq!(run(&orchestrator, &project), expected);
    // Al repetir solo se ejecuta lo que falló.
    let orchestrator = detecting(|height| {
        assert_ne!(height, 30);
        Ok(())
    });
    let expected = Report {
        changed: true,
        ..Report::default()
    };
    assert_eq!(run(&orchestrator, &project), expected);
    assert_eq!(run(&orchestrator, &project), Report::default());
}

#[test]
fn cancelling_keeps_what_was_done() {
    let folder = Folder::new();
    let sizes: Vec<_> = (30..38).map(|height| Some((20, height))).collect();
    let project = folder.project("cap", &sizes);
    let orchestrator = detecting(|_| Ok(()));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let report = detect_with(&orchestrator, &project, &cancel, |_| ());
    assert_eq!(
        report,
        Report {
            cancelled: true,
            ..Report::default()
        }
    );
    // Se cancela a mitad, cuando ya hay una página guardada.
    let done = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&done);
    let orchestrator = detecting(move |height| {
        // Más que la pausa entre avisos.
        std::thread::sleep(PACE * 2);
        seen.lock().unwrap().push(height);
        Ok(())
    });
    let cancel = CancellationToken::new();
    let settled = Mutex::new(0);
    let report = detect_with(&orchestrator, &project, &cancel, |step| {
        // Después de cancelar, las que se descartan también cuentan como terminadas.
        if step.settled > 0 && !cancel.is_cancelled() {
            *settled.lock().unwrap() = step.settled as usize;
            cancel.cancel();
        }
    });
    let settled = settled.into_inner().unwrap();
    assert!(settled > 0);
    assert!(report.cancelled && report.changed);
    assert!(report.problems.is_empty() && report.failed.is_empty());
    let before = std::mem::take(&mut *done.lock().unwrap());
    // Después se hace lo que faltaba, y nada de lo que se guardó.
    let report = run(&orchestrator, &project);
    assert!(report.changed && !report.cancelled);
    let after = std::mem::take(&mut *done.lock().unwrap());
    assert!(after.len() <= sizes.len() - settled, "{before:?} {after:?}");
    let all: BTreeSet<u32> = before.into_iter().chain(after).collect();
    assert_eq!(all, (30..38).collect());
    assert!(!run(&orchestrator, &project).changed);
}

/// Marca `count` textos a mano en la página `index`.
fn mark(project: &Path, index: usize, count: u8) {
    let mut workspace = Workspace::default();
    let view = workspace.open(project).unwrap();
    for number in 0..count {
        let page = workspace.read_page(&view.pages[index].id).unwrap();
        let bbox = Bounds {
            x: 1.0,
            y: 1.0 + 8.0 * f32::from(number),
            width: 12.0,
            height: 6.0,
        };
        let edit = PageEdit::CreateRegion {
            kind: RegionKind::DialogueBubble,
            shape: Shape::Box { bbox },
        };
        let request = EditRequest {
            page: page.id.clone(),
            seen: page.revisions,
            edit,
        };
        workspace.edit(request).unwrap();
    }
}

/// Las etapas de detectar, con `ocr` como última.
fn reading(ocr: Fake) -> Orchestrator {
    let mut orchestrator = detecting(|_| Ok(()));
    for stage in [
        StageKind::BubbleSeg,
        StageKind::PanelsOrder,
        StageKind::Classify,
    ] {
        orchestrator.register(fake(stage, |_| Ok(())));
    }
    orchestrator.register(ocr);
    orchestrator
}

/// Lo que falla en un texto se cuenta por su página, y una vez.
#[test]
fn a_text_that_fails_names_its_page() {
    let folder = Folder::new();
    let project = folder.project("cap", &[Some((20, 30)), Some((20, 31)), Some((20, 32))]);
    mark(&project, 1, 2);
    mark(&project, 2, 1);
    let ocr = fake(StageKind::Ocr, |height| match height {
        31 => Err(StageError::Rejected),
        _ => Err(StageError::ImageTooLarge),
    });
    let expected = Report {
        changed: true,
        failed: vec![2],
        too_large: vec![3],
        ..Report::default()
    };
    assert_eq!(run(&reading(ocr), &project), expected);
}

/// Detectar no borra ningún texto ni pide el modelo para hacerlo, aunque el programa sepa.
#[test]
fn detecting_does_not_clean() {
    let folder = Folder::new();
    let project = folder.project("cap", &[Some((20, 30))]);
    mark(&project, 0, 1);
    let mut orchestrator = reading(fake(StageKind::Ocr, |_| Ok(())));
    orchestrator.register(Fake {
        failure: Some(ModelFailure::new(ModelFailureKind::NotInstalled, "causa")),
        ..fake(StageKind::Clean, |_| Err(StageError::ModelUnavailable))
    });
    let expected = Report {
        changed: true,
        ..Report::default()
    };
    assert_eq!(run(&orchestrator, &project), expected);
    assert_eq!(run(&orchestrator, &project), Report::default());
    // Con todas las etapas sí habría algo que limpiar.
    let mut project = open_project(&project).unwrap();
    let report = orchestrator
        .run_blocking(&mut project, &RunOptions::local_only(), None)
        .unwrap();
    assert_eq!(report.model_unavailable, 1);
}

/// Lo demás se detecta igual, y repetir no encuentra nada pendiente.
#[test]
fn a_language_that_cannot_be_read_is_not_a_failure() {
    let folder = Folder::new();
    let project = folder.project("cap", &[Some((20, 30))]);
    mark(&project, 0, 1);
    let unread = |kind| {
        reading(Fake {
            failure: Some(ModelFailure::new(kind, "causa")),
            ..fake(StageKind::Ocr, |_| Err(StageError::ModelUnavailable))
        })
    };
    let steps = Mutex::new(Vec::new());
    let orchestrator = unread(ModelFailureKind::UnsupportedLanguage);
    let report = detect_with(&orchestrator, &project, &CancellationToken::new(), |step| {
        steps.lock().unwrap().push(step);
    });
    let expected = Report {
        changed: true,
        ..Report::default()
    };
    assert_eq!(report, expected);
    let steps = steps.into_inner().unwrap();
    assert!(!steps.is_empty());
    let is_read = |step: &DetectStep| step.stage == DetectStage::Texts && step.settled > 0;
    assert!(!steps.iter().any(is_read), "{steps:?}");
    assert_eq!(run(&orchestrator, &project), Report::default());
    // Cualquier otra causa sí se explica.
    let report = run(&unread(ModelFailureKind::NotInstalled), &project);
    assert_eq!(report.problems.len(), 1);
}

#[test]
fn an_interruption_is_not_a_success() {
    let folder = Folder::new();
    let project = folder.project("cap", &[Some((20, 30))]);
    let report = run(&detecting(|_| Err(StageError::Interrupted)), &project);
    assert_eq!(report.problems.len(), 1);
    assert_eq!(report.problems[0].code, ErrorCode::Internal);
    assert!(!report.changed && !report.cancelled);
}

/// Si otro programa edita un texto cada vez que se lee, el resultado no vale: no
/// se puede decir que ya estaba todo hecho.
#[test]
fn a_text_edited_meanwhile_is_left_to_do() {
    let folder = Folder::new();
    let project = folder.project("cap", &[Some((20, 30))]);
    mark(&project, 0, 1);
    let edited = project.clone();
    let times = Mutex::new(0_u8);
    let ocr = fake(StageKind::Ocr, move |_| {
        let mut times = times.lock().unwrap();
        *times += 1;
        let mut workspace = Workspace::default();
        let view = workspace.open(&edited).unwrap();
        let page = workspace.read_page(&view.pages[0].id).unwrap();
        let bbox = Bounds {
            x: 1.0 + f32::from(*times),
            ..page.regions[0].geometry.bbox
        };
        let edit = PageEdit::SetRegionShape {
            region: page.regions[0].id.clone(),
            shape: Shape::Box { bbox },
        };
        let request = EditRequest {
            page: page.id.clone(),
            seen: page.revisions,
            edit,
        };
        workspace.edit(request).unwrap();
        Ok(())
    });
    let report = run(&reading(ocr), &project);
    assert_eq!(report.problems.len(), 1, "{report:?}");
    assert_eq!(report.problems[0].code, ErrorCode::Stale);
    assert!(report.failed.is_empty() && !report.cancelled);
    // Sin nadie más editando, se termina.
    let report = run(&reading(fake(StageKind::Ocr, |_| Ok(()))), &project);
    assert!(report.changed && report.problems.is_empty());
}

#[test]
fn an_incomplete_or_missing_project_is_explained() {
    let folder = Folder::new();
    let project = folder.project("cap", &[Some((20, 30)), None]);
    let orchestrator = detecting(|_| panic!("no se puede detectar un capítulo incompleto"));
    let report = run(&orchestrator, &project);
    assert_eq!(report.problems.len(), 1);
    assert_eq!(report.problems[0].code, ErrorCode::Import);
    let report = run(&orchestrator, &folder.0.join("no-existe.musubi"));
    assert_eq!(report.problems[0].code, ErrorCode::Open);
}

/// Sin los modelos no se pierde nada ni se queda sin explicar. No necesita
/// ninguno instalado.
#[test]
fn missing_models_say_what_to_do() {
    let folder = Folder::new();
    let project = folder.project("cap", &[Some((20, 30)), Some((20, 30))]);
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    orchestrator.register_local_stages(&ModelFolder::new(&folder.0.join("models")).unwrap());
    let report = run(&orchestrator, &project);
    // Una vez, no una por página.
    let [problem] = &report.problems[..] else {
        panic!("{report:?}");
    };
    assert_eq!(problem.code, ErrorCode::Install);
    assert_eq!(
        problem.message,
        "No se buscaron los globos. Faltan los modelos."
    );
    let hint = problem.hint.as_deref();
    assert_eq!(hint, Some("Instálalos y vuelve a detectar."));
    assert!(report.failed.is_empty() && !report.cancelled);
}

/// Cada causa tiene su consejo, y solo se manda instalar cuando sirve.
#[test]
fn every_model_failure_has_its_own_advice() {
    use ModelFailureKind::*;
    let explained = |kind, stage| {
        let failure = ModelFailure::new(kind, "causa del fallo");
        let error = CommandError::model(stage, Some(&failure));
        // Con este código, la pantalla ofrece instalarlos.
        let installs = matches!(kind, NotInstalled | Damaged);
        assert_eq!(error.code == ErrorCode::Install, installs);
        format!("{} {}", error.message, error.hint.unwrap())
    };
    let kinds = [
        NotInstalled,
        Damaged,
        UnsupportedPlatform,
        NotLocal,
        UnsupportedLanguage,
        Other,
    ];
    let texts: BTreeSet<String> = kinds
        .iter()
        .map(|kind| explained(*kind, StageKind::Ocr))
        .collect();
    assert_eq!(texts.len(), kinds.len());
    for kind in kinds {
        let text = explained(kind, StageKind::Ocr);
        assert!(text.starts_with("No se leyó el texto de los globos."));
        assert_eq!(text.contains("causa del fallo"), kind == Other, "{text}");
    }
    let text = explained(NotInstalled, StageKind::Detect);
    assert!(text.starts_with("No se buscaron los globos."));
    assert!(CommandError::model(StageKind::Detect, None).hint.is_some());
}

#[test]
fn the_models_are_found_only_where_musubi_is() {
    let folder = Folder::new();
    let repository = folder.0.join("musubi");
    let build = repository.join("target").join("release");
    fs::create_dir_all(&build).unwrap();
    let executable = build.join("musubi-desktop.exe");
    // Sin ninguna, donde se instalarían junto al programa.
    assert_eq!(find_models(&executable), build.join("models"));
    let add = |parent: &Path| {
        let models = parent.join("models");
        fs::create_dir(&models).unwrap();
        // Una carpeta con ese nombre no basta.
        assert_ne!(find_models(&executable), models);
        fs::write(models.join("manifest.toml"), "").unwrap();
        assert_eq!(find_models(&executable), models);
    };
    add(&repository);
    let beside = build.join("models");
    fs::create_dir(&beside).unwrap();
    assert_eq!(find_models(&executable), repository.join("models"));
    fs::write(beside.join("manifest.toml"), "").unwrap();
    assert_eq!(find_models(&executable), beside);
    // No se sube a carpetas donde otra persona podría escribir.
    let copied = repository.join("copia").join("musubi-desktop.exe");
    assert_eq!(find_models(&copied), copied.with_file_name("models"));
}

#[test]
fn the_progress_counts_pages_first_and_does_not_flood() {
    let page = |number| UnitScope::Page(format!("{number:026}").parse().unwrap());
    let region = |number| UnitScope::Region(format!("{number:026}").parse().unwrap());
    let event = |stage, scope, state, completed, total| ProgressEvent {
        sequence: 0,
        stage,
        unit: UnitKey::new(stage, scope),
        state,
        completed,
        total,
    };
    let step = |stage, settled, total| {
        Some(DetectStep {
            stage,
            settled,
            total,
        })
    };
    use DetectStage::{Balloons, Outlines};
    use StageKind::{BubbleSeg, Detect};
    use UnitProgress::{Confirmed, ModelUnavailable, Planned, Reused, Started};
    let mut counter = Counter::default();
    let mut now = Instant::now();
    let mut count = |event, wait| {
        now += wait;
        counter.count(&event, now)
    };
    // El primer total que se ve es el definitivo.
    let first = event(Detect, page(1), Planned, 0, 1);
    assert_eq!(count(first, PACE), None);
    let second = event(Detect, page(2), Planned, 0, 2);
    assert_eq!(count(second, PACE), None);
    // El primer aviso de cada etapa se ve enseguida.
    let started = event(Detect, page(1), Started, 0, 2);
    assert_eq!(count(started, Duration::ZERO), step(Balloons, 0, 2));
    // Las máscaras de sus textos no cuentan.
    let mask = event(Detect, region(1), Confirmed, 1, 9);
    assert_eq!(count(mask.clone(), Duration::ZERO), None);
    // Lo que no se muestra cuenta igual, y repetir una página, una vez.
    let done = event(Detect, page(1), Confirmed, 2, 9);
    assert_eq!(count(done.clone(), Duration::ZERO), None);
    assert_eq!(count(done, PACE), step(Balloons, 1, 2));
    // El final no espera a la pausa, y se cuenta una vez.
    let reused = event(Detect, page(2), Reused, 9, 9);
    assert_eq!(count(reused, Duration::ZERO), step(Balloons, 2, 2));
    assert_eq!(count(mask, PACE), None);
    let outline = event(BubbleSeg, region(1), Confirmed, 1, 3);
    assert_eq!(count(outline, Duration::ZERO), step(Outlines, 1, 3));
    let unavailable = event(BubbleSeg, region(2), ModelUnavailable, 3, 3);
    assert_eq!(count(unavailable, PACE), None);
    let export = event(StageKind::Export, page(1), Confirmed, 1, 1);
    assert_eq!(count(export, PACE), None);
}

/// Recorrido completo con los modelos, sobre un proyecto que sigue abierto y en el
/// que ya se marcó algo. Necesita los modelos instalados.
#[test]
fn the_installed_models_detect_and_read_the_open_project() {
    let folder = Folder::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let sample = source.join("crates/musubi-vision/src/known/color.png");
    let pages = [fs::read(sample).unwrap(), png(20, 30)];
    let project = folder.project_with("cap", &pages);
    let mut workspace = Workspace::default();
    let before = workspace.open(&project).unwrap();
    // En una esquina, donde no hay ningún texto.
    let page = workspace.read_page(&before.pages[0].id).unwrap();
    let bbox = Bounds {
        x: 1.0,
        y: 1.0,
        width: 12.0,
        height: 12.0,
    };
    let edit = PageEdit::CreateRegion {
        kind: RegionKind::SfxFloating,
        shape: Shape::Box { bbox },
    };
    let mark = EditRequest {
        page: page.id.clone(),
        seen: page.revisions,
        edit,
    };
    let marked = workspace.edit(mark).unwrap().created.unwrap();

    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    orchestrator.register_local_stages(&ModelFolder::new(&source.join("models")).unwrap());
    let steps = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&steps);
    let report = detect_with(
        &orchestrator,
        &project,
        &CancellationToken::new(),
        move |step| seen.lock().unwrap().push(step.stage),
    );
    let expected = Report {
        changed: true,
        ..Report::default()
    };
    assert_eq!(
        report, expected,
        "ejecuta `musubi init-models` en la raíz del repositorio"
    );
    let mut stages = steps.lock().unwrap().clone();
    stages.dedup();
    assert_eq!(
        stages,
        [
            DetectStage::Balloons,
            DetectStage::Outlines,
            DetectStage::Panels,
            DetectStage::Kinds,
            DetectStage::Texts,
        ]
    );

    let after = workspace.refresh(&project).unwrap();
    assert_eq!(after.pages.len(), before.pages.len());
    let page = workspace.read_page(&before.pages[0].id).unwrap();
    assert_eq!(after.pages[0].regions as usize, page.regions.len());
    let (human, found): (Vec<_>, Vec<_>) =
        page.regions.iter().partition(|region| region.id == marked);
    assert_eq!(human[0].kind, RegionKind::SfxFloating);
    assert_eq!(human[0].geometry.bbox, bbox);
    assert!(found.len() >= 2, "{}", found.len());
    let is_read = |text: &SourceText| matches!(text, SourceText::Set { .. });
    assert!(found.iter().all(|region| is_read(&region.source_text)));
    assert_eq!(run(&orchestrator, &project), Report::default());
}
