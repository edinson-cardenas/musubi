//! Interrupciones, recursos ausentes o dañados, reparación y limpieza de
//! huérfanos (S1.2, §4.5).
//!
//! La interrupción real se simula en un proceso hijo: el mismo binario de
//! pruebas ejecuta `interruption_child_process` (ignorada por defecto) con
//! `--ignored --exact`. El hijo confirma dos unidades con sus recursos,
//! publica un derivado y termina con `exit` dentro de la transacción que iba
//! a confirmar su referencia, sin cerrar la base: su WAL queda en disco. El
//! padre reabre el proyecto y comprueba el estado.

mod common;

use std::path::Path;
use std::process::Command;

use common::{Fixture, asset_path, command, fixture, hash, make_writable};
use musubi_domain::{
    AssetRole, MaskExtent, MaskQuality, PageId, StageKind, UnitScope, UnitState, UnitStatus,
};
use musubi_store::{
    AssetProblem, AssetProblemKind, CheckDepth, PROJECT_DATABASE, Precondition, Project,
    RevisionScope, StoreError,
};

const CHILD_ROOT: &str = "MUSUBI_STORE_TEST_CRASH_ROOT";
const CHILD_PAGES: &str = "MUSUBI_STORE_TEST_CRASH_PAGES";
const CHILD_EXIT: i32 = 42;
const DERIVED: &[u8] = b"arte limpio sin confirmar";

fn clean_unit(page: PageId, input: u8) -> UnitState {
    UnitState {
        stage: StageKind::Clean,
        scope: UnitScope::Page(page),
        status: UnitStatus::Current,
        input_key: Some(hash(input)),
    }
}

fn child_bytes(index: usize) -> Vec<u8> {
    format!("arte limpio confirmado {index}").into_bytes()
}

/// Proceso hijo: confirma una unidad por página, publica un derivado y
/// termina dentro de la siguiente transacción sin confirmar ni revertir.
#[test]
#[ignore = "proceso hijo de la prueba de interrupción; lo lanza el padre"]
fn interruption_child_process() {
    let (Ok(root), Ok(pages)) = (std::env::var(CHILD_ROOT), std::env::var(CHILD_PAGES)) else {
        return;
    };
    let pages: Vec<PageId> = pages.split(',').map(|page| page.parse().unwrap()).collect();
    let (mut project, _) = Project::open(Path::new(&root)).unwrap();
    for (index, page) in pages.iter().enumerate() {
        let asset = project
            .assets()
            .publish(*page, &child_bytes(index))
            .unwrap();
        project
            .commit(
                Precondition::CheckedByCaller,
                &command("pipeline.clean"),
                |writer| {
                    writer.confirm_asset(&asset)?;
                    writer.put_unit_state(
                        &clean_unit(*page, 1 + u8::try_from(index).unwrap()),
                        &[common::asset_ref(&asset, AssetRole::CleanArt)],
                        musubi_domain::UnitResult::None,
                    )
                },
            )
            .unwrap();
    }
    let derived = project.assets().publish(pages[0], DERIVED).unwrap();
    let _ = project.commit(
        Precondition::CheckedByCaller,
        &command("pipeline.clean"),
        |writer| -> Result<(), StoreError> {
            writer.confirm_asset(&derived)?;
            writer.put_unit_state(
                &clean_unit(pages[0], 9),
                &[common::asset_ref(&derived, AssetRole::CleanArt)],
                musubi_domain::UnitResult::None,
            )?;
            // Corte: el proceso termina sin confirmar, revertir ni cerrar.
            std::process::exit(CHILD_EXIT);
        },
    );
    unreachable!("el proceso hijo debía terminar dentro de la transacción");
}

#[test]
fn an_interruption_between_the_derivative_and_its_reference_keeps_confirmed_units() {
    let Fixture {
        project,
        root,
        content,
        directory,
        ..
    } = fixture();
    let pages = [content.pages[0].page.id(), content.pages[1].page.id()];
    let history_before = project.history().unwrap();
    drop(project);

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "interruption_child_process",
            "--exact",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(CHILD_ROOT, &root)
        .env(CHILD_PAGES, format!("{},{}", pages[0], pages[1]))
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(CHILD_EXIT),
        "el hijo no llegó al corte: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // El hijo murió sin cerrar la base: sus confirmaciones siguen en el WAL.
    let wal = root.join(format!("{PROJECT_DATABASE}-wal"));
    assert!(std::fs::metadata(&wal).unwrap().len() > 0);

    let (mut project, report) = Project::open(&root).unwrap();
    // Las unidades confirmadas por el hijo, su historial y sus bytes siguen.
    let units = common::stage_units(&project);
    assert_eq!(units.len(), 2);
    for (index, page) in pages.iter().enumerate() {
        let unit = units
            .iter()
            .find(|unit| unit.state.scope == UnitScope::Page(*page))
            .unwrap();
        assert_eq!(
            unit.state,
            clean_unit(*page, 1 + u8::try_from(index).unwrap())
        );
        assert_eq!(
            project.read_asset(&unit.outputs[0]).unwrap(),
            child_bytes(index)
        );
    }
    let history = project.history().unwrap();
    assert_eq!(history.len(), history_before.len() + 2);
    assert_eq!(history[..history_before.len()], history_before[..]);
    assert!(
        history[history_before.len()..]
            .iter()
            .all(|record| record.command.as_str() == "pipeline.clean")
    );
    assert_eq!(project.revision().unwrap().get(), 4);
    assert_eq!(project.load().unwrap().0, content);

    // El derivado publicado sin referencia queda como huérfano, no ausente.
    assert!(report.problems.is_empty(), "{report:?}");
    assert_eq!(report.orphans.len(), 1);
    assert_eq!(report.orphans[0].fingerprint, musubi_store::sha256(DERIVED));
    assert_eq!(report.orphans[0].page_id, pages[0]);

    let cleanup = project.remove_orphans().unwrap();
    assert_eq!(cleanup.removed, report.orphans);
    assert!(cleanup.failed.is_empty());
    let report = project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.is_clean(), "{report:?}");
    for unit in &units {
        assert!(project.read_asset(&unit.outputs[0]).is_ok());
    }
    assert_eq!(common::stage_units(&project), units);
    drop(project);
    drop(directory);
}

/// Sustituye la máscara de globo de la región A y devuelve la anterior.
fn replace_bubble_mask(fixture: &mut Fixture) -> musubi_store::PublishedAsset {
    let page = fixture.page_id(0);
    let new_mask = fixture
        .project
        .assets()
        .publish(page, b"mascara de globo corregida")
        .unwrap();
    let mut region = fixture.content.pages[0].regions[0].clone();
    region.bubble_mask_mut().set_by_human(
        common::mask_ref(
            &new_mask,
            AssetRole::BubbleMask,
            MaskExtent::FullPage,
            MaskQuality::Usable,
        ),
        Some(hash(80)),
    );
    let base = fixture.project.revisions().unwrap().expect_all();
    fixture
        .project
        .commit(base, &command("region.set-bubble-mask"), |writer| {
            writer.confirm_asset(&new_mask)?;
            writer.put_region(&region)
        })
        .unwrap();
    new_mask
}

#[test]
fn cleanup_keeps_assets_used_by_history_and_revisions() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let old_mask = fixture.asset("bubble-mask-1");
    let new_mask = replace_bubble_mask(&mut fixture);
    // Un huérfano y un temporal de una publicación interrumpida.
    let orphan = fixture.project.assets().publish(page, b"huerfano").unwrap();
    let temporary = asset_path(&fixture.root, &orphan).with_file_name(".musubi-tmp-interrumpido");
    std::fs::write(&temporary, b"incompleto").unwrap();
    // Un archivo desconocido no se toca.
    let unknown = temporary.with_file_name("notas-del-editor.txt");
    std::fs::write(&unknown, b"no es un recurso").unwrap();

    let report = fixture.project.check_assets(CheckDepth::Full).unwrap();
    assert_eq!(report.orphans, vec![orphan.key()]);
    assert_eq!(report.temporaries, 1);
    assert_eq!(report.unknown_entries, 1);
    let cleanup = fixture.project.remove_orphans().unwrap();
    assert_eq!(cleanup.removed, vec![orphan.key()]);
    assert_eq!(cleanup.removed_temporaries, 1);

    assert!(asset_path(&fixture.root, &old_mask).is_file());
    assert!(!asset_path(&fixture.root, &orphan).exists());
    assert!(!temporary.exists());
    assert!(unknown.is_file());
    let history = fixture.project.history().unwrap();
    let change = &history.last().unwrap().changes[0];
    assert!(change.assets.contains(&old_mask.key()));
    assert!(change.assets.contains(&new_mask.key()));

    let report = fixture.project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.problems.is_empty() && report.orphans.is_empty());
    // La revisión anterior sigue siendo reconstruible con su máscara.
    let previous = match &change.before {
        Some(musubi_store::EntitySnapshot::Region(region)) => (**region).clone(),
        other => panic!("cambio inesperado: {other:?}"),
    };
    let previous_mask = previous.bubble_mask().value().unwrap().asset;
    assert_eq!(
        fixture.project.read_asset(&previous_mask).unwrap(),
        b"mascara de globo 1"
    );
}

#[test]
fn a_missing_asset_used_only_by_history_is_not_in_use() {
    let mut fixture = fixture();
    let old_mask = fixture.asset("bubble-mask-1");
    replace_bubble_mask(&mut fixture);
    let path = asset_path(&fixture.root, &old_mask);
    make_writable(&path);
    std::fs::remove_file(&path).unwrap();
    let report = fixture.project.check_assets(CheckDepth::Quick).unwrap();
    assert_eq!(
        report.problems,
        vec![AssetProblem {
            asset: old_mask.key(),
            kind: AssetProblemKind::Missing,
            in_use: false,
        }]
    );
    assert!(report.orphans.is_empty());
}

#[test]
fn an_asset_used_only_by_an_archived_region_is_not_in_use() {
    let mut fixture = fixture();
    let page = fixture.page_id(1);
    let region = fixture.content.pages[1].regions[0].id();
    let note = fixture
        .content
        .notes
        .iter()
        .find(|note| note.origin_region_id() == region)
        .unwrap()
        .id();
    let (_, revisions) = fixture.project.page(page).unwrap();
    fixture
        .project
        .commit(
            revisions.expect([RevisionScope::Page(page)]).unwrap(),
            &command("region.archive"),
            |writer| {
                writer.archive_note(note)?;
                writer.archive_region(region)
            },
        )
        .unwrap();
    let mask = fixture.asset("text-mask-2");
    let path = asset_path(&fixture.root, &mask);
    make_writable(&path);
    std::fs::remove_file(&path).unwrap();
    let report = fixture.project.check_assets(CheckDepth::Quick).unwrap();
    assert_eq!(
        report.problems,
        vec![AssetProblem {
            asset: mask.key(),
            kind: AssetProblemKind::Missing,
            in_use: false,
        }]
    );
    assert!(report.orphans.is_empty());
}

#[test]
fn a_deleted_or_damaged_referenced_asset_is_reported_and_can_be_repaired() {
    let fixture = fixture();
    let missing = fixture.asset("text-mask-2");
    let damaged = fixture.asset("patch-paint-1");
    let missing_path = asset_path(&fixture.root, &missing);
    let damaged_path = asset_path(&fixture.root, &damaged);
    let (_directory, root, project, _report, _content) = fixture.reopen();
    drop(project);

    make_writable(&missing_path);
    std::fs::remove_file(&missing_path).unwrap();
    make_writable(&damaged_path);
    let mut bytes = std::fs::read(&damaged_path).unwrap();
    bytes[0] ^= 0xff;
    std::fs::write(&damaged_path, bytes).unwrap();
    // El archivo dañado vuelve a ser de solo lectura, como uno publicado.
    let mut permissions = std::fs::metadata(&damaged_path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&damaged_path, permissions).unwrap();

    let (mut project, quick) = Project::open(&root).unwrap();
    // La comprobación rápida detecta la ausencia; el daño de igual tamaño
    // requiere recalcular la huella.
    assert_eq!(
        quick.problems,
        vec![AssetProblem {
            asset: missing.key(),
            kind: AssetProblemKind::Missing,
            in_use: true
        }]
    );
    assert!(quick.orphans.is_empty());
    let full = project.check_assets(CheckDepth::Full).unwrap();
    let mut expected = vec![
        AssetProblem {
            asset: missing.key(),
            kind: AssetProblemKind::Missing,
            in_use: true,
        },
        AssetProblem {
            asset: damaged.key(),
            kind: AssetProblemKind::Corrupt,
            in_use: true,
        },
    ];
    expected.sort_by_key(|problem| problem.asset);
    assert_eq!(full.problems, expected);
    assert!(full.orphans.is_empty());

    // La limpieza no toca recursos registrados aunque estén dañados.
    let cleanup = project.remove_orphans().unwrap();
    assert!(cleanup.removed.is_empty());
    assert!(damaged_path.is_file());
    let reference = common::asset_ref(&damaged, AssetRole::PatchPaint);
    assert_eq!(
        project.read_asset(&reference).unwrap_err(),
        StoreError::CorruptAsset
    );
    // El estado editorial sigue cargando: los recursos se comprueban aparte.
    assert!(project.load().is_ok());

    // Republicar los bytes correctos aparta el archivo dañado y lo repara;
    // también restaura el ausente.
    let repaired = project
        .assets()
        .publish(damaged.page_id(), b"pintura de parche 1")
        .unwrap();
    assert_eq!(repaired, damaged);
    let restored = project
        .assets()
        .publish(missing.page_id(), b"mascara de texto 2")
        .unwrap();
    assert_eq!(restored, missing);
    assert_eq!(
        project.read_asset(&reference).unwrap(),
        b"pintura de parche 1"
    );
    assert!(
        std::fs::metadata(&damaged_path)
            .unwrap()
            .permissions()
            .readonly()
    );
    let report = project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.is_clean(), "{report:?}");
}

/// Identidad observable de un archivo: si se sustituyera, cambiaría.
/// La fecha de creación no existe en todos los sistemas de archivos.
fn identity(path: &Path) -> (Option<std::time::SystemTime>, std::time::SystemTime, u64) {
    let metadata = std::fs::metadata(path).unwrap();
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&metadata);
    #[cfg(not(unix))]
    let inode = 0;
    (metadata.created().ok(), metadata.modified().unwrap(), inode)
}

#[test]
fn publishing_is_idempotent_never_overwrites_and_reseals() {
    let fixture = fixture();
    let page = fixture.page_id(1);
    let first = fixture
        .project
        .assets()
        .publish(page, b"mismo contenido")
        .unwrap();
    let path = asset_path(&fixture.root, &first);
    let original = identity(&path);
    assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
    std::thread::sleep(std::time::Duration::from_millis(20));
    let second = fixture
        .project
        .assets()
        .publish(page, b"mismo contenido")
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(
        first.fingerprint(),
        musubi_store::sha256(b"mismo contenido")
    );
    assert_eq!(first.byte_len(), 15);
    assert_eq!(identity(&path), original);

    // Una publicación anterior interrumpida antes de sellar el archivo: la
    // siguiente lo marca de solo lectura sin sustituirlo.
    make_writable(&path);
    fixture
        .project
        .assets()
        .publish(page, b"mismo contenido")
        .unwrap();
    assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
    assert_eq!(identity(&path), original);

    // No quedan temporales de las publicaciones repetidas.
    let report = fixture.project.check_assets(CheckDepth::Quick).unwrap();
    assert_eq!(report.temporaries, 0);
    assert_eq!(report.orphans, vec![first.key()]);
}

#[test]
fn a_registered_asset_row_removed_outside_musubi_blocks_the_cleanup() {
    let fixture = fixture();
    let mask = fixture.asset("bubble-mask-1");
    let mask_path = asset_path(&fixture.root, &mask);
    let (_directory, root, project, _report, _content) = fixture.reopen();
    drop(project);
    {
        let raw = rusqlite::Connection::open(root.join(PROJECT_DATABASE)).unwrap();
        let trigger: String = raw
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name = 'assets_immutable_delete'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        raw.execute_batch("PRAGMA foreign_keys = OFF; DROP TRIGGER assets_immutable_delete;")
            .unwrap();
        raw.execute(
            "DELETE FROM assets WHERE fingerprint = ?1",
            [mask.fingerprint().as_bytes().as_slice()],
        )
        .unwrap();
        raw.execute_batch(&trigger).unwrap();
    }

    // El esquema coincide, así que el proyecto abre; el recurso sigue
    // protegido por las referencias aunque falte en el registro.
    let (mut project, report) = Project::open(&root).unwrap();
    assert!(report.orphans.is_empty(), "{report:?}");
    assert_eq!(
        project.remove_orphans().unwrap_err(),
        StoreError::IntegrityCheckFailed
    );
    assert!(mask_path.is_file());
}

#[test]
fn project_paths_must_be_real_directories() {
    let Fixture {
        project,
        root,
        directory,
        ..
    } = fixture();
    drop(project);
    let outside = tempfile::tempdir().unwrap();
    let moved = outside.path().join("pages");
    let pages = root.join("pages");
    std::fs::rename(&pages, &moved).unwrap();
    if common::link_directory(&pages, &moved) {
        assert_eq!(Project::open(&root).unwrap_err(), StoreError::UnsafePath);
        common::remove_link(&pages);
    }
    std::fs::rename(&moved, &pages).unwrap();

    // Una base que no es un archivo regular se rechaza.
    let database = root.join(PROJECT_DATABASE);
    let wal = root.join(format!("{PROJECT_DATABASE}-wal"));
    std::fs::create_dir(&wal).unwrap();
    assert_eq!(Project::open(&root).unwrap_err(), StoreError::UnsafePath);
    std::fs::remove_dir(&wal).unwrap();
    let (project, report) = Project::open(&root).unwrap();
    assert!(report.is_clean(), "{report:?}");
    drop(project);
    assert!(database.is_file());
    drop(directory);
}

#[test]
fn an_assets_directory_linked_to_another_page_is_not_followed() {
    let mut fixture = fixture();
    let linked_page = fixture.page_id(1);
    let target_page = fixture.page_id(0);
    let page_directory = fixture.root.join("pages").join(linked_page.to_string());
    let assets = page_directory.join("assets");
    let real = page_directory.join("assets-real");
    let target = fixture
        .root
        .join("pages")
        .join(target_page.to_string())
        .join("assets");
    std::fs::rename(&assets, &real).unwrap();
    if !common::link_directory(&assets, &target) {
        std::fs::rename(&real, &assets).unwrap();
        return;
    }
    let target_files = std::fs::read_dir(&target).unwrap().count();

    let report = fixture.project.check_assets(CheckDepth::Full).unwrap();
    // Los recursos de la página enlazada no se buscan en la otra página.
    let mut expected: Vec<AssetProblem> = ["source-2", "text-mask-2", "patch-mask-2"]
        .iter()
        .map(|name| AssetProblem {
            asset: fixture.asset(name).key(),
            kind: AssetProblemKind::NotRegularFile,
            in_use: true,
        })
        .collect();
    expected.sort_by_key(|problem| problem.asset);
    assert_eq!(report.problems, expected);
    assert!(report.orphans.is_empty(), "{report:?}");
    assert_eq!(report.unknown_entries, 1);
    let source = common::asset_ref(&fixture.asset("source-2"), AssetRole::SourceImage);
    assert_eq!(
        fixture.project.read_asset(&source).unwrap_err(),
        StoreError::UnsafePath
    );
    assert_eq!(
        fixture
            .project
            .assets()
            .verify(fixture.asset("source-2").key(), None)
            .unwrap_err(),
        StoreError::UnsafePath
    );
    assert_eq!(
        fixture
            .project
            .assets()
            .publish(linked_page, b"x")
            .unwrap_err(),
        StoreError::UnsafePath
    );
    let cleanup = fixture.project.remove_orphans().unwrap();
    assert!(cleanup.removed.is_empty() && cleanup.removed_temporaries == 0);
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), target_files);

    common::remove_link(&assets);
    std::fs::rename(&real, &assets).unwrap();
    let report = fixture.project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn inspection_and_cleanup_do_not_follow_links_out_of_the_project() {
    let mut fixture = fixture();
    let outside = tempfile::tempdir().unwrap();
    let hex = musubi_store::sha256(b"fuera del proyecto").to_hex();
    // pages/<PageId> enlazado fuera del proyecto.
    let foreign_page = PageId::generate(&mut fixture.ids);
    std::fs::create_dir_all(outside.path().join("assets")).unwrap();
    std::fs::write(
        outside.path().join("assets").join(&hex),
        b"fuera del proyecto",
    )
    .unwrap();
    let page_link = fixture.root.join("pages").join(foreign_page.to_string());
    // pages/<PageId>/assets enlazado fuera del proyecto.
    let other_page = PageId::generate(&mut fixture.ids);
    let other_outside = outside.path().join("otra");
    std::fs::create_dir_all(&other_outside).unwrap();
    std::fs::write(other_outside.join(&hex), b"fuera del proyecto").unwrap();
    std::fs::create_dir_all(fixture.root.join("pages").join(other_page.to_string())).unwrap();
    let assets_link = fixture
        .root
        .join("pages")
        .join(other_page.to_string())
        .join("assets");
    if !common::link_directory(&page_link, outside.path()) {
        return;
    }
    assert!(common::link_directory(&assets_link, &other_outside));

    let report = fixture.project.check_assets(CheckDepth::Full).unwrap();
    assert!(report.orphans.is_empty(), "{report:?}");
    assert_eq!(report.unknown_entries, 2);
    let cleanup = fixture.project.remove_orphans().unwrap();
    assert!(cleanup.removed.is_empty());
    assert!(outside.path().join("assets").join(&hex).is_file());
    assert!(other_outside.join(&hex).is_file());

    // Publicar a través de un enlace se rechaza antes de crear nada.
    for page in [other_page, foreign_page] {
        assert_eq!(
            fixture.project.assets().publish(page, b"x").unwrap_err(),
            StoreError::UnsafePath
        );
    }
    let x = musubi_store::sha256(b"x").to_hex();
    assert!(!other_outside.join(&x).exists());
    assert!(!outside.path().join("assets").join(&x).exists());
    assert_eq!(std::fs::read_dir(&other_outside).unwrap().count(), 1);
    // Retira los enlaces antes de que se borren los temporales.
    common::remove_link(&page_link);
    common::remove_link(&assets_link);
}

#[test]
fn a_bounded_read_rejects_a_resource_by_its_registered_size() {
    let fixture = fixture();
    let published = fixture.asset("source-1");
    let source = common::asset_ref(&published, AssetRole::SourceImage);
    let project = &fixture.project;
    let bytes = project.read_asset(&source).unwrap();
    let byte_len = published.byte_len();
    let too_large = |byte_len, max_bytes| StoreError::AssetTooLarge {
        byte_len,
        max_bytes,
    };

    assert_eq!(project.read_asset_within(&source, byte_len), Ok(bytes));
    assert_eq!(
        project.read_asset_within(&source, byte_len - 1),
        Err(too_large(byte_len, byte_len - 1))
    );

    // Un archivo mayor que su tamaño registrado no se lee, aunque quepa.
    let path = asset_path(&fixture.root, &published);
    make_writable(&path);
    std::fs::write(&path, [0; 4096]).unwrap();
    for limit in [byte_len, u64::MAX] {
        assert_eq!(
            project.read_asset_within(&source, limit),
            Err(StoreError::CorruptAsset)
        );
    }

    // La base declara un tamaño imposible: reservarlo haría fallar el proceso.
    let huge = 1_u64 << 50;
    let raw = rusqlite::Connection::open(fixture.root.join(PROJECT_DATABASE)).unwrap();
    raw.execute_batch(&format!(
        "DROP TRIGGER assets_immutable_update; UPDATE assets SET byte_len = {huge};"
    ))
    .unwrap();
    assert_eq!(
        project.read_asset_within(&source, u64::MAX),
        Err(StoreError::CorruptAsset)
    );
    // El límite se comprueba antes de buscar el archivo.
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        project.read_asset_within(&source, huge - 1),
        Err(too_large(huge, huge - 1))
    );
    assert_eq!(
        project.read_asset_within(&source, huge),
        Err(StoreError::MissingAsset)
    );
}
