//! Datos sintéticos compartidos por las pruebas del almacén.
//!
//! Todo se crea en directorios temporales con `tempfile`, sin red ni
//! servicios externos. Reproducir un fallo de `proptest`: la semilla queda en
//! `crates/musubi-store/proptest-regressions/tests/<archivo>.txt`; también se
//! puede fijar `PROPTEST_RNG_SEED=<semilla>` y ejecutar
//! `cargo test -p musubi-store --test <archivo> <prueba>`.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use proptest::test_runner::{Config as ProptestConfig, FileFailurePersistence};

use musubi_domain::stages::translation::{Gender, GlossaryEntry, KnownCharacter};
use musubi_domain::{
    AssetRef, AssetRole, AutomaticProvenance, BackgroundTreatment, Chapter, ChapterContent,
    ChapterId, ChapterStyle, CharacterId, CleanPatch, Confidence, CulturalNote, EditorialText,
    Fingerprint, Issue, LlmFlag, MaskExtent, MaskQuality, MaskRef, NoteAnchor, NoteBandPosition,
    NoteDestination, NoteDisposition, NoteId, Page, PageContent, PageDimensions, PageId, Panel,
    PanelId, PatchAction, PatchId, PhysicalSize, PixelPoint, PixelRect, PixelSize, Point, Polygon,
    Proposal, Rect, RegionGeometry, RegionId, RegionKind, Register, ResolutionOrigin,
    SequentialIdGenerator, Series, SeriesId, SourceLanguage, StageKind, StyleGuide, TargetLanguage,
    TextRegion, Tracked,
};
use musubi_store::{
    CommandKind, PROJECT_DATABASE, Precondition, Project, ProjectRevision, PublishedAsset,
    RevisionScope, SeriesSnapshot, SeriesStore, SeriesVersion, StoredUnit,
};

pub fn proptest_config(file: &'static str) -> ProptestConfig {
    ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(file))),
        ..ProptestConfig::default()
    }
}

pub fn command(name: &str) -> CommandKind {
    CommandKind::new(name).unwrap()
}

pub fn hash(byte: u8) -> Fingerprint {
    Fingerprint::from_bytes([byte; 32])
}

pub fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect::new(x, y, width, height).unwrap()
}

pub fn dimensions() -> PageDimensions {
    PageDimensions::new(
        PixelSize::new(1000, 1500).unwrap(),
        PhysicalSize::new(515.9, 728.5).unwrap(),
    )
}

pub fn model<T>(value: T, confidence: f32, input: u8) -> Proposal<T> {
    Proposal::new(value, AutomaticProvenance::Model)
        .with_confidence(Confidence::new(confidence).unwrap())
        .with_input_hash(hash(input))
}

pub fn mask_ref(
    asset: &PublishedAsset,
    role: AssetRole,
    extent: MaskExtent,
    quality: MaskQuality,
) -> MaskRef {
    MaskRef {
        asset: asset_ref(asset, role),
        extent,
        quality,
    }
}

pub fn asset_ref(asset: &PublishedAsset, role: AssetRole) -> AssetRef {
    AssetRef {
        page_id: asset.page_id(),
        role,
        fingerprint: asset.fingerprint(),
    }
}

/// Instantánea de una serie con glosario y personajes. Solo `SeriesStore`
/// construye instantáneas, así que se crea su base en `path`.
pub fn series_snapshot(ids: &mut SequentialIdGenerator, path: &Path) -> SeriesSnapshot {
    let mut style = StyleGuide::default();
    style.honorifics.italic = true;
    let series = Series {
        id: SeriesId::generate(ids),
        name: "Serie de prueba".to_owned(),
        style,
    };
    let character = KnownCharacter {
        id: CharacterId::generate(ids),
        name: EditorialText::new("Haruka"),
        gender: Gender::Female,
    };
    let mut store = SeriesStore::create(path, &series).unwrap();
    store
        .commit(SeriesVersion::FIRST, &command("series.edit"), |writer| {
            writer.set_glossary(&[GlossaryEntry {
                source: EditorialText::new("先輩"),
                target: EditorialText::new("senpai"),
            }])?;
            writer.set_characters(&[character])
        })
        .unwrap();
    store.current().unwrap()
}

/// Proyecto con un capítulo de dos páginas que cubre todos los estados de
/// campo que debe conservar la persistencia.
///
/// Los campos se sueltan en orden de declaración: el proyecto se cierra antes
/// de borrar el directorio temporal.
pub struct Fixture {
    pub project: Project,
    pub root: PathBuf,
    pub content: ChapterContent,
    pub series: SeriesSnapshot,
    pub ids: SequentialIdGenerator,
    /// Recursos publicados y confirmados, por nombre.
    pub assets: Vec<(&'static str, PublishedAsset)>,
    pub directory: tempfile::TempDir,
}

impl Fixture {
    pub fn asset(&self, name: &str) -> PublishedAsset {
        self.assets
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, asset)| *asset)
            .unwrap()
    }

    pub fn page_id(&self, index: usize) -> PageId {
        self.content.pages[index].page.id()
    }

    pub fn reopen(
        self,
    ) -> (
        tempfile::TempDir,
        PathBuf,
        Project,
        musubi_store::AssetReport,
        ChapterContent,
    ) {
        let Self {
            directory,
            root,
            project,
            content,
            ..
        } = self;
        drop(project);
        let (project, report) = Project::open(&root).unwrap();
        (directory, root, project, report, content)
    }
}

pub fn empty_project(
    directory: &Path,
) -> (Project, Chapter, SeriesSnapshot, SequentialIdGenerator) {
    let mut ids = SequentialIdGenerator::new(1_764_547_200_000);
    let series = series_snapshot(&mut ids, &directory.with_extension("series.sqlite"));
    let chapter = Chapter {
        id: ChapterId::generate(&mut ids),
        series_id: series.series().id,
        source_language: SourceLanguage::Japanese,
        style: ChapterStyle {
            target: Some(TargetLanguage::EuropeanSpanish),
        },
    };
    let project = Project::create(directory, &chapter, &series).unwrap();
    (project, chapter, series, ids)
}

pub fn fixture() -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("MiSerie_cap01.musubi");
    let (mut project, chapter, series, mut ids) = empty_project(&root);

    let page_ids = [PageId::generate(&mut ids), PageId::generate(&mut ids)];
    let publish = |page: PageId, bytes: &[u8]| project.assets().publish(page, bytes).unwrap();
    let assets: Vec<(&'static str, PublishedAsset)> = vec![
        ("source-1", publish(page_ids[0], b"imagen de origen 1")),
        ("source-2", publish(page_ids[1], b"imagen de origen 2")),
        ("text-mask-1", publish(page_ids[0], b"mascara de texto 1")),
        ("bubble-mask-1", publish(page_ids[0], b"mascara de globo 1")),
        ("text-mask-2", publish(page_ids[1], b"mascara de texto 2")),
        ("patch-mask-1", publish(page_ids[0], b"mascara de parche 1")),
        (
            "patch-paint-1",
            publish(page_ids[0], b"pintura de parche 1"),
        ),
        ("patch-mask-2", publish(page_ids[1], b"mascara de parche 2")),
    ];
    let get = |name: &str| {
        assets
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, asset)| *asset)
            .unwrap()
    };

    // Página 1: una viñeta humana, otra detectada y dos regiones.
    let mut page_1 = Page::new(
        page_ids[0],
        chapter.id,
        NonZeroU32::new(1).unwrap(),
        dimensions(),
        ResolutionOrigin::Declared,
        asset_ref(&get("source-1"), AssetRole::SourceImage),
    );
    let panel_a = Panel::new(
        PanelId::generate(&mut ids),
        page_ids[0],
        Tracked::human(
            RegionGeometry::from_bbox(rect(0.0, 0.0, 1000.0, 700.0)),
            Some(hash(10)),
        ),
        0,
    );
    let mut panel_b = Panel::new(
        PanelId::generate(&mut ids),
        page_ids[0],
        Tracked::from_proposal(model(
            RegionGeometry::from_bbox(rect(0.0, 700.0, 1000.0, 800.0)),
            0.75,
            11,
        )),
        1,
    );
    let _ = panel_b.geometry_mut().propose(model(
        RegionGeometry::from_bbox(rect(0.0, 710.0, 1000.0, 790.0)),
        0.8,
        12,
    ));

    let polygon = Polygon::new(vec![
        Point::new(110.0, 110.0).unwrap(),
        Point::new(240.0, 115.0).unwrap(),
        Point::new(200.0, 210.0).unwrap(),
    ])
    .unwrap();
    let mut region_a = TextRegion::new(
        RegionId::generate(&mut ids),
        page_ids[0],
        Tracked::from_proposal(model(
            RegionGeometry::new(rect(100.0, 100.0, 150.0, 120.0), Some(polygon)).unwrap(),
            0.93,
            20,
        )),
        Tracked::from_proposal(
            Proposal::new(RegionKind::DialogueBubble, AutomaticProvenance::Heuristic)
                .with_confidence(Confidence::new(0.6).unwrap()),
        ),
        0,
    )
    .unwrap();
    region_a
        .panel_id_mut()
        .set_by_human(panel_a.id(), Some(hash(21)));
    region_a.background_mut().clear_by_human(Some(hash(22)));
    let _ = region_a.text_mask_mut().propose(model(
        mask_ref(
            &get("text-mask-1"),
            AssetRole::TextMask,
            MaskExtent::Crop(
                PixelRect::new(
                    PixelPoint { x: 100, y: 100 },
                    PixelSize::new(150, 120).unwrap(),
                )
                .unwrap(),
            ),
            MaskQuality::Usable,
        ),
        0.88,
        23,
    ));
    region_a.bubble_mask_mut().set_by_human(
        mask_ref(
            &get("bubble-mask-1"),
            AssetRole::BubbleMask,
            MaskExtent::FullPage,
            MaskQuality::Provisional,
        ),
        Some(hash(24)),
    );
    let _ = region_a.source_text_mut().propose(model(
        EditorialText::new("先輩、遅いですよ！"),
        0.97,
        25,
    ));
    region_a
        .translation_mut()
        .set_by_human(EditorialText::new("¡Llegas tarde, senpai!"), Some(hash(26)));
    let _ = region_a.speaker_mut().propose(
        Proposal::new(CharacterId::generate(&mut ids), AutomaticProvenance::Llm)
            .with_input_hash(hash(27)),
    );
    // Valor humano reactivado: visible, pero ya acepta propuestas.
    region_a.register_mut().set_by_human(Register::Usted, None);
    let _ = region_a.register_mut().reenable_proposals();
    region_a.approve(hash(28), hash(28)).unwrap();
    region_a.issues_mut().insert(Issue::StaleHumanField);
    region_a.issues_mut().insert(Issue::Flag(LlmFlag::Wordplay));

    let mut region_b = TextRegion::new(
        RegionId::generate(&mut ids),
        page_ids[0],
        Tracked::human(
            RegionGeometry::from_bbox(rect(600.0, 900.0, 200.0, 100.0)),
            Some(hash(30)),
        ),
        Tracked::human(RegionKind::Ignore, Some(hash(31))),
        1,
    )
    .unwrap();
    // Geometría reactivada y luego reemplazada por una propuesta.
    let _ = region_b.geometry_mut().reenable_proposals();
    let _ = region_b.geometry_mut().propose(model(
        RegionGeometry::from_bbox(rect(605.0, 905.0, 190.0, 90.0)),
        0.7,
        32,
    ));
    region_b.translation_mut().clear_by_human(None);
    let _ = region_b.translation_mut().reenable_proposals();
    region_b
        .sfx_anchor_mut()
        .set_by_human(Point::new(700.0, 950.0).unwrap(), Some(hash(33)));
    region_b.mark_reviewed(hash(34), hash(34)).unwrap();

    page_1.set_region_sequence_by_human(vec![region_b.id(), region_a.id()]);
    page_1.set_panel_sequence_by_human(vec![panel_b.id(), panel_a.id()]);
    page_1
        .note_band_mut()
        .set_by_human(NoteBandPosition::Top, Some(hash(35)));

    // Página 2: sin viñetas, una región de fondo y confirmación sin rotulación.
    let mut page_2 = Page::new(
        page_ids[1],
        chapter.id,
        NonZeroU32::new(2).unwrap(),
        dimensions(),
        ResolutionOrigin::Assumed,
        asset_ref(&get("source-2"), AssetRole::SourceImage),
    );
    page_2.note_band_mut().clear_by_human(Some(hash(40)));
    page_2.confirm_no_lettering(hash(41), hash(41)).unwrap();
    let mut region_c = TextRegion::new(
        RegionId::generate(&mut ids),
        page_ids[1],
        Tracked::from_proposal(model(
            RegionGeometry::from_bbox(rect(50.0, 50.0, 300.0, 80.0)),
            0.5,
            42,
        )),
        Tracked::from_proposal(model(RegionKind::BackgroundText, 0.4, 43)),
        0,
    )
    .unwrap();
    let _ = region_c.background_mut().propose(Proposal::new(
        BackgroundTreatment::Note,
        AutomaticProvenance::Llm,
    ));
    let _ = region_c.text_mask_mut().propose(model(
        mask_ref(
            &get("text-mask-2"),
            AssetRole::TextMask,
            MaskExtent::FullPage,
            MaskQuality::Usable,
        ),
        0.9,
        44,
    ));
    region_c
        .source_text_mut()
        .set_by_human(EditorialText::new("文化祭"), Some(hash(45)));
    let _ =
        region_c
            .translation_mut()
            .propose(model(EditorialText::new("Festival escolar"), 0.8, 46));
    region_c.issues_mut().insert(Issue::LowKindConfidence);
    region_c.issues_mut().insert(Issue::InpaintFailed);

    // Notas: una anclada al texto y otra de fondo, excluida por el editor.
    let translation = "¡Llegas tarde, senpai!";
    let start = translation.find("senpai").unwrap();
    let mut note_a = CulturalNote::new(
        NoteId::generate(&mut ids),
        chapter.id,
        region_a.id(),
        Tracked::from_proposal(model(EditorialText::new("senpai"), 0.9, 50)),
        Tracked::from_proposal(model(
            EditorialText::new("N. del T.: Compañero de cursos superiores."),
            0.9,
            51,
        )),
        Tracked::from_proposal(model(
            NoteAnchor::Text {
                region_id: region_a.id(),
                text_hash: hash(52),
                byte_range: start..start + "senpai".len(),
            },
            0.9,
            53,
        )),
        Tracked::from_proposal(model(NoteDisposition::Included, 0.9, 54)),
    )
    .unwrap();
    note_a.explanation_mut().set_by_human(
        EditorialText::new("N. del T.: Estudiante de un curso superior."),
        Some(hash(55)),
    );
    note_a
        .destination_override_mut()
        .set_by_human(NoteDestination::ChapterEnd, None);
    note_a.approve(hash(56), hash(56)).unwrap();
    note_a.set_layout_flags(true, false);

    let mut note_b = CulturalNote::new(
        NoteId::generate(&mut ids),
        chapter.id,
        region_c.id(),
        Tracked::from_proposal(model(EditorialText::new("文化祭"), 0.7, 57)),
        Tracked::from_proposal(model(
            EditorialText::new("N. del T.: Festival escolar."),
            0.7,
            58,
        )),
        Tracked::from_proposal(model(
            NoteAnchor::Background {
                region_id: region_c.id(),
            },
            0.7,
            59,
        )),
        Tracked::from_proposal(model(NoteDisposition::Candidate, 0.7, 60)),
    )
    .unwrap();
    note_b
        .disposition_mut()
        .set_by_human(NoteDisposition::Excluded, Some(hash(61)));
    note_b
        .destination_override_mut()
        .clear_by_human(Some(hash(62)));

    let patch_1 = CleanPatch {
        id: PatchId::generate(&mut ids),
        page_id: page_ids[0],
        source_hash: get("source-1").fingerprint(),
        mask: mask_ref(
            &get("patch-mask-1"),
            AssetRole::PatchMask,
            MaskExtent::Crop(
                PixelRect::new(PixelPoint { x: 10, y: 20 }, PixelSize::new(30, 40).unwrap())
                    .unwrap(),
            ),
            MaskQuality::Usable,
        ),
        action: PatchAction::Paint(asset_ref(&get("patch-paint-1"), AssetRole::PatchPaint)),
    };
    let patch_2 = CleanPatch {
        id: PatchId::generate(&mut ids),
        page_id: page_ids[1],
        source_hash: get("source-2").fingerprint(),
        mask: mask_ref(
            &get("patch-mask-2"),
            AssetRole::PatchMask,
            MaskExtent::FullPage,
            MaskQuality::Usable,
        ),
        action: PatchAction::Restore,
    };

    let content = ChapterContent {
        chapter: chapter.clone(),
        pages: vec![
            PageContent {
                page: page_1,
                panels: vec![panel_a, panel_b],
                regions: vec![region_a, region_b],
            },
            PageContent {
                page: page_2,
                panels: Vec::new(),
                regions: vec![region_c],
            },
        ],
        // El orden de las notas y parches es el de su inserción.
        notes: vec![note_a, note_b],
        patches: vec![patch_2, patch_1],
    };
    content.validate().unwrap();

    let committed = project
        .commit(
            Precondition::expected([(RevisionScope::Chapter, ProjectRevision::FIRST)]),
            &command("chapter.import"),
            |writer| {
                for (_, asset) in &assets {
                    writer.confirm_asset(asset)?;
                }
                for page in &content.pages {
                    writer.insert_page_content(page)?;
                }
                for note in &content.notes {
                    writer.put_note(note)?;
                }
                for patch in &content.patches {
                    writer.put_patch(patch)?;
                }
                Ok(())
            },
        )
        .unwrap();
    assert!(committed.changed);
    assert_eq!(committed.version.get(), 2);

    Fixture {
        directory,
        root,
        project,
        content,
        series,
        ids,
        assets,
    }
}

/// Unidades que no son de la importación, para comparar las del resto de
/// etapas. Cada página tiene además la suya.
pub fn stage_units(project: &Project) -> Vec<StoredUnit> {
    let mut units = project.unit_states().unwrap();
    units.retain(|unit| unit.state.stage != StageKind::Ingest);
    units
}

/// Versión del esquema de `project.sqlite`.
pub fn schema_version(root: &Path) -> i64 {
    rusqlite::Connection::open(root.join(PROJECT_DATABASE))
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

/// Columnas que añaden las versiones 7, 8 y 9.
pub const ADDED_COLUMNS: &[&str] = &[
    "work_units.result_cleaning_doubt",
    "regions.dismissed",
    "work_units.result_outside_bubble",
];

/// Todas las filas de todas las tablas, sin las columnas `tabla.columna` de
/// `without`.
pub fn rows(root: &Path, without: &[&str]) -> BTreeMap<String, Vec<String>> {
    let raw = rusqlite::Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    let list = |sql: &str| -> Vec<String> {
        raw.prepare(sql)
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let tables = list("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name");
    let dump = |table: String| {
        let columns = list(&format!("SELECT name FROM pragma_table_info('{table}')"));
        let values: Vec<String> = columns
            .iter()
            .filter(|column| !without.contains(&format!("{table}.{column}").as_str()))
            .map(|column| format!("quote({column})"))
            .collect();
        let values = values.join(" || ',' || ");
        let rows = list(&format!("SELECT {values} AS row FROM {table} ORDER BY row"));
        (table, rows)
    };
    tables.into_iter().map(dump).collect()
}

/// Devuelve `work_units` a su forma de la versión 8, sin el resultado
/// `outside_bubble`.
fn remove_outside_bubble(connection: &rusqlite::Connection) {
    let mut table: String = connection
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name = 'work_units'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    for added in [
        ", 'outside_bubble'",
        "
    result_outside_bubble INTEGER
        CHECK ((result_kind = 'outside_bubble') = (result_outside_bubble IS NOT NULL)
               AND (result_outside_bubble IS NULL OR result_outside_bubble IN (0, 1))),",
    ] {
        assert!(table.contains(added), "{added}");
        table = table.replace(added, "");
    }
    rebuild_work_units(
        connection,
        &format!("{table};"),
        "stage, scope, status, input_key, revision,
         result_kind, result_max_chars, result_digest, result_cleaning_doubt",
    );
}

/// Devuelve `work_units` a su forma de la versión 6, sin el resultado
/// `cleaning_doubt`. El SQL es el de las migraciones 1 y 2, literal: el almacén
/// compara el texto.
fn remove_cleaning_doubt(connection: &rusqlite::Connection) {
    rebuild_work_units(
        connection,
        WORK_UNITS_V6,
        "stage, scope, status, input_key, revision,
         result_kind, result_max_chars, result_digest",
    );
}

/// Crea de nuevo `work_units` con `create` y conserva `columns` de sus filas y sus
/// disparadores.
fn rebuild_work_units(connection: &rusqlite::Connection, create: &str, columns: &str) {
    let triggers = ["insert", "update", "delete"].map(|kind| -> String {
        connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name = ?1",
                [format!("ingest_units_{kind}")],
                |row| row.get(0),
            )
            .unwrap()
    });
    connection
        .execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             CREATE TEMP TABLE saved AS SELECT * FROM work_units;
             DROP TABLE work_units;
             {create}
             INSERT INTO work_units SELECT {columns} FROM saved;
             DROP TABLE saved;
             {};
             PRAGMA foreign_keys = ON;",
            triggers.join(";\n")
        ))
        .unwrap();
}

const WORK_UNITS_V6: &str = "CREATE TABLE work_units (
    stage TEXT NOT NULL CHECK (stage IN (
        'ingest', 'detect', 'bubble_seg', 'panels_order', 'classify', 'ocr', 'bible',
        'effective_classification', 'clean', 'budget', 'translate', 'resolve_notes',
        'sfx_anchor', 'typeset', 'export')),
    scope TEXT NOT NULL,
    status TEXT NOT NULL
        CHECK (status IN ('pending', 'current', 'stale', 'failed', 'skipped', 'uncertain')),
    input_key BLOB CHECK (input_key IS NULL OR length(input_key) = 32),
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    PRIMARY KEY (stage, scope)
) STRICT, WITHOUT ROWID;
ALTER TABLE work_units ADD COLUMN result_kind TEXT NOT NULL DEFAULT 'none'
    CHECK (result_kind IN ('none', 'max_chars', 'digest'));
ALTER TABLE work_units ADD COLUMN result_max_chars INTEGER
    CHECK (result_max_chars IS NULL
           OR (result_kind = 'max_chars' AND result_max_chars BETWEEN 1 AND 4294967295));
ALTER TABLE work_units ADD COLUMN result_digest BLOB
    CHECK ((result_kind = 'digest') = (result_digest IS NOT NULL)
           AND (result_digest IS NULL OR length(result_digest) = 32));";

/// Quita el rol `detections` de `work_unit_outputs`, como era hasta la versión
/// 5, y conserva sus filas y sus disparadores.
fn remove_detections_role(connection: &rusqlite::Connection) {
    let sql = |name: &str| -> String {
        connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name = ?1",
                [name],
                |row| row.get(0),
            )
            .unwrap()
    };
    let table = sql("work_unit_outputs")
        .replace("\"work_unit_outputs\"", "work_unit_outputs")
        .replace(",\n        'detections'", "");
    let triggers =
        ["insert", "update", "delete"].map(|kind| sql(&format!("ingest_outputs_{kind}")));
    connection
        .execute_batch(&format!(
            "PRAGMA foreign_keys = OFF;
             CREATE TEMP TABLE saved AS SELECT * FROM work_unit_outputs;
             DROP TABLE work_unit_outputs;
             {table};
             INSERT INTO work_unit_outputs SELECT * FROM saved;
             DROP TABLE saved;
             {};
             PRAGMA foreign_keys = ON;",
            triggers.join(";\n")
        ))
        .unwrap();
}

/// Devuelve la base a una versión del esquema, de la 1 a la 8. Al abrirla, el
/// almacén exige que sus tablas coincidan exactamente con las de esa versión,
/// así que la prueba parte de una base auténtica.
pub fn downgrade(root: &Path, version: i64) {
    let connection = rusqlite::Connection::open(root.join(PROJECT_DATABASE)).unwrap();
    remove_outside_bubble(&connection);
    if version <= 7 {
        connection
            .execute_batch("ALTER TABLE regions DROP COLUMN dismissed;")
            .unwrap();
    }
    if version <= 6 {
        remove_cleaning_doubt(&connection);
    }
    if version <= 5 {
        remove_detections_role(&connection);
    }
    if version >= 4 {
        if version == 4 {
            connection
                .execute_batch(
                    "ALTER TABLE import_slots DROP COLUMN annotations;
                     ALTER TABLE import_slots DROP COLUMN reduced_dpi;",
                )
                .unwrap();
        }
        connection
            .pragma_update(None, "user_version", version)
            .unwrap();
        return;
    }
    connection
        .execute_batch(
            "DROP TRIGGER pages_need_slot;
             DROP TRIGGER pages_keep_slot;
             DROP TRIGGER ingest_units_insert;
             DROP TRIGGER ingest_units_update;
             DROP TRIGGER ingest_units_delete;
             DROP TRIGGER ingest_outputs_insert;
             DROP TRIGGER ingest_outputs_update;
             DROP TRIGGER ingest_outputs_delete;
             DROP TRIGGER import_slots_immutable_delete;
             DROP TABLE import_slots;
             DELETE FROM work_unit_outputs WHERE stage = 'ingest';
             DELETE FROM work_units WHERE stage = 'ingest';",
        )
        .unwrap();
    if version <= 2 {
        connection
            .execute_batch(
                "DROP TABLE unit_event_assets;
                 DROP TABLE unit_events;
                 DROP TABLE conflict_events;
                 DROP TABLE editorial_actions;
                 ALTER TABLE panels DROP COLUMN dismissed;
                 ALTER TABLE patches DROP COLUMN archived_revision;",
            )
            .unwrap();
    }
    if version == 1 {
        connection
            .execute_batch(
                "ALTER TABLE work_units DROP COLUMN result_digest;
                 ALTER TABLE work_units DROP COLUMN result_max_chars;
                 ALTER TABLE work_units DROP COLUMN result_kind;",
            )
            .unwrap();
    }
    connection
        .pragma_update(None, "user_version", version)
        .unwrap();
}

/// Retira el atributo de solo lectura para manipular un recurso en una prueba.
pub fn make_writable(path: &Path) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions).unwrap();
}

/// Variable que permite omitir las pruebas de enlaces en sistemas que no
/// pueden crearlos. Sin ella, no poder crear un enlace es un fallo.
pub const SKIP_LINK_TESTS: &str = "MUSUBI_STORE_SKIP_LINK_TESTS";

/// Enlace a un directorio: unión en Windows (no requiere privilegios) y
/// enlace simbólico en Unix. Devuelve `false` solo si la variable
/// [`SKIP_LINK_TESTS`] permite omitir la prueba.
pub fn link_directory(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    let result = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .output()
        .map_err(|error| error.to_string())
        .and_then(|output| {
            if output.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&output.stderr).into_owned())
            }
        });
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(target, link).map_err(|error| error.to_string());
    match result {
        Ok(()) => true,
        Err(error) if std::env::var_os(SKIP_LINK_TESTS).is_some() => {
            eprintln!("{SKIP_LINK_TESTS}: se omite la prueba, no se pudo crear el enlace: {error}");
            false
        }
        Err(error) => panic!("no se pudo crear el enlace de directorio: {error}"),
    }
}

/// Retira un enlace creado con [`link_directory`] sin tocar su destino.
pub fn remove_link(link: &Path) {
    #[cfg(windows)]
    std::fs::remove_dir(link).unwrap();
    #[cfg(unix)]
    std::fs::remove_file(link).unwrap();
}

pub fn asset_path(root: &Path, asset: &PublishedAsset) -> PathBuf {
    root.join("pages")
        .join(asset.page_id().to_string())
        .join("assets")
        .join(asset.fingerprint().to_hex())
}
