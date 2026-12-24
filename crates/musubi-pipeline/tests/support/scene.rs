//! Doble de `typeset` que guarda una escena legible, su lector y una mesa de
//! edición para las pruebas de S1.5.
//!
//! La escena es un recurso de texto con una línea por elemento visible, así
//! que se vuelve a leer del disco al reabrir el proyecto.

use musubi_domain::Review;
use musubi_pipeline::{
    EditOutcome, EditorialCommand, EffectiveReview, FieldEdit, NoteEdit, OptionalFieldEdit,
    RegionEdit, ReviewAction, ReviewBlock, ReviewState, ReviewTarget, SceneFingerprints,
    SceneOutput, SceneReader, StaleField, stale_fields,
};

use super::chain::*;
use super::*;

/// Con este ajuste la presentación de una región depende de las demás de su
/// página, como cuando dos textos se disputan el espacio.
pub const COUPLED: &str = "acoplada";

struct SceneOutcome {
    page: PageId,
    text: String,
}

impl StageOutcome for SceneOutcome {
    fn produced_assets(&self) -> Vec<ProducedAsset> {
        vec![ProducedAsset {
            page_id: self.page,
            // El dominio aún no tiene un rol para la escena (S6.4).
            role: AssetRole::CleanArt,
            bytes: self.text.clone().into_bytes(),
        }]
    }

    fn apply(
        &self,
        _writer: &mut ChapterWriter<'_>,
        _published: &[PublishedAsset],
    ) -> Result<(), StoreError> {
        Ok(())
    }
}

/// Compone la escena de una página o la sección de notas del capítulo.
fn compose(input: &StageInput<'_>) -> SceneOutcome {
    let chapter_style = input
        .series
        .series()
        .style
        .for_chapter(&input.chapter.chapter.style);
    let destination = |note: &CulturalNote| {
        note.destination_override()
            .value()
            .copied()
            .unwrap_or(chapter_style.notes.destination)
    };
    let line = |kind: &str, id: String, parts: &[String]| {
        format!("{kind} {id} {}\n", digest(parts).to_hex())
    };
    let mut text = String::new();
    match &input.unit.scope {
        UnitScope::Page(id) => {
            let page = page_of(input, *id);
            let art = input
                .dependencies
                .iter()
                .find(|dependency| dependency.key.stage == StageKind::Clean)
                .map_or(page.page.source().fingerprint, |clean| {
                    clean.outputs[0].fingerprint
                });
            text.push_str(&format!("art - {}\n", art.to_hex()));
            let coupled = setting(input, StageKind::Typeset, COUPLED).is_some();
            let all: Vec<String> = sorted(page)
                .iter()
                .map(|region| format!("{:?}", region.translation().value().map(|t| t.as_str())))
                .collect();
            for region in sorted(page) {
                if *region.kind().value() == RegionKind::Ignore {
                    continue;
                }
                let mut parts = vec![
                    format!("{:?}", region.translation().value().map(|t| t.as_str())),
                    format!("{:?}", region.geometry().value()),
                    format!("{:?}", region.sfx_anchor().value()),
                ];
                if coupled {
                    parts.extend(all.iter().cloned());
                }
                text.push_str(&line("region", region.id().to_string(), &parts));
            }
            for (number, note) in visible_notes(input, page).into_iter().enumerate() {
                let ends = destination(note) == NoteDestination::ChapterEnd;
                let mut parts = vec![format!("{number}"), format!("{ends}")];
                if !ends {
                    parts.push(format!("{:?}", page.page.note_band().value()));
                    parts.push(note.explanation().value().as_str().to_owned());
                }
                text.push_str(&line("note", note.id().to_string(), &parts));
            }
            SceneOutcome { page: *id, text }
        }
        UnitScope::Chapter(_) => {
            // En el orden de sus llamadas en el capítulo (§2.5).
            let mut pages: Vec<&PageContent> = input.chapter.pages.iter().collect();
            pages.sort_by_key(|page| page.page.number());
            let notes = pages
                .into_iter()
                .flat_map(|page| visible_notes(input, page))
                .filter(|note| destination(note) == NoteDestination::ChapterEnd);
            for (number, note) in notes.enumerate() {
                let parts = [
                    format!("final {number}"),
                    note.explanation().value().as_str().to_owned(),
                ];
                text.push_str(&line("note", note.id().to_string(), &parts));
            }
            SceneOutcome {
                page: input.chapter.pages[0].page.id(),
                text,
            }
        }
        scope => panic!("alcance inesperado: {scope:?}"),
    }
}

fn visible_notes<'a>(input: &StageInput<'a>, page: &PageContent) -> Vec<&'a CulturalNote> {
    let mut notes: Vec<&CulturalNote> = input
        .chapter
        .notes
        .iter()
        .filter(|note| *note.disposition().value() == NoteDisposition::Included)
        .filter(|note| {
            let region = note.anchor().value().region_id();
            page.regions.iter().any(|other| other.id() == region)
        })
        .collect();
    // En el orden de sus llamadas en la página (§2.5). Los IDs son aleatorios
    // y solo desempatan.
    notes.sort_by_key(|note| {
        let anchor = note.anchor().value();
        let region = page
            .regions
            .iter()
            .find(|region| region.id() == anchor.region_id());
        let start = match anchor {
            NoteAnchor::Text { byte_range, .. } => byte_range.start,
            NoteAnchor::Background { .. } => 0,
        };
        (region.map(TextRegion::reading_order), start, note.id())
    });
    notes
}

/// Lee las escenas del doble.
pub struct TextSceneReader;

impl SceneReader for TextSceneReader {
    fn read(
        &self,
        unit: &UnitKey,
        outputs: &[SceneOutput],
        _result: UnitResult,
    ) -> Result<SceneFingerprints, AdapterFailure> {
        assert_eq!(unit.stage, StageKind::Typeset);
        let text = std::str::from_utf8(&outputs[0].bytes).unwrap();
        let mut scene = SceneFingerprints::default();
        for line in text.lines() {
            let parts: Vec<&str> = line.split(' ').collect();
            let fingerprint = parts[2].parse().map_err(|_| AdapterFailure::InvalidData)?;
            match parts[0] {
                "art" => scene.art_base = Some(fingerprint),
                "region" => {
                    scene.regions.insert(parts[1].parse().unwrap(), fingerprint);
                }
                "note" => {
                    scene.notes.insert(parts[1].parse().unwrap(), fingerprint);
                }
                _ => return Err(AdapterFailure::InvalidData),
            }
        }
        Ok(scene)
    }
}

/// Doble de `typeset` que anota lo que compone. `gate` detiene la primera
/// composición hasta que se abra, y avisa por `started`.
pub fn typeset_driver(log: &ChainLog, blocked: Option<(Arc<Gate>, Arc<Gate>)>) -> Arc<TestDriver> {
    let log = log.clone();
    let first = AtomicBool::new(true);
    TestDriver::new(StageKind::Typeset, move |input| {
        log.push(input.unit);
        if let Some((started, gate)) = &blocked
            && first.swap(false, Ordering::SeqCst)
        {
            started.release();
            assert!(gate.wait(Duration::from_secs(30)));
        }
        Ok(Box::new(compose(input)))
    })
}

/// Capítulo completo con sus escenas y el orquestador que lo edita.
pub struct Desk {
    pub chain: ChainProject,
}

impl Desk {
    /// Todas las etapas vigentes y nada revisado.
    pub fn new() -> Self {
        Self::with_config(|_| {})
    }

    pub fn with_config(configure: impl FnOnce(&mut PipelineConfig)) -> Self {
        let mut chain = ChainProject::imported();
        configure(&mut chain.config);
        let mut desk = Self { chain };
        desk.run();
        desk.chain.log.take();
        desk
    }

    /// Capítulo grande para medir: `count` páginas con diez regiones.
    pub fn large(count: u32, configure: impl FnOnce(&mut PipelineConfig)) -> Self {
        let mut config = remote_config(ConcurrencyLimits::new(2, 2).unwrap());
        config.set_stage_setting(StageKind::Detect, "globos", "8");
        configure(&mut config);
        let mut desk = Self {
            chain: ChainProject::with_pages(count, config),
        };
        desk.run();
        desk.chain.log.take();
        desk
    }

    pub fn orchestrator(&self) -> Orchestrator {
        let mut orchestrator = chain(&self.chain.config, &self.chain.log);
        orchestrator.register_shared(typeset_driver(&self.chain.log, None));
        orchestrator.register_scene_reader(Arc::new(TextSceneReader));
        orchestrator
    }

    pub fn run_with(&mut self, options: &RunOptions) -> RunReport {
        self.orchestrator()
            .run_blocking(&mut self.chain.project, options, None)
            .unwrap()
    }

    pub fn run(&mut self) -> RunReport {
        self.run_with(&self.chain.authorized())
    }

    /// Cierra el proyecto y lo vuelve a abrir.
    pub fn reopen(&mut self) {
        self.chain.project = Project::open(&self.chain.root).unwrap().0;
    }

    pub fn revisions(&self) -> Revisions {
        self.chain.project.revisions().unwrap()
    }

    pub fn try_edit(
        &mut self,
        command: &EditorialCommand,
        seen: &Revisions,
    ) -> Result<EditOutcome, PipelineError> {
        self.orchestrator()
            .edit(&mut self.chain.project, command, seen)
    }

    /// Confirma un comando con las revisiones vigentes y reabre el proyecto.
    pub fn edit(&mut self, command: EditorialCommand) -> EditOutcome {
        let seen = self.revisions();
        let outcome = self.try_edit(&command, &seen).unwrap();
        self.reopen();
        outcome
    }

    pub fn edit_region(&mut self, region: RegionId, edit: RegionEdit) -> EditOutcome {
        self.edit(EditorialCommand::EditRegion { region, edit })
    }

    pub fn edit_note(&mut self, note: NoteId, edit: NoteEdit) -> EditOutcome {
        self.edit(EditorialCommand::EditNote { note, edit })
    }

    pub fn try_undo(&mut self) -> Result<EditOutcome, PipelineError> {
        let orchestrator = self.orchestrator();
        let (next, seen) = orchestrator.next_edits(&self.chain.project).unwrap();
        let target = next.undo.unwrap().revision;
        orchestrator.undo(&mut self.chain.project, target, &seen)
    }

    pub fn undo(&mut self) -> EditOutcome {
        let outcome = self.try_undo().unwrap();
        self.reopen();
        outcome
    }

    pub fn redo(&mut self) -> EditOutcome {
        let orchestrator = self.orchestrator();
        let (next, seen) = orchestrator.next_edits(&self.chain.project).unwrap();
        let target = next.redo.unwrap().revision;
        let outcome = orchestrator
            .redo(&mut self.chain.project, target, &seen)
            .unwrap();
        self.reopen();
        outcome
    }

    pub fn undoable(&self) -> usize {
        let history = self.chain.project.editorial_history(usize::MAX).unwrap().0;
        history.undo.len()
    }

    pub fn region(&self, id: RegionId) -> TextRegion {
        self.content()
            .pages
            .into_iter()
            .flat_map(|page| page.regions)
            .find(|region| region.id() == id)
            .unwrap()
    }

    pub fn note(&self, id: NoteId) -> CulturalNote {
        let content = self.content();
        content
            .notes
            .into_iter()
            .find(|note| note.id() == id)
            .unwrap()
    }

    pub fn content(&self) -> ChapterContent {
        self.chain.project.load().unwrap().0
    }

    pub fn stale(&self) -> BTreeSet<StaleField> {
        let series = self.chain.project.applied_series().unwrap();
        let units = self.chain.project.unit_states().unwrap();
        stale_fields(&self.content(), &series, &units)
            .into_iter()
            .collect()
    }

    /// Cambia el capítulo sin pasar por el orquestador, como un ajuste.
    pub fn edit_chapter(&mut self, change: impl FnOnce(&mut Chapter)) {
        self.chain.edit(|writer| {
            let mut chapter = writer.chapter().clone();
            change(&mut chapter);
            writer.put_chapter(&chapter)
        });
    }

    pub fn unit(&self, key: &UnitKey) -> StoredUnit {
        let units = self.chain.project.unit_states().unwrap();
        units
            .into_iter()
            .find(|unit| unit.state.stage == key.stage && unit.state.scope == key.scope)
            .unwrap()
    }

    // -- Revisión ----------------------------------------------------------

    pub fn state(&self, target: ReviewTarget) -> ReviewState {
        let orchestrator = self.orchestrator();
        let (states, _) = orchestrator
            .review_states(&self.chain.project, &[target])
            .unwrap();
        states[0]
    }

    pub fn status(&self, target: ReviewTarget) -> EffectiveReview {
        self.state(target).status
    }

    pub fn approve(&mut self, target: ReviewTarget) -> EditOutcome {
        let revision = self.state(target).revision.unwrap();
        let outcome = self.edit(review(target, ReviewAction::Approve, revision));
        assert_eq!(self.status(target), EffectiveReview::Approved);
        outcome
    }
}

pub fn review(
    target: ReviewTarget,
    action: ReviewAction,
    revision: Fingerprint,
) -> EditorialCommand {
    match target {
        ReviewTarget::Region(region) => EditorialCommand::ReviewRegion {
            region,
            action,
            revision,
        },
        ReviewTarget::Note(note) => EditorialCommand::ReviewNote {
            note,
            action,
            revision,
        },
        ReviewTarget::Page(page) => EditorialCommand::ConfirmNoLettering { page, revision },
    }
}

pub fn text(value: &str) -> EditorialText {
    EditorialText::new(value)
}

pub fn set_translation(value: &str) -> RegionEdit {
    RegionEdit::Translation(OptionalFieldEdit::Set(text(value)))
}

pub fn set_source(value: &str) -> RegionEdit {
    RegionEdit::SourceText(OptionalFieldEdit::Set(text(value)))
}
