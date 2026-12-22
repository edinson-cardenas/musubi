//! Estados de ejecución por unidad de trabajo y sus recursos producidos.

use std::num::NonZeroU32;

use musubi_domain::{
    AssetRef, ChapterId, Fingerprint, PageId, StageKind, UnitResult, UnitScope, UnitState,
    UnitStatus,
};
use rusqlite::{Connection, params};

use super::StoredUnit;
use super::read::{asset_key, corrupt};
use crate::codec::{self, wire_names};
use crate::error::StoreError;
use crate::revision::ProjectRevision;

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

/// Columnas `result_kind`, `result_max_chars` y `result_digest` de una
/// unidad.
pub(crate) type ResultColumns = (String, Option<i64>, Option<Vec<u8>>);

pub(crate) fn encode_result(result: UnitResult) -> ResultColumns {
    let (kind, max_chars, digest) = match result {
        UnitResult::None => ("none", None, None),
        UnitResult::MaxChars(value) => {
            ("max_chars", value.map(|value| i64::from(value.get())), None)
        }
        UnitResult::Digest(value) => ("digest", None, Some(value.as_bytes().to_vec())),
    };
    (kind.to_owned(), max_chars, digest)
}

fn decode_result((kind, max_chars, digest): ResultColumns) -> Result<UnitResult, StoreError> {
    match (kind.as_str(), max_chars, digest) {
        ("none", None, None) => Ok(UnitResult::None),
        ("max_chars", None, None) => Ok(UnitResult::MaxChars(None)),
        ("max_chars", Some(value), None) => u32::try_from(value)
            .ok()
            .and_then(NonZeroU32::new)
            .map(|value| UnitResult::MaxChars(Some(value)))
            .ok_or(corrupt("work_unit")),
        ("digest", None, Some(bytes)) => fingerprint(&bytes).map(UnitResult::Digest),
        _ => Err(corrupt("work_unit")),
    }
}

fn fingerprint(bytes: &[u8]) -> Result<Fingerprint, StoreError> {
    <[u8; 32]>::try_from(bytes)
        .map(Fingerprint::from_bytes)
        .map_err(|_| corrupt("work_unit"))
}

pub(crate) fn read_units(
    connection: &Connection,
    only: Option<(StageKind, &UnitScope)>,
) -> Result<Vec<StoredUnit>, StoreError> {
    let filter = only.map(|(stage, scope)| (stage_name(stage), scope_key(scope)));
    let mut statement = connection.prepare_cached(
        "SELECT stage, scope, status, input_key, revision,
                result_kind, result_max_chars, result_digest FROM work_units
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
                    (row.get(5)?, row.get(6)?, row.get(7)?),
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
        ] {
            assert_eq!(decode_result(encode_result(result)), Ok(result));
        }
        let mixed: [ResultColumns; 6] = [
            ("none".to_owned(), Some(3), None),
            ("max_chars".to_owned(), Some(0), None),
            ("max_chars".to_owned(), Some(1 << 32), None),
            ("max_chars".to_owned(), None, Some(vec![0; 32])),
            ("digest".to_owned(), None, None),
            ("digest".to_owned(), None, Some(vec![0; 31])),
        ];
        for columns in mixed {
            assert_eq!(decode_result(columns), Err(corrupt("work_unit")));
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
