//! `series.sqlite`, versiones inmutables de la serie y versión aplicada al
//! capítulo (S1.2, §4.5).

mod common;

use std::collections::BTreeSet;

use common::{command, fixture, series_snapshot};
use musubi_domain::stages::translation::{Gender, GlossaryEntry, KnownCharacter};
use musubi_domain::style::FontSizeRange;
use musubi_domain::{
    ChapterStyle, CharacterId, EditorialText, NoteDestination, SequentialIdGenerator,
    TargetLanguage,
};
use musubi_store::{
    ConstraintKind, DatabaseKind, EntityKind, EntitySnapshot, Project, SeriesStore, SeriesVersion,
    SeriesWriter, StoreError,
};

fn entry(source: &str, target: &str) -> GlossaryEntry {
    GlossaryEntry {
        source: EditorialText::new(source),
        target: EditorialText::new(target),
    }
}

#[test]
fn series_versions_are_immutable_snapshots() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("series.sqlite");
    let mut ids = SequentialIdGenerator::new(10);
    let initial = series_snapshot(&mut ids, &directory.path().join("plantilla.sqlite"));
    let mut store = SeriesStore::create(&path, initial.series()).unwrap();
    assert_eq!(store.version().unwrap(), SeriesVersion::FIRST);
    let first = store.current().unwrap();
    assert_eq!(first.series(), initial.series());
    assert!(first.glossary().is_empty());
    assert_eq!(store.snapshot(SeriesVersion::FIRST).unwrap(), first);

    let character = KnownCharacter {
        id: CharacterId::generate(&mut ids),
        name: EditorialText::new("Kaito"),
        gender: Gender::Male,
    };
    let committed = store
        .commit(SeriesVersion::FIRST, &command("series.edit"), |writer| {
            writer.set_glossary(&[entry("先輩", "senpai"), entry("文化祭", "festival escolar")])?;
            writer.set_characters(std::slice::from_ref(&character))?;
            let mut style = writer.current()?.series().style.clone();
            style.target = TargetLanguage::EuropeanSpanish;
            writer.set_style(&style)?;
            writer.set_name("Nombre corregido")
        })
        .unwrap();
    assert!(committed.changed);
    let second = committed.version;
    assert_eq!(second.get(), 2);

    // Sin cambios no hay versión nueva; una versión de partida antigua falla.
    let unchanged = store
        .commit(second, &command("series.edit"), |writer| {
            writer.set_glossary(&[entry("先輩", "senpai"), entry("文化祭", "festival escolar")])
        })
        .unwrap();
    assert!(!unchanged.changed);
    assert_eq!(
        store
            .commit(SeriesVersion::FIRST, &command("series.edit"), |_| Ok(()))
            .unwrap_err(),
        StoreError::RevisionConflict {
            expected: 1,
            current: 2
        }
    );
    // Dos entradas con el mismo término de origen se rechazan.
    assert_eq!(
        store
            .commit(second, &command("series.edit"), |writer| {
                writer.set_glossary(&[entry("先輩", "senpai"), entry("先輩", "superior")])
            })
            .unwrap_err(),
        StoreError::Constraint {
            constraint: ConstraintKind::Unique
        }
    );

    let current = store.current().unwrap();
    drop(store);
    let store = SeriesStore::open(&path).unwrap();
    assert_eq!(store.current().unwrap(), current);
    assert_eq!(store.snapshot(SeriesVersion::FIRST).unwrap(), first);
    let snapshot = store.snapshot(second).unwrap();
    assert_eq!(snapshot, current);
    assert_eq!(snapshot.series().name, "Nombre corregido");
    assert_eq!(snapshot.glossary().len(), 2);
    assert_eq!(snapshot.characters(), [character]);
    assert_ne!(snapshot.fingerprint(), first.fingerprint());
    assert_eq!(
        store.snapshot(SeriesVersion::new(9).unwrap()).unwrap_err(),
        StoreError::NotFound {
            entity: "la versión de la serie"
        }
    );
    drop(store);

    let connection = rusqlite::Connection::open(&path).unwrap();
    let error = connection
        .execute("UPDATE series_versions SET snapshot = '{}'", [])
        .unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    );
    connection.pragma_update(None, "user_version", 7).unwrap();
    drop(connection);
    assert_eq!(
        SeriesStore::open(&path).unwrap_err(),
        StoreError::SchemaTooNew {
            found: 7,
            supported: DatabaseKind::Series.schema_version()
        }
    );
}

#[test]
fn the_chapter_keeps_the_applied_series_version_in_its_own_database() {
    let mut fixture = fixture();
    let series_directory = tempfile::tempdir().unwrap();
    let series_path = series_directory.path().join("series.sqlite");
    let mut store = SeriesStore::create(&series_path, fixture.series.series()).unwrap();
    store
        .commit(SeriesVersion::FIRST, &command("series.edit"), |writer| {
            writer.set_glossary(&[entry("先輩", "senpai")])
        })
        .unwrap();
    let adopted = store.current().unwrap();
    drop(store);

    let applied = fixture.project.applied_series().unwrap();
    assert_eq!(applied, fixture.series);
    let base = fixture.project.revisions().unwrap().expect_all();
    fixture
        .project
        .commit(base, &command("chapter.adopt-series"), |writer| {
            writer.adopt_series(&adopted)
        })
        .unwrap();

    // La serie puede cambiar o desaparecer: el capítulo conserva sus datos.
    std::fs::remove_file(&series_path).unwrap();
    let root = fixture.root.clone();
    drop(fixture.project);
    let (project, report) = Project::open(&root).unwrap();
    assert!(report.is_clean());
    assert_eq!(project.applied_series().unwrap(), adopted);
    let history = project.history().unwrap();
    let change = &history.last().unwrap().changes[0];
    assert_eq!(change.entity, EntityKind::Series);
    assert_eq!(change.before, Some(EntitySnapshot::Series(applied)));
    assert_eq!(change.after, Some(EntitySnapshot::Series(adopted)));

    // Una serie distinta no se puede adoptar.
    let other = series_snapshot(
        &mut SequentialIdGenerator::new(99),
        &series_directory.path().join("otra.sqlite"),
    );
    drop(project);
    let (mut project, _) = Project::open(&root).unwrap();
    let base = project.revisions().unwrap().expect_all();
    assert_eq!(
        project
            .commit(base, &command("chapter.adopt-series"), |writer| {
                writer.adopt_series(&other)
            })
            .unwrap_err(),
        StoreError::IdentityMismatch
    );
    drop(project);
    drop(fixture.directory);
}

#[test]
fn a_tampered_series_snapshot_is_detected() {
    let fixture = fixture();
    let root = fixture.root.clone();
    let (_directory, _root, project, _report, _content) = fixture.reopen();
    drop(project);
    let connection = rusqlite::Connection::open(root.join("project.sqlite")).unwrap();
    connection
        .execute(
            "UPDATE chapter SET series_snapshot = replace(series_snapshot, 'senpai', 'sempai')",
            [],
        )
        .unwrap();
    drop(connection);
    // La apertura comprueba la instantánea aplicada contra su huella.
    assert_eq!(
        Project::open(&root).unwrap_err(),
        StoreError::CorruptRecord {
            record: "series_snapshot"
        }
    );
}

#[test]
fn live_series_tables_must_match_their_version() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("series.sqlite");
    let snapshot = series_snapshot(&mut SequentialIdGenerator::new(12), &path);
    assert_eq!(snapshot.version().get(), 2);
    // Un cambio hecho fuera de Musubi sin versión nueva se detecta al abrir.
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute("UPDATE glossary SET target = 'sempai'", [])
        .unwrap();
    drop(connection);
    assert_eq!(
        SeriesStore::open(&path).unwrap_err(),
        StoreError::CorruptRecord { record: "series" }
    );
}

#[test]
fn a_draft_read_inside_a_series_commit_is_not_a_confirmed_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("series.sqlite");
    let confirmed = series_snapshot(&mut SequentialIdGenerator::new(14), &path);
    let mut store = SeriesStore::open(&path).unwrap();
    // El borrador ve las escrituras pendientes, pero si el comando falla no
    // queda nada: ni versión nueva ni datos que un capítulo pueda adoptar.
    let error = store
        .commit(confirmed.version(), &command("series.edit"), |writer| {
            writer.set_glossary(&[entry("先輩", "sempai")])?;
            let draft = writer.current()?;
            assert_eq!(draft.glossary(), [entry("先輩", "sempai")]);
            assert_eq!(draft.series(), confirmed.series());
            Err::<(), _>(StoreError::NotFound { entity: "prueba" })
        })
        .unwrap_err();
    assert_eq!(error, StoreError::NotFound { entity: "prueba" });
    assert_eq!(store.version().unwrap(), confirmed.version());
    assert_eq!(store.current().unwrap(), confirmed);

    // Confirmado, el borrador coincide con la instantánea de la versión nueva.
    let committed = store
        .commit(confirmed.version(), &command("series.edit"), |writer| {
            writer.set_glossary(&[entry("先輩", "sempai")])?;
            writer.current()
        })
        .unwrap();
    let snapshot = store.snapshot(committed.version).unwrap();
    assert_eq!(committed.value.glossary(), snapshot.glossary());
    assert_eq!(committed.value.series(), snapshot.series());
    assert_eq!(committed.value.characters(), snapshot.characters());
}

#[test]
fn the_linguistic_content_changes_only_with_what_the_prompts_use() {
    let directory = tempfile::tempdir().unwrap();
    let mut ids = SequentialIdGenerator::new(7);
    let path = directory.path().join("series.sqlite");
    let base = series_snapshot(&mut ids, &path);
    let mut store = SeriesStore::open(&path).unwrap();
    let mut edit = |change: &dyn Fn(&mut SeriesWriter<'_>) -> Result<(), StoreError>| {
        let version = store.version().unwrap();
        store
            .commit(version, &command("series.edit"), |writer| change(writer))
            .unwrap();
        store.current().unwrap()
    };
    let chapter = ChapterStyle::default();
    let content = base.linguistic(&chapter);
    assert_eq!(content.glossary, base.glossary());
    assert_eq!(content.characters, base.characters());
    let debug = format!("{content:?}");
    assert!(!debug.contains("Haruka") && !debug.contains("senpai"));

    // Nombre, tipografía, destino de las notas y versión no cuentan.
    let mut style = base.series().style.clone();
    style.typography.font_size = Some(FontSizeRange::new(8.0, 14.0).unwrap());
    style.notes.destination = NoteDestination::ChapterEnd;
    let composition = edit(&|writer| {
        writer.set_name("Otro nombre")?;
        writer.set_style(&style)
    });
    assert_ne!(composition.version(), base.version());
    assert_ne!(composition.fingerprint(), base.fingerprint());
    assert_eq!(composition.linguistic(&chapter), content);
    assert_eq!(
        composition.linguistic(&chapter).fingerprint(),
        content.fingerprint()
    );

    // El glosario, los personajes y la guía lingüística sí.
    let glossary = edit(&|writer| writer.set_glossary(&[entry("先輩", "sénpai")]));
    let characters = edit(&|writer| writer.set_characters(&[]));
    style.honorifics.italic = !style.honorifics.italic;
    let guide = edit(&|writer| writer.set_style(&style));
    let fingerprints: BTreeSet<_> = [&base, &glossary, &characters, &guide]
        .into_iter()
        .map(|snapshot| snapshot.linguistic(&chapter).fingerprint())
        .collect();
    assert_eq!(fingerprints.len(), 4);

    // El destino que fija el capítulo sustituye al de la serie.
    let spain = ChapterStyle {
        target: Some(TargetLanguage::EuropeanSpanish),
    };
    let overridden = guide.linguistic(&spain).fingerprint();
    assert_ne!(overridden, guide.linguistic(&chapter).fingerprint());
    style.target = TargetLanguage::EuropeanSpanish;
    let same_target = edit(&|writer| writer.set_style(&style));
    assert_eq!(same_target.linguistic(&spain).fingerprint(), overridden);
}
