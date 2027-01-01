//! Estados de ejecución por unidad de trabajo y sus recursos producidos.

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use musubi_domain::{
    AssetRef, ChapterId, Fingerprint, PageId, StageKind, UnitResult, UnitScope, UnitState,
    UnitStatus,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::read::{asset_key, corrupt, decode_json};
use super::{StoredUnit, UnitChange};
use crate::assets::AssetKey;
use crate::codec::{self, DecodeError, Decoded, wire_names};
use crate::error::StoreError;
use crate::revision::ProjectRevision;
use crate::series::position_sql;

wire_names!(pub(crate) StageKind, stage_name, stage_from_name, {
    StageKind::Ingest => "ingest",
    StageKind::Detect => "detect",
    StageKind::BubbleSeg => "bubble_seg",
    StageKind::PanelsOrder => "panels_order",
    StageKind::Classify => "classify",
    StageKind::Ocr => "ocr",
    StageKind::Bible => "bible",
    StageKind::EffectiveClassification => "effective_classification",
    StageKind::Clean => "clean",
    StageKind::Budget => "budget",
    StageKind::Translate => "translate",
    StageKind::ResolveNotes => "resolve_notes",
    StageKind::SfxAnchor => "sfx_anchor",
    StageKind::Typeset => "typeset",
    StageKind::Export => "export",
});

wire_names!(pub(crate) UnitStatus, status_name, status_from_name, {
    UnitStatus::Pending => "pending",
    UnitStatus::Current => "current",
    UnitStatus::Stale => "stale",
    UnitStatus::Failed => "failed",
    UnitStatus::Skipped => "skipped",
    UnitStatus::Uncertain => "uncertain",
});

/// Clave textual canónica del alcance de una unidad.
pub(crate) fn scope_key(scope: &UnitScope) -> String {
    match scope {
        UnitScope::Chapter(id) => format!("chapter:{id}"),
        UnitScope::Page(id) => format!("page:{id}"),
        UnitScope::Region(id) => format!("region:{id}"),
        UnitScope::Batch(pages) => {
            let pages: Vec<String> = pages.iter().map(ToString::to_string).collect();
            format!("batch:{}", pages.join(","))
        }
    }
}

fn parse_scope(key: &str) -> Option<UnitScope> {
    let (kind, value) = key.split_once(':')?;
    let scope = match kind {
        "chapter" => UnitScope::Chapter(value.parse::<ChapterId>().ok()?),
        "page" => UnitScope::Page(value.parse().ok()?),
        "region" => UnitScope::Region(value.parse().ok()?),
        "batch" if value.is_empty() => UnitScope::Batch(Vec::new()),
        "batch" => UnitScope::Batch(
            value
                .split(',')
                .map(|page| page.parse().ok())
                .collect::<Option<Vec<PageId>>>()?,
        ),
        _ => return None,
    };
    (scope_key(&scope) == key).then_some(scope)
}

/// Columnas `result_kind`, `result_max_chars`, `result_digest`,
/// `result_cleaning_doubt` y `result_outside_bubble` de una unidad.
pub(crate) type ResultColumns = (
    String,
    Option<i64>,
    Option<Vec<u8>>,
    Option<i64>,
    Option<i64>,
);

pub(crate) fn encode_result(result: UnitResult) -> ResultColumns {
    let (kind, max_chars, digest, doubt, outside) = match result {
        UnitResult::None => ("none", None, None, None, None),
        UnitResult::MaxChars(value) => {
            let value = value.map(|value| i64::from(value.get()));
            ("max_chars", value, None, None, None)
        }
        UnitResult::Digest(value) => ("digest", None, Some(value.as_bytes().to_vec()), None, None),
        UnitResult::CleaningDoubt(value) => {
            ("cleaning_doubt", None, None, Some(i64::from(value)), None)
        }
        UnitResult::OutsideBubble(value) => {
            ("outside_bubble", None, None, None, Some(i64::from(value)))
        }
    };
    (kind.to_owned(), max_chars, digest, doubt, outside)
}

fn decode_result(
    (kind, max_chars, digest, doubt, outside): ResultColumns,
) -> Result<UnitResult, StoreError> {
    match (kind.as_str(), max_chars, digest, doubt, outside) {
        ("none", None, None, None, None) => Ok(UnitResult::None),
        ("max_chars", None, None, None, None) => Ok(UnitResult::MaxChars(None)),
        ("max_chars", Some(value), None, None, None) => u32::try_from(value)
            .ok()
            .and_then(NonZeroU32::new)
            .map(|value| UnitResult::MaxChars(Some(value)))
            .ok_or(corrupt("work_unit")),
        ("digest", None, Some(bytes), None, None) => fingerprint(&bytes).map(UnitResult::Digest),
        ("cleaning_doubt", None, None, Some(value @ (0 | 1)), None) => {
            Ok(UnitResult::CleaningDoubt(value == 1))
        }
        ("outside_bubble", None, None, None, Some(value @ (0 | 1))) => {
            Ok(UnitResult::OutsideBubble(value == 1))
        }
        _ => Err(corrupt("work_unit")),
    }
}

fn fingerprint(bytes: &[u8]) -> Result<Fingerprint, StoreError> {
    <[u8; 32]>::try_from(bytes)
        .map(Fingerprint::from_bytes)
        .map_err(|_| corrupt("work_unit"))
}

/// Estado completo de una unidad en el historial. La etapa y el alcance van
/// en las columnas del evento.
fn unit_json(unit: &StoredUnit) -> Value {
    let result = match unit.result {
        UnitResult::None => json!({"kind": "none"}),
        UnitResult::MaxChars(value) => {
            json!({"kind": "max_chars", "value": value.map(NonZeroU32::get)})
        }
        UnitResult::Digest(value) => {
            json!({"kind": "digest", "value": codec::fingerprint(value)})
        }
        UnitResult::CleaningDoubt(value) => json!({"kind": "cleaning_doubt", "value": value}),
        UnitResult::OutsideBubble(value) => json!({"kind": "outside_bubble", "value": value}),
    };
    json!({
        "status": status_name(unit.state.status),
        "key": unit.state.input_key.map(codec::fingerprint),
        "outputs": unit.outputs.iter().map(|output| codec::asset(*output)).collect::<Vec<_>>(),
        "result": result,
        "revision": unit.revision.get(),
    })
}

fn decode_unit(stage: StageKind, scope: &UnitScope, value: &Value) -> Decoded<StoredUnit> {
    let malformed = DecodeError::Malformed;
    let optional = |value: &Value| (!value.is_null()).then(|| value.clone());
    let result = codec::get(value, "result")?;
    let flag = || {
        codec::get(result, "value")?
            .as_bool()
            .ok_or(DecodeError::Malformed)
    };
    let result = match codec::string(codec::get(result, "kind")?)? {
        "none" => UnitResult::None,
        "max_chars" => UnitResult::MaxChars(
            optional(codec::get(result, "value")?)
                .map(|value| {
                    u32::try_from(codec::unsigned(&value)?)
                        .ok()
                        .and_then(NonZeroU32::new)
                        .ok_or(DecodeError::Malformed)
                })
                .transpose()?,
        ),
        "digest" => UnitResult::Digest(codec::decode_fingerprint(codec::get(result, "value")?)?),
        "cleaning_doubt" => UnitResult::CleaningDoubt(flag()?),
        "outside_bubble" => UnitResult::OutsideBubble(flag()?),
        _ => return Err(malformed),
    };
    let revision = i64::try_from(codec::unsigned(codec::get(value, "revision")?)?)
        .ok()
        .and_then(|revision| ProjectRevision::from_sql(revision).ok())
        .ok_or(DecodeError::Malformed)?;
    Ok(StoredUnit {
        state: UnitState {
            stage,
            scope: scope.clone(),
            status: status_from_name(codec::string(codec::get(value, "status")?)?)
                .ok_or(DecodeError::Malformed)?,
            input_key: optional(codec::get(value, "key")?)
                .map(|value| codec::decode_fingerprint(&value))
                .transpose()?,
        },
        outputs: codec::array(codec::get(value, "outputs")?)?
            .iter()
            .map(codec::decode_asset)
            .collect::<Decoded<_>>()?,
        result,
        revision,
    })
}

/// Sustituye una unidad por `after`, con su propia revisión, o la borra si
/// es `None`.
pub(crate) fn write_unit(
    connection: &Connection,
    stage: StageKind,
    scope: &UnitScope,
    after: Option<&StoredUnit>,
) -> Result<(), StoreError> {
    let (stage, scope) = (stage_name(stage), scope_key(scope));
    connection.execute(
        "DELETE FROM work_unit_outputs WHERE stage = ?1 AND scope = ?2",
        params![stage, scope],
    )?;
    let Some(unit) = after else {
        connection.execute(
            "DELETE FROM work_units WHERE stage = ?1 AND scope = ?2",
            params![stage, scope],
        )?;
        return Ok(());
    };
    let (
        result_kind,
        result_max_chars,
        result_digest,
        result_cleaning_doubt,
        result_outside_bubble,
    ) = encode_result(unit.result);
    connection.execute(
        "INSERT INTO work_units(stage, scope, status, input_key, revision,
                                result_kind, result_max_chars, result_digest,
                                result_cleaning_doubt, result_outside_bubble)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(stage, scope) DO UPDATE SET
            status = excluded.status, input_key = excluded.input_key,
            revision = excluded.revision, result_kind = excluded.result_kind,
            result_max_chars = excluded.result_max_chars,
            result_digest = excluded.result_digest,
            result_cleaning_doubt = excluded.result_cleaning_doubt,
            result_outside_bubble = excluded.result_outside_bubble",
        params![
            stage,
            scope,
            status_name(unit.state.status),
            unit.state.input_key.map(|key| key.as_bytes().to_vec()),
            unit.revision.to_sql()?,
            result_kind,
            result_max_chars,
            result_digest,
            result_cleaning_doubt,
            result_outside_bubble
        ],
    )?;
    for (position, output) in unit.outputs.iter().enumerate() {
        connection.execute(
            "INSERT INTO work_unit_outputs(stage, scope, position, page_id, fingerprint, role)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                stage,
                scope,
                position_sql(position)?,
                output.page_id.to_string(),
                output.fingerprint.as_bytes().as_slice(),
                codec::asset_role_name(output.role)
            ],
        )?;
    }
    Ok(())
}

/// Guarda en el historial el cambio de una unidad y los recursos que usan sus
/// dos estados.
pub(crate) fn insert_unit_change(
    connection: &Connection,
    revision: ProjectRevision,
    seq: i64,
    change: &UnitChange,
) -> Result<(), StoreError> {
    let revision = revision.to_sql()?;
    let text =
        |unit: &Option<StoredUnit>| unit.as_ref().map(|unit| codec::canonical(&unit_json(unit)));
    connection.execute(
        "INSERT INTO unit_events(revision, seq, stage, scope, before, after)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            revision,
            seq,
            stage_name(change.stage),
            scope_key(&change.scope),
            text(&change.before),
            text(&change.after)
        ],
    )?;
    let assets: BTreeSet<AssetKey> = [&change.before, &change.after]
        .into_iter()
        .flatten()
        .flat_map(|unit| unit.outputs.iter().map(|output| AssetKey::from(*output)))
        .collect();
    for asset in assets {
        connection.execute(
            "INSERT INTO unit_event_assets(revision, seq, page_id, fingerprint)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                revision,
                seq,
                asset.page_id.to_string(),
                asset.fingerprint.as_bytes().as_slice()
            ],
        )?;
    }
    Ok(())
}

/// Cambios de unidades de una revisión, en orden.
pub(crate) fn read_unit_changes(
    connection: &Connection,
    revision: i64,
) -> Result<Vec<UnitChange>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT stage, scope, before, after FROM unit_events WHERE revision = ?1 ORDER BY seq",
    )?;
    let rows = statement
        .query_map([revision], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(stage, scope, before, after)| {
            let record = "unit_event";
            let stage = stage_from_name(&stage).ok_or(corrupt(record))?;
            let scope = parse_scope(&scope).ok_or(corrupt(record))?;
            let decode = |text: Option<String>| {
                text.map(|text| {
                    decode_json(record, &text, |value| decode_unit(stage, &scope, value))
                })
                .transpose()
            };
            Ok(UnitChange {
                before: decode(before)?,
                after: decode(after)?,
                stage,
                scope,
            })
        })
        .collect()
}

pub(crate) fn read_units(
    connection: &Connection,
    only: Option<(StageKind, &UnitScope)>,
) -> Result<Vec<StoredUnit>, StoreError> {
    let filter = only.map(|(stage, scope)| (stage_name(stage), scope_key(scope)));
    let mut statement = connection.prepare_cached(
        "SELECT stage, scope, status, input_key, revision,
                result_kind, result_max_chars, result_digest, result_cleaning_doubt,
                result_outside_bubble
         FROM work_units
         WHERE (?1 IS NULL OR (stage = ?1 AND scope = ?2)) ORDER BY stage, scope",
    )?;
    let rows = statement
        .query_map(
            params![
                filter.as_ref().map(|(stage, _)| *stage),
                filter.as_ref().map(|(_, scope)| scope.as_str())
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                    row.get::<_, i64>(4)?,
                    (
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                        row.get(9)?,
                    ),
                ))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut outputs = connection.prepare_cached(
        "SELECT page_id, fingerprint, role FROM work_unit_outputs
         WHERE stage = ?1 AND scope = ?2 ORDER BY position",
    )?;
    let mut units = Vec::with_capacity(rows.len());
    for (stage, scope, status, input_key, revision, result) in rows {
        let unit_outputs = outputs
            .query_map(params![stage, scope], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|(page, fingerprint, role)| {
                let key = asset_key(&page, &fingerprint)?;
                Ok(AssetRef {
                    page_id: key.page_id,
                    role: codec::asset_role_from_name(&role).ok_or(corrupt("work_unit"))?,
                    fingerprint: key.fingerprint,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let input_key = input_key.map(|bytes| fingerprint(&bytes)).transpose()?;
        units.push(StoredUnit {
            state: UnitState {
                stage: stage_from_name(&stage).ok_or(corrupt("work_unit"))?,
                scope: parse_scope(&scope).ok_or(corrupt("work_unit"))?,
                status: status_from_name(&status).ok_or(corrupt("work_unit"))?,
                input_key,
            },
            outputs: unit_outputs,
            result: decode_result(result)?,
            revision: ProjectRevision::from_sql(revision)?,
        });
    }
    Ok(units)
}

#[cfg(test)]
mod tests {
    use super::*;
    use musubi_domain::{RegionId, SequentialIdGenerator};

    #[test]
    fn unit_scopes_round_trip() {
        let mut ids = SequentialIdGenerator::new(9);
        let pages = vec![PageId::generate(&mut ids), PageId::generate(&mut ids)];
        for scope in [
            UnitScope::Chapter(ChapterId::generate(&mut ids)),
            UnitScope::Page(pages[0]),
            UnitScope::Region(RegionId::generate(&mut ids)),
            UnitScope::Batch(pages),
            UnitScope::Batch(Vec::new()),
        ] {
            assert_eq!(parse_scope(&scope_key(&scope)), Some(scope));
        }
        assert_eq!(parse_scope("page:nope"), None);
    }

    #[test]
    fn unit_results_round_trip_and_reject_mixed_columns() {
        for result in [
            UnitResult::None,
            UnitResult::MaxChars(None),
            UnitResult::MaxChars(Some(NonZeroU32::MIN)),
            UnitResult::MaxChars(Some(NonZeroU32::MAX)),
            UnitResult::Digest(Fingerprint::from_bytes([7; 32])),
            UnitResult::CleaningDoubt(false),
            UnitResult::CleaningDoubt(true),
            UnitResult::OutsideBubble(false),
            UnitResult::OutsideBubble(true),
        ] {
            assert_eq!(decode_result(encode_result(result)), Ok(result));
        }
        let mixed: [ResultColumns; 16] = [
            ("none".to_owned(), Some(3), None, None, None),
            ("none".to_owned(), None, None, Some(0), None),
            ("none".to_owned(), None, None, None, Some(0)),
            ("max_chars".to_owned(), Some(0), None, None, None),
            ("max_chars".to_owned(), Some(1 << 32), None, None, None),
            ("max_chars".to_owned(), None, Some(vec![0; 32]), None, None),
            ("digest".to_owned(), None, None, None, None),
            ("digest".to_owned(), None, Some(vec![0; 31]), None, None),
            ("cleaning_doubt".to_owned(), None, None, None, None),
            ("cleaning_doubt".to_owned(), None, None, Some(2), None),
            ("cleaning_doubt".to_owned(), Some(3), None, Some(1), None),
            ("cleaning_doubt".to_owned(), None, None, None, Some(1)),
            ("outside_bubble".to_owned(), None, None, None, None),
            ("outside_bubble".to_owned(), None, None, None, Some(2)),
            ("outside_bubble".to_owned(), None, None, Some(1), None),
            ("outside_bubble".to_owned(), None, None, Some(1), Some(1)),
        ];
        for columns in mixed {
            assert_eq!(decode_result(columns), Err(corrupt("work_unit")));
        }
    }

    #[test]
    fn yes_or_no_results_round_trip_in_the_history() {
        type Variant = fn(bool) -> UnitResult;
        let variants: [(StageKind, &str, Variant); 2] = [
            (
                StageKind::Classify,
                "cleaning_doubt",
                UnitResult::CleaningDoubt,
            ),
            (
                StageKind::BubbleSeg,
                "outside_bubble",
                UnitResult::OutsideBubble,
            ),
        ];
        let scope = UnitScope::Region(RegionId::generate(&mut SequentialIdGenerator::new(9)));
        for ((stage, kind, variant), value) in variants
            .into_iter()
            .flat_map(|variant| [(variant, false), (variant, true)])
        {
            let unit = StoredUnit {
                state: UnitState {
                    stage,
                    scope: scope.clone(),
                    status: UnitStatus::Stale,
                    input_key: Some(Fingerprint::from_bytes([7; 32])),
                },
                outputs: Vec::new(),
                result: variant(value),
                revision: ProjectRevision::from_sql(3).unwrap(),
            };
            let mut json = unit_json(&unit);
            assert_eq!(json["result"], json!({"kind": kind, "value": value}));
            assert_eq!(decode_unit(stage, &scope, &json), Ok(unit));
            for damaged in [json!(null), json!(1), json!("true")] {
                json["result"]["value"] = damaged;
                assert!(decode_unit(stage, &scope, &json).is_err());
            }
        }
    }

    #[test]
    fn stage_and_status_names_round_trip() {
        for stage in [
            StageKind::Ingest,
            StageKind::Detect,
            StageKind::BubbleSeg,
            StageKind::PanelsOrder,
            StageKind::Classify,
            StageKind::Ocr,
            StageKind::Bible,
            StageKind::EffectiveClassification,
            StageKind::Clean,
            StageKind::Budget,
            StageKind::Translate,
            StageKind::ResolveNotes,
            StageKind::SfxAnchor,
            StageKind::Typeset,
            StageKind::Export,
        ] {
            assert_eq!(stage_from_name(stage_name(stage)), Some(stage));
        }
        for status in [
            UnitStatus::Pending,
            UnitStatus::Current,
            UnitStatus::Stale,
            UnitStatus::Failed,
            UnitStatus::Skipped,
            UnitStatus::Uncertain,
        ] {
            assert_eq!(status_from_name(status_name(status)), Some(status));
        }
    }
}
