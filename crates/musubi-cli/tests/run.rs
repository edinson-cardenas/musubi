//! `musubi run` con etapas sintéticas (§5, §6.8).

mod support;

use std::ffi::OsString;
use std::fs;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use musubi_pipeline::{ModelFailure, ModelFailureKind, StageError, StageKind};
use support::*;

const CHILD_FOLDER: &str = "MUSUBI_TEST_RUN_FOLDER";

fn count(log: &[(StageKind, String)], stage: StageKind) -> usize {
    log.iter().filter(|(found, _)| *found == stage).count()
}

/// Ejecuta `action` al empezar la segunda unidad de `ocr`.
fn on_second_ocr(action: impl Fn() -> Result<(), StageError> + Send + Sync + 'static) -> Before {
    let calls = AtomicUsize::new(0);
    Arc::new(move |input| {
        if input.unit.stage == StageKind::Ocr && calls.fetch_add(1, Ordering::SeqCst) == 1 {
            return action();
        }
        Ok(())
    })
}

#[test]
fn a_cancelled_run_is_resumed_without_repeating_what_was_confirmed() {
    let mut workspace = Workspace::new();
    let cancel = workspace.cancel.clone();
    workspace.before = on_second_ocr(move || {
        cancel.cancel();
        Err(StageError::Interrupted)
    });
    let pdf = workspace.path("cap01.pdf");
    let outputs = |arguments| {
        let arguments = with_path(arguments, "--report", workspace.path("informe.json"));
        with_path(with(arguments, &["--draft"]), "--out", pdf.clone())
    };
    let create = outputs(workspace.create());
    let resume = outputs(workspace.resume());

    let stopped = workspace.musubi(&create);
    assert_eq!(stopped.code, 130, "{stopped:?}");
    assert!(stopped.err.contains("Repite la orden"), "{stopped:?}");
    let draft = workspace.path("cap01-BORRADOR.pdf");
    assert!(!draft.exists(), "una ejecución cancelada no exporta");
    let report = workspace.report();
    assert_eq!(report["result"], "cancelled");
    assert_eq!(report["pages"], PAGES);
    assert_eq!(report["draft"], false);
    let done = workspace.take_log();
    assert_eq!(count(&done, StageKind::Ocr), 1);

    // Se vuelve a abrir, sin la carpeta de entrada.
    workspace.cancel = musubi_pipeline::CancellationToken::new();
    workspace.before = Arc::new(|_| Ok(()));
    fs::remove_dir_all(workspace.input()).unwrap();
    let resumed = workspace.musubi(&resume);
    assert_eq!(resumed.code, 0, "{resumed:?}");
    let rest = workspace.take_log();
    assert!(rest.iter().all(|unit| !done.contains(unit)), "{rest:?}");
    assert_eq!(count(&rest, StageKind::Ocr), PAGES - 1);
    assert!(draft.is_file());
    let report = workspace.report();
    assert_eq!(report["result"], "completed");
    assert_eq!(report["draft"], true);
    assert_eq!(report["units"]["executed"], rest.len());

    // Una tercera vez no queda nada por hacer.
    assert_eq!(workspace.musubi(&resume).code, 0);
    assert!(workspace.take_log().is_empty());

    let page = workspace.musubi(&[
        "inspect".into(),
        workspace.project().into(),
        "--page".into(),
        "2".into(),
    ]);
    assert_eq!(page.code, 0, "{page:?}");
    assert!(page.out.starts_with("Página 2 de 3"), "{page:?}");
    assert!(page.out.contains("ocr: 1 vigente\n"), "{page:?}");
}

#[test]
fn a_cancelled_run_without_outputs_also_exits_with_130() {
    let mut workspace = Workspace::new();
    let cancel = workspace.cancel.clone();
    workspace.before = on_second_ocr(move || {
        cancel.cancel();
        Ok(())
    });
    let stopped = workspace.musubi(&workspace.create());
    assert_eq!(stopped.code, 130, "{stopped:?}");
    // El resultado que llega después de cancelar no se confirma.
    workspace.cancel = musubi_pipeline::CancellationToken::new();
    workspace.before = Arc::new(|_| Ok(()));
    workspace.take_log();
    assert_eq!(workspace.musubi(&workspace.resume()).code, 0);
    assert_eq!(count(&workspace.take_log(), StageKind::Ocr), PAGES - 1);
}

/// Proceso hijo de la prueba siguiente: muere a mitad de `ocr`. Sin su
/// variable de entorno no hace nada.
#[test]
#[ignore = "proceso hijo de la prueba de interrupción; lo lanza el padre"]
fn child_that_dies_during_ocr() {
    let Some(folder) = std::env::var_os(CHILD_FOLDER) else {
        return;
    };
    let mut workspace = Workspace::new();
    workspace.before = on_second_ocr(|| std::process::abort());
    let folder = std::path::PathBuf::from(folder);
    workspace.musubi(&create_in(&folder));
    unreachable!("el proceso termina antes");
}

/// Orden que crea y procesa el proyecto de una carpeta de trabajo.
fn create_in(folder: &std::path::Path) -> Vec<OsString> {
    vec![
        "run".into(),
        "--project".into(),
        folder.join(format!("{FOLDER}.musubi")).into(),
        "--input".into(),
        folder.join(FOLDER).into(),
        "--lang".into(),
        "ja".into(),
        "--target".into(),
        "es-419".into(),
    ]
}

#[test]
fn a_killed_process_is_resumed_with_the_same_command() {
    let workspace = Workspace::new();
    let folder = workspace.project().parent().unwrap().to_owned();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_that_dies_during_ocr", "--ignored"])
        .env(CHILD_FOLDER, &folder)
        // Los temporales del hijo, que no llega a borrarlos, quedan dentro.
        .envs(["TMP", "TEMP", "TMPDIR"].map(|name| (name, &folder)))
        .output()
        .unwrap();
    assert!(!child.status.success());

    let resumed = workspace.musubi(&create_in(&folder));
    assert_eq!(resumed.code, 0, "{resumed:?}");
    assert!(resumed.out.contains("Proyecto reanudado"), "{resumed:?}");
    // Solo falta el resto de `ocr` y lo que depende de él.
    let log = workspace.take_log();
    assert_eq!(count(&log, StageKind::Ocr), PAGES - 1);
    assert_eq!(
        count(&log, StageKind::EffectiveClassification),
        PAGES,
        "{log:?}"
    );
    assert_eq!(log.len(), 2 * PAGES - 1, "{log:?}");
}

#[test]
fn repeating_the_command_completes_an_import_that_was_cut_short() {
    let workspace = Workspace::new();
    let arguments = with(workspace.create(), &["--until", "detect"]);
    assert_eq!(workspace.musubi(&arguments).code, 0);
    drop_pages(&workspace.project());
    workspace.take_log();

    // Sin `--input` no se puede completar, y se explica cómo hacerlo.
    let resumed = workspace.musubi(&workspace.resume());
    assert_eq!(resumed.code, 1);
    assert!(resumed.err.contains("--input"), "{resumed:?}");
    let inspected = workspace.musubi(&["inspect".into(), workspace.project().into()]);
    assert_eq!(inspected.code, 0);
    assert!(inspected.out.contains("La importación no terminó"));

    let repeated = workspace.musubi(&arguments);
    assert_eq!(repeated.code, 0, "{repeated:?}");
    assert!(
        repeated
            .out
            .contains("Importación completada con 3 páginas")
    );
    assert_eq!(count(&workspace.take_log(), StageKind::Detect), 2 * PAGES);
}

#[test]
fn starting_at_a_stage_without_its_inputs_explains_what_is_missing() {
    let workspace = Workspace::new();
    let detect = with(workspace.create(), &["--until", "detect"]);
    assert_eq!(workspace.musubi(&detect).code, 0);
    let log = workspace.take_log();
    assert!(log.iter().all(|(stage, _)| *stage == StageKind::Detect));

    let report = with_path(
        workspace.resume(),
        "--report",
        workspace.path("informe.json"),
    );
    let failed = workspace.musubi(&with(report, &["--from", "effective_classification"]));
    assert_eq!(failed.code, 1);
    assert!(
        failed
            .err
            .contains("classify (3 unidades, páginas 1, 2, 3)"),
        "{failed:?}"
    );
    assert!(failed.err.contains("sin --from"), "{failed:?}");
    assert!(workspace.take_log().is_empty());
    let report = workspace.report();
    assert_eq!(report["result"], "error");
    // No se ejecutó nada: no hay contadores, que no es lo mismo que cero.
    assert_eq!(report["pages"], PAGES);
    for empty in ["units", "stages"] {
        assert!(report[empty].is_null(), "{report}");
    }

    // Lo vigente se reutiliza aunque se indique su etapa.
    let again = workspace.musubi(&with(workspace.resume(), &["--from", "detect"]));
    assert_eq!(again.code, 0, "{again:?}");
    assert_eq!(count(&workspace.take_log(), StageKind::Detect), 0);
}

#[test]
fn impossible_options_exit_with_2_and_write_nothing() {
    let mut workspace = Workspace::new();
    fs::write(workspace.path("archivo.txt"), "texto").unwrap();
    fs::create_dir(workspace.path("otra")).unwrap();
    let create = workspace.create();
    let path = |name: &str| workspace.path(name);
    let project = workspace.project();
    let without = |option: &str| {
        let mut arguments = create.clone();
        let index = arguments.iter().position(|found| found == option).unwrap();
        arguments.drain(index..index + 2);
        arguments
    };
    let draft = |out| with_path(with(create.clone(), &["--draft"]), "--out", out);
    let report = |path| with_path(create.clone(), "--report", path);
    let series = |path| with_path(create.clone(), "--series", path);
    let mut cases: Vec<(Vec<OsString>, &str)> = vec![
        (vec!["run".into()], "--project"),
        (without("--project"), "--project"),
        (without("--input"), "--input"),
        (without("--lang"), "--lang"),
        (without("--target"), "--target"),
        (
            with_path(workspace.resume(), "--series", path("s.sqlite")),
            "--input",
        ),
        (with(create.clone(), &["--lang", "ko"]), "--lang"),
        (with(workspace.resume(), &["--from", "nada"]), "--from"),
        (with(create.clone(), &["--draft"]), "--out"),
        (with_path(create.clone(), "--out", path("a.pdf")), "--draft"),
        (
            with(create.clone(), &["--allow-remote-llm"]),
            "--allow-remote-llm",
        ),
        (
            with(create.clone(), &["--from", "ocr", "--until", "detect"]),
            "Intercambia --from y --until",
        ),
        (
            with(create.clone(), &["--until", "clean"]),
            "no está disponible",
        ),
        (with(create.clone(), &["--from", "ocr"]), "sin --from"),
        // Un informe válido tampoco se escribe.
        (
            with(report(path("informe.json")), &["--from", "ocr"]),
            "falta el resultado de detect",
        ),
        (
            with(report(path("informe.json")), &["--until", "clean"]),
            "no está disponible",
        ),
        (with(create.clone(), &["--until", "export"]), "--draft"),
        (draft(path("a.txt")), ".pdf"),
        (draft(path("nueva/a.pdf")), "indica otra en --out"),
        (
            draft(project.join("a.pdf")),
            "--out sustituiría un archivo interno",
        ),
        (
            report(path("nueva/informe.json")),
            "la carpeta del informe no existe",
        ),
        // Una carpeta que no es del proyecto ni de la entrada.
        (report(path("otra")), "la ruta del informe no es válida"),
        (report(workspace.input()), "sustituiría la entrada"),
        (
            report(project.join("project.sqlite")),
            "--report sustituiría un archivo interno",
        ),
        (
            report(path(&format!("{FOLDER}.series.sqlite"))),
            "--report sustituiría un archivo interno",
        ),
        // La entrada solo se lee.
        (
            report(workspace.input().join("4.png")),
            "la carpeta de --input",
        ),
        (
            draft(workspace.input().join("a.pdf")),
            "la carpeta de --input",
        ),
        // El borrador se guarda con otro nombre.
        (
            with_path(draft(path("a.pdf")), "--report", path("a-BORRADOR.pdf")),
            "el mismo archivo",
        ),
        (
            with_path(draft(path("a.pdf")), "--series", path("a-BORRADOR.pdf")),
            "--out sustituiría un archivo interno",
        ),
        (series(project.join("s.sqlite")), "serie"),
    ];
    if cfg!(windows) {
        // La misma carpeta escrita con otras mayúsculas.
        let upper = path(&FOLDER.to_uppercase()).with_extension("MUSUBI");
        cases.push((series(upper.join("s.sqlite")), "serie"));
        cases.push((
            with_path(draft(path("a.pdf")), "--report", path("A-borrador.PDF")),
            "el mismo archivo",
        ));
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let file = path(&format!("s.sqlite{suffix}"));
        let arguments = with_path(series(path("s.sqlite")), "--report", file);
        cases.push((arguments, "sustituiría un archivo interno"));
    }
    let before = workspace.tree();
    for (arguments, expected) in &cases {
        let output = workspace.musubi(arguments);
        assert_eq!(output.code, 2, "{arguments:?}: {output:?}");
        assert!(output.err.contains(expected), "{arguments:?}: {output:?}");
        assert_eq!(workspace.tree(), before, "{arguments:?}");
    }

    // Una etapa remota, con `--local-only` y sin él.
    workspace.stages.push(StageKind::Translate);
    for (flags, expected) in [
        (&["--from", "translate"][..], "no hay autorización"),
        (
            &["--until", "translate", "--local-only"],
            "Quita --local-only",
        ),
    ] {
        let output = workspace.musubi(&with(workspace.create(), flags));
        assert_eq!(output.code, 2, "{output:?}");
        assert!(output.err.contains(expected), "{output:?}");
        assert_eq!(workspace.tree(), before);
    }
    assert!(workspace.take_log().is_empty());
}

#[test]
fn a_run_without_authorization_never_reaches_a_remote_stage() {
    for flags in [&[][..], &["--local-only"]] {
        let mut workspace = Workspace::new();
        workspace
            .stages
            .extend([StageKind::Bible, StageKind::Translate]);
        let output = workspace.musubi(&with(workspace.create(), flags));
        assert_eq!(output.code, 0, "{output:?}");
        let log = workspace.take_log();
        assert!(!log.is_empty());
        assert!(log.iter().all(|(stage, _)| !stage.is_remote()));
    }
}

#[test]
fn a_failed_unit_is_reported_and_retried_the_next_time() {
    let mut workspace = Workspace::new();
    workspace.before = on_second_ocr(|| Err(StageError::Rejected));
    let arguments = with_path(
        workspace.create(),
        "--report",
        workspace.path("informe.json"),
    );
    let failed = workspace.musubi(&arguments);
    assert_eq!(failed.code, 1, "{failed:?}");
    assert!(failed.err.contains("Repite la orden"), "{failed:?}");
    let report = workspace.report();
    assert_eq!(report["result"], "failed_units");
    assert_eq!(report["units"]["failed"], 1);
    let ocr = report["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["stage"] == "ocr")
        .unwrap();
    assert_eq!(ocr["units"]["failed"], 1);
    assert_eq!(ocr["units"]["executed"], PAGES - 1);
    workspace.take_log();

    assert_eq!(workspace.musubi(&arguments).code, 0);
    assert_eq!(count(&workspace.take_log(), StageKind::Ocr), 1);
    assert_eq!(workspace.report()["result"], "completed");
}

/// Repetir la orden no reduce la página: el mensaje lo dice y nombra cuál es.
#[test]
fn a_page_that_a_stage_does_not_admit_is_named_without_advising_to_retry() {
    let mut workspace = Workspace::new();
    let other_fails = Arc::new(AtomicBool::new(false));
    let fails = Arc::clone(&other_fails);
    let calls = AtomicUsize::new(0);
    workspace.before = Arc::new(move |input| {
        if input.unit.stage != StageKind::PanelsOrder {
            return Ok(());
        }
        match (
            calls.fetch_add(1, Ordering::SeqCst) % PAGES,
            fails.load(Ordering::SeqCst),
        ) {
            (1, _) => Err(StageError::ImageTooLarge),
            (2, true) => Err(StageError::Rejected),
            _ => Ok(()),
        }
    });
    let expected = "Error: páginas demasiado grandes:\n  página 2: supera el tamaño que admite la \
                    etapa panels_order\nRepetir la orden no lo resuelve. Para procesarlas, crea \
                    otro proyecto con esas páginas reducidas o divididas en varias. Lo demás \
                    quedó guardado.\n";
    let output = workspace.musubi(&workspace.create());
    assert_eq!((output.code, output.err.as_str()), (1, expected));

    // Con otro fallo, para ese sí se aconseja repetir.
    other_fails.store(true, Ordering::SeqCst);
    let mut create = workspace.create();
    create[2] = workspace.path("otro.musubi").into();
    let output = workspace.musubi(&create);
    assert_eq!(output.code, 1);
    let rest = output.err.strip_prefix(expected).unwrap();
    assert!(rest.contains("Repite la orden"), "{output:?}");
}

/// Etapa cuyo modelo no se puede usar mientras `missing` sea cierto.
fn without_ocr_model(missing: &Arc<AtomicBool>) -> Workspace {
    let mut workspace = Workspace::new();
    let missing = Arc::clone(missing);
    workspace.before = Arc::new(move |input| {
        if input.unit.stage == StageKind::Ocr && missing.load(Ordering::SeqCst) {
            return Err(StageError::ModelUnavailable);
        }
        Ok(())
    });
    workspace
}

/// Un modelo que no se puede cargar es un error; cuando se resuelve, la misma
/// orden sigue.
#[test]
fn a_model_that_does_not_load_is_an_error_and_the_run_can_be_resumed() {
    let missing = Arc::new(AtomicBool::new(true));
    let workspace = without_ocr_model(&missing);
    let arguments = with_path(
        workspace.create(),
        "--report",
        workspace.path("informe.json"),
    );
    let output = workspace.musubi(&arguments);
    let expected = "La etapa ocr no está disponible: no se pudo cargar su modelo. Lo demás quedó \
                    guardado. Cuando lo resuelvas, repite la orden: seguirá donde se quedó.\n";
    assert_eq!((output.code, output.err.as_str()), (1, expected));
    let shown = "ocr: 3 a la espera de su modelo";
    assert!(output.out.contains(shown), "{output:?}");
    let report = workspace.report();
    assert_eq!(report["result"], "model_unavailable");
    assert_eq!(report["units"]["model_unavailable"], PAGES);
    assert_eq!(report["units"]["failed"], 0);
    workspace.take_log();

    missing.store(false, Ordering::SeqCst);
    assert_eq!(workspace.musubi(&arguments).code, 0);
    let log = workspace.take_log();
    assert_eq!(count(&log, StageKind::Ocr), PAGES);
    assert_eq!(count(&log, StageKind::Detect), 0);
    assert_eq!(workspace.report()["result"], "completed");
}

/// Lo que falta por instalar, o no existe para el sistema, solo es un error si
/// se piden etapas concretas. El consejo es el que resuelve cada causa.
#[test]
fn each_model_failure_has_its_code_and_its_advice() {
    use ModelFailureKind::*;
    let here = " Hazlo en la carpeta de Musubi, no en la del capítulo, y repite";
    let mut workspace = without_ocr_model(&Arc::new(AtomicBool::new(true)));
    assert_eq!(workspace.musubi(&workspace.create()).code, 1);
    for (kind, code, advice) in [
        (NotInstalled, 0, here),
        (Damaged, 1, here),
        (UnsupportedPlatform, 0, "\n"),
        (UnsupportedLanguage, 0, " Lo demás quedó guardado.\n"),
        (NotLocal, 1, " Copia Musubi y su carpeta models a un disco"),
        (Other, 1, " Lo demás quedó guardado."),
    ] {
        workspace.model_failure = Some(ModelFailure::new(kind, "causa"));
        let expected = format!("La etapa ocr no está disponible: causa.{advice}");
        let output = workspace.musubi(&workspace.resume());
        assert_eq!(output.code, code, "{output:?}");
        let (shown, silent) = if code == 0 {
            (&output.out, &output.err)
        } else {
            (&output.err, &output.out)
        };
        assert!(shown.contains(&expected), "{output:?}");
        assert!(!silent.contains("causa"), "{output:?}");

        let output = workspace.musubi(&with(workspace.resume(), &["--until", "ocr"]));
        assert_eq!(output.code, 1, "{output:?}");
        assert!(output.err.contains(&expected), "{output:?}");
        let output = workspace.musubi(&with(workspace.resume(), &["--until", "classify"]));
        assert_eq!(output.code, 0, "{output:?}");
    }
}

/// El relleno solo necesita su modelo en algunas páginas: se dice en cuántas, y las demás
/// se limpian.
#[test]
fn the_pages_that_need_the_fill_model_are_counted_and_the_others_are_cleaned() {
    let missing = Arc::new(AtomicUsize::new(1));
    let mut workspace = Workspace::new();
    workspace.stages.push(StageKind::Clean);
    workspace.model_failure = Some(ModelFailure::new(ModelFailureKind::NotInstalled, "causa"));
    let left = Arc::clone(&missing);
    workspace.before = Arc::new(move |input| {
        let needs_model = input.unit.stage == StageKind::Clean
            && left
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok();
        if needs_model {
            Err(StageError::ModelUnavailable)
        } else {
            Ok(())
        }
    });
    let report = |arguments| with_path(arguments, "--report", workspace.path("informe.json"));
    let advice = "el modelo de relleno: causa. Hazlo en la carpeta de Musubi, no en la del \
                  capítulo, y repite";

    let output = workspace.musubi(&report(workspace.create()));
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    let shown = "clean: 2 procesadas, 1 a la espera de su modelo\n";
    assert!(output.out.contains(shown), "{output:?}");
    let explained = format!("1 página no se limpió porque necesita {advice}");
    assert!(output.out.contains(&explained), "{output:?}");
    assert_eq!(workspace.report()["result"], "completed");
    assert_eq!(workspace.report()["units"]["model_unavailable"], 1);
    workspace.take_log();

    // Es un error si se pide la etapa.
    missing.store(1, Ordering::SeqCst);
    let until = with(report(workspace.resume()), &["--until", "clean"]);
    let output = workspace.musubi(&until);
    assert_eq!(output.code, 1);
    assert!(output.err.starts_with(&explained), "{output:?}");
    assert_eq!(workspace.report()["result"], "model_unavailable");

    // Con el modelo solo queda esa.
    let output = workspace.musubi(&until);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    assert_eq!(count(&workspace.take_log(), StageKind::Clean), 1);

    // En las tres.
    missing.store(PAGES, Ordering::SeqCst);
    let mut create = workspace.create();
    create[2] = workspace.path("otro.musubi").into();
    let output = workspace.musubi(&create);
    let explained = format!("3 páginas no se limpiaron porque necesitan {advice}");
    assert!(output.out.contains(&explained), "{output:?}");
}

#[test]
fn an_input_that_does_not_match_leaves_the_project_as_it_was() {
    let workspace = Workspace::new();
    assert_eq!(workspace.musubi(&workspace.create()).code, 0);
    workspace.take_log();
    write_png(&workspace.input().join("otra.png"), 50, 50);
    let output = workspace.musubi(&workspace.create());
    assert_eq!(output.code, 1);
    assert!(
        output.err.contains("tiene 3 páginas y la entrada, 4"),
        "{output:?}"
    );
    assert!(output.err.contains("No se cambió nada"), "{output:?}");
    assert!(workspace.take_log().is_empty());
}

#[test]
fn the_report_and_the_messages_contain_nothing_private() {
    let mut workspace = Workspace::new();
    let run = with_path(
        workspace.create(),
        "--report",
        workspace.path("informe.json"),
    );
    assert_eq!(workspace.musubi(&run).code, 0);
    // El proyecto sí contiene los textos: la prueba no pasa en vacío.
    let project = musubi_pipeline::open_project(&workspace.project()).unwrap();
    let content = project.load().unwrap().0;
    assert_eq!(content.notes.len(), PAGES);
    let region = &content.pages[0].regions[0];
    assert_eq!(region.source_text().value().unwrap().as_str(), SCRIPT);
    assert_eq!(region.translation().value().unwrap().as_str(), TRANSLATION);
    drop((project, content));

    let mut shown = vec![fs::read_to_string(workspace.path("informe.json")).unwrap()];
    let inspect = |page: Option<&str>| {
        let mut arguments: Vec<OsString> = vec!["inspect".into(), workspace.project().into()];
        arguments.extend(
            page.into_iter()
                .flat_map(|page| ["--page".into(), page.into()]),
        );
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 0, "{output:?}");
        output.out + &output.err
    };
    shown.push(inspect(None));
    shown.push(inspect(Some("1")));
    assert!(shown[1].contains("3 notas"), "{}", shown[1]);
    let report = workspace.report();
    assert_eq!(report["format_version"], 1);
    let unavailable = report["unavailable_stages"].as_array().unwrap();
    assert!(unavailable.contains(&"bible".into()));
    assert!(!unavailable.contains(&"ocr".into()));

    // Tampoco al fallar la importación, una unidad o todas a la vez.
    let resumed = workspace.musubi(&run);
    shown.push(resumed.out + &resumed.err);
    fs::write(workspace.input().join(format!("{FILE}-2.png")), "roto").unwrap();
    let mismatch = workspace.musubi(&run);
    assert_eq!(mismatch.code, 1);
    // Quien importa necesita saber qué archivo arreglar, pero solo eso y solo
    // en pantalla: ni el informe ni `inspect` lo conocen.
    let name = format!("página 2, \"{FILE}-2.png\"");
    assert!(mismatch.err.contains(&name), "{mismatch:?}");
    shown.push(mismatch.out + &mismatch.err.replace(&name, ""));
    shown.push(fs::read_to_string(workspace.path("informe.json")).unwrap());
    let other = workspace.path("otro.musubi");
    let mut import = workspace.create();
    import[2] = other.into();
    let broken = workspace.musubi(&import);
    assert_eq!(broken.code, 1);
    assert!(broken.err.contains(&name), "{broken:?}");
    shown.push(broken.out + &broken.err.replace(&name, ""));
    shown.push(fs::read_to_string(workspace.path("informe.json")).unwrap());
    let inspected = workspace.musubi(&["inspect".into(), import[2].clone()]);
    assert!(inspected.out.contains("sin importar"), "{inspected:?}");
    shown.push(inspected.out + &inspected.err);

    workspace.before = Arc::new(|_| Err(StageError::Rejected));
    drop_pages(&workspace.project());
    fs::remove_file(workspace.input().join(format!("{FILE}-2.png"))).unwrap();
    let failed = workspace.musubi(&run);
    assert_eq!(failed.code, 1);
    shown.push(failed.out + &failed.err);
    assert_eq!(workspace.report()["result"], "failed_units");
    shown.push(fs::read_to_string(workspace.path("informe.json")).unwrap());

    // `DESK` es el nombre de la carpeta de trabajo: vale con cualquier
    // separador y con la ruta abreviada.
    for text in &shown {
        for private in [SCRIPT, TRANSLATION, NOTE, FILE, FOLDER, DESK] {
            assert!(!text.contains(private), "{private} aparece en {text}");
        }
    }
}

/// Proceso hijo de la prueba siguiente.
#[test]
#[ignore = "proceso hijo de la prueba del aviso de pánico; lo lanza el padre"]
fn child_that_panics_with_private_text() {
    if std::env::var_os(CHILD_FOLDER).is_some() {
        musubi_cli::hide_panic_messages();
        panic!("{SCRIPT}");
    }
}

#[test]
fn a_panic_does_not_show_its_message() {
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_that_panics_with_private_text",
            "--ignored",
            "--nocapture",
        ])
        .env(CHILD_FOLDER, "")
        .output()
        .unwrap();
    assert!(!child.status.success());
    let err = String::from_utf8_lossy(&child.stderr);
    // Solo el nombre del archivo, sin la ruta del equipo que compiló.
    assert!(err.contains("Error interno de Musubi (run.rs:"), "{err}");
    assert!(!err.contains(SCRIPT), "{err}");
    assert!(!String::from_utf8_lossy(&child.stdout).contains(SCRIPT));
}

#[test]
fn a_onedrive_folder_is_only_a_warning() {
    let mut workspace = Workspace::new();
    let root = workspace.project().parent().unwrap().to_owned();
    workspace.synced = vec![root];
    let output = workspace.musubi(&workspace.create());
    assert_eq!(output.code, 0, "{output:?}");
    assert_eq!(output.err.matches("Aviso").count(), 1, "{output:?}");
    let inspected = workspace.musubi(&["inspect".into(), workspace.project().into()]);
    assert_eq!(inspected.code, 0);
    assert!(inspected.err.contains("OneDrive"));

    // La serie avisa aparte si solo ella está ahí.
    let mut workspace = Workspace::new();
    workspace.synced = vec![workspace.path("nube")];
    let series = workspace.path("nube").join("serie.sqlite");
    let output = workspace.musubi(&with_path(workspace.create(), "--series", series));
    assert_eq!(output.code, 0, "{output:?}");
    assert!(output.err.contains("La serie está"), "{output:?}");
    assert_eq!(output.err.matches("Aviso").count(), 1);
}

/// El resolutor de rutas de las pruebas falla si recibe una de red.
#[cfg(windows)]
#[test]
fn a_network_path_is_rejected_before_writing_or_asking_the_server() {
    let workspace = Workspace::new();
    let before = workspace.tree();
    for network in [
        r"\\servidor.invalid\manga\cap01.musubi",
        r"//servidor.invalid/manga/cap01.musubi",
        r"\\?\UNC\servidor.invalid\manga\cap01.musubi",
        r"\\?\unc\servidor.invalid\manga\cap01.musubi",
        r"\??\UNC\servidor.invalid\manga\cap01.musubi",
        r"\\?\GLOBALROOT\Device\Mup\servidor.invalid\manga\cap01.musubi",
        r"\\.\GLOBALROOT\Device\Mup\servidor.invalid\manga\cap01.musubi",
    ] {
        let mut project = workspace.create();
        project[2] = network.into();
        let series = with_path(workspace.create(), "--series", network.into());
        for arguments in [project, series, vec!["inspect".into(), network.into()]] {
            let output = workspace.musubi(&arguments);
            assert_eq!(output.code, 2, "{output:?}");
            assert!(output.err.contains("ruta de red"), "{output:?}");
            assert_eq!(workspace.tree(), before);
        }
    }
}

/// Cada orden falla por otra opción, después de comparar la ruta de red y
/// antes de usarla.
#[cfg(windows)]
#[test]
fn network_inputs_and_destinations_are_compared_without_asking_the_server() {
    let workspace = Workspace::new();
    let before = workspace.tree();
    let network = |name: &str| std::path::PathBuf::from(r"\\servidor.invalid\manga").join(name);
    let internal = workspace.project().join("project.sqlite");
    let mut input = with_path(workspace.create(), "--report", internal.clone());
    input[4] = network("cap01").into();
    let mut inside = with_path(workspace.create(), "--report", network("cap01/1.png"));
    inside[4] = network("cap01").into();
    let draft = |out| with_path(with(workspace.create(), &["--draft"]), "--out", out);
    for (arguments, expected) in [
        (input, "--report sustituiría"),
        (inside, "la carpeta de --input"),
        (
            with_path(draft(network("a.pdf")), "--report", internal),
            "--report sustituiría",
        ),
        (
            with_path(
                draft(workspace.path("nueva/a.pdf")),
                "--report",
                network("informe.json"),
            ),
            "indica otra en --out",
        ),
    ] {
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 2, "{output:?}");
        assert!(output.err.contains(expected), "{output:?}");
        assert_eq!(workspace.tree(), before);
    }
}

/// Sin consultarla no se sabe si lleva a un archivo que hay que proteger.
#[cfg(windows)]
#[test]
fn a_device_path_is_rejected_in_every_option() {
    let workspace = Workspace::new();
    let device = |path: std::path::PathBuf| {
        let mut device = OsString::from(r"\\.\");
        device.push(path);
        std::path::PathBuf::from(device)
    };
    let mut input = workspace.create();
    input[4] = device(workspace.input()).into();
    let report = |path| with_path(workspace.create(), "--report", path);
    let draft = with(workspace.create(), &["--draft"]);
    let before = workspace.tree();
    for (arguments, expected) in [
        (input, "--input es una ruta de dispositivo"),
        (
            report(device(workspace.input().join("1.png"))),
            "--report es una ruta de dispositivo",
        ),
        // Con estas barras no se reconoce como `\\?\C:\`.
        (
            report(format!("//?/{}", workspace.input().join("1.png").display()).into()),
            "--report es una ruta de dispositivo",
        ),
        (
            report(r"\??\UNC\servidor.invalid\manga\informe.json".into()),
            "--report es una ruta de dispositivo",
        ),
        (
            with_path(draft, "--out", device(workspace.path("a.pdf"))),
            "--out es una ruta de dispositivo",
        ),
    ] {
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 2, "{output:?}");
        assert!(output.err.contains(expected), "{output:?}");
        assert_eq!(workspace.tree(), before);
    }
}

/// Sobre un proyecto que ya existe: todas las carpetas de destino existen y
/// solo lo impide la comparación.
#[test]
fn saved_files_never_replace_the_ones_of_an_existing_project() {
    let workspace = Workspace::new();
    let series = workspace.path("serie.sqlite");
    let create = with_path(workspace.create(), "--series", series.clone());
    assert_eq!(workspace.musubi(&create).code, 0);
    // Sin `--series`, la que corresponde al proyecto por su nombre.
    let default_series = workspace.path(&format!("{FOLDER}.series.sqlite"));
    fs::copy(&series, &default_series).unwrap();
    workspace.take_log();
    let project = workspace.project();
    let database = project.join("project.sqlite");
    let pages = project.join("pages");
    let page = workspace.input().join(format!("{FILE}-1.png"));
    let content =
        || [&database, &series, &default_series, &page].map(|file| fs::read(file).unwrap());
    let (before, tree) = (content(), workspace.tree());

    let report = |arguments, path| with_path(arguments, "--report", path);
    let draft = |arguments, path| with_path(with(arguments, &["--draft"]), "--out", path);
    let internal = "sustituiría un archivo interno";
    let input = "está dentro de la carpeta de --input";
    let resume = || workspace.resume();
    let mut cases = vec![
        (report(resume(), database.clone()), internal),
        (report(resume(), project.join("informe.json")), internal),
        (report(resume(), pages.join("informe.json")), internal),
        (report(resume(), project.clone()), internal),
        (report(resume(), default_series.clone()), internal),
        (draft(resume(), project.join("a.pdf")), internal),
        (draft(resume(), pages.join("a.pdf")), internal),
        (
            report(resume(), project.join("exports").join("..").join("a.json")),
            internal,
        ),
        (report(create.clone(), page.clone()), input),
        (
            draft(create.clone(), workspace.input().join("a.pdf")),
            input,
        ),
    ];
    for suffix in ["", "-wal", "-shm"] {
        let file = workspace.path(&format!("serie.sqlite{suffix}"));
        cases.push((report(create.clone(), file), internal));
    }
    for (arguments, expected) in cases {
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 2, "{arguments:?}: {output:?}");
        assert!(output.err.contains(expected), "{arguments:?}: {output:?}");
        assert_eq!(content(), before, "{arguments:?}");
        assert_eq!(workspace.tree(), tree, "{arguments:?}");
    }

    // En `exports` sí se puede guardar.
    let exports = project.join("exports");
    let saved = draft(
        report(resume(), exports.join("informe.json")),
        exports.join("a.pdf"),
    );
    let output = workspace.musubi(&saved);
    assert_eq!(output.code, 0, "{output:?}");
    assert!(exports.join("informe.json").is_file());
    assert!(exports.join("a-BORRADOR.pdf").is_file());
    assert_eq!(content(), before);
}

/// `exports` solo exime de estar dentro del proyecto.
#[test]
fn exports_does_not_exempt_the_input_nor_a_link() {
    let workspace = Workspace::new();
    let input = with(workspace.create(), &["--until", "detect"]);
    assert_eq!(workspace.musubi(&input).code, 0);
    let exports = workspace.project().join("exports");
    let database = workspace.project().join("project.sqlite");
    let before = fs::read(&database).unwrap();
    let rejected = |arguments: &[OsString], expected: &str| {
        let tree = workspace.tree();
        let output = workspace.musubi(arguments);
        assert_eq!(output.code, 2, "{output:?}");
        assert!(output.err.contains(expected), "{output:?}");
        assert_eq!(workspace.tree(), tree);
        assert_eq!(fs::read(&database).unwrap(), before);
    };

    // Las páginas de entrada están en `exports`.
    let pages = exports.join("paginas");
    fs::create_dir(&pages).unwrap();
    let page = pages.join("1.png");
    write_png(&page, 100, 80);
    let mut arguments = with_path(workspace.create(), "--report", page);
    arguments[4] = pages.clone().into();
    rejected(&arguments, "--report está dentro de la carpeta de --input");
    fs::remove_dir_all(&pages).unwrap();

    // `exports` lleva a la raíz del proyecto.
    fs::remove_dir(&exports).unwrap();
    link_folder(&exports, &workspace.project());
    let internal = "--report sustituiría un archivo interno";
    for name in ["project.sqlite", "informe.json"] {
        let arguments = with_path(workspace.resume(), "--report", exports.join(name));
        rejected(&arguments, internal);
    }
    remove_link(&exports);
    // Tampoco exime un archivo con ese nombre.
    fs::write(&exports, "texto").unwrap();
    let arguments = with_path(workspace.resume(), "--report", exports.clone());
    rejected(&arguments, internal);
}

/// Al reanudar no se sabe cuál es la serie: se reconoce por su contenido.
#[test]
fn an_existing_database_is_never_replaced() {
    let workspace = Workspace::new();
    let series = workspace.path("serie.sqlite");
    let create = with_path(workspace.create(), "--series", series.clone());
    assert_eq!(workspace.musubi(&create).code, 0);
    workspace.take_log();
    let draft = workspace.path("a-BORRADOR.pdf");
    fs::copy(&series, &draft).unwrap();
    // Una carpeta ocupa el nombre de otro borrador: no se sabe qué es.
    fs::create_dir(workspace.path("b-BORRADOR.pdf")).unwrap();
    let report = |path| with_path(workspace.resume(), "--report", path);
    let out = |name| {
        let arguments = with(workspace.resume(), &["--draft"]);
        with_path(arguments, "--out", workspace.path(name))
    };
    let rejected = |arguments: &[OsString], expected: &str| {
        let before = (
            workspace.tree(),
            [&series, &draft].map(|file| fs::read(file).unwrap()),
        );
        let output = workspace.musubi(arguments);
        assert_eq!(output.code, 2, "{output:?}");
        assert!(output.err.contains(expected), "{output:?}");
        let after = (
            workspace.tree(),
            [&series, &draft].map(|file| fs::read(file).unwrap()),
        );
        assert!(before == after, "{arguments:?}");
    };
    rejected(&report(series.clone()), "--report sustituiría una base");
    rejected(&out("a.pdf"), "--out sustituiría una base");
    rejected(
        &out("b.pdf"),
        "no se puede leer lo que ya existe en la ruta de --out",
    );

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Otro programa tiene el archivo abierto en exclusiva.
        let path = workspace.path("ocupado.json");
        fs::write(&path, "{}").unwrap();
        let arguments = report(path.clone());
        let mut options = fs::OpenOptions::new();
        let busy = options.read(true).share_mode(0).open(&path).unwrap();
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 2, "{output:?}");
        assert!(output.err.contains("no se puede leer"), "{output:?}");
        drop(busy);
        assert_eq!(fs::read(&path).unwrap(), b"{}");
    }
    assert!(workspace.take_log().is_empty());

    // Cualquier otro archivo sí, aunque sea más corto que la firma.
    for content in ["", "SQLite format 3", "SQLite format 3.\n y algo más"] {
        fs::write(workspace.path("informe.json"), content).unwrap();
        let output = workspace.musubi(&report(workspace.path("informe.json")));
        assert_eq!(output.code, 0, "{output:?}");
        assert_eq!(workspace.report()["result"], "completed");
    }
}

/// Al comparar las rutas no siempre se sabe que dos llevan al mismo archivo,
/// como `C:\\` y `\\\\localhost\\C$`: el original se reconoce por su contenido.
#[test]
fn an_original_is_never_replaced() {
    let workspace = Workspace::new();
    assert_eq!(workspace.musubi(&workspace.create()).code, 0);
    let report = |name| with_path(workspace.resume(), "--report", workspace.path(name));
    let out = |name| {
        let arguments = with(workspace.resume(), &["--draft"]);
        with_path(arguments, "--out", workspace.path(name))
    };
    let page = workspace.input().join(format!("{FILE}-1.png"));
    let late = [vec![b'\n'; 1019], b"%PDF-1.7".to_vec()].concat();
    for original in [
        b"%PDF-1.7\n".to_vec(),
        late,
        // Que otro PDF hable de los borradores no lo convierte en uno.
        b"%PDF-1.7\n(BORRADOR) (Musubi)".to_vec(),
        fs::read(page).unwrap(),
        b"\xFF\xD8\xFF\xE0".to_vec(),
        b"RIFF\x10\0\0\0WEBPVP8 ".to_vec(),
    ] {
        let path = workspace.path("cap-BORRADOR.pdf");
        fs::write(&path, &original).unwrap();
        let before = workspace.tree();
        for (option, arguments) in [
            ("report", report("cap-BORRADOR.pdf")),
            ("out", out("cap.pdf")),
        ] {
            let output = workspace.musubi(&arguments);
            assert_eq!(output.code, 2, "{output:?}");
            let message = format!("--{option} sustituiría un PDF o una imagen");
            assert!(output.err.contains(&message), "{output:?}");
            assert_eq!(fs::read(&path).unwrap(), original);
            assert_eq!(workspace.tree(), before);
        }
    }

    // Un borrador anterior sí se sustituye, y un informe también.
    fs::remove_file(workspace.path("cap-BORRADOR.pdf")).unwrap();
    for _ in 0..2 {
        let arguments = with_path(out("cap.pdf"), "--report", workspace.path("informe.json"));
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 0, "{output:?}");
        assert!(output.out.contains("Borrador exportado"), "{output:?}");
    }
}

/// La tabla de objetos separa el título del borrador del final del archivo, y
/// crece con las páginas.
#[test]
fn a_draft_with_many_pages_is_replaced() {
    let mut workspace = Workspace::new();
    workspace.stages.clear();
    for page in PAGES + 1..=150 {
        write_png(&workspace.input().join(format!("{page}.png")), 9, 9);
    }
    let arguments = with(workspace.create(), &["--draft"]);
    let arguments = with_path(arguments, "--out", workspace.path("cap.pdf"));
    for summary in ["Proyecto creado con 150", "Proyecto reanudado con 150"] {
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 0, "{output:?}");
        assert!(output.out.starts_with(summary), "{output:?}");
        assert!(output.out.contains("Borrador exportado"), "{output:?}");
    }
    let draft = fs::read(workspace.path("cap-BORRADOR.pdf")).unwrap();
    let title = b"(Musubi - BORRADOR)";
    let end = &draft[draft.len() - 2048..];
    let is_near_the_end = end.windows(title.len()).any(|window| window == title);
    assert!(!is_near_the_end, "hacen falta más páginas");
}

#[test]
fn a_reused_default_series_is_announced_only_when_the_project_is_created() {
    let notice = "se reutiliza la serie que ya existía";
    let workspace = Workspace::new();
    let arguments = with(workspace.create(), &["--until", "detect"]);
    let run = |expected: &str, announced: bool| {
        let output = workspace.musubi(&arguments);
        assert_eq!(output.code, 0, "{output:?}");
        assert!(output.out.contains(expected), "{output:?}");
        assert_eq!(output.err.contains(notice), announced, "{output:?}");
    };
    run("Proyecto creado", false);
    run("Proyecto reanudado", false);
    drop_pages(&workspace.project());
    run("Importación completada", false);
    run("Proyecto reanudado", false);
    // Otro proyecto con el mismo nombre.
    remove_project(&workspace.project());
    run("Proyecto creado", true);
}

#[test]
fn a_folder_with_unsupported_images_says_how_many_there_are() {
    let workspace = Workspace::new();
    for name in ["a.tiff", "b.gif"] {
        fs::write(workspace.input().join(name), "").unwrap();
    }
    fs::write(workspace.input().join("notas.txt"), "").unwrap();
    let before = workspace.tree();
    let output = workspace.musubi(&workspace.create());
    assert_eq!(output.code, 1, "{output:?}");
    assert!(
        output.err.contains("2 archivos de formatos no admitidos"),
        "{output:?}"
    );
    assert_eq!(workspace.tree(), before);
}

#[test]
fn a_closed_output_does_not_stop_the_work_or_lose_the_counters() {
    let mut workspace = Workspace::new();
    workspace.closed = true;
    let arguments = with_path(
        workspace.create(),
        "--report",
        workspace.path("informe.json"),
    );
    let arguments = with_path(
        with(arguments, &["--draft"]),
        "--out",
        workspace.path("a.pdf"),
    );
    assert_eq!(workspace.musubi(&arguments).code, 0);
    let executed = workspace.take_log().len();
    assert!(executed > 0);
    let report = workspace.report();
    assert_eq!(report["result"], "completed");
    assert_eq!(report["units"]["executed"], executed);
    assert_eq!(report["draft"], true);
    assert!(workspace.path("a-BORRADOR.pdf").is_file());
    // Lo que se pide a `inspect` es justo esa salida.
    let inspected = workspace.musubi(&["inspect".into(), workspace.project().into()]);
    assert_eq!(inspected.code, 1);
}

#[test]
fn an_interrupted_run_is_an_error_without_a_draft() {
    let mut workspace = Workspace::new();
    workspace.before = on_second_ocr(|| Err(StageError::Interrupted));
    let arguments = with_path(
        workspace.create(),
        "--report",
        workspace.path("informe.json"),
    );
    let arguments = with_path(
        with(arguments, &["--draft"]),
        "--out",
        workspace.path("a.pdf"),
    );
    let output = workspace.musubi(&arguments);
    assert_eq!(output.code, 1, "{output:?}");
    assert!(output.err.contains("se interrumpió"), "{output:?}");
    let report = workspace.report();
    assert_eq!(report["result"], "interrupted");
    assert_eq!(report["units"]["interrupted"], 1);
    assert_eq!(report["draft"], false);
    assert!(!workspace.path("a-BORRADOR.pdf").exists());
}

#[test]
fn a_draft_is_exported_when_units_fail_and_a_failed_draft_keeps_the_counters() {
    let mut workspace = Workspace::new();
    workspace.before = on_second_ocr(|| Err(StageError::Rejected));
    let arguments = |arguments| {
        let arguments = with_path(arguments, "--report", workspace.path("informe.json"));
        with_path(
            with(arguments, &["--draft"]),
            "--out",
            workspace.path("a.pdf"),
        )
    };
    let (create, resume) = (arguments(workspace.create()), arguments(workspace.resume()));
    let output = workspace.musubi(&create);
    assert_eq!(output.code, 1, "{output:?}");
    let draft = workspace.path("a-BORRADOR.pdf");
    assert!(draft.is_file());
    let report = workspace.report();
    assert_eq!(report["result"], "failed_units");
    assert_eq!(report["draft"], true);

    fs::remove_file(&draft).unwrap();
    workspace.before = Arc::new(|_| Ok(()));
    let outside = |_: &musubi_pipeline::PageContent| {
        vec![musubi_pipeline::DraftLabel {
            text: String::new(),
            x: f32::NAN,
            y: 0.0,
        }]
    };
    let output = workspace.musubi_with(&resume, &outside);
    assert_eq!(output.code, 1, "{output:?}");
    let report = workspace.report();
    assert_eq!(report["result"], "error");
    assert_eq!(report["draft"], false);
    // El `ocr` que faltaba.
    assert_eq!(report["units"]["executed"], 1, "{report}");
    assert!(!draft.exists());
}

/// El binario lee las variables del equipo; las demás pruebas no.
#[test]
fn the_binary_warns_with_each_onedrive_variable() {
    let folder = tempfile::tempdir().unwrap();
    let variables = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];
    let inspect = |variable: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_musubi"));
        command
            .arg("inspect")
            .arg(folder.path().join("cap01.musubi"));
        for name in variables {
            command.env_remove(name);
        }
        if let Some(variable) = variable {
            command.env(variable, folder.path());
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stderr).unwrap()
    };
    assert!(!inspect(None).contains("Aviso"));
    for variable in variables {
        let err = inspect(Some(variable));
        assert!(err.contains("carpeta de OneDrive"), "{variable}: {err}");
    }
}

/// Con la salida de error rota, un evento del registro no puede detener el
/// trabajo.
#[test]
fn the_binary_works_when_nobody_reads_its_log() {
    let workspace = Workspace::new();
    let arguments = with_path(
        workspace.create(),
        "--report",
        workspace.path("informe.json"),
    );
    let run = |stderr: std::process::Stdio| {
        Command::new(env!("CARGO_BIN_EXE_musubi"))
            // En otra podría estar instalado el detector.
            .current_dir(workspace.input())
            .args(&arguments)
            .env("RUST_LOG", "debug")
            .stderr(stderr)
            .output()
            .unwrap()
    };
    // Nadie la lee desde antes de empezar.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = run(writer.into());
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report = workspace.report();
    assert_eq!(report["result"], "completed");
    assert_eq!(report["pages"], PAGES);

    // El registro sí tenía algo que escribir.
    let output = run(std::process::Stdio::piped());
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(log.contains("CLI iniciada"), "{log}");
}

#[test]
fn cancelling_the_import_creates_nothing() {
    let workspace = Workspace::new();
    workspace.cancel.cancel();
    let arguments = with_path(
        workspace.create(),
        "--report",
        workspace.path("informe.json"),
    );
    let mut before = workspace.tree();
    let output = workspace.musubi(&arguments);
    assert_eq!(output.code, 130, "{output:?}");
    let report = workspace.report();
    assert_eq!(report["result"], "cancelled");
    // No se llegó a abrir ningún proyecto, que no es lo mismo que cero.
    for empty in ["pages", "units", "stages"] {
        assert!(report[empty].is_null(), "{report}");
    }
    let path = workspace.path("informe.json");
    let length = fs::metadata(&path).unwrap().len();
    before.push((path, length));
    before.sort();
    assert_eq!(workspace.tree(), before, "ni proyecto ni serie");
}

#[test]
fn cancelling_the_draft_keeps_the_counters_and_saves_no_pdf() {
    let workspace = Workspace::new();
    let arguments = with_path(
        workspace.create(),
        "--report",
        workspace.path("informe.json"),
    );
    let arguments = with_path(
        with(arguments, &["--draft"]),
        "--out",
        workspace.path("a.pdf"),
    );
    let pages = AtomicUsize::new(0);
    let cancel = |_: &musubi_pipeline::PageContent| {
        pages.fetch_add(1, Ordering::SeqCst);
        workspace.cancel.cancel();
        Vec::new()
    };
    let output = workspace.musubi_with(&arguments, &cancel);
    assert_eq!(output.code, 130, "{output:?}");
    assert_eq!(pages.into_inner(), 1, "se detiene en la primera página");
    assert!(!workspace.path("a-BORRADOR.pdf").exists());
    let report = workspace.report();
    assert_eq!(report["result"], "cancelled");
    assert_eq!(report["draft"], false);
    let executed = workspace.take_log().len();
    assert!(executed > 0);
    assert_eq!(report["units"]["executed"], executed);
}

#[test]
fn a_report_that_cannot_be_saved_does_not_lose_the_work() {
    for cancelled in [false, true] {
        let mut workspace = Workspace::new();
        let folder = workspace.path("informes");
        fs::create_dir(&folder).unwrap();
        let arguments = with_path(workspace.create(), "--report", folder.join("a.json"));
        let cancel = workspace.cancel.clone();
        workspace.before = on_second_ocr(move || {
            fs::remove_dir(&folder).unwrap();
            if cancelled {
                cancel.cancel();
                return Err(StageError::Interrupted);
            }
            Ok(())
        });
        let output = workspace.musubi(&arguments);
        let message = "no se pudo guardar el informe";
        assert!(output.err.contains(message), "{output:?}");
        // El primer error es el que decide el código.
        assert_eq!(output.code, if cancelled { 130 } else { 1 }, "{output:?}");
        assert_eq!(output.err.contains("Cancelado"), cancelled, "{output:?}");
        let done = workspace.take_log();
        assert!(!done.is_empty());

        workspace.cancel = musubi_pipeline::CancellationToken::new();
        workspace.before = Arc::new(|_| Ok(()));
        let resumed = workspace.musubi(&workspace.resume());
        assert_eq!(resumed.code, 0, "{resumed:?}");
        let rest = workspace.take_log();
        assert_eq!(rest.is_empty(), !cancelled, "{rest:?}");
        assert!(rest.iter().all(|unit| !done.contains(unit)), "{rest:?}");
    }
}
