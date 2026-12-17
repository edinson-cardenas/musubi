//! Estados de ejecución por unidad de trabajo y sus recursos producidos.

use musubi_domain::{
    AssetRef, ChapterId, Fingerprint, PageId, StageKind, UnitScope, UnitState, UnitStatus,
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

pub(crate) fn read_units(
    connection: &Connection,
    only: Option<(StageKind, &UnitScope)>,
) -> Result<Vec<StoredUnit>, StoreError> {
    let filter = only.map(|(stage, scope)| (stage_name(stage), scope_key(scope)));
    let mut statement = connection.prepare_cached(
        "SELECT stage, scope, status, input_key, revision FROM work_units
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
                ))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut outputs = connection.prepare_cached(
        "SELECT page_id, fingerprint, role FROM work_unit_outputs
         WHERE stage = ?1 AND scope = ?2 ORDER BY position",
    )?;
    let mut units = Vec::with_capacity(rows.len());
    for (stage, scope, status, input_key, revision) in rows {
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
        let input_key = input_key
            .map(|bytes| {
                <[u8; 32]>::try_from(bytes.as_slice())
                    .map(Fingerprint::from_bytes)
                    .map_err(|_| corrupt("work_unit"))
            })
            .transpose()?;
        units.push(StoredUnit {
            state: UnitState {
                stage: stage_from_name(&stage).ok_or(corrupt("work_unit"))?,
                scope: parse_scope(&scope).ok_or(corrupt("work_unit"))?,
                status: status_from_name(&status).ok_or(corrupt("work_unit"))?,
                input_key,
            },
            outputs: unit_outputs,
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
