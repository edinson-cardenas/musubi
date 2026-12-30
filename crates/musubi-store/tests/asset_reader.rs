//! Lectura de recursos desde hilos de trabajo, sin tomar prestado el proyecto
//! (S3.2, §3.2, §4.5).

mod common;

use common::{Fixture, asset_path, asset_ref, command, fixture, hash, make_writable};
use musubi_domain::{AssetRef, AssetRole, StageKind, UnitResult, UnitScope, UnitState, UnitStatus};
use musubi_store::{AssetReader, Precondition, StoreError};

const SOURCE: &[u8] = b"imagen de origen 1";

fn source(fixture: &Fixture) -> AssetRef {
    asset_ref(&fixture.asset("source-1"), AssetRole::SourceImage)
}

#[test]
fn a_reader_bounds_the_read_by_the_size_of_the_file() {
    let fixture = fixture();
    let source = source(&fixture);
    let reader = fixture.project.asset_reader().unwrap();
    let length = SOURCE.len() as u64;
    for limit in [length, u64::MAX] {
        assert_eq!(reader.read_within(&source, limit).unwrap(), SOURCE);
    }
    for limit in [0, length - 1] {
        assert_eq!(
            reader.read_within(&source, limit),
            Err(StoreError::AssetTooLarge {
                byte_len: length,
                max_bytes: limit
            })
        );
    }
}

#[test]
fn a_reader_rejects_missing_and_damaged_assets_without_showing_paths() {
    let fixture = fixture();
    let source = source(&fixture);
    let path = asset_path(&fixture.root, &fixture.asset("source-1"));
    let reader = fixture.project.asset_reader().unwrap();
    let assert_private = |text: String| {
        assert!(!text.contains("cap01") && !text.contains("pages"), "{text}");
    };
    assert_eq!(format!("{reader:?}"), "AssetReader { .. }");
    let read = |limit| {
        let error = reader.read_within(&source, limit).unwrap_err();
        assert_private(format!("{error} {error:?}"));
        error
    };

    // Dañado con el mismo tamaño, más corto, vacío y más largo.
    make_writable(&path);
    for damaged in [&b"IMAGEN DE ORIGEN 1"[..], b"imagen", b"", &[0; 4096]] {
        std::fs::write(&path, damaged).unwrap();
        assert_eq!(read(4096), StoreError::CorruptAsset);
    }
    // El tamaño se comprueba antes de leer: no llega a verse el daño.
    let too_large = StoreError::AssetTooLarge {
        byte_len: 4096,
        max_bytes: 4095,
    };
    assert_eq!(read(4095), too_large);

    std::fs::remove_file(&path).unwrap();
    assert_eq!(read(4096), StoreError::MissingAsset);
    // La misma huella en otra página es otro recurso.
    let elsewhere = AssetRef {
        page_id: fixture.page_id(1),
        ..source
    };
    assert_eq!(
        reader.read_within(&elsewhere, 4096),
        Err(StoreError::MissingAsset)
    );
}

#[test]
fn a_reader_does_not_follow_links() {
    let fixture = fixture();
    let source = source(&fixture);
    let path = asset_path(&fixture.root, &fixture.asset("source-1"));
    let reader = fixture.project.asset_reader().unwrap();
    let outside = tempfile::tempdir().unwrap();

    // El recurso no es un archivo, sino un directorio o un enlace.
    make_writable(&path);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let not_a_file = Err(StoreError::InvalidAsset);
    assert_eq!(reader.read_within(&source, u64::MAX), not_a_file);
    std::fs::remove_dir(&path).unwrap();
    #[cfg(unix)]
    {
        let target = outside.path().join("copia");
        std::fs::write(&target, SOURCE).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(reader.read_within(&source, u64::MAX), not_a_file);
        std::fs::remove_file(&path).unwrap();
    }
    std::fs::write(&path, SOURCE).unwrap();
    assert_eq!(reader.read_within(&source, u64::MAX).unwrap(), SOURCE);

    // Su directorio enlaza a otro con el mismo contenido.
    let assets = path.parent().unwrap();
    let moved = outside.path().join("assets");
    std::fs::rename(assets, &moved).unwrap();
    if common::link_directory(assets, &moved) {
        assert_eq!(
            reader.read_within(&source, u64::MAX),
            Err(StoreError::UnsafePath)
        );
        common::remove_link(assets);
    }
    std::fs::rename(&moved, assets).unwrap();
}

#[test]
fn several_threads_read_while_the_project_commits() {
    fn assert_shared<T: Send + Sync>() {}
    assert_shared::<AssetReader>();

    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let assets = [
        (source(&fixture), SOURCE),
        (
            asset_ref(&fixture.asset("text-mask-2"), AssetRole::TextMask),
            b"mascara de texto 2",
        ),
    ];
    let reader = fixture.project.asset_reader().unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..25 {
                    for (asset, content) in &assets {
                        assert_eq!(reader.read_within(asset, 64).unwrap(), *content);
                    }
                }
            });
        }
        for key in 0..10 {
            let unit = UnitState {
                stage: StageKind::Clean,
                scope: UnitScope::Page(page),
                status: UnitStatus::Current,
                input_key: Some(hash(key)),
            };
            fixture
                .project
                .commit(
                    Precondition::CheckedByCaller,
                    &command("pipeline.clean"),
                    |writer| writer.put_unit_state(&unit, &[], UnitResult::None),
                )
                .unwrap();
        }
    });
}

#[test]
fn the_cleanup_waits_for_every_reader() {
    let mut fixture = fixture();
    let page = fixture.page_id(0);
    let orphan = fixture.project.assets().publish(page, b"suelto").unwrap();
    let reader = fixture.project.asset_reader().unwrap();
    assert_eq!(
        fixture.project.remove_orphans().unwrap_err(),
        StoreError::ProjectInUse
    );
    // Lee también lo publicado que aún no se ha confirmado.
    let reference = asset_ref(&orphan, AssetRole::Detections);
    assert_eq!(reader.read_within(&reference, 64).unwrap(), b"suelto");
    drop(reader);
    let cleanup = fixture.project.remove_orphans().unwrap();
    assert_eq!(cleanup.removed, [orphan.key()]);

    // El bloqueo es suyo: dura aunque el proyecto que lo creó se cierre.
    let reader = fixture.project.asset_reader().unwrap();
    let source = source(&fixture);
    let (_directory, _root, mut project, _, _) = fixture.reopen();
    assert_eq!(
        project.remove_orphans().unwrap_err(),
        StoreError::ProjectInUse
    );
    assert_eq!(reader.read_within(&source, 64).unwrap(), SOURCE);
    drop(reader);
    project.remove_orphans().unwrap();
}
