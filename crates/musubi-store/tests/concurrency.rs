//! Lecturas coherentes frente a un escritor concurrente y exclusión entre
//! la limpieza y las publicaciones de otra apertura (S1.2, §6.2).

mod common;

use common::{Fixture, asset_path, command, fixture};
use musubi_domain::{AssetRole, EditorialText};
use musubi_store::{CheckDepth, Project, RevisionScope, StoreError};
use std::collections::BTreeSet;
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
