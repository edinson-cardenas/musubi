//! Proyecto abierto y las operaciones que ofrece la interfaz.
//!
//! Todo aquí bloquea: lee SQLite y archivos. Los comandos lo llaman en
//! `spawn_blocking`, de uno en uno.

use std::path::{Path, PathBuf};

use musubi_pipeline::{
    EditOutcome, EditorialCommand, EditorialText, ElementRef, FieldEdit, ImportState, Location,
    Locations, OptionalFieldEdit, Orchestrator, PageContent, PageEdit as DomainPageEdit,
    PageFailure, PageId, PageNotices, PanelId, PipelineConfig, PipelineError, PixelSize,
    Point as DomainPoint, Polygon, Project, Rect, RegionEdit, RegionGeometry, RegionId, StoreError,
    locate_page_image, open_project, project_languages, read_page_image,
};

use crate::dto::{
    Bounds, ConflictView, EditRequest, EditResult, Geometry, HistoryStep, HistoryView, PageEdit,
    PageItem, PageSize, PageView, PanelView, Point, ProjectView, Recovery, RegionView,
    SeenRevisions, Shape, SourceText, Unavailable,
};
use crate::error::CommandError;
use crate::images;
use crate::importing::Target;

type Result<T> = std::result::Result<T, CommandError>;

pub const PROJECT_EXTENSION: &str = ".musubi";
/// Veces que se intenta leer una página mientras otro programa escribe.
const READS: usize = 5;

/// Como mucho hay un proyecto abierto.
pub struct Workspace {
    orchestrator: Orchestrator,
    locations: Locations,
    /// Lee una página. Las pruebas la cambian para que falle.
    read: fn(&OpenProject, &Orchestrator, PageId) -> Result<PageView>,
    open: Option<OpenProject>,
    /// Proyectos abiertos desde que arrancó la aplicación.
    sessions: u32,
}

struct OpenProject {
    project: Project,
    directory: PathBuf,
    name: String,
    /// Forma parte de la dirección de sus imágenes: la de otro proyecto no
    /// coincide, aunque sea una copia con los mismos ID.
    session: u32,
    synced: bool,
}

/// Sentido en el que se recorre el historial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Travel {
    Undo,
    Redo,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            orchestrator: Orchestrator::new(PipelineConfig::default()),
            locations: Locations::system(),
            read: OpenProject::page,
            open: None,
            sessions: 0,
        }
    }
}

impl Workspace {
    /// Abre el proyecto de `directory`. Si falla, el que estuviera abierto
    /// sigue abierto.
    pub fn open(&mut self, directory: &Path) -> Result<ProjectView> {
        // `classify` hace absoluta una ruta relativa, que aquí no debería llegar.
        if !directory.is_absolute() {
            return Err(CommandError::network());
        }
        let (directory, location) = self.locations.classify(directory);
        if location == Location::Network {
            return Err(CommandError::network());
        }
        let project = open_project(&directory)?;
        let candidate = OpenProject {
            project,
            name: project_name(&directory),
            directory,
            session: self.sessions + 1,
            synced: location == Location::Synced,
        };
        let view = candidate.view()?;
        self.sessions = candidate.session;
        self.open = Some(candidate);
        Ok(view)
    }

    /// Lo que hace falta para completar la importación del proyecto abierto.
    pub fn target(&self) -> Result<Target> {
        let open = self.open.as_ref().ok_or_else(CommandError::no_project)?;
        let (source_language, target_language) = project_languages(&open.project)?;
        Ok(Target {
            directory: open.directory.clone(),
            source_language,
            target_language,
        })
    }

    /// Vuelve a leer las páginas del proyecto de `directory`, si sigue abierto.
    pub fn refresh(&self, directory: &Path) -> Result<ProjectView> {
        let open = self
            .open
            .as_ref()
            .filter(|open| open.directory == directory);
        open.ok_or_else(CommandError::no_project)?.view()
    }

    pub fn close(&mut self) {
        self.open = None;
    }

    pub fn read_page(&self, page: &str) -> Result<PageView> {
        let open = self.open.as_ref().ok_or_else(CommandError::no_project)?;
        (self.read)(open, &self.orchestrator, parse_page(page)?)
    }

    /// Guarda una edición y devuelve la página tal como quedó.
    pub fn edit(&mut self, request: EditRequest) -> Result<EditResult> {
        let open = self.open.as_mut().ok_or_else(CommandError::no_project)?;
        let page = parse_page(&request.page)?;
        let current = open.project.revisions()?;
        let is_current = request.seen.pages.contains_key(&request.page)
            && request.seen.pages.iter().all(|(id, seen)| {
                let revision = id.parse().ok().and_then(|id| current.page(id));
                revision.is_some_and(|revision| revision.to_string() == *seen)
            });
        // El texto fuente depende también de los idiomas y la guía del capítulo.
        let reads_chapter = matches!(request.edit, PageEdit::SetSourceText { .. });
        let chapter = current.chapter().map(|revision| revision.to_string());
        if !is_current || reads_chapter && chapter.as_ref() != Some(&request.seen.chapter) {
            return Err(CommandError::stale());
        }
        let (content, _) = open.project.page(page).map_err(page_error)?;
        let command = command(&content, request.edit)?;
        // `current` son las revisiones que vio la interfaz: se acaba de
        // comprobar. El pipeline las vuelve a comprobar al confirmar.
        let outcome = self
            .orchestrator
            .edit(&mut open.project, &command, &current)
            .map_err(|error| explain(&command, error.into()))?;
        let read = (self.read)(open, &self.orchestrator, page);
        Ok(saved(page, read, created(&outcome)))
    }

    /// Deshace o rehace `step`, si sigue siendo el siguiente del historial.
    /// `shown` es la página que se ve: se devuelve si no cambió ninguna.
    pub fn travel(
        &mut self,
        travel: Travel,
        step: &HistoryStep,
        shown: &str,
    ) -> Result<EditResult> {
        let open = self.open.as_mut().ok_or_else(CommandError::no_project)?;
        let shown = parse_page(shown)?;
        let (next, current) = self.orchestrator.next_edits(&open.project)?;
        let next = match travel {
            Travel::Undo => next.undo,
            Travel::Redo => next.redo,
        };
        let entry = next.ok_or_else(CommandError::stale)?;
        let seen: Vec<String> = entry
            .scopes
            .iter()
            .map(|scope| scope_token(scope, current.get(*scope)))
            .collect();
        if entry.revision.to_string() != step.target || seen.join(";") != step.seen {
            return Err(CommandError::stale());
        }
        let before = open.project.revisions()?;
        let pages = open.page_ids()?;
        let project = &mut open.project;
        let outcome = match travel {
            Travel::Undo => self.orchestrator.undo(project, entry.revision, &current),
            Travel::Redo => self.orchestrator.redo(project, entry.revision, &current),
        }?;
        // Ya está guardado: desde aquí, un fallo solo impide leer el resultado.
        let after = match open.project.revisions() {
            Ok(after) => after,
            Err(error) => return Ok(saved(shown, Err(error.into()), created(&outcome))),
        };
        let changed: Vec<PageId> = pages
            .into_iter()
            .filter(|page| before.page(*page) != after.page(*page))
            .collect();
        let page = match changed.first() {
            Some(first) if !changed.contains(&shown) => *first,
            _ => shown,
        };
        let read = (self.read)(open, &self.orchestrator, page);
        Ok(saved(page, read, created(&outcome)))
    }

    /// PNG original de una página del proyecto abierto en `session`, con su
    /// huella y su tamaño comprobados.
    pub fn image(&self, session: u32, page: &str) -> Result<Vec<u8>> {
        let open = self.open.as_ref().ok_or_else(CommandError::no_project)?;
        if open.session != session {
            return Err(CommandError::no_project());
        }
        read_page_image(&open.project, parse_page(page)?).map_err(page_file_error)
    }

    /// Por qué no se puede mostrar la imagen de una página del proyecto
    /// abierto. No falla si ahora sí se puede leer.
    pub fn explain_image(&self, page: &str) -> Result<()> {
        let open = self.open.as_ref().ok_or_else(CommandError::no_project)?;
        self.image(open.session, page).map(drop)
    }

    /// Ruta completa en disco de la imagen de trabajo de una página del
    /// proyecto abierto, para copiarla y pintar una máscara fuera de Musubi.
    pub fn page_image_path(&self, page: &str) -> Result<String> {
        let open = self.open.as_ref().ok_or_else(CommandError::no_project)?;
        let path = locate_page_image(&open.project, parse_page(page)?).map_err(page_file_error)?;
        Ok(path.display().to_string())
    }
}

impl OpenProject {
    fn view(&self) -> Result<ProjectView> {
        let (content, _) = self.project.load()?;
        let slots = self.project.import_slots()?;
        let mut pages = Vec::with_capacity(slots.len());
        for page in &content.pages {
            let (conflicts, _) = self.project.conflicts(page.page.id())?;
            pages.push(PageItem {
                size: Some(page_size(page.page.dimensions().work())),
                notice: slots
                    .iter()
                    .find(|slot| slot.page_id == page.page.id())
                    .and_then(|slot| match slot.state {
                        ImportState::Confirmed { notices, .. } => page_notice(notices),
                        _ => None,
                    }),
                id: page.page.id().to_string(),
                number: page.page.number().get(),
                regions: count(page.regions.len()),
                panels: count(page.panels.len()),
                conflicts: count(conflicts.regions.len() + conflicts.panels.len()),
                image: Some(images::url(self.session, page.page.id())),
                unavailable: None,
            });
        }
        for slot in slots {
            let id = slot.page_id.to_string();
            if pages.iter().any(|page| page.id == id) {
                continue;
            }
            pages.push(PageItem {
                id,
                number: slot.number.get(),
                regions: 0,
                panels: 0,
                conflicts: 0,
                image: None,
                size: None,
                notice: None,
                unavailable: Some(match slot.state {
                    ImportState::Failed(failure) => Unavailable {
                        reason: format!("No se pudo importar: {failure}."),
                        recovery: recovery(&failure),
                    },
                    ImportState::Pending | ImportState::Confirmed { .. } => Unavailable {
                        reason: "Falta por importar.".to_owned(),
                        recovery: Recovery::Repeat,
                    },
                }),
            });
        }
        pages.sort_by_key(|page| page.number);
        Ok(ProjectView {
            name: self.name.clone(),
            source_language: content.chapter.source_language.tag().to_owned(),
            pages,
            synced: self.synced,
        })
    }

    fn page_ids(&self) -> Result<Vec<PageId>> {
        let (content, _) = self.project.load()?;
        Ok(content.pages.iter().map(|page| page.page.id()).collect())
    }

    /// Contenido, revisiones e historial de una página.
    fn page(&self, orchestrator: &Orchestrator, id: PageId) -> Result<PageView> {
        // El contenido, los conflictos y el historial se leen por separado. Son
        // coherentes si no hubo ninguna confirmación entre las lecturas.
        let (content, notes, revisions, conflicts, next, current) = coherent(|| {
            let (content, notes, revisions) =
                self.project.page_with_notes(id).map_err(page_error)?;
            let (conflicts, _) = self.project.conflicts(id).map_err(page_error)?;
            // La última: si coincide con la primera, nada cambió entre medias.
            let (next, current) = orchestrator.next_edits(&self.project)?;
            let same = revisions.commit() == current.commit();
            Ok(same.then_some((content, notes, revisions, conflicts, next, current)))
        })?;
        // Archivar una región archiva sus notas, que pueden estar ancladas en
        // otra página.
        let seen = notes
            .iter()
            .flat_map(|note| [note.origin_page, note.anchor_page])
            .chain([id])
            .filter_map(|page| Some((page.to_string(), revisions.page(page)?.to_string())))
            .collect();
        let [undo, redo] = [next.undo, next.redo].map(|entry| {
            entry.map(|entry| {
                let seen: Vec<String> = entry
                    .scopes
                    .iter()
                    .map(|scope| scope_token(scope, current.get(*scope)))
                    .collect();
                HistoryStep {
                    target: entry.revision.to_string(),
                    seen: seen.join(";"),
                    label: command_label(entry.command.as_str()).to_owned(),
                }
            })
        });
        let size = content.page.dimensions().work();
        let (regions, panels) = (regions(&content), panels(&content));
        let region_ids = regions.iter().map(|region| &region.id);
        let panel_ids = panels.iter().map(|panel| &panel.id);
        let mut disputed = in_order(
            region_ids,
            conflicts.regions.iter().map(|conflict| {
                let proposals = conflict.proposals.iter();
                conflict_view(
                    &conflict.existing,
                    proposals.map(|proposal| &proposal.detection.geometry.value),
                )
            }),
        );
        disputed.extend(in_order(
            panel_ids,
            conflicts.panels.iter().map(|conflict| {
                let proposals = conflict.proposals.iter();
                conflict_view(
                    &conflict.existing,
                    proposals.map(|proposal| &proposal.detection.geometry.value),
                )
            }),
        ));
        Ok(PageView {
            id: id.to_string(),
            number: content.page.number().get(),
            width: size.width(),
            height: size.height(),
            image: images::url(self.session, id),
            regions,
            panels,
            conflicts: disputed,
            revisions: SeenRevisions {
                chapter: current
                    .chapter()
                    .map(|revision| revision.to_string())
                    .unwrap_or_default(),
                pages: seen,
            },
            history: HistoryView { undo, redo },
        })
    }
}

fn page_size(size: PixelSize) -> PageSize {
    PageSize {
        width: size.width(),
        height: size.height(),
    }
}

/// Lo que cambió al importar una página. Hay que avisarlo siempre que se abra el
/// proyecto (§6.3).
fn page_notice(notices: PageNotices) -> Option<String> {
    let PageNotices {
        damaged_profile,
        reduced_dpi,
        annotations,
    } = notices;
    let notices: Vec<String> = [
        damaged_profile.then(|| {
            "Su perfil de color está dañado y se trató como sRGB: comprueba sus colores.".to_owned()
        }),
        reduced_dpi.map(|dpi| format!("Es muy grande y se redujo su resolución a {dpi} DPI.")),
        annotations
            .then(|| "Tenía anotaciones o campos de formulario, que no se importaron.".to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!notices.is_empty()).then(|| notices.join(" "))
}

/// Repite `read` hasta que devuelva una lectura coherente.
fn coherent<T>(mut read: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    for _ in 0..READS {
        if let Some(value) = read()? {
            return Ok(value);
        }
    }
    Err(CommandError::busy())
}

/// Resultado de un cambio que ya está guardado, se haya podido leer o no.
fn saved(page: PageId, read: Result<PageView>, created: Option<String>) -> EditResult {
    if let Err(error) = &read {
        tracing::warn!(code = ?error.code, "no se pudo leer la página después de guardarla");
    }
    EditResult {
        page_id: page.to_string(),
        page: read.ok(),
        created,
    }
}

/// Un archivo que no se pudo leer puede estar bien. Los demás no sirven.
fn recovery(failure: &PageFailure) -> Recovery {
    match failure {
        PageFailure::Unreadable(_) => Recovery::Repeat,
        PageFailure::Damaged(_) | PageFailure::TooLarge | PageFailure::Unsupported(_) => {
            Recovery::Replace
        }
    }
}

fn regions(content: &PageContent) -> Vec<RegionView> {
    let mut regions: Vec<_> = content.regions.iter().collect();
    regions.sort_by_key(|region| (region.reading_order(), region.id()));
    let view = |region: &musubi_pipeline::TextRegion| {
        let text = region.source_text();
        RegionView {
            id: region.id().to_string(),
            kind: (*region.kind().value()).into(),
            geometry: geometry_view(region.geometry().value()),
            source_text: match text.value() {
                Some(text) => SourceText::Set {
                    text: text.as_str().to_owned(),
                },
                None if text.is_cleared_by_human() => SourceText::Cleared,
                None => SourceText::Unset,
            },
        }
    };
    regions.into_iter().map(view).collect()
}

fn panels(content: &PageContent) -> Vec<PanelView> {
    let mut panels: Vec<_> = content.panels.iter().collect();
    panels.sort_by_key(|panel| (panel.reading_order(), panel.id()));
    panels
        .into_iter()
        .map(|panel| PanelView {
            id: panel.id().to_string(),
            geometry: geometry_view(panel.geometry().value()),
        })
        .collect()
}

fn conflict_view<'a, Id: ToString>(
    existing: &[Id],
    proposals: impl Iterator<Item = &'a RegionGeometry>,
) -> ConflictView {
    ConflictView {
        existing: existing.iter().map(Id::to_string).collect(),
        proposals: proposals.map(geometry_view).collect(),
    }
}

/// Ordena los conflictos y lo que ya estaba en cada uno como `ids`.
fn in_order<'a>(
    ids: impl Iterator<Item = &'a String>,
    conflicts: impl Iterator<Item = ConflictView>,
) -> Vec<ConflictView> {
    let ids: Vec<&String> = ids.collect();
    let position = |id: &String| ids.iter().position(|other| *other == id);
    let mut conflicts: Vec<ConflictView> = conflicts
        .map(|mut conflict| {
            conflict.existing.sort_by_key(position);
            conflict
        })
        .collect();
    conflicts.sort_by_key(|conflict| conflict.existing.first().and_then(position));
    conflicts
}

fn geometry_view(geometry: &RegionGeometry) -> Geometry {
    let bbox = geometry.bbox();
    Geometry {
        bbox: Bounds {
            x: bbox.x(),
            y: bbox.y(),
            width: bbox.width(),
            height: bbox.height(),
        },
        contour: geometry.polygon().map(|polygon| {
            let points = polygon.points().iter();
            points
                .map(|point| Point {
                    x: point.x(),
                    y: point.y(),
                })
                .collect()
        }),
    }
}

// ---------------------------------------------------------------------------
// Ediciones

/// Comando del pipeline. Los elementos deben ser de la página que se leyó: es
/// la única cuya revisión se ha comprobado.
fn command(content: &PageContent, edit: PageEdit) -> Result<EditorialCommand> {
    let page = content.page.id();
    let region = |id: &str| -> Result<RegionId> {
        let id = id.parse().map_err(|_| CommandError::missing_element())?;
        let known = content.regions.iter().any(|region| region.id() == id);
        known
            .then_some(id)
            .ok_or_else(CommandError::missing_element)
    };
    let panel = |id: &str| -> Result<PanelId> {
        let id = id.parse().map_err(|_| CommandError::missing_element())?;
        let known = content.panels.iter().any(|panel| panel.id() == id);
        known
            .then_some(id)
            .ok_or_else(CommandError::missing_element)
    };
    let edit_region = |id: &str, edit| {
        Ok(EditorialCommand::EditRegion {
            region: region(id)?,
            edit,
        })
    };
    match edit {
        PageEdit::CreateRegion { kind, shape } => Ok(EditorialCommand::CreateRegion {
            page,
            geometry: geometry(&shape)?,
            kind: kind.into(),
        }),
        PageEdit::SetRegionShape { region, shape } => edit_region(
            &region,
            RegionEdit::Geometry(FieldEdit::Set(geometry(&shape)?)),
        ),
        PageEdit::SetRegionKind { region, kind } => {
            edit_region(&region, RegionEdit::Kind(FieldEdit::Set(kind.into())))
        }
        PageEdit::SetSourceText { region, text } => edit_region(
            &region,
            RegionEdit::SourceText(match text {
                Some(text) => OptionalFieldEdit::Set(EditorialText::new(text)),
                None => OptionalFieldEdit::Clear,
            }),
        ),
        PageEdit::OrderRegions { regions } => Ok(EditorialCommand::EditPage {
            page,
            edit: DomainPageEdit::RegionSequence(
                regions.iter().map(|id| region(id)).collect::<Result<_>>()?,
            ),
        }),
        PageEdit::ArchiveRegion { region: id } => Ok(EditorialCommand::ArchiveRegion(region(&id)?)),
        PageEdit::CreatePanel { shape } => Ok(EditorialCommand::CreatePanel {
            page,
            geometry: geometry(&shape)?,
        }),
        PageEdit::SetPanelShape { panel: id, shape } => Ok(EditorialCommand::EditPanel {
            panel: panel(&id)?,
            geometry: FieldEdit::Set(geometry(&shape)?),
        }),
        PageEdit::OrderPanels { panels } => Ok(EditorialCommand::EditPage {
            page,
            edit: DomainPageEdit::PanelSequence(
                panels.iter().map(|id| panel(id)).collect::<Result<_>>()?,
            ),
        }),
        PageEdit::ArchivePanel { panel: id } => Ok(EditorialCommand::ArchivePanel(panel(&id)?)),
        PageEdit::ResolveRegionConflict {
            region: id,
            resolution,
        } => Ok(EditorialCommand::ResolveRegionConflict {
            region: region(&id)?,
            resolution: resolution.into(),
        }),
        PageEdit::ResolvePanelConflict {
            panel: id,
            resolution,
        } => Ok(EditorialCommand::ResolvePanelConflict {
            panel: panel(&id)?,
            resolution: resolution.into(),
        }),
    }
}

fn geometry(shape: &Shape) -> Result<RegionGeometry> {
    match shape {
        Shape::Box { bbox } => Rect::new(bbox.x, bbox.y, bbox.width, bbox.height)
            .map(RegionGeometry::from_bbox)
            .map_err(|_| CommandError::rejected("La caja no tiene un tamaño válido.")),
        Shape::Contour { points } => contour(points),
    }
}

fn contour(points: &[Point]) -> Result<RegionGeometry> {
    let invalid =
        |reason: String| CommandError::rejected(format!("El contorno no vale: {reason}."));
    let vertices = points
        .iter()
        .map(|point| DomainPoint::new(point.x, point.y))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| invalid(error.to_string()))?;
    let polygon = Polygon::new(vertices).map_err(|error| invalid(error.to_string()))?;
    let limits = |axis: fn(&Point) -> f32| {
        let values = points.iter().map(axis);
        values.fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), value| {
            (low.min(value), high.max(value))
        })
    };
    let ((left, right), (top, bottom)) = (limits(|point| point.x), limits(|point| point.y));
    Rect::new(left, top, extent(left, right), extent(top, bottom))
        .and_then(|bbox| RegionGeometry::new(bbox, Some(polygon)))
        .map_err(|error| invalid(error.to_string()))
}

/// Tamaño mínimo con el que `low + tamaño` alcanza `high`, a pesar del
/// redondeo.
fn extent(low: f32, high: f32) -> f32 {
    let size = high - low;
    if low + size < high {
        size.next_up()
    } else {
        size
    }
}

/// Concreta el rechazo del almacén con lo que se estaba haciendo.
fn explain(command: &EditorialCommand, error: CommandError) -> CommandError {
    let outside = matches!(
        command,
        EditorialCommand::CreateRegion { .. }
            | EditorialCommand::CreatePanel { .. }
            | EditorialCommand::EditPanel { .. }
            | EditorialCommand::EditRegion {
                edit: RegionEdit::Geometry(_),
                ..
            }
    );
    if outside && error.code == crate::error::ErrorCode::Rejected {
        CommandError::rejected("La forma se sale de la página.")
    } else {
        error
    }
}

fn created(outcome: &EditOutcome) -> Option<String> {
    outcome.activated.iter().find_map(|element| match element {
        ElementRef::Region(id) => Some(id.to_string()),
        ElementRef::Panel(id) => Some(id.to_string()),
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// Textos

fn parse_page(id: &str) -> Result<PageId> {
    id.parse().map_err(|_| CommandError::missing_page())
}

/// Error al leer una página: si no está, lo que falta es la página.
fn page_error(error: StoreError) -> CommandError {
    match error {
        StoreError::NotFound { .. } => CommandError::missing_page(),
        other => other.into(),
    }
}

/// Como [`page_error`], al buscar o leer su imagen.
fn page_file_error(error: PipelineError) -> CommandError {
    match error {
        PipelineError::Store(error) => page_error(error),
        other => other.into(),
    }
}

/// Alcance y su revisión, para comprobar que no cambió desde la lectura.
fn scope_token(scope: impl std::fmt::Display, revision: Option<impl std::fmt::Display>) -> String {
    let revision = revision.map(|revision| revision.to_string());
    format!("{scope}={}", revision.unwrap_or_default())
}

fn count(elements: usize) -> u32 {
    u32::try_from(elements).unwrap_or(u32::MAX)
}

pub fn project_name(directory: &Path) -> String {
    let name = directory.file_name().unwrap_or_default().to_string_lossy();
    match without_extension(&name) {
        "" => name.into_owned(),
        name => name.to_owned(),
    }
}

/// `name` sin la extensión de los proyectos. Queda vacío si no había nada más.
pub fn without_extension(name: &str) -> &str {
    let split = name.len().saturating_sub(PROJECT_EXTENSION.len());
    match name.get(split..) {
        Some(end) if end.eq_ignore_ascii_case(PROJECT_EXTENSION) => &name[..split],
        _ => name,
    }
}

/// Qué hizo un comando del historial. Los nombres son los de
/// [`EditorialCommand::name`].
fn command_label(command: &str) -> &'static str {
    match command {
        "edit.region.create" => "crear la región",
        "edit.region.geometry.set" => "cambiar la forma de la región",
        "edit.region.kind.set" => "cambiar el tipo",
        "edit.region.source_text.set" => "cambiar el texto",
        "edit.region.source_text.clear" => "marcar sin texto",
        "edit.region.archive" => "quitar la región",
        "edit.region.conflict.keep" => "dejar tus regiones",
        "edit.region.conflict.accept" => "aplicar la detección a las regiones",
        "edit.panel.conflict.keep" => "dejar tus viñetas",
        "edit.panel.conflict.accept" => "aplicar la detección a las viñetas",
        "edit.page.region_sequence.set" => "cambiar el orden de las regiones",
        "edit.panel.create" => "crear la viñeta",
        "edit.panel.geometry.set" => "cambiar la viñeta",
        "edit.panel.archive" => "quitar la viñeta",
        "edit.page.panel_sequence.set" => "cambiar el orden de las viñetas",
        "edit.patch.create" => "retocar el dibujo",
        "edit.patch.confirm" => "confirmar el retoque",
        "edit.patch.archive" => "quitar el retoque",
        _ => "la última edición",
    }
}

#[cfg(test)]
pub mod tests;
