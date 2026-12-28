//! Escrituras de la importación por páginas (§6.3).

use std::num::NonZeroU32;

use musubi_domain::stages::ingest::{PageFailure, PageNotices};
use musubi_domain::{
    AssetRole, Fingerprint, Page, PageId, StageKind, UnitResult, UnitScope, UnitState, UnitStatus,
};
use rusqlite::params;

use super::super::import::{ImportSlot, ImportState, failure_columns, read_slot, read_slots};
use super::super::{StoredUnit, UnitChange};
use super::ChapterWriter;
use crate::assets::{AssetKey, PublishedAsset};
use crate::error::StoreError;
use crate::series::position_sql;

impl ChapterWriter<'_> {
    /// Plazas de importación en el estado de esta transacción.
    pub fn import_slots(&self) -> Result<Vec<ImportSlot>, StoreError> {
        read_slots(self.connection)
    }

    /// Reserva las plazas de todas las páginas de la entrada, en su orden: la
    /// primera recibe el número 1. Solo se puede hacer una vez.
    ///
    /// Si el proyecto ya tiene plazas, también por otra importación simultánea,
    /// devuelve [`StoreError::ImportReserved`]: hay que leerlas y seguir con
    /// ellas. No cambia ningún alcance de revisión.
    ///
    /// Como las demás escrituras de la importación, exige una condición del
    /// pipeline y no entra en la pila de deshacer.
    pub fn reserve_import(&mut self, pages: &[PageId]) -> Result<(), StoreError> {
        self.require_import_mode()?;
        if !self.import_slots()?.is_empty() {
            return Err(StoreError::ImportReserved);
        }
        for (index, page_id) in pages.iter().enumerate() {
            self.connection.execute(
                "INSERT INTO import_slots(page_id, number, reserved_revision) VALUES (?1, ?2, ?3)",
                params![
                    page_id.to_string(),
                    position_sql(index)? + 1,
                    self.revision.to_sql()?
                ],
            )?;
            self.writes += 1;
        }
        Ok(())
    }

    /// Confirma la página de una plaza: registra su recurso, crea la página,
    /// guarda la huella del archivo original, borra el fallo anterior y deja la
    /// unidad `Ingest` en `Current`. Solo cambia la revisión de esa página.
    ///
    /// * `source` es la imagen normalizada ya publicada para esta página, y
    ///   debe ser la de [`Page::source`]. Si no,
    ///   [`StoreError::IdentityMismatch`].
    /// * `original` es la huella del archivo que se leyó. En un PDF es la del
    ///   documento, igual en todas sus páginas.
    /// * `notices` se guarda para poder avisar también al reanudar, porque una
    ///   página confirmada no se vuelve a importar.
    /// * La página debe tener el ID y el número de su plaza. Si no,
    ///   [`StoreError::UnreservedPage`].
    ///
    /// Repetir una confirmación idéntica no cambia nada, así que dos
    /// importaciones simultáneas de los mismos archivos no se estorban.
    /// `notices` no se compara: se conservan los de la primera confirmación, que
    /// es la que guardó la imagen. Si la plaza se confirmó con otro archivo u
    /// otros metadatos, devuelve [`StoreError::PageAlreadyImported`].
    pub fn confirm_import(
        &mut self,
        source: &PublishedAsset,
        page: &Page,
        original: Fingerprint,
        notices: PageNotices,
    ) -> Result<(), StoreError> {
        self.require_import_mode()?;
        self.guard_new_entity(page.is_pure_proposal())?;
        if AssetKey::from(*page.source()) != source.key()
            || source.page_id() != page.id()
            || page.source().role != AssetRole::SourceImage
            || page.chapter_id() != self.chapter.id
        {
            return Err(StoreError::IdentityMismatch);
        }
        let slot = self.reserved_slot(page.id())?;
        if slot.number != page.number() {
            return Err(StoreError::UnreservedPage);
        }
        if let ImportState::Confirmed {
            original: stored, ..
        } = slot.state
        {
            let same = stored == original
                && self
                    .page(page.id())?
                    .is_some_and(|stored| stored.same_metadata(page));
            return if same {
                Ok(())
            } else {
                Err(already_imported(slot))
            };
        }
        self.confirm_asset(source)?;
        self.connection.execute(
            "UPDATE import_slots SET original_fp = ?2, confirmed_page = page_id,
                                     damaged_profile = ?3, reduced_dpi = ?4,
                                     annotations = ?5,
                                     failure = NULL, failure_cause = NULL
             WHERE page_id = ?1",
            params![
                page.id().to_string(),
                original.as_bytes().as_slice(),
                notices.damaged_profile,
                notices.reduced_dpi.map(NonZeroU32::get),
                notices.annotations
            ],
        )?;
        self.write_page(page, None)
    }

    /// Da por fallida una plaza sin confirmar y guarda el motivo. Deja la
    /// unidad `Ingest` en `Failed`, no crea la página y no cambia ningún
    /// alcance de revisión. Un fallo nuevo sustituye al anterior.
    ///
    /// Si otra importación ya confirmó la página, devuelve
    /// [`StoreError::PageAlreadyImported`] y la conserva.
    pub fn fail_import(&mut self, page_id: PageId, failure: PageFailure) -> Result<(), StoreError> {
        self.require_import_mode()?;
        let slot = self.reserved_slot(page_id)?;
        if slot.state.is_confirmed() {
            return Err(already_imported(slot));
        }
        if slot.state == ImportState::Failed(failure) {
            return Ok(());
        }
        let (name, cause) = failure_columns(failure);
        self.connection.execute(
            "UPDATE import_slots SET failure = ?2, failure_cause = ?3 WHERE page_id = ?1",
            params![page_id.to_string(), name, cause],
        )?;
        self.put_ingest_unit(StoredUnit {
            state: UnitState {
                stage: StageKind::Ingest,
                scope: UnitScope::Page(page_id),
                status: UnitStatus::Failed,
                input_key: None,
            },
            outputs: Vec::new(),
            result: UnitResult::None,
            revision: self.revision,
        })
    }

    /// Asegura que una página nueva tiene su plaza confirmada antes de crear
    /// su fila.
    ///
    /// [`Self::confirm_import`] ya la confirmó. Una página creada de otro modo
    /// recibe una plaza propia, cuyo original es su recurso de origen, como en
    /// los proyectos anteriores a las plazas. Con una importación reservada no
    /// se admite, ni siquiera con el ID y el número de una plaza pendiente.
    pub(super) fn claim_slot(&self, page: &Page) -> Result<(), StoreError> {
        match read_slot(self.connection, page.id())? {
            Some(slot) if slot.state.is_confirmed() && slot.number == page.number() => {
                return Ok(());
            }
            Some(_) => return Err(StoreError::UnreservedPage),
            None => {}
        }
        let reserved: bool = self.connection.query_row(
            "SELECT EXISTS (SELECT 1 FROM import_slots WHERE reserved_revision IS NOT NULL)",
            [],
            |row| row.get(0),
        )?;
        if reserved {
            return Err(StoreError::UnreservedPage);
        }
        self.connection.execute(
            "INSERT INTO import_slots(page_id, number, original_fp, confirmed_page)
             VALUES (?1, ?2, ?3, ?1)",
            params![
                page.id().to_string(),
                i64::from(page.number().get()),
                page.source().fingerprint.as_bytes().as_slice()
            ],
        )?;
        Ok(())
    }

    /// Unidad `Ingest` de una página recién creada. Su clave es la huella
    /// original de la plaza y su salida, el recurso de origen.
    pub(super) fn put_imported_unit(&mut self, page: &Page) -> Result<(), StoreError> {
        let ImportState::Confirmed { original, .. } = self.reserved_slot(page.id())?.state else {
            return Err(StoreError::UnreservedPage);
        };
        self.put_ingest_unit(StoredUnit {
            state: UnitState {
                stage: StageKind::Ingest,
                scope: UnitScope::Page(page.id()),
                status: UnitStatus::Current,
                input_key: Some(original),
            },
            outputs: vec![*page.source()],
            result: UnitResult::None,
            revision: self.revision,
        })
    }

    fn put_ingest_unit(&mut self, unit: StoredUnit) -> Result<(), StoreError> {
        self.replace_unit(UnitChange {
            stage: unit.state.stage,
            scope: unit.state.scope.clone(),
            before: self.unit(unit.state.stage, &unit.state.scope)?,
            after: Some(unit),
        })
    }

    fn reserved_slot(&self, page_id: PageId) -> Result<ImportSlot, StoreError> {
        read_slot(self.connection, page_id)?.ok_or(StoreError::UnreservedPage)
    }

    fn require_import_mode(&self) -> Result<(), StoreError> {
        self.reject_in_edit()?;
        if self.pipeline {
            Ok(())
        } else {
            Err(StoreError::UnguardedWrite)
        }
    }
}

fn already_imported(slot: ImportSlot) -> StoreError {
    StoreError::PageAlreadyImported {
        number: slot.number.get(),
    }
}
