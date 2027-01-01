//! Esquemas versionados y apertura de conexiones (§6.2).
//!
//! Un `.musubi` puede venir de otra persona o estar dañado, así que cada
//! apertura trata la base como entrada no confiable:
//!
//! 1. La ruta y sus `-wal`/`-shm` deben ser archivos regulares, y SQLite la
//!    abre con `SQLITE_OPEN_NOFOLLOW`.
//! 2. Si la base ya existe, se comprueba el tipo (`application_id`) y que su
//!    versión (`user_version`) no es posterior a la que conoce este binario,
//!    sin crear ni modificar ningún archivo (véase `header`).
//! 3. En la conexión, antes de leer nada: `trusted_schema=OFF`,
//!    `SQLITE_DBCONFIG_DEFENSIVE` y `cell_size_check=ON`.
//! 4. De nuevo el tipo y la versión, ya en la instantánea de la conexión,
//!    `quick_check` y comparación de tablas, índices y disparadores con los
//!    que producen las migraciones hasta la versión declarada.
//! 5. `foreign_keys=ON` y `journal_mode=WAL` comprobados, `synchronous=FULL`
//!    y un tiempo de espera ante bloqueos.
//! 6. Migración a la última versión y nueva comparación del esquema.
//!
//! Las migraciones son de solo avance: una versión nueva añade una entrada al
//! final de la lista y nunca modifica las anteriores.
//!
//! Varias aperturas pueden migrar a la vez la misma base. La versión y el
//! esquema se leen en una misma instantánea, y cada migración espera al
//! bloqueo de escritura. Quien llega tarde intenta repetir una migración ya
//! aplicada, falla sin cambiar nada y sigue con la versión que encuentra. Por
//! eso una migración repetida debe fallar siempre: lo comprueba la prueba
//! `a_repeated_migration_always_fails`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, ffi};
use rusqlite_migration::{M, Migrations};

use crate::error::{DatabaseKind, StoreError};
use crate::header::read_identity;
use crate::paths::regular_file_or_missing;

/// Espera ante una base bloqueada por otra conexión.
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const PROJECT_APPLICATION_ID: i32 = 0x4D53_4250; // «MSBP»
const SERIES_APPLICATION_ID: i32 = 0x4D53_4253; // «MSBS»

/// Esquema inicial de `project.sqlite`.
///
/// * Las entidades guardan su estado completo como JSON canónico en `data`.
///   Las columnas restantes son proyecciones de ese JSON para las claves
///   foráneas y las comprobaciones; al leer se verifica que coinciden.
/// * Las claves foráneas compuestas `(id, page_id)` impiden vincular una
///   viñeta, una región, una secuencia o un recurso de otra página.
/// * `assets` registra los recursos publicados cuya referencia se confirmó.
///   Es de solo inserción: una fila confirmada nunca se borra, de modo que la
///   limpieza de huérfanos no puede retirar nada que use el estado vigente,
///   el historial o una revisión.
/// * `revisions` y `project_events` son de solo inserción.
/// * `revisions` es el contador global de confirmaciones, que ordena el
///   historial. `chapter.settings_revision` y `pages.revision` guardan la
///   última confirmación que cambió cada alcance: son las revisiones de
///   partida que comprueban los comandos (§6.2).
/// * Las viñetas, regiones y notas archivadas conservan su fila, su ID y su
///   posición, con `archived_revision` igual a la confirmación que las
///   archivó. Así las notas que las referencian y el historial siguen siendo
///   válidos y se pueden restaurar (§4.4).
/// * `reconciliation_conflicts` guarda por página los conflictos de
///   reconciliación de regiones y de viñetas pendientes de resolver, con
///   sus detecciones propuestas.
///
/// Excepción a la regla de no modificar una migración publicada: S1.3
/// modificó esta v1 (revisiones por alcance, archivado y conflictos) porque
/// S1.2, que la introdujo, aún no se había integrado en `main` y no existía
/// ninguna base publicada (decisión del usuario del 2026-12-18). A partir
/// de la integración en `main`, todo cambio va en una migración nueva.
const PROJECT_V1: &str = r#"
PRAGMA application_id = 1297302096;

CREATE TABLE revisions (
    revision INTEGER PRIMARY KEY CHECK (revision >= 1),
    parent INTEGER REFERENCES revisions(revision),
    command TEXT NOT NULL CHECK (length(command) BETWEEN 1 AND 64),
    created_at_ms INTEGER NOT NULL CHECK (created_at_ms >= 0),
    CHECK ((revision = 1 AND parent IS NULL) OR parent = revision - 1)
) STRICT;

CREATE TABLE chapter (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    id TEXT NOT NULL UNIQUE CHECK (length(id) = 26),
    series_id TEXT NOT NULL CHECK (length(series_id) = 26),
    data TEXT NOT NULL CHECK (json_valid(data)),
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    settings_revision INTEGER NOT NULL REFERENCES revisions(revision),
    series_version INTEGER NOT NULL CHECK (series_version >= 1),
    series_snapshot TEXT NOT NULL CHECK (json_valid(series_snapshot)),
    series_fingerprint BLOB NOT NULL CHECK (length(series_fingerprint) = 32)
) STRICT;

CREATE TABLE assets (
    page_id TEXT NOT NULL CHECK (length(page_id) = 26),
    fingerprint BLOB NOT NULL CHECK (length(fingerprint) = 32),
    byte_len INTEGER NOT NULL CHECK (byte_len >= 0),
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    PRIMARY KEY (page_id, fingerprint)
) STRICT, WITHOUT ROWID;

CREATE TABLE pages (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) = 26),
    chapter_id TEXT NOT NULL REFERENCES chapter(id),
    number INTEGER NOT NULL UNIQUE CHECK (number >= 1),
    source_page TEXT NOT NULL CHECK (source_page = id),
    source_fp BLOB NOT NULL,
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    data TEXT NOT NULL CHECK (json_valid(data)),
    FOREIGN KEY (source_page, source_fp) REFERENCES assets(page_id, fingerprint)
) STRICT;

CREATE TABLE panels (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) = 26),
    page_id TEXT NOT NULL REFERENCES pages(id),
    position INTEGER NOT NULL,
    archived_revision INTEGER REFERENCES revisions(revision),
    data TEXT NOT NULL CHECK (json_valid(data)),
    UNIQUE (id, page_id),
    UNIQUE (page_id, position)
) STRICT;

CREATE TABLE regions (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) = 26),
    page_id TEXT NOT NULL REFERENCES pages(id),
    position INTEGER NOT NULL,
    panel_id TEXT,
    text_mask_page TEXT CHECK (text_mask_page IS NULL OR text_mask_page = page_id),
    text_mask_fp BLOB,
    bubble_mask_page TEXT CHECK (bubble_mask_page IS NULL OR bubble_mask_page = page_id),
    bubble_mask_fp BLOB,
    archived_revision INTEGER REFERENCES revisions(revision),
    data TEXT NOT NULL CHECK (json_valid(data)),
    UNIQUE (id, page_id),
    UNIQUE (page_id, position),
    CHECK ((text_mask_page IS NULL) = (text_mask_fp IS NULL)),
    CHECK ((bubble_mask_page IS NULL) = (bubble_mask_fp IS NULL)),
    FOREIGN KEY (panel_id, page_id) REFERENCES panels(id, page_id),
    FOREIGN KEY (text_mask_page, text_mask_fp) REFERENCES assets(page_id, fingerprint),
    FOREIGN KEY (bubble_mask_page, bubble_mask_fp) REFERENCES assets(page_id, fingerprint)
) STRICT;
CREATE INDEX regions_panel ON regions(panel_id, page_id);

CREATE TABLE page_region_sequence (
    page_id TEXT NOT NULL REFERENCES pages(id),
    position INTEGER NOT NULL CHECK (position >= 0),
    region_id TEXT NOT NULL,
    PRIMARY KEY (page_id, position),
    UNIQUE (page_id, region_id),
    FOREIGN KEY (region_id, page_id) REFERENCES regions(id, page_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX page_region_sequence_region ON page_region_sequence(region_id, page_id);

CREATE TABLE page_panel_sequence (
    page_id TEXT NOT NULL REFERENCES pages(id),
    position INTEGER NOT NULL CHECK (position >= 0),
    panel_id TEXT NOT NULL,
    PRIMARY KEY (page_id, position),
    UNIQUE (page_id, panel_id),
    FOREIGN KEY (panel_id, page_id) REFERENCES panels(id, page_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX page_panel_sequence_panel ON page_panel_sequence(panel_id, page_id);

CREATE TABLE notes (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) = 26),
    chapter_id TEXT NOT NULL REFERENCES chapter(id),
    position INTEGER NOT NULL UNIQUE,
    origin_region_id TEXT NOT NULL REFERENCES regions(id),
    anchor_region_id TEXT NOT NULL REFERENCES regions(id),
    archived_revision INTEGER REFERENCES revisions(revision),
    data TEXT NOT NULL CHECK (json_valid(data))
) STRICT;
CREATE INDEX notes_origin ON notes(origin_region_id);
CREATE INDEX notes_anchor ON notes(anchor_region_id);

CREATE TABLE patches (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) = 26),
    page_id TEXT NOT NULL REFERENCES pages(id),
    apply_order INTEGER NOT NULL UNIQUE,
    mask_page TEXT NOT NULL CHECK (mask_page = page_id),
    mask_fp BLOB NOT NULL,
    paint_page TEXT CHECK (paint_page IS NULL OR paint_page = page_id),
    paint_fp BLOB,
    data TEXT NOT NULL CHECK (json_valid(data)),
    CHECK ((paint_page IS NULL) = (paint_fp IS NULL)),
    FOREIGN KEY (mask_page, mask_fp) REFERENCES assets(page_id, fingerprint),
    FOREIGN KEY (paint_page, paint_fp) REFERENCES assets(page_id, fingerprint)
) STRICT;
CREATE INDEX patches_page ON patches(page_id);

CREATE TABLE reconciliation_conflicts (
    page_id TEXT NOT NULL REFERENCES pages(id),
    element TEXT NOT NULL CHECK (element IN ('region', 'panel')),
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    data TEXT NOT NULL CHECK (json_valid(data)),
    PRIMARY KEY (page_id, element)
) STRICT, WITHOUT ROWID;

CREATE TABLE work_units (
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

CREATE TABLE work_unit_outputs (
    stage TEXT NOT NULL,
    scope TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 0),
    page_id TEXT NOT NULL,
    fingerprint BLOB NOT NULL,
    role TEXT NOT NULL CHECK (role IN (
        'source_image', 'clean_art', 'text_mask', 'bubble_mask', 'patch_mask', 'patch_paint')),
    PRIMARY KEY (stage, scope, position),
    FOREIGN KEY (stage, scope) REFERENCES work_units(stage, scope) ON DELETE CASCADE,
    FOREIGN KEY (page_id, fingerprint) REFERENCES assets(page_id, fingerprint)
) STRICT, WITHOUT ROWID;

CREATE TABLE project_events (
    id INTEGER PRIMARY KEY,
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    seq INTEGER NOT NULL CHECK (seq >= 0),
    entity TEXT NOT NULL
        CHECK (entity IN ('chapter', 'series', 'page', 'panel', 'region', 'note', 'patch')),
    entity_id TEXT NOT NULL,
    before TEXT CHECK (before IS NULL OR json_valid(before)),
    after TEXT CHECK (after IS NULL OR json_valid(after)),
    CHECK (before IS NOT NULL OR after IS NOT NULL),
    UNIQUE (revision, seq)
) STRICT;
CREATE INDEX project_events_entity ON project_events(entity, entity_id);

CREATE TABLE event_assets (
    event_id INTEGER NOT NULL REFERENCES project_events(id),
    page_id TEXT NOT NULL,
    fingerprint BLOB NOT NULL,
    PRIMARY KEY (event_id, page_id, fingerprint),
    FOREIGN KEY (page_id, fingerprint) REFERENCES assets(page_id, fingerprint)
) STRICT, WITHOUT ROWID;
CREATE INDEX event_assets_asset ON event_assets(page_id, fingerprint);

CREATE TRIGGER revisions_immutable_update BEFORE UPDATE ON revisions
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER revisions_immutable_delete BEFORE DELETE ON revisions
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER project_events_immutable_update BEFORE UPDATE ON project_events
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER project_events_immutable_delete BEFORE DELETE ON project_events
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER event_assets_immutable_update BEFORE UPDATE ON event_assets
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER event_assets_immutable_delete BEFORE DELETE ON event_assets
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER assets_immutable_update BEFORE UPDATE ON assets
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER assets_immutable_delete BEFORE DELETE ON assets
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER chapter_identity BEFORE UPDATE OF id, series_id ON chapter
WHEN NEW.id IS NOT OLD.id OR NEW.series_id IS NOT OLD.series_id
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
"#;

/// Resultado de las unidades de trabajo que no es un recurso ni un campo de
/// una entidad (`UnitResult`). Las unidades anteriores quedan sin resultado
/// (`none`), así que el pipeline las trata como un resultado distinto y
/// recalcula lo que dependa de él.
///
/// * `result_kind` distingue «sin resultado» de un `max_chars` que no aplica,
///   que también deja `result_max_chars` a `NULL`.
/// * Cada valor solo puede acompañar a su tipo, y una huella no puede faltar.
const PROJECT_V2: &str = r#"
ALTER TABLE work_units ADD COLUMN result_kind TEXT NOT NULL DEFAULT 'none'
    CHECK (result_kind IN ('none', 'max_chars', 'digest'));
ALTER TABLE work_units ADD COLUMN result_max_chars INTEGER
    CHECK (result_max_chars IS NULL
           OR (result_kind = 'max_chars' AND result_max_chars BETWEEN 1 AND 4294967295));
ALTER TABLE work_units ADD COLUMN result_digest BLOB
    CHECK ((result_kind = 'digest') = (result_digest IS NOT NULL)
           AND (result_digest IS NULL OR length(result_digest) = 32));
"#;

/// Historial editorial: qué se puede deshacer y rehacer (§6.2).
///
/// * `editorial_actions` asocia una revisión con su acción. Un `undo` o un
///   `redo` apunta a la edición que deshace o rehace. Las confirmaciones del
///   pipeline y las anteriores a esta versión no tienen fila, así que no
///   entran en la pila.
/// * `conflict_events` guarda el cambio de los conflictos de reconciliación
///   de una página, que no son una entidad de `project_events`.
///   `proposals_lost` indica que el cambio descartó detecciones pendientes
///   sin que nadie las resolviera.
/// * `unit_events` guarda el estado completo de cada unidad de trabajo antes y
///   después de un comando editorial, para reponerlo al deshacer.
///   `unit_event_assets` protege los recursos que usan esos estados.
/// * `panels.dismissed` marca las viñetas que archivó el editor, que absorben
///   las detecciones que coinciden con ellas (§4.4).
/// * Los parches se archivan como las demás entidades, para que deshacer su
///   creación no borre una fila con historial.
const PROJECT_V3: &str = r#"
ALTER TABLE patches ADD COLUMN archived_revision INTEGER REFERENCES revisions(revision);
ALTER TABLE panels ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0
    CHECK (dismissed = 0 OR (dismissed = 1 AND archived_revision IS NOT NULL));

CREATE TABLE editorial_actions (
    revision INTEGER PRIMARY KEY REFERENCES revisions(revision),
    action TEXT NOT NULL CHECK (action IN ('edit', 'undo', 'redo')),
    target INTEGER REFERENCES editorial_actions(revision),
    CHECK ((action = 'edit') = (target IS NULL)),
    CHECK (target IS NULL OR target < revision)
) STRICT;

CREATE TABLE conflict_events (
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    seq INTEGER NOT NULL CHECK (seq >= 0),
    page_id TEXT NOT NULL REFERENCES pages(id),
    element TEXT NOT NULL CHECK (element IN ('region', 'panel')),
    before TEXT CHECK (before IS NULL OR json_valid(before)),
    after TEXT CHECK (after IS NULL OR json_valid(after)),
    proposals_lost INTEGER NOT NULL CHECK (proposals_lost IN (0, 1)),
    CHECK (before IS NOT NULL OR after IS NOT NULL),
    PRIMARY KEY (revision, seq)
) STRICT, WITHOUT ROWID;

CREATE TABLE unit_events (
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    seq INTEGER NOT NULL CHECK (seq >= 0),
    stage TEXT NOT NULL,
    scope TEXT NOT NULL,
    before TEXT CHECK (before IS NULL OR json_valid(before)),
    after TEXT CHECK (after IS NULL OR json_valid(after)),
    CHECK (before IS NOT NULL OR after IS NOT NULL),
    PRIMARY KEY (revision, seq)
) STRICT, WITHOUT ROWID;

CREATE TABLE unit_event_assets (
    revision INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    page_id TEXT NOT NULL,
    fingerprint BLOB NOT NULL,
    PRIMARY KEY (revision, seq, page_id, fingerprint),
    FOREIGN KEY (revision, seq) REFERENCES unit_events(revision, seq),
    FOREIGN KEY (page_id, fingerprint) REFERENCES assets(page_id, fingerprint)
) STRICT, WITHOUT ROWID;
CREATE INDEX unit_event_assets_asset ON unit_event_assets(page_id, fingerprint);

CREATE TRIGGER editorial_actions_immutable_update BEFORE UPDATE ON editorial_actions
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER editorial_actions_immutable_delete BEFORE DELETE ON editorial_actions
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER conflict_events_immutable_update BEFORE UPDATE ON conflict_events
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER conflict_events_immutable_delete BEFORE DELETE ON conflict_events
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER unit_events_immutable_update BEFORE UPDATE ON unit_events
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER unit_events_immutable_delete BEFORE DELETE ON unit_events
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER unit_event_assets_immutable_update BEFORE UPDATE ON unit_event_assets
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER unit_event_assets_immutable_delete BEFORE DELETE ON unit_event_assets
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
"#;

/// Plazas de importación (§6.3).
///
/// * `import_slots` tiene una fila por página de la entrada, con el ID y el
///   número que se le reservaron. `original_fp` es la huella del archivo
///   original y no es única. `failure` y `failure_cause` son la categoría del
///   último fallo, sin texto libre.
/// * `damaged_profile` indica que el archivo original traía un perfil de color
///   que no se pudo usar. Solo es posible en una plaza confirmada: esa página
///   no se vuelve a leer, así que el aviso se perdería si no se guardara.
/// * `reserved_revision` es la confirmación que reservó la importación, la
///   misma en todas sus plazas. Es nula en las de páginas creadas sin
///   importación. No se pueden mezclar ni añadir plazas a una importación ya
///   reservada.
/// * Una página existe si y solo si su plaza está confirmada: `pages` lo
///   comprueba al insertar y `confirmed_page` al terminar la transacción. Su
///   ID y su número son los de la plaza y no cambian.
/// * Una plaza no se borra, y confirmada no vuelve a cambiar. Un fallo solo se
///   sustituye por otro o por la confirmación.
/// * Las unidades `ingest` no pueden contradecir su plaza, y las confirmadas
///   no cambian.
///
/// Una página de un proyecto anterior recibe una plaza confirmada como si se
/// hubiera reservado una importación. Su huella original es la de su recurso de
/// origen, que hasta entonces era una copia exacta del PNG. Ninguna versión
/// anterior escribió unidades `ingest`; si las hubiera, se sustituyen.
const PROJECT_V4: &str = r#"
CREATE TABLE import_slots (
    page_id TEXT PRIMARY KEY NOT NULL CHECK (length(page_id) = 26),
    number INTEGER NOT NULL UNIQUE CHECK (number BETWEEN 1 AND 4294967295),
    reserved_revision INTEGER REFERENCES revisions(revision),
    original_fp BLOB CHECK (original_fp IS NULL OR length(original_fp) = 32),
    confirmed_page TEXT REFERENCES pages(id) DEFERRABLE INITIALLY DEFERRED,
    failure TEXT CHECK (failure IS NULL OR failure IN (
        'unreadable', 'damaged', 'too_large', 'animated', 'cmyk', 'format')),
    failure_cause TEXT CHECK (failure_cause IS NULL OR failure_cause IN (
        'timeout', 'io', 'invalid_data', 'unavailable', 'protocol', 'runtime', 'other')),
    damaged_profile INTEGER NOT NULL DEFAULT 0 CHECK (damaged_profile IN (0, 1)),
    CHECK (damaged_profile = 0 OR confirmed_page IS NOT NULL),
    CHECK ((failure IS NOT NULL AND failure IN ('unreadable', 'damaged'))
           = (failure_cause IS NOT NULL)),
    CHECK ((original_fp IS NULL) = (confirmed_page IS NULL)),
    CHECK (confirmed_page IS NULL OR (confirmed_page = page_id AND failure IS NULL)),
    CHECK (reserved_revision IS NOT NULL OR confirmed_page IS NOT NULL)
) STRICT;

INSERT INTO import_slots(page_id, number, reserved_revision, original_fp, confirmed_page)
SELECT id, number, (SELECT min(revision) FROM assets), source_fp, id FROM pages;

DELETE FROM work_unit_outputs WHERE stage = 'ingest';
DELETE FROM work_units WHERE stage = 'ingest';
INSERT INTO work_units(stage, scope, status, input_key, revision)
SELECT 'ingest', 'page:' || pages.id, 'current', pages.source_fp, assets.revision
FROM pages JOIN assets
    ON assets.page_id = pages.source_page AND assets.fingerprint = pages.source_fp;
INSERT INTO work_unit_outputs(stage, scope, position, page_id, fingerprint, role)
SELECT 'ingest', 'page:' || id, 0, source_page, source_fp, 'source_image' FROM pages;

CREATE TRIGGER import_slots_single_reservation BEFORE INSERT ON import_slots
WHEN EXISTS (
    SELECT 1 FROM import_slots WHERE reserved_revision IS NOT NEW.reserved_revision)
BEGIN SELECT RAISE(ABORT, 'reserved'); END;
CREATE TRIGGER import_slots_final BEFORE UPDATE ON import_slots
WHEN OLD.confirmed_page IS NOT NULL
    OR NEW.page_id IS NOT OLD.page_id
    OR NEW.number IS NOT OLD.number
    OR NEW.reserved_revision IS NOT OLD.reserved_revision
    OR (OLD.failure IS NOT NULL AND NEW.failure IS NULL AND NEW.confirmed_page IS NULL)
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER import_slots_immutable_delete BEFORE DELETE ON import_slots
BEGIN SELECT RAISE(ABORT, 'immutable'); END;

CREATE TRIGGER pages_need_slot BEFORE INSERT ON pages
WHEN NOT EXISTS (
    SELECT 1 FROM import_slots WHERE confirmed_page = NEW.id AND number = NEW.number)
BEGIN SELECT RAISE(ABORT, 'no slot'); END;
CREATE TRIGGER pages_keep_slot BEFORE UPDATE OF id, number ON pages
WHEN NEW.id IS NOT OLD.id OR NEW.number IS NOT OLD.number
BEGIN SELECT RAISE(ABORT, 'immutable'); END;

CREATE TRIGGER ingest_units_insert BEFORE INSERT ON work_units
WHEN NEW.stage = 'ingest' AND NOT EXISTS (
    SELECT 1 FROM import_slots
    WHERE page_id = substr(NEW.scope, 6) AND NEW.scope = 'page:' || page_id
        AND ((NEW.status = 'current' AND original_fp = NEW.input_key)
             OR (NEW.status = 'failed' AND failure IS NOT NULL)))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_units_update BEFORE UPDATE ON work_units
WHEN (OLD.stage = 'ingest' OR NEW.stage = 'ingest') AND (
    OLD.status = 'current'
    OR NEW.stage IS NOT OLD.stage
    OR NEW.scope IS NOT OLD.scope
    OR NOT EXISTS (
        SELECT 1 FROM import_slots
        WHERE page_id = substr(NEW.scope, 6)
            AND ((NEW.status = 'current' AND original_fp = NEW.input_key)
                 OR (NEW.status = 'failed' AND failure IS NOT NULL))))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_units_delete BEFORE DELETE ON work_units
WHEN OLD.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_insert BEFORE INSERT ON work_unit_outputs
WHEN NEW.stage = 'ingest' AND NOT (
    NEW.position = 0 AND NEW.role = 'source_image' AND EXISTS (
        SELECT 1 FROM pages
        WHERE id = NEW.page_id AND NEW.scope = 'page:' || id AND source_fp = NEW.fingerprint))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_update BEFORE UPDATE ON work_unit_outputs
WHEN OLD.stage = 'ingest' OR NEW.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_delete BEFORE DELETE ON work_unit_outputs
WHEN OLD.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
"#;

/// Avisos de una página que solo pueden darse en un PDF (§6.3).
///
/// * `reduced_dpi` es la resolución a la que se renderizó, si a la pedida o a
///   la nativa no cabía, y `annotations` indica que tenía anotaciones sin importar.
/// * Tienen las garantías de `damaged_profile`: solo son posibles en una plaza
///   confirmada, y `import_slots_final` impide cambiarlos después.
///
/// Ninguna versión anterior importaba PDF, así que las plazas existentes quedan
/// sin estos avisos. Añadir columnas no reescribe filas ni disparadores.
const PROJECT_V5: &str = r#"
ALTER TABLE import_slots ADD COLUMN reduced_dpi INTEGER
    CHECK (reduced_dpi IS NULL OR reduced_dpi BETWEEN 1 AND 4294967295)
    CHECK (reduced_dpi IS NULL OR confirmed_page IS NOT NULL);
ALTER TABLE import_slots ADD COLUMN annotations INTEGER NOT NULL DEFAULT 0
    CHECK (annotations IN (0, 1))
    CHECK (annotations = 0 OR confirmed_page IS NOT NULL);
"#;

/// Rol `detections` de los recursos de una unidad (S3.2).
///
/// SQLite no puede cambiar un `CHECK`, así que `work_unit_outputs` se crea de
/// nuevo con sus filas, sus claves foráneas y sus disparadores. Ninguna otra
/// tabla la referencia, y `DROP TABLE` borra sus disparadores sin ejecutarlos.
///
/// Repetida, la sustitución funcionaría sin avisar. La primera inserción lo
/// impide: si el rol ya existe, añade una fila sin etapa, que se rechaza.
const PROJECT_V6: &str = r#"
CREATE TABLE work_unit_outputs_v6 (
    stage TEXT NOT NULL,
    scope TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 0),
    page_id TEXT NOT NULL,
    fingerprint BLOB NOT NULL,
    role TEXT NOT NULL CHECK (role IN (
        'source_image', 'clean_art', 'text_mask', 'bubble_mask', 'patch_mask', 'patch_paint',
        'detections')),
    PRIMARY KEY (stage, scope, position),
    FOREIGN KEY (stage, scope) REFERENCES work_units(stage, scope) ON DELETE CASCADE,
    FOREIGN KEY (page_id, fingerprint) REFERENCES assets(page_id, fingerprint)
) STRICT, WITHOUT ROWID;

INSERT INTO work_unit_outputs_v6(stage)
SELECT NULL FROM sqlite_schema
WHERE name = 'work_unit_outputs' AND instr(sql, '''detections''') > 0;

INSERT INTO work_unit_outputs_v6(stage, scope, position, page_id, fingerprint, role)
SELECT stage, scope, position, page_id, fingerprint, role FROM work_unit_outputs;
DROP TABLE work_unit_outputs;
ALTER TABLE work_unit_outputs_v6 RENAME TO work_unit_outputs;

CREATE TRIGGER ingest_outputs_insert BEFORE INSERT ON work_unit_outputs
WHEN NEW.stage = 'ingest' AND NOT (
    NEW.position = 0 AND NEW.role = 'source_image' AND EXISTS (
        SELECT 1 FROM pages
        WHERE id = NEW.page_id AND NEW.scope = 'page:' || id AND source_fp = NEW.fingerprint))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_update BEFORE UPDATE ON work_unit_outputs
WHEN OLD.stage = 'ingest' OR NEW.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_delete BEFORE DELETE ON work_unit_outputs
WHEN OLD.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
"#;

/// Resultado `cleaning_doubt` de una unidad (S3.4): si hay duda entre un tipo
/// que se limpia y otro que protege el arte.
///
/// `result_kind` tiene un `CHECK`, así que `work_units` se crea de nuevo. Con
/// las claves foráneas activas, borrarla borraría también sus salidas. Por eso
/// `work_unit_outputs` se guarda aparte y se crea después, igual que en la
/// versión 6, con los disparadores de las dos tablas.
///
/// Repetida, la primera inserción falla, como en la versión 6.
const PROJECT_V7: &str = r#"
CREATE TABLE work_units_v7 (
    stage TEXT NOT NULL CHECK (stage IN (
        'ingest', 'detect', 'bubble_seg', 'panels_order', 'classify', 'ocr', 'bible',
        'effective_classification', 'clean', 'budget', 'translate', 'resolve_notes',
        'sfx_anchor', 'typeset', 'export')),
    scope TEXT NOT NULL,
    status TEXT NOT NULL
        CHECK (status IN ('pending', 'current', 'stale', 'failed', 'skipped', 'uncertain')),
    input_key BLOB CHECK (input_key IS NULL OR length(input_key) = 32),
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    result_kind TEXT NOT NULL DEFAULT 'none'
        CHECK (result_kind IN ('none', 'max_chars', 'digest', 'cleaning_doubt')),
    result_max_chars INTEGER
        CHECK (result_max_chars IS NULL
               OR (result_kind = 'max_chars' AND result_max_chars BETWEEN 1 AND 4294967295)),
    result_digest BLOB
        CHECK ((result_kind = 'digest') = (result_digest IS NOT NULL)
               AND (result_digest IS NULL OR length(result_digest) = 32)),
    result_cleaning_doubt INTEGER
        CHECK ((result_kind = 'cleaning_doubt') = (result_cleaning_doubt IS NOT NULL)
               AND (result_cleaning_doubt IS NULL OR result_cleaning_doubt IN (0, 1))),
    PRIMARY KEY (stage, scope)
) STRICT, WITHOUT ROWID;

INSERT INTO work_units_v7(stage)
SELECT NULL FROM sqlite_schema
WHERE name = 'work_units' AND instr(sql, '''cleaning_doubt''') > 0;

INSERT INTO work_units_v7(stage, scope, status, input_key, revision,
                          result_kind, result_max_chars, result_digest)
SELECT stage, scope, status, input_key, revision, result_kind, result_max_chars, result_digest
FROM work_units;
CREATE TABLE saved_outputs AS
SELECT stage, scope, position, page_id, fingerprint, role FROM work_unit_outputs;
DROP TABLE work_unit_outputs;
DROP TABLE work_units;
ALTER TABLE work_units_v7 RENAME TO work_units;

CREATE TABLE "work_unit_outputs" (
    stage TEXT NOT NULL,
    scope TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 0),
    page_id TEXT NOT NULL,
    fingerprint BLOB NOT NULL,
    role TEXT NOT NULL CHECK (role IN (
        'source_image', 'clean_art', 'text_mask', 'bubble_mask', 'patch_mask', 'patch_paint',
        'detections')),
    PRIMARY KEY (stage, scope, position),
    FOREIGN KEY (stage, scope) REFERENCES work_units(stage, scope) ON DELETE CASCADE,
    FOREIGN KEY (page_id, fingerprint) REFERENCES assets(page_id, fingerprint)
) STRICT, WITHOUT ROWID;
INSERT INTO work_unit_outputs(stage, scope, position, page_id, fingerprint, role)
SELECT stage, scope, position, page_id, fingerprint, role FROM saved_outputs;
DROP TABLE saved_outputs;

CREATE TRIGGER ingest_units_insert BEFORE INSERT ON work_units
WHEN NEW.stage = 'ingest' AND NOT EXISTS (
    SELECT 1 FROM import_slots
    WHERE page_id = substr(NEW.scope, 6) AND NEW.scope = 'page:' || page_id
        AND ((NEW.status = 'current' AND original_fp = NEW.input_key)
             OR (NEW.status = 'failed' AND failure IS NOT NULL)))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_units_update BEFORE UPDATE ON work_units
WHEN (OLD.stage = 'ingest' OR NEW.stage = 'ingest') AND (
    OLD.status = 'current'
    OR NEW.stage IS NOT OLD.stage
    OR NEW.scope IS NOT OLD.scope
    OR NOT EXISTS (
        SELECT 1 FROM import_slots
        WHERE page_id = substr(NEW.scope, 6)
            AND ((NEW.status = 'current' AND original_fp = NEW.input_key)
                 OR (NEW.status = 'failed' AND failure IS NOT NULL))))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_units_delete BEFORE DELETE ON work_units
WHEN OLD.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_insert BEFORE INSERT ON work_unit_outputs
WHEN NEW.stage = 'ingest' AND NOT (
    NEW.position = 0 AND NEW.role = 'source_image' AND EXISTS (
        SELECT 1 FROM pages
        WHERE id = NEW.page_id AND NEW.scope = 'page:' || id AND source_fp = NEW.fingerprint))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_update BEFORE UPDATE ON work_unit_outputs
WHEN OLD.stage = 'ingest' OR NEW.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_delete BEFORE DELETE ON work_unit_outputs
WHEN OLD.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
"#;

/// `regions.dismissed` marca las regiones que archivó el editor, que absorben
/// las detecciones que coinciden con ellas, como `panels.dismissed` (§4.4). Las
/// archivadas antes de esta versión no quedan descartadas.
///
/// Repetida, falla porque la columna ya existe.
const PROJECT_V8: &str = r"
ALTER TABLE regions ADD COLUMN dismissed INTEGER NOT NULL DEFAULT 0
    CHECK (dismissed = 0 OR (dismissed = 1 AND archived_revision IS NOT NULL));
";

/// Resultado `outside_bubble` de una unidad (S4.2): si el texto de una región
/// está fuera de todo globo.
///
/// Crea de nuevo `work_units` y `work_unit_outputs` por las mismas razones que la
/// versión 7, y conserva todas sus filas. Las unidades `bubble_seg` anteriores
/// siguen sin resultado.
///
/// Repetida, la primera inserción falla, como en la versión 6.
const PROJECT_V9: &str = r#"
CREATE TABLE work_units_v9 (
    stage TEXT NOT NULL CHECK (stage IN (
        'ingest', 'detect', 'bubble_seg', 'panels_order', 'classify', 'ocr', 'bible',
        'effective_classification', 'clean', 'budget', 'translate', 'resolve_notes',
        'sfx_anchor', 'typeset', 'export')),
    scope TEXT NOT NULL,
    status TEXT NOT NULL
        CHECK (status IN ('pending', 'current', 'stale', 'failed', 'skipped', 'uncertain')),
    input_key BLOB CHECK (input_key IS NULL OR length(input_key) = 32),
    revision INTEGER NOT NULL REFERENCES revisions(revision),
    result_kind TEXT NOT NULL DEFAULT 'none'
        CHECK (result_kind IN ('none', 'max_chars', 'digest', 'cleaning_doubt', 'outside_bubble')),
    result_max_chars INTEGER
        CHECK (result_max_chars IS NULL
               OR (result_kind = 'max_chars' AND result_max_chars BETWEEN 1 AND 4294967295)),
    result_digest BLOB
        CHECK ((result_kind = 'digest') = (result_digest IS NOT NULL)
               AND (result_digest IS NULL OR length(result_digest) = 32)),
    result_cleaning_doubt INTEGER
        CHECK ((result_kind = 'cleaning_doubt') = (result_cleaning_doubt IS NOT NULL)
               AND (result_cleaning_doubt IS NULL OR result_cleaning_doubt IN (0, 1))),
    result_outside_bubble INTEGER
        CHECK ((result_kind = 'outside_bubble') = (result_outside_bubble IS NOT NULL)
               AND (result_outside_bubble IS NULL OR result_outside_bubble IN (0, 1))),
    PRIMARY KEY (stage, scope)
) STRICT, WITHOUT ROWID;

INSERT INTO work_units_v9(stage)
SELECT NULL FROM sqlite_schema
WHERE name = 'work_units' AND instr(sql, '''outside_bubble''') > 0;

INSERT INTO work_units_v9(stage, scope, status, input_key, revision,
                          result_kind, result_max_chars, result_digest,
                          result_cleaning_doubt)
SELECT stage, scope, status, input_key, revision, result_kind, result_max_chars, result_digest,
       result_cleaning_doubt
FROM work_units;
CREATE TABLE saved_outputs AS
SELECT stage, scope, position, page_id, fingerprint, role FROM work_unit_outputs;
DROP TABLE work_unit_outputs;
DROP TABLE work_units;
ALTER TABLE work_units_v9 RENAME TO work_units;

CREATE TABLE "work_unit_outputs" (
    stage TEXT NOT NULL,
    scope TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 0),
    page_id TEXT NOT NULL,
    fingerprint BLOB NOT NULL,
    role TEXT NOT NULL CHECK (role IN (
        'source_image', 'clean_art', 'text_mask', 'bubble_mask', 'patch_mask', 'patch_paint',
        'detections')),
    PRIMARY KEY (stage, scope, position),
    FOREIGN KEY (stage, scope) REFERENCES work_units(stage, scope) ON DELETE CASCADE,
    FOREIGN KEY (page_id, fingerprint) REFERENCES assets(page_id, fingerprint)
) STRICT, WITHOUT ROWID;
INSERT INTO work_unit_outputs(stage, scope, position, page_id, fingerprint, role)
SELECT stage, scope, position, page_id, fingerprint, role FROM saved_outputs;
DROP TABLE saved_outputs;

CREATE TRIGGER ingest_units_insert BEFORE INSERT ON work_units
WHEN NEW.stage = 'ingest' AND NOT EXISTS (
    SELECT 1 FROM import_slots
    WHERE page_id = substr(NEW.scope, 6) AND NEW.scope = 'page:' || page_id
        AND ((NEW.status = 'current' AND original_fp = NEW.input_key)
             OR (NEW.status = 'failed' AND failure IS NOT NULL)))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_units_update BEFORE UPDATE ON work_units
WHEN (OLD.stage = 'ingest' OR NEW.stage = 'ingest') AND (
    OLD.status = 'current'
    OR NEW.stage IS NOT OLD.stage
    OR NEW.scope IS NOT OLD.scope
    OR NOT EXISTS (
        SELECT 1 FROM import_slots
        WHERE page_id = substr(NEW.scope, 6)
            AND ((NEW.status = 'current' AND original_fp = NEW.input_key)
                 OR (NEW.status = 'failed' AND failure IS NOT NULL))))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_units_delete BEFORE DELETE ON work_units
WHEN OLD.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_insert BEFORE INSERT ON work_unit_outputs
WHEN NEW.stage = 'ingest' AND NOT (
    NEW.position = 0 AND NEW.role = 'source_image' AND EXISTS (
        SELECT 1 FROM pages
        WHERE id = NEW.page_id AND NEW.scope = 'page:' || id AND source_fp = NEW.fingerprint))
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_update BEFORE UPDATE ON work_unit_outputs
WHEN OLD.stage = 'ingest' OR NEW.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
CREATE TRIGGER ingest_outputs_delete BEFORE DELETE ON work_unit_outputs
WHEN OLD.stage = 'ingest'
BEGIN SELECT RAISE(ABORT, 'slot'); END;
"#;

/// Esquema inicial de `series.sqlite`. Cada versión confirmada de la serie
/// guarda su instantánea completa, que los capítulos copian al adoptarla.
const SERIES_V1: &str = r#"
PRAGMA application_id = 1297302099;

CREATE TABLE series (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    id TEXT NOT NULL UNIQUE CHECK (length(id) = 26),
    data TEXT NOT NULL CHECK (json_valid(data)),
    version INTEGER NOT NULL CHECK (version >= 1)
) STRICT;

CREATE TABLE glossary (
    position INTEGER PRIMARY KEY CHECK (position >= 0),
    source TEXT NOT NULL UNIQUE,
    target TEXT NOT NULL
) STRICT;

CREATE TABLE characters (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) = 26),
    position INTEGER NOT NULL UNIQUE CHECK (position >= 0),
    name TEXT NOT NULL,
    gender TEXT NOT NULL CHECK (gender IN ('f', 'm', 'otro', 'desconocido'))
) STRICT;

CREATE TABLE series_versions (
    version INTEGER PRIMARY KEY CHECK (version >= 1),
    parent INTEGER REFERENCES series_versions(version),
    command TEXT NOT NULL CHECK (length(command) BETWEEN 1 AND 64),
    created_at_ms INTEGER NOT NULL CHECK (created_at_ms >= 0),
    snapshot TEXT NOT NULL CHECK (json_valid(snapshot)),
    fingerprint BLOB NOT NULL CHECK (length(fingerprint) = 32),
    CHECK ((version = 1 AND parent IS NULL) OR parent = version - 1)
) STRICT;

CREATE TRIGGER series_versions_immutable_update BEFORE UPDATE ON series_versions
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER series_versions_immutable_delete BEFORE DELETE ON series_versions
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
CREATE TRIGGER series_identity BEFORE UPDATE OF id ON series
WHEN NEW.id IS NOT OLD.id
BEGIN SELECT RAISE(ABORT, 'immutable'); END;
"#;

const PROJECT_MIGRATIONS: &[M<'static>] = &[
    M::up(PROJECT_V1),
    M::up(PROJECT_V2),
    M::up(PROJECT_V3),
    M::up(PROJECT_V4),
    M::up(PROJECT_V5),
    M::up(PROJECT_V6),
    M::up(PROJECT_V7),
    M::up(PROJECT_V8),
    M::up(PROJECT_V9),
];
const SERIES_MIGRATIONS: &[M<'static>] = &[M::up(SERIES_V1)];

impl DatabaseKind {
    const fn application_id(self) -> i32 {
        match self {
            Self::Project => PROJECT_APPLICATION_ID,
            Self::Series => SERIES_APPLICATION_ID,
        }
    }

    const fn migrations(self) -> &'static [M<'static>] {
        match self {
            Self::Project => PROJECT_MIGRATIONS,
            Self::Series => SERIES_MIGRATIONS,
        }
    }

    /// Última versión de esquema que conoce este binario.
    pub const fn schema_version(self) -> i64 {
        self.migrations().len() as i64
    }
}

/// Si la apertura puede crear el archivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenMode {
    Create,
    Existing,
}

/// Comprueba, sin crear ni modificar ningún archivo, que `path` es una base
/// `kind` de una versión admitida. Tampoco toca sus `-wal` y `-shm`.
///
/// No sustituye las comprobaciones de [`open`]: solo permite rechazar un
/// archivo ajeno antes de escribir junto a él.
pub(crate) fn check_file(path: &Path, kind: DatabaseKind) -> Result<(), StoreError> {
    if !regular_file_or_missing(path)? {
        return Err(StoreError::NotFound { entity: "la base" });
    }
    check_companions(path)?;
    let declared = read_identity(path, &companion(path, "-wal"))
        .map_err(|error| not_a_database(kind, opening_error(path, error)))?;
    // Musubi nunca deja en su destino una base sin inicializar.
    if declared.user_version == 0 {
        return Err(StoreError::WrongDatabase { expected: kind });
    }
    check_declared(
        kind,
        declared.application_id,
        i64::from(declared.user_version),
    )
}

fn companion(path: &Path, suffix: &str) -> PathBuf {
    let mut companion = path.as_os_str().to_owned();
    companion.push(suffix);
    companion.into()
}

/// Exige que los archivos auxiliares de la base, si existen, sean regulares.
/// Devuelve si hay alguno.
pub(crate) fn check_companions(path: &Path) -> Result<bool, StoreError> {
    let mut found = false;
    for suffix in ["-wal", "-shm", "-journal"] {
        found |= regular_file_or_missing(&companion(path, suffix))?;
    }
    Ok(found)
}

/// Precisa un fallo al abrir `path`: SQLite devuelve el mismo código si el
/// archivo falta que si existe y no se puede abrir.
fn opening_error(path: &Path, error: StoreError) -> StoreError {
    match error {
        StoreError::Database {
            code: ffi::SQLITE_CANTOPEN_SYMLINK,
        } => StoreError::UnsafePath,
        StoreError::Database { code } if code & 0xff == ffi::SQLITE_CANTOPEN => {
            match regular_file_or_missing(path) {
                Ok(true) => error,
                Ok(false) => StoreError::NotFound { entity: "la base" },
                Err(other) => other,
            }
        }
        other => other,
    }
}

/// Abre y migra una base, con los ajustes de §6.2 en la conexión.
pub(crate) fn open(
    path: &Path,
    kind: DatabaseKind,
    mode: OpenMode,
) -> Result<Connection, StoreError> {
    match mode {
        OpenMode::Existing => check_file(path, kind)?,
        OpenMode::Create => {
            if regular_file_or_missing(path)? {
                return Err(StoreError::AlreadyExists);
            }
            check_companions(path)?;
        }
    }
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    if mode == OpenMode::Create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    // SQLite se compila con `SQLITE_USE_URI`: una ruta relativa que empezara
    // por `file:` se leería como URI y abriría otro archivo. `check_file` no lo
    // necesita, porque codifica la ruta.
    let mut connection = Connection::open_with_flags(std::path::absolute(path)?, flags)
        .map_err(|error| opening_error(path, error.into()))?;
    harden(&connection)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    let mut version = verify(&connection, kind)?;
    configure(&connection)?;
    // Cada vuelta avanza la versión, así que hay como mucho una por
    // migración pendiente.
    while version < kind.schema_version() {
        let migrated = migrate(&mut connection, kind);
        let found = verify(&connection, kind)?;
        if found <= version {
            return Err(migrated.err().unwrap_or(StoreError::Migration));
        }
        // Si la migración falló pero la versión avanzó, la aplicó otra
        // apertura mientras esta esperaba.
        version = found;
    }
    Ok(connection)
}

/// Comprueba la identidad, la integridad y el esquema en una única
/// instantánea y devuelve la versión, que es 0 en una base vacía. Así una
/// migración simultánea no puede cambiar el esquema entre la lectura de la
/// versión y la comparación.
fn verify(connection: &Connection, kind: DatabaseKind) -> Result<i64, StoreError> {
    let snapshot = connection.unchecked_transaction()?;
    let version = check_identity(&snapshot, kind)?;
    if version > 0 {
        check_integrity(&snapshot)?;
        check_schema(&snapshot, kind, version)?;
    }
    Ok(version)
}

/// Aplica las migraciones pendientes en una transacción que toma el bloqueo
/// de escritura al empezar: espera a otra apertura que esté migrando en lugar
/// de chocar con ella a mitad.
fn migrate(connection: &mut Connection, kind: DatabaseKind) -> Result<(), StoreError> {
    connection.set_transaction_behavior(TransactionBehavior::Immediate);
    let result = Migrations::from_slice(kind.migrations()).to_latest(connection);
    // Las lecturas usan el comportamiento por defecto de la conexión.
    connection.set_transaction_behavior(TransactionBehavior::Deferred);
    Ok(result?)
}

/// Protecciones frente a un esquema o unas páginas manipulados. Se aplican
/// antes de la primera lectura.
fn harden(connection: &Connection) -> Result<(), StoreError> {
    connection.pragma_update(None, "trusted_schema", false)?;
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    connection.pragma_update(None, "cell_size_check", true)?;
    Ok(())
}

/// Un archivo que no es de SQLite tampoco es una base de Musubi.
fn not_a_database(kind: DatabaseKind, error: StoreError) -> StoreError {
    match error {
        StoreError::Database { code } if code & 0xff == ffi::SQLITE_NOTADB => {
            StoreError::WrongDatabase { expected: kind }
        }
        other => other,
    }
}

/// Comprueba la identidad y la versión antes de modificar el archivo y
/// devuelve la versión declarada.
fn check_identity(connection: &Connection, kind: DatabaseKind) -> Result<i64, StoreError> {
    let read = |sql: &str| -> Result<i64, StoreError> {
        connection
            .query_row(sql, [], |row| row.get(0))
            .map_err(|error| not_a_database(kind, error.into()))
    };
    let version = read("PRAGMA user_version")?;
    let application_id = i32::try_from(read("PRAGMA application_id")?)
        .map_err(|_| StoreError::WrongDatabase { expected: kind })?;
    if version == 0 {
        // Una base sin versión solo se inicializa si está vacía.
        let objects = read("SELECT count(*) FROM sqlite_schema")?;
        if objects > 0 || (application_id != 0 && application_id != kind.application_id()) {
            return Err(StoreError::WrongDatabase { expected: kind });
        }
        return Ok(0);
    }
    check_declared(kind, application_id, version)?;
    Ok(version)
}

/// Comprueba el tipo y la versión que declara una base ya inicializada.
fn check_declared(kind: DatabaseKind, application_id: i32, version: i64) -> Result<(), StoreError> {
    if application_id != kind.application_id() {
        return Err(StoreError::WrongDatabase { expected: kind });
    }
    if version > kind.schema_version() || version < 0 {
        return Err(StoreError::SchemaTooNew {
            found: version,
            supported: kind.schema_version(),
        });
    }
    Ok(())
}

/// `PRAGMA quick_check`: estructura de páginas, índices y restricciones.
pub(crate) fn check_integrity(connection: &Connection) -> Result<(), StoreError> {
    let mut statement = connection.prepare("PRAGMA quick_check")?;
    let results = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if results == ["ok"] {
        Ok(())
    } else {
        Err(StoreError::IntegrityCheckFailed)
    }
}

/// `PRAGMA foreign_key_check`: ningún vínculo apunta a una fila ausente.
pub(crate) fn check_foreign_keys(connection: &Connection) -> Result<(), StoreError> {
    let mut statement = connection.prepare("PRAGMA foreign_key_check")?;
    let mut rows = statement.query([])?;
    if rows.next()?.is_some() {
        Err(StoreError::IntegrityCheckFailed)
    } else {
        Ok(())
    }
}

/// Fila de `sqlite_schema`: tipo, nombre, tabla y SQL de creación.
type SchemaRow = (String, String, String, Option<String>);

fn schema_rows(connection: &Connection) -> Result<Vec<SchemaRow>, StoreError> {
    // Solo se excluyen las tablas de estadísticas que crea `ANALYZE`, que no
    // alteran el comportamiento. Cualquier otro objeto con un nombre
    // reservado, por ejemplo un disparador insertado con `writable_schema`,
    // se compara como el resto.
    let mut statement = connection.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_schema
         WHERE NOT (type = 'table' AND name IN ('sqlite_stat1', 'sqlite_stat4'))
         ORDER BY type, name",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Esquema que crean las migraciones hasta `version` en una base en memoria.
///
/// Solo depende de las constantes del binario, así que se calcula una vez por
/// proceso: repetir las migraciones en cada apertura es lento. Un fallo no se
/// guarda. Dos hilos pueden calcularlo a la vez, con el mismo resultado.
fn reference_rows(kind: DatabaseKind, version: i64) -> Result<&'static [SchemaRow], StoreError> {
    type Reference = OnceLock<Vec<SchemaRow>>;
    static PROJECT: [Reference; PROJECT_MIGRATIONS.len()] =
        [const { OnceLock::new() }; PROJECT_MIGRATIONS.len()];
    static SERIES: [Reference; SERIES_MIGRATIONS.len()] =
        [const { OnceLock::new() }; SERIES_MIGRATIONS.len()];

    let references: &'static [Reference] = match kind {
        DatabaseKind::Project => &PROJECT,
        DatabaseKind::Series => &SERIES,
    };
    let target = usize::try_from(version).map_err(|_| StoreError::Migration)?;
    let reference = target
        .checked_sub(1)
        .and_then(|index| references.get(index))
        .ok_or(StoreError::Migration)?;
    if let Some(rows) = reference.get() {
        return Ok(rows);
    }
    let mut connection = Connection::open_in_memory()?;
    Migrations::from_slice(kind.migrations()).to_version(&mut connection, target)?;
    let rows = schema_rows(&connection)?;
    Ok(reference.get_or_init(|| rows))
}

/// Compara tablas, índices y disparadores con los que crean las
/// migraciones hasta `version`.
fn check_schema(
    connection: &Connection,
    kind: DatabaseKind,
    version: i64,
) -> Result<(), StoreError> {
    let reference = reference_rows(kind, version)?;
    if schema_rows(connection)? == reference {
        Ok(())
    } else {
        Err(StoreError::SchemaMismatch { expected: kind })
    }
}

fn configure(connection: &Connection) -> Result<(), StoreError> {
    connection.pragma_update(None, "foreign_keys", true)?;
    let foreign_keys: bool =
        connection.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    if !foreign_keys {
        return Err(StoreError::ForeignKeysUnavailable);
    }
    let mode: String =
        connection.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::WalUnavailable);
    }
    connection.pragma_update(None, "synchronous", "FULL")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_ids_match_the_migration_pragmas() {
        assert!(PROJECT_V1.contains(&format!("application_id = {PROJECT_APPLICATION_ID};")));
        assert!(SERIES_V1.contains(&format!("application_id = {SERIES_APPLICATION_ID};")));
    }

    #[test]
    fn migrations_are_valid() {
        Migrations::from_slice(PROJECT_MIGRATIONS)
            .validate()
            .unwrap();
        Migrations::from_slice(SERIES_MIGRATIONS)
            .validate()
            .unwrap();
    }

    #[test]
    fn a_repeated_migration_always_fails() {
        for kind in [DatabaseKind::Project, DatabaseKind::Series] {
            for (index, _) in kind.migrations().iter().enumerate() {
                let mut connection = Connection::open_in_memory().unwrap();
                let migrations = Migrations::from_slice(kind.migrations());
                migrations.to_version(&mut connection, index + 1).unwrap();
                connection
                    .pragma_update(None, "user_version", i64::try_from(index).unwrap())
                    .unwrap();
                assert!(
                    migrations.to_version(&mut connection, index + 1).is_err(),
                    "{kind:?} {index}"
                );
            }
        }
    }

    /// Una apertura encuentra la versión 1 mientras otra la está migrando y
    /// confirma después: espera y continúa con la base migrada.
    #[test]
    fn an_opening_waits_for_a_migration_in_progress() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("project.sqlite");
        let mut first = Connection::open(&path).unwrap();
        Migrations::from_slice(PROJECT_MIGRATIONS)
            .to_version(&mut first, 1)
            .unwrap();
        configure(&first).unwrap();
        let migrating = first
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        migrating.execute_batch(PROJECT_V2).unwrap();
        migrating.pragma_update(None, "user_version", 2).unwrap();

        let second = std::thread::spawn({
            let path = path.clone();
            move || open(&path, DatabaseKind::Project, OpenMode::Existing).map(drop)
        });
        // Da tiempo a la segunda apertura a leer la versión 1 y esperar. Si no
        // llegara, la prueba pasaría igual: nunca falla por tiempo.
        std::thread::sleep(Duration::from_millis(300));
        migrating.commit().unwrap();
        assert_eq!(second.join().unwrap(), Ok(()));
    }

    #[test]
    fn each_connection_enables_foreign_keys_and_wal() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("project.sqlite");
        drop(open(&path, DatabaseKind::Project, OpenMode::Create).unwrap());
        let connection = open(&path, DatabaseKind::Project, OpenMode::Existing).unwrap();
        let foreign_keys: bool = connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        let mode: String = connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        let synchronous: i64 = connection
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        let trusted: bool = connection
            .pragma_query_value(None, "trusted_schema", |row| row.get(0))
            .unwrap();
        let cell_size_check: bool = connection
            .pragma_query_value(None, "cell_size_check", |row| row.get(0))
            .unwrap();
        assert!(foreign_keys);
        assert_eq!(mode, "wal");
        assert_eq!(synchronous, 2);
        assert!(!trusted);
        assert!(cell_size_check);
        assert!(
            connection
                .db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE)
                .unwrap()
        );
    }

    #[test]
    fn a_tampered_schema_is_rejected_on_open() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("project.sqlite");
        drop(open(&path, DatabaseKind::Project, OpenMode::Create).unwrap());
        let original: String = {
            let raw = Connection::open(&path).unwrap();
            let sql = raw
                .query_row(
                    "SELECT sql FROM sqlite_schema WHERE name = 'assets_immutable_delete'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            raw.execute_batch("DROP TRIGGER assets_immutable_delete;")
                .unwrap();
            sql
        };
        assert_eq!(
            open(&path, DatabaseKind::Project, OpenMode::Existing).err(),
            Some(StoreError::SchemaMismatch {
                expected: DatabaseKind::Project
            })
        );
        {
            let raw = Connection::open(&path).unwrap();
            raw.execute_batch(
                "CREATE TRIGGER assets_immutable_delete BEFORE DELETE ON assets
                 BEGIN SELECT RAISE(ABORT, 'immutable'); END;
                 CREATE VIEW extra AS SELECT 1;",
            )
            .unwrap();
        }
        assert_eq!(
            open(&path, DatabaseKind::Project, OpenMode::Existing).err(),
            Some(StoreError::SchemaMismatch {
                expected: DatabaseKind::Project
            })
        );
        {
            // Restaurada byte a byte, la base vuelve a abrir; las tablas de
            // estadísticas de `ANALYZE` no la alteran.
            let raw = Connection::open(&path).unwrap();
            raw.execute_batch("DROP VIEW extra; DROP TRIGGER assets_immutable_delete;")
                .unwrap();
            raw.execute_batch(&original).unwrap();
            raw.execute_batch("ANALYZE;").unwrap();
        }
        drop(open(&path, DatabaseKind::Project, OpenMode::Existing).unwrap());
        {
            // Un disparador con nombre reservado insertado a mano.
            let raw = Connection::open(&path).unwrap();
            raw.execute_batch(
                "PRAGMA writable_schema = ON;
                 INSERT INTO sqlite_schema(type, name, tbl_name, rootpage, sql)
                 VALUES ('trigger', 'sqlite_stat9', 'assets', 0,
                         'CREATE TRIGGER sqlite_stat9 BEFORE INSERT ON assets
                          BEGIN SELECT 1; END');
                 PRAGMA writable_schema = OFF;",
            )
            .unwrap();
        }
        assert_eq!(
            open(&path, DatabaseKind::Project, OpenMode::Existing).err(),
            Some(StoreError::SchemaMismatch {
                expected: DatabaseKind::Project
            })
        );
    }

    /// La referencia guardada no sustituye la comparación: cada base se compara
    /// con la de su tipo y su versión, vaya antes o después de otra correcta.
    #[test]
    fn every_base_is_compared_with_the_reference_of_its_kind_and_version() {
        let base = |kind: DatabaseKind, version: usize| {
            let mut connection = Connection::open_in_memory().unwrap();
            Migrations::from_slice(kind.migrations())
                .to_version(&mut connection, version)
                .unwrap();
            connection
        };
        let project = base(DatabaseKind::Project, 1);
        let series = base(DatabaseKind::Series, 1);
        let next = base(DatabaseKind::Project, 2);
        let tampered = base(DatabaseKind::Project, 1);
        tampered
            .execute_batch("CREATE VIEW extra AS SELECT 1")
            .unwrap();
        let mismatch = |expected| Err(StoreError::SchemaMismatch { expected });
        for _ in 0..2 {
            for (connection, kind, version, expected) in [
                (&project, DatabaseKind::Project, 1, Ok(())),
                (&series, DatabaseKind::Series, 1, Ok(())),
                (&next, DatabaseKind::Project, 2, Ok(())),
                (
                    &tampered,
                    DatabaseKind::Project,
                    1,
                    mismatch(DatabaseKind::Project),
                ),
                (
                    &next,
                    DatabaseKind::Project,
                    1,
                    mismatch(DatabaseKind::Project),
                ),
                (
                    &project,
                    DatabaseKind::Series,
                    1,
                    mismatch(DatabaseKind::Series),
                ),
            ] {
                assert_eq!(check_schema(connection, kind, version), expected);
            }
        }
    }

    /// La referencia sale de las migraciones, no de la primera base que se abre.
    /// Es común a todo el proceso, así que se usa la versión 3 de `Project`, que
    /// ninguna otra prueba unitaria compara.
    #[test]
    fn a_tampered_base_opened_first_does_not_become_the_reference() {
        let mut connection = Connection::open_in_memory().unwrap();
        Migrations::from_slice(PROJECT_MIGRATIONS)
            .to_version(&mut connection, 3)
            .unwrap();
        connection
            .execute_batch("CREATE VIEW extra AS SELECT 1")
            .unwrap();
        assert_eq!(
            check_schema(&connection, DatabaseKind::Project, 3),
            Err(StoreError::SchemaMismatch {
                expected: DatabaseKind::Project
            })
        );
        connection.execute_batch("DROP VIEW extra").unwrap();
        assert_eq!(check_schema(&connection, DatabaseKind::Project, 3), Ok(()));
    }

    #[test]
    fn a_version_without_migrations_has_no_reference() {
        for kind in [DatabaseKind::Project, DatabaseKind::Series] {
            for version in [-1, 0, kind.schema_version() + 1] {
                assert_eq!(
                    reference_rows(kind, version),
                    Err(StoreError::Migration),
                    "{kind:?} {version}"
                );
            }
        }
    }

    #[test]
    fn creating_over_an_existing_file_or_opening_a_missing_one_fails() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("series.sqlite");
        assert_eq!(
            open(&path, DatabaseKind::Series, OpenMode::Existing).err(),
            Some(StoreError::NotFound { entity: "la base" })
        );
        drop(open(&path, DatabaseKind::Series, OpenMode::Create).unwrap());
        assert_eq!(
            open(&path, DatabaseKind::Series, OpenMode::Create).err(),
            Some(StoreError::AlreadyExists)
        );
        assert_eq!(
            open(directory.path(), DatabaseKind::Series, OpenMode::Existing).err(),
            Some(StoreError::UnsafePath)
        );
    }
}
