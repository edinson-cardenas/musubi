//! Lecturas coherentes frente a un escritor concurrente, exclusión entre la
//! limpieza y las publicaciones de otra apertura (S1.2, §6.2) y una sola
//! ejecución remota por proyecto (S1.4, §6.5).

mod common;

use common::{Fixture, asset_path, command, fixture};
use musubi_domain::{AssetRole, EditorialText};
use musubi_store::{CheckDepth, Project, RevisionScope, StoreError};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const COMMITS: u64 = 60;

#[test]
fn reads_return_content_and_revision_from_the_same_snapshot() {
    let Fixture {
        project,
        root,
        content,
        directory,
        ..
    } = fixture();
    let region_id = content.pages[1].regions[0].id();
    let page_id = content.pages[1].page.id();
    let writer_root = root.clone();
    // Última revisión que el lector ha visto. El escritor no confirma la
    // siguiente hasta que el lector ve la anterior, de modo que las lecturas
    // se intercalan con las confirmaciones en todos los casos.
    let seen = Arc::new(AtomicU64::new(0));
    let writer_seen = Arc::clone(&seen);
    // Cada revisión del escritor deja en la región su propio número.
    let writer = std::thread::spawn(move || {
        let (mut project, _) = Project::open(&writer_root).unwrap();
        for _ in 0..COMMITS {
            let (_, revisions) = project.page(page_id).unwrap();
            let current = revisions.commit();
            let deadline = Instant::now() + Duration::from_secs(30);
            while writer_seen.load(Ordering::Acquire) < current.get() {
                assert!(Instant::now() < deadline, "el lector no avanzó");
                std::thread::yield_now();
            }
            project
                .commit(
                    revisions.expect([RevisionScope::Page(page_id)]).unwrap(),
                    &command("region.edit"),
                    |writer| {
                        let text = format!("rev {}", writer.revision());
                        writer.update_region(region_id, |region| {
                            region
                                .translation_mut()
                                .set_by_human(EditorialText::new(text), None);
                            Ok(())
                        })
                    },
                )
                .unwrap();
        }
    });

    let mut observed = BTreeSet::new();
    while !writer.is_finished() {
        let (loaded, revisions) = project.load().unwrap();
        let revision = revisions.commit();
        let translation = loaded.pages[1].regions[0]
            .translation()
            .value()
            .map(|text| text.as_str().to_owned());
        if revision.get() > 2 {
            assert_eq!(translation, Some(format!("rev {revision}")));
            // Cada confirmación cambia solo la página 2.
            assert_eq!(revisions.page(page_id), Some(revision));
            assert!(revisions.page(content.pages[0].page.id()) < Some(revision));
        }
        observed.insert(revision.get());
        let (page, page_revisions) = project.page(page_id).unwrap();
        let page_revision = page_revisions.page(page_id).unwrap();
        assert_eq!(page_revisions.scopes().len(), 1);
        if page_revision.get() > 2 {
            assert_eq!(
                page.regions[0]
                    .translation()
                    .value()
                    .map(|text| text.as_str().to_owned()),
                Some(format!("rev {page_revision}"))
            );
        }
        seen.fetch_max(revision.get(), Ordering::AcqRel);
    }
    writer.join().unwrap();
    // Hubo intercalado: el lector vio cada revisión salvo, quizá, la última.
    assert!(observed.len() > 1, "{observed:?}");
    assert!(
        observed.len() >= usize::try_from(COMMITS).unwrap(),
        "{observed:?}"
    );
    assert_eq!(project.revision().unwrap().get(), 2 + COMMITS);
    drop(project);
    drop(directory);
}

#[test]
fn cleanup_waits_for_other_openings_with_pending_publications() {
    let Fixture {
        mut project,
        root,
        content,
        directory,
        ..
    } = fixture();
    let page = content.pages[0].page.id();
    let (mut cleaner, _) = Project::open(&root).unwrap();

    // Otra apertura publica y todavía no confirma: no es un huérfano para
    // la limpieza mientras esa apertura siga viva.
    let pending = project.assets().publish(page, b"en curso").unwrap();
    assert_eq!(
        cleaner.remove_orphans().unwrap_err(),
        StoreError::ProjectInUse
    );
    assert!(asset_path(&root, &pending).is_file());

    let base = project.revisions().unwrap().expect_all();
    project
        .commit(base, &command("pipeline.clean"), |writer| {
            writer.confirm_asset(&pending)?;
            writer.put_unit_state(
                &musubi_domain::UnitState {
                    stage: musubi_domain::StageKind::Clean,
                    scope: musubi_domain::UnitScope::Page(page),
                    status: musubi_domain::UnitStatus::Current,
                    input_key: None,
                },
                &[common::asset_ref(&pending, AssetRole::CleanArt)],
                musubi_domain::UnitResult::None,
            )
        })
        .unwrap();
    drop(project);

    // Con una sola apertura la limpieza procede y conserva lo confirmado.
    let cleanup = cleaner.remove_orphans().unwrap();
    assert!(cleanup.removed.is_empty());
    assert!(asset_path(&root, &pending).is_file());
    let report = cleaner.check_assets(CheckDepth::Full).unwrap();
    assert!(report.is_clean(), "{report:?}");
    drop(cleaner);
    drop(directory);
}

/// En Windows un archivo abierto sin compartir el borrado no se puede
/// borrar: la limpieza informa del fallo y sigue con el resto.
#[cfg(windows)]
#[test]
fn a_failed_removal_does_not_abort_the_cleanup() {
    use std::os::windows::fs::OpenOptionsExt;

    let fixture = fixture();
    let page = fixture.page_id(0);
    let held = fixture.project.assets().publish(page, b"retenido").unwrap();
    let free = fixture.project.assets().publish(page, b"libre").unwrap();
    let (_directory, root, mut project, report, _content) = fixture.reopen();
    assert_eq!(report.orphans.len(), 2);
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(asset_path(&root, &held))
        .unwrap();
    let cleanup = project.remove_orphans().unwrap();
    assert_eq!(cleanup.removed, vec![free.key()]);
    assert_eq!(cleanup.failed, vec![held.key()]);
    drop(handle);
    let cleanup = project.remove_orphans().unwrap();
    assert_eq!(cleanup.removed, vec![held.key()]);
    assert!(project.check_assets(CheckDepth::Full).unwrap().is_clean());
}

#[test]
fn a_project_admits_a_single_remote_run() {
    let Fixture {
        mut project,
        root,
        content,
        directory,
        ..
    } = fixture();
    assert!(!root.join("remote.lock").exists());
    let guard = project.begin_remote_run().unwrap();
    assert!(root.join("remote.lock").is_file());
    assert_eq!(format!("{guard:?}"), "RemoteRunGuard { .. }");

    // Ni esta apertura ni otra pueden empezar una segunda ejecución.
    let (other, report) = Project::open(&root).unwrap();
    assert!(report.is_clean(), "{report:?}");
    for opening in [&project, &other] {
        let error = opening.begin_remote_run().unwrap_err();
        assert_eq!(error, StoreError::RemoteRunInProgress);
        assert_eq!(error.origin(), musubi_store::ErrorOrigin::Conflict);
    }

    // El guardián no toma prestado el proyecto ni impide confirmar, y puede
    // vivir en otro hilo después de cerrar la apertura que lo creó.
    let region = content.pages[1].regions[0].id();
    let base = project.revisions().unwrap().expect_all();
    project
        .commit(base, &command("region.edit"), |writer| {
            writer.update_region(region, |region| {
                region
                    .translation_mut()
                    .set_by_human(EditorialText::new("editada"), None);
                Ok(())
            })
        })
        .unwrap();
    drop(project);
    assert_eq!(
        other.begin_remote_run().unwrap_err(),
        StoreError::RemoteRunInProgress
    );
    std::thread::spawn(move || drop(guard)).join().unwrap();

    drop(other.begin_remote_run().unwrap());
    drop(other.begin_remote_run().unwrap());
    drop(other);
    drop(directory);
}

const REMOTE_CHILD_ROOT: &str = "MUSUBI_STORE_TEST_REMOTE_ROOT";
const REMOTE_CHILD_READY: &str = "ejecución remota reservada";

/// Proceso hijo: reserva la ejecución remota, avisa y espera a que el padre
/// lo termine.
#[test]
#[ignore = "proceso hijo de la prueba de exclusión remota; lo lanza el padre"]
fn remote_run_child_process() {
    let Ok(root) = std::env::var(REMOTE_CHILD_ROOT) else {
        return;
    };
    let (project, _) = Project::open(&root).unwrap();
    let _guard = project.begin_remote_run().unwrap();
    println!("{REMOTE_CHILD_READY}");
    // El padre cierra la entrada estándar si falla antes de terminarlo.
    let _ = std::io::stdin().read_line(&mut String::new());
}

#[test]
fn a_remote_run_excludes_other_processes_and_ends_with_its_process() {
    let Fixture {
        project,
        root,
        directory,
        ..
    } = fixture();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "remote_run_child_process",
            "--exact",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(REMOTE_CHILD_ROOT, &root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(
        output.any(|line| line.unwrap().contains(REMOTE_CHILD_READY)),
        "el hijo no reservó la ejecución remota"
    );
    assert_eq!(
        project.begin_remote_run().unwrap_err(),
        StoreError::RemoteRunInProgress
    );

    // El hijo muere sin soltar el guardián: lo libera el sistema, que en
    // Windows puede tardar un poco.
    child.kill().unwrap();
    child.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let guard = loop {
        match project.begin_remote_run() {
            Ok(guard) => break guard,
            Err(StoreError::RemoteRunInProgress) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("no se liberó la ejecución remota: {error}"),
        }
    };
    drop(guard);
    drop(project);
    drop(directory);
}
