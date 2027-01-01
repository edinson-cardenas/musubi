//! Etapa `ocr` con un lector falso sobre un proyecto importado de verdad (§2.1, §4.4, §5,
//! §5.1, §6.4). El recorrido con el lector real está en `installed_ocr.rs`.

mod support;

use musubi_domain::stages::vision::{OcrEngine, OcrInput, OcrOutput, VisionError};
use musubi_domain::{Issue, Polygon, Provenance};
use musubi_pipeline::{
    EditorialCommand, FieldEdit, ModelFailureKind, OcrStage, OptionalFieldEdit, QueueItem,
    QueueTarget, RegionDetection, RegionEdit, ReviewTarget,
};
use musubi_store::{CheckDepth, SystemIdGenerator};
use support::*;

const WIDTH: u32 = 200;
const HEIGHT: u32 = 300;

const SPEECH: [f32; 4] = [110.0, 10.0, 80.0, 80.0];
const SOUND: [f32; 4] = [20.0, 40.0, 50.0, 60.0];
const LAST: [f32; 4] = [80.0, 200.0, 60.0, 50.0];

/// Los idiomas que Musubi sabe leer.
const READ: [SourceLanguage; 2] = [SourceLanguage::Japanese, SourceLanguage::English];

type Hook = Box<dyn FnOnce() + Send + Sync>;

/// Lo que recibió el lector.
#[derive(Clone, Debug, PartialEq)]
struct Request {
    page: PageId,
    region: RegionId,
    size: PixelSize,
    bbox: Rect,
    polygon: Option<Polygon>,
    language: SourceLanguage,
}

struct Reader {
    answer: Mutex<OcrOutput>,
    error: Mutex<Option<fn() -> VisionError>>,
    requests: Mutex<Vec<Request>>,
    /// Ocurre durante la siguiente lectura.
    during: Mutex<Option<Hook>>,
}

impl Reader {
    fn new(text: &str) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(answer(text, Some(0.9))),
            error: Mutex::default(),
            requests: Mutex::default(),
            during: Mutex::default(),
        })
    }

    fn set(&self, text: &str, confidence: Option<f32>) {
        *self.answer.lock().unwrap() = answer(text, confidence);
    }

    fn during(&self, hook: impl FnOnce() + Send + Sync + 'static) {
        *self.during.lock().unwrap() = Some(Box::new(hook));
    }

    /// Lecturas desde la última vez.
    fn take(&self) -> Vec<Request> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

fn answer(text: &str, confidence: Option<f32>) -> OcrOutput {
    OcrOutput {
        text: EditorialText::new(text),
        confidence: confidence.map(|value| Confidence::new(value).unwrap()),
        raw_text: None,
    }
}

impl OcrEngine for Reader {
    fn recognize(&self, input: &OcrInput<'_>) -> Result<OcrOutput, VisionError> {
        self.requests.lock().unwrap().push(Request {
            page: input.page_id,
            region: input.region_id,
            size: input.image.size(),
            bbox: input.bbox,
            polygon: input.polygon.cloned(),
            language: input.language,
        });
        if let Some(hook) = self.during.lock().unwrap().take() {
            hook();
        }
        if let Some(error) = *self.error.lock().unwrap() {
            return Err(error());
        }
        Ok(self.answer.lock().unwrap().clone())
    }
}

/// Las tres regiones de la página, con tipos automáticos.
fn detector() -> Arc<TestDriver> {
    struct Found(PageId);
    impl StageOutcome for Found {
        fn apply(
            &self,
            writer: &mut ChapterWriter<'_>,
            _: &[PublishedAsset],
        ) -> Result<(), StoreError> {
            let regions = [
                (SPEECH, RegionKind::DialogueBubble),
                (SOUND, RegionKind::SfxFloating),
                (LAST, RegionKind::DialogueBubble),
            ]
            .map(|(bbox, kind)| RegionDetection {
                geometry: Proposal::new(
                    RegionGeometry::from_bbox(boxed(bbox)),
                    AutomaticProvenance::Model,
                ),
                kind: Proposal::new(kind, AutomaticProvenance::Model),
            });
            writer.reconcile_regions(self.0, regions.to_vec(), &mut SystemIdGenerator::new()?)?;
            Ok(())
        }
    }
    TestDriver::new(StageKind::Detect, |input| match input.unit.scope {
        UnitScope::Page(page) => Ok(Box::new(Found(page))),
        _ => noop(),
    })
}

fn boxed([x, y, width, height]: [f32; 4]) -> Rect {
    rect(x, y, width, height)
}

/// Proyecto con sus páginas ya detectadas.
struct Desk {
    /// El del idioma del capítulo.
    reader: Arc<Reader>,
    /// Lectores registrados.
    readers: Vec<(SourceLanguage, Arc<Reader>)>,
    config: PipelineConfig,
    project: Project,
    root: PathBuf,
    /// Al final: el proyecto debe cerrarse antes de borrar la carpeta.
    _directory: tempfile::TempDir,
}

impl Desk {
    fn new(source_language: SourceLanguage) -> Self {
        Self::with_pages(source_language, 1)
    }

    fn with_pages(source_language: SourceLanguage, pages: u8) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("entrada");
        std::fs::create_dir(&input).unwrap();
        for page in 1..=pages {
            let image = png(WIDTH, HEIGHT, 90 + page);
            std::fs::write(input.join(format!("{page}.png")), image).unwrap();
        }
        let root = directory.path().join("cap01.musubi");
        let request = ImportRequest {
            project: root.clone(),
            input,
            series: None,
            source_language,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        let mut project = import_project(&request, &CancellationToken::new())
            .unwrap()
            .project;
        let config = PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap());
        let mut detect = Orchestrator::new(config.clone());
        detect.register_shared(detector());
        detect
            .run_blocking(&mut project, &RunOptions::default(), None)
            .unwrap();
        let reader = Reader::new("leído");
        Self {
            readers: vec![(source_language, reader.clone())],
            reader,
            config,
            project,
            root,
            _directory: directory,
        }
    }

    /// Con todo leído.
    fn completed() -> Self {
        Self::completed_in(SourceLanguage::Japanese)
    }

    fn completed_in(language: SourceLanguage) -> Self {
        let mut desk = Self::new(language);
        assert_eq!(desk.run().executed, 3);
        assert_eq!(desk.reader.take().len(), 3);
        desk
    }

    fn orchestrator(&self) -> Orchestrator {
        let mut orchestrator = Orchestrator::new(self.config.clone());
        let readers = self.readers.iter().map(|(language, reader)| {
            let reader: Arc<dyn OcrEngine> = reader.clone();
            (*language, reader)
        });
        orchestrator.register(OcrStage::new(readers));
        orchestrator
    }

    fn run(&mut self) -> RunReport {
        self.run_with(&RunOptions::default())
    }

    fn run_with(&mut self, options: &RunOptions) -> RunReport {
        self.orchestrator()
            .run_blocking(&mut self.project, options, None)
            .unwrap()
    }

    fn at(&self, bbox: [f32; 4]) -> TextRegion {
        let mut content = self.project.load().unwrap().0;
        let regions = content.pages.remove(0).regions;
        let mut found = regions
            .into_iter()
            .filter(|region| region.geometry().value().bbox() == boxed(bbox));
        found.next().expect("hay una región en la caja")
    }

    /// Texto visible de una región.
    fn text(&self, bbox: [f32; 4]) -> Option<String> {
        let region = self.at(bbox);
        Some(region.source_text().value()?.as_str().to_owned())
    }

    fn edit(&mut self, bbox: [f32; 4], edit: RegionEdit) {
        let region = self.at(bbox).id();
        let command = EditorialCommand::EditRegion { region, edit };
        let seen = self.project.revisions().unwrap();
        self.orchestrator()
            .edit(&mut self.project, &command, &seen)
            .unwrap();
    }

    /// Repite la etapa con otra versión.
    fn repeat(&mut self, version: &str) -> RunReport {
        self.config
            .set_version(StageVersion::new(StageKind::Ocr, version, "", "", ""));
        self.run()
    }

    fn set_language(&mut self, language: SourceLanguage) {
        let mut chapter = self.project.chapter().unwrap();
        chapter.source_language = language;
        let seen = self.project.revisions().unwrap().expect_all();
        self.project
            .commit(seen, &command("test.language"), |writer| {
                writer.put_chapter(&chapter)
            })
            .unwrap();
    }

    fn unit(&self, bbox: [f32; 4]) -> Option<UnitStatus> {
        let scope = UnitScope::Region(self.at(bbox).id());
        let units = self.project.unit_states().unwrap();
        let mut units = units.into_iter().map(|unit| unit.state);
        let found = units.find(|unit| unit.stage == StageKind::Ocr && unit.scope == scope);
        found.map(|unit| unit.status)
    }

    fn key(&self, bbox: [f32; 4]) -> Fingerprint {
        let plan = plan_project(&self.project, &self.config).unwrap();
        fingerprint_of(&plan, StageKind::Ocr, UnitScope::Region(self.at(bbox).id()))
    }

    fn item(&self, bbox: [f32; 4]) -> Option<QueueItem> {
        let summary = self
            .orchestrator()
            .summary(&self.project, CheckDepth::Full)
            .unwrap();
        let target = QueueTarget::Review(ReviewTarget::Region(self.at(bbox).id()));
        summary.queue.into_iter().find(|item| item.target == target)
    }

    /// La región tiene una lectura dudosa, que impide publicarla.
    #[track_caller]
    fn is_doubtful(&self, bbox: [f32; 4]) -> bool {
        let item = self.item(bbox).expect("está en la cola");
        let doubtful = item.issues.contains(&Issue::LowOcrConfidence);
        assert!(item.blocks_publication || !doubtful);
        // Se calcula al leer: no se guarda.
        assert!(!self.at(bbox).issues().contains(&Issue::LowOcrConfidence));
        doubtful
    }

    #[track_caller]
    fn assert_nothing_left(&mut self) {
        let before = self.project.revisions().unwrap();
        let report = self.run();
        assert_eq!(report.reused + report.skipped, report.units.len());
        assert_eq!(self.reader.take(), []);
        assert_eq!(self.project.revisions().unwrap(), before);
    }
}

fn set_text(value: &str) -> RegionEdit {
    RegionEdit::SourceText(OptionalFieldEdit::Set(EditorialText::new(value)))
}

fn set_kind(kind: RegionKind) -> RegionEdit {
    RegionEdit::Kind(FieldEdit::Set(kind))
}

const REACTIVATE: RegionEdit = RegionEdit::SourceText(OptionalFieldEdit::Reactivate);

// ---------------------------------------------------------------------------
// Lectura

#[test]
fn each_region_is_read_with_its_geometry_and_language() {
    let points = [[20.0, 40.0], [70.0, 40.0], [45.0, 100.0]];
    let points = points.map(|[x, y]| Point::new(x, y).unwrap());
    let polygon = Polygon::new(points.to_vec()).unwrap();
    let geometry = RegionGeometry::new(boxed(SOUND), Some(polygon.clone())).unwrap();
    for language in READ {
        let mut desk = Desk::new(language);
        let edit = RegionEdit::Geometry(FieldEdit::Set(geometry.clone()));
        desk.edit(SOUND, edit);
        let report = desk.run();
        assert_eq!((report.executed, report.failed), (3, 0));
        let requests = desk.reader.take();
        assert_eq!(requests.len(), 3);
        for (bbox, polygon) in [(SPEECH, None), (SOUND, Some(&polygon)), (LAST, None)] {
            let region = desk.at(bbox);
            let expected = Request {
                page: region.page_id(),
                region: region.id(),
                size: PixelSize::new(WIDTH, HEIGHT).unwrap(),
                bbox: boxed(bbox),
                polygon: polygon.cloned(),
                language,
            };
            assert!(requests.contains(&expected), "{expected:?}");
            let text = region.source_text().tracked().unwrap();
            assert_eq!(text.value().as_str(), "leído");
            assert_eq!(text.provenance(), Provenance::Model);
            assert_eq!(text.confidence(), Confidence::new(0.9).ok());
            assert_eq!(desk.unit(bbox), Some(UnitStatus::Current));
        }
        desk.assert_nothing_left();
    }
}

/// Aunque haya más hilos y sean de otra página: comparten el idioma del capítulo.
#[test]
fn the_regions_are_read_one_at_a_time() {
    let mut desk = Desk::with_pages(SourceLanguage::Japanese, 2);
    desk.config = PipelineConfig::new(ConcurrencyLimits::new(2, 2).unwrap());
    let reader = desk.reader.clone();
    desk.reader.during(move || {
        // Tiempo de sobra para que empezara otra.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(reader.requests.lock().unwrap().len(), 1);
    });
    let report = desk.run();
    assert_eq!((report.executed, report.failed), (6, 0));
}

/// Lo que se leyó antes ya no vale y no puede llegar al guion.
#[test]
fn an_empty_reading_withdraws_the_previous_one() {
    let mut desk = Desk::completed();
    desk.edit(LAST, set_text("del editor"));
    desk.edit(LAST, REACTIVATE);
    for (version, empty) in [("otra", ""), ("otra-2", " \n\u{3000}")] {
        desk.reader.set("leído", Some(0.9));
        desk.run();
        desk.reader.set(empty, Some(0.9));
        assert_eq!(desk.repeat(version).failed, 0);
        for bbox in [SPEECH, SOUND] {
            assert!(desk.at(bbox).source_text().is_unset());
            assert_eq!(desk.unit(bbox), Some(UnitStatus::Current));
            assert!(!desk.is_doubtful(bbox));
        }
        desk.reader.take();
        desk.assert_nothing_left();
    }
}

/// Un valor que liberó el editor sigue visible hasta que otro lo reemplace (§4.4).
#[test]
fn an_empty_reading_keeps_the_text_that_the_editor_released() {
    let mut desk = Desk::completed();
    desk.edit(SOUND, set_text("del editor"));
    desk.edit(SOUND, REACTIVATE);
    desk.reader.set("", None);
    assert_eq!(desk.run().executed, 1);
    let text = desk.at(SOUND).source_text().tracked().cloned().unwrap();
    assert!(text.is_released());
    assert_eq!(text.value().as_str(), "del editor");
    // Ya nadie lo confirma.
    assert!(desk.is_doubtful(SOUND));
    desk.reader.take();
    desk.assert_nothing_left();
}

/// No hay dónde guardar la lectura sin corregir, y perderla incumpliría §6.4.
#[test]
fn a_corrected_reading_is_rejected_instead_of_losing_the_original() {
    let mut desk = Desk::completed();
    let before = desk.at(SPEECH);
    desk.reader.answer.lock().unwrap().raw_text = Some(EditorialText::new("sin corregir"));
    let report = desk.repeat("otra");
    assert_eq!((report.failed, report.executed), (3, 0));
    assert_eq!(desk.at(SPEECH), before);
    assert_eq!(desk.unit(SPEECH), Some(UnitStatus::Failed));
}

// ---------------------------------------------------------------------------
// Decisiones del editor

#[test]
fn a_text_decided_by_the_editor_is_not_read_until_it_is_released() {
    let edits = [
        set_text("del editor"),
        RegionEdit::SourceText(OptionalFieldEdit::Clear),
        RegionEdit::SourceText(OptionalFieldEdit::Confirm),
    ];
    let cases = READ.map(|language| edits.clone().map(|edit| (language, edit)));
    for (language, edit) in cases.into_iter().flatten() {
        let mut desk = Desk::completed_in(language);
        desk.edit(SPEECH, edit.clone());
        let decided = desk.at(SPEECH).source_text().clone();
        assert!(decided.is_human_decision());
        desk.reader.set("otra lectura", Some(0.9));
        for version in ["otra", "otra-2"] {
            // Ni otra versión de la etapa ni otro lector.
            desk.config.set_ocr_reader(language, version);
            let report = desk.repeat(version);
            assert_eq!((report.executed, report.skipped), (2, 1), "{edit:?}");
            assert_eq!(desk.reader.take().len(), 2);
            assert_eq!(desk.at(SPEECH).source_text(), &decided);
            assert_eq!(desk.unit(SPEECH), Some(UnitStatus::Skipped));
        }
        // Mover su caja tampoco la lee.
        let moved = [100.0, 10.0, 80.0, 80.0];
        let geometry = RegionGeometry::from_bbox(boxed(moved));
        desk.edit(SPEECH, RegionEdit::Geometry(FieldEdit::Set(geometry)));
        desk.assert_nothing_left();

        desk.edit(moved, REACTIVATE);
        assert_eq!(desk.run().executed, 1);
        assert_eq!(desk.reader.take().len(), 1);
        assert_eq!(desk.text(moved).as_deref(), Some("otra lectura"));
        assert!(!desk.at(moved).source_text().is_human_decision());
        desk.assert_nothing_left();
    }
}

#[test]
fn a_dismissed_region_is_not_read_until_its_kind_changes() {
    let mut desk = Desk::new(SourceLanguage::Japanese);
    desk.edit(SOUND, set_kind(RegionKind::Ignore));
    let report = desk.run();
    assert_eq!((report.executed, report.skipped), (2, 1));
    assert_eq!(desk.reader.take().len(), 2);
    // Liberar el tipo no retira el descarte: sigue siendo el visible.
    desk.edit(SOUND, RegionEdit::Kind(FieldEdit::Reactivate));
    assert!(!desk.at(SOUND).kind().is_protected());
    desk.assert_nothing_left();
    assert!(desk.at(SOUND).source_text().is_unset());

    // Lo retira otro tipo, del editor o de `classify`.
    let mut decided = desk;
    decided.edit(SOUND, set_kind(RegionKind::NarrationBox));
    assert_eq!(decided.run().executed, 1);
    assert_eq!(decided.reader.take().len(), 1);
    assert_eq!(decided.text(SOUND).as_deref(), Some("leído"));
    decided.assert_nothing_left();

    let mut desk = Desk::new(SourceLanguage::Japanese);
    desk.edit(SOUND, set_kind(RegionKind::Ignore));
    desk.edit(SOUND, RegionEdit::Kind(FieldEdit::Reactivate));
    let id = desk.at(SOUND).id();
    let seen = desk.project.revisions().unwrap().expect_all();
    desk.project
        .commit(seen, &command("test.classify"), |writer| {
            writer.update_region(id, |region| {
                let kind = Proposal::new(RegionKind::SfxFloating, AutomaticProvenance::Model);
                assert!(region.kind_mut().propose(kind).is_applied());
                Ok(())
            })
        })
        .unwrap();
    assert_eq!(desk.run().executed, 3);
    assert_eq!(desk.text(SOUND).as_deref(), Some("leído"));
}

/// Aunque lo decida mientras se lee.
#[test]
fn a_decision_during_the_reading_wins() {
    type Decide = fn(&mut TextRegion);
    let decisions: [Decide; 3] = [
        |region| {
            let text = EditorialText::new("del editor");
            region.source_text_mut().set_by_human(text, None);
        },
        |region| region.source_text_mut().clear_by_human(None),
        |region| region.kind_mut().set_by_human(RegionKind::Ignore, None),
    ];
    for decide in decisions {
        // Con un texto y sin ninguno, que lo retiraría.
        for reading in ["tarde", ""] {
            let mut desk = Desk::new(SourceLanguage::Japanese);
            desk.reader.set(reading, Some(0.9));
            let id = desk.at(SPEECH).id();
            let root = desk.root.clone();
            desk.edit(LAST, set_text("otro"));
            desk.edit(SOUND, set_text("otro"));
            desk.reader.during(move || {
                edit_from_another_opening(&root, |writer| {
                    writer.update_region(id, |region| {
                        decide(region);
                        Ok(())
                    })
                });
            });
            let mut expected = desk.at(SPEECH);
            decide(&mut expected);
            let report = desk.run();
            assert_eq!((report.executed, report.skipped), (0, 3));
            assert_eq!(desk.reader.take().len(), 1);
            assert_eq!(desk.at(SPEECH).source_text(), expected.source_text());
            assert_eq!(desk.at(SPEECH).kind(), expected.kind());
            assert_eq!(desk.run().skipped, 3);
            assert_eq!(desk.reader.take(), []);
        }
    }
}

/// Lo que fijó y liberó mientras se leía ya acepta la lectura, si hay alguna.
#[test]
fn a_text_released_during_the_reading_is_only_replaced_by_another() {
    for (reading, expected) in [("tarde", "tarde"), ("", "del editor")] {
        let mut desk = Desk::new(SourceLanguage::Japanese);
        desk.edit(LAST, set_text("otro"));
        desk.edit(SOUND, set_text("otro"));
        desk.reader.set(reading, Some(0.9));
        let id = desk.at(SPEECH).id();
        let root = desk.root.clone();
        desk.reader.during(move || {
            edit_from_another_opening(&root, |writer| {
                writer.update_region(id, |region| {
                    let mut text = region.source_text_mut();
                    text.set_by_human(EditorialText::new("del editor"), None);
                    let _ = text.reenable_proposals();
                    Ok(())
                })
            });
        });
        let report = desk.run();
        assert_eq!((report.executed, report.skipped), (1, 2));
        assert_eq!(desk.reader.take().len(), 1);
        assert_eq!(desk.text(SPEECH).as_deref(), Some(expected));
        let region = desk.at(SPEECH);
        let text = region.source_text().tracked().unwrap();
        assert_eq!(text.is_released(), reading.is_empty());
    }
}

// ---------------------------------------------------------------------------
// Idiomas y modelos

/// Con los dos registrados, un capítulo solo usa el de su idioma.
#[test]
fn each_language_is_read_only_by_its_reader() {
    let mut desk = Desk::completed();
    let english = Reader::new("in English");
    desk.readers
        .push((SourceLanguage::English, english.clone()));
    desk.assert_nothing_left();
    assert_eq!(english.take(), []);

    desk.set_language(SourceLanguage::English);
    assert_eq!(desk.run().executed, 3);
    assert_eq!(desk.reader.take(), []);
    let requests = english.take();
    assert_eq!(requests.len(), 3);
    for request in requests {
        assert_eq!(request.language, SourceLanguage::English);
    }
    assert_eq!(desk.text(SPEECH).as_deref(), Some("in English"));
}

/// El lector japonés no lee nunca un capítulo en otro idioma, y la espera no es un fallo.
#[test]
fn a_language_without_a_reader_leaves_its_regions_pending() {
    for language in [SourceLanguage::English, SourceLanguage::Korean] {
        let mut desk = Desk::new(language);
        desk.readers = vec![(SourceLanguage::Japanese, desk.reader.clone())];
        desk.edit(LAST, set_text("del editor"));
        let report = desk.run();
        assert_eq!((report.model_unavailable, report.failed), (2, 0));
        // Lo que ya decidió el editor no espera a ningún lector.
        assert_eq!((report.skipped, report.executed), (1, 0));
        assert_eq!(desk.reader.take(), []);
        for bbox in [SPEECH, SOUND] {
            assert_eq!(desk.unit(bbox), None);
            assert!(desk.at(bbox).source_text().is_unset());
        }

        // Cuando lo haya, se usa el suyo.
        let other = Reader::new("en su idioma");
        desk.readers.push((language, other.clone()));
        desk.config.set_ocr_reader(language, "1");
        assert_eq!(desk.run().executed, 2);
        assert_eq!(desk.reader.take(), []);
        assert_eq!(other.take()[0].language, language);
        assert_eq!(desk.text(SPEECH).as_deref(), Some("en su idioma"));
    }
}

#[test]
fn a_missing_model_changes_nothing_and_the_next_run_continues() {
    let mut desk = Desk::completed();
    let before = desk.at(SPEECH);
    *desk.reader.error.lock().unwrap() = Some(|| VisionError::ModelUnavailable);
    desk.reader.set("otra lectura", Some(0.9));
    let report = desk.repeat("otra");
    assert_eq!((report.model_unavailable, report.failed), (3, 0));
    assert_eq!(desk.reader.take().len(), 1, "no se intenta en cada región");
    assert_eq!(desk.at(SPEECH), before);
    assert_eq!(desk.unit(SPEECH), Some(UnitStatus::Stale));

    *desk.reader.error.lock().unwrap() = None;
    assert_eq!(desk.run().executed, 3);
    assert_eq!(desk.text(SPEECH).as_deref(), Some("otra lectura"));
}

/// Sin instalar no se abre nada. Lo que falta de un idioma no se menciona en el otro.
#[test]
fn the_installed_readers_say_why_they_cannot_be_used() {
    let is_supported = cfg!(all(windows, target_arch = "x86_64"));
    for (language, names) in [
        (SourceLanguage::Japanese, &JAPANESE_FILES[..]),
        (SourceLanguage::English, &ENGLISH_FILES[..]),
    ] {
        let mut desk = Desk::new(language);
        let folder = tempfile::tempdir().unwrap();
        let mut orchestrator = Orchestrator::new(desk.config.clone());
        orchestrator.register_models(model_files(folder.path()));
        assert!(!orchestrator.unavailable_stages().contains(&StageKind::Ocr));
        assert!(desk.config.ocr_reader(language).is_some());
        let failure = |language| {
            orchestrator
                .model_failure(StageKind::Ocr, language)
                .unwrap()
        };
        let korean = failure(SourceLanguage::Korean);
        assert_eq!(korean.kind(), ModelFailureKind::UnsupportedLanguage);
        assert!(korean.to_string().contains("coreano"));
        assert!(!korean.to_string().contains("init-models"));
        assert_eq!(desk.config.ocr_reader(SourceLanguage::Korean), None);

        let mut run = || {
            let report = orchestrator
                .run_blocking(&mut desk.project, &RunOptions::default(), None)
                .unwrap();
            assert_eq!((report.model_unavailable, report.failed), (3, 0));
        };
        // Falta cada archivo, uno detrás de otro.
        for name in [&LIBRARY].into_iter().chain(names) {
            if is_supported {
                let failure = failure(language);
                assert_eq!(failure.kind(), ModelFailureKind::NotInstalled);
                let resource = if *name == LIBRARY {
                    "ONNX Runtime"
                } else {
                    name
                };
                assert!(failure.to_string().contains(resource), "{failure}");
            }
            run();
            std::fs::write(folder.path().join(name), "no es el esperado").unwrap();
        }
        // Ya están todos, pero no sirven, y eso no se sabe hasta abrirlos.
        run();
        if is_supported {
            assert_eq!(failure(language).kind(), ModelFailureKind::Damaged);
            for other in READ.into_iter().filter(|other| *other != language) {
                assert_eq!(failure(other).kind(), ModelFailureKind::NotInstalled);
            }
        }
        assert!(desk.at(SPEECH).source_text().is_unset());
    }
}

/// Una lectura no se guarda nunca con la huella de otro lector, ni con la de ninguno.
#[test]
fn a_reader_that_is_not_the_one_of_the_fingerprint_is_rejected() {
    let mut desk = Desk::new(SourceLanguage::Korean);
    desk.edit(LAST, set_text("del editor"));
    let report = desk.run();
    assert_eq!((report.failed, report.skipped), (2, 1));
    assert_eq!(desk.reader.take(), []);
    assert!(desk.at(SPEECH).source_text().is_unset());

    // El instalado, además, tiene que ser el mismo.
    let folder = tempfile::tempdir().unwrap();
    let mut desk = Desk::new(SourceLanguage::Japanese);
    for changed in READ {
        let mut other = desk.config.clone();
        other.set_ocr_reader(changed, "otro");
        for language in READ {
            desk.set_language(language);
            let mut orchestrator = Orchestrator::new(other.clone());
            orchestrator.register_models(model_files(folder.path()));
            let report = orchestrator
                .run_blocking(&mut desk.project, &RunOptions::default(), None)
                .unwrap();
            // Cuál sea el del otro idioma no importa: solo falta instalar el suyo.
            let expected = if language == changed { (3, 0) } else { (0, 3) };
            assert_eq!((report.failed, report.model_unavailable), expected);
        }
    }
}

// ---------------------------------------------------------------------------
// Huella

#[test]
fn only_what_the_reader_uses_changes_the_fingerprint() {
    let mut desk = Desk::completed();
    let original = desk.key(SPEECH);

    // Ni el tipo, ni las máscaras, ni el orden.
    let page = desk.at(SPEECH).page_id();
    let mask = desk.project.assets().publish(page, b"mascara").unwrap();
    let id = desk.at(SPEECH).id();
    let seen = desk.project.revisions().unwrap().expect_all();
    desk.project
        .commit(seen, &command("test.other-fields"), |writer| {
            writer.confirm_asset(&mask)?;
            writer.update_region(id, |region| {
                let text_mask = mask_ref(&mask, AssetRole::TextMask, MaskQuality::Usable);
                region.text_mask_mut().set_by_human(text_mask, None);
                let kind = Proposal::new(RegionKind::SfxFloating, AutomaticProvenance::Llm);
                let _ = region.kind_mut().propose(kind);
                region.set_reading_order(7);
                Ok(())
            })
        })
        .unwrap();
    desk.edit(SPEECH, set_kind(RegionKind::BackgroundText));
    assert_eq!(desk.key(SPEECH), original);
    // Ni el lector de otro idioma.
    for identity in ["1", "2"] {
        desk.config
            .set_ocr_reader(SourceLanguage::English, identity);
        assert_eq!(desk.key(SPEECH), original);
    }
    desk.assert_nothing_left();

    let mut seen = BTreeSet::from([original.to_hex()]);
    let mut changes = |key: Fingerprint| assert!(seen.insert(key.to_hex()));
    // El idioma, y dentro de otro, su lector.
    desk.set_language(SourceLanguage::English);
    changes(desk.key(SPEECH));
    desk.config.set_ocr_reader(SourceLanguage::English, "3");
    changes(desk.key(SPEECH));
    desk.set_language(SourceLanguage::Korean);
    changes(desk.key(SPEECH));
    // Un modelo que sirve para dos idiomas recibe el que lee.
    desk.config.set_ocr_reader(SourceLanguage::Korean, "3");
    changes(desk.key(SPEECH));
    desk.set_language(SourceLanguage::Japanese);
    assert_eq!(desk.key(SPEECH), original);

    let program = desk.config.clone();
    desk.config.set_ocr_reader(SourceLanguage::Japanese, "otro");
    changes(desk.key(SPEECH));
    desk.config = program.clone();
    desk.config
        .set_version(StageVersion::new(StageKind::Ocr, "otra", "", "", ""));
    changes(desk.key(SPEECH));
    desk.config = program;

    let moved = [111.0, 10.0, 80.0, 80.0];
    let geometry = RegionGeometry::from_bbox(boxed(moved));
    desk.edit(SPEECH, RegionEdit::Geometry(FieldEdit::Set(geometry)));
    changes(desk.key(moved));
}

/// Huella de un texto japonés calculada antes de que hubiera lector inglés (S4.1). Si este
/// valor cambia sin cambiar el lector japonés, se repetirían las lecturas de los proyectos
/// existentes.
#[test]
fn the_fingerprint_of_a_japanese_text_does_not_change_with_other_readers() {
    let fx = fixture();
    let scope = UnitScope::Region(fx.region_ids[1]);
    let plan = plan_project(fx.project(), &PipelineConfig::default()).unwrap();
    let key = fingerprint_of(&plan, StageKind::Ocr, scope);
    assert_eq!(
        key.to_hex(),
        "943c7da9a6df85417548c7e59b8a599d1ec55df0e31a68f948f8e5fefd190dcc"
    );
}

#[test]
fn a_new_english_reader_only_repeats_english_texts() {
    for (language, repeated) in [(SourceLanguage::English, 3), (SourceLanguage::Japanese, 0)] {
        let mut desk = Desk::completed_in(language);
        let keys = |desk: &Desk| key_map(&plan_project(&desk.project, &desk.config).unwrap());
        let before = keys(&desk);
        desk.config.set_ocr_reader(SourceLanguage::English, "otro");
        let changed = changed_keys(&before, &keys(&desk));
        assert_eq!(changed.len(), repeated);
        assert!(changed.iter().all(|key| key.stage == StageKind::Ocr));
        desk.reader.set("otra lectura", Some(0.9));
        assert_eq!(desk.run().executed, repeated);
        assert_eq!(desk.reader.take().len(), repeated);
        let expected = if repeated > 0 {
            "otra lectura"
        } else {
            "leído"
        };
        assert_eq!(desk.text(SPEECH).as_deref(), Some(expected));
        desk.assert_nothing_left();
    }
}

#[test]
fn each_reader_is_identified_by_the_library_that_reads() {
    let config = PipelineConfig::default();
    for (language, identity) in [
        (
            SourceLanguage::Japanese,
            Some(musubi_vision::manga_ocr::identity()),
        ),
        (
            SourceLanguage::English,
            Some(musubi_vision::paddle_ocr::identity()),
        ),
        (SourceLanguage::Korean, None),
    ] {
        assert_eq!(config.ocr_reader(language), identity.as_deref());
    }
}

// ---------------------------------------------------------------------------
// Lectura dudosa

#[test]
fn only_an_unconfirmed_sound_effect_has_a_doubtful_reading() {
    for (confidence, doubtful) in [
        (None, true),
        (Some(0.0), true),
        (Some(0.84), true),
        (Some(0.85), false),
        (Some(1.0), false),
    ] {
        let mut desk = Desk::new(SourceLanguage::Japanese);
        assert!(!desk.is_doubtful(SOUND), "sin leer no hay duda");
        desk.reader.set("ドン", confidence);
        desk.run();
        assert_eq!(desk.is_doubtful(SOUND), doubtful, "{confidence:?}");
        assert!(!desk.is_doubtful(SPEECH), "{confidence:?}");
        // El tipo efectivo cuenta, sin volver a leer.
        desk.edit(SPEECH, set_kind(RegionKind::SfxFloating));
        assert_eq!(desk.is_doubtful(SPEECH), doubtful, "{confidence:?}");
        desk.edit(SOUND, set_kind(RegionKind::BackgroundText));
        assert!(!desk.is_doubtful(SOUND), "{confidence:?}");
        desk.edit(SOUND, set_kind(RegionKind::Ignore));
        assert_eq!(desk.item(SOUND), None);
    }
}

#[test]
fn the_editor_resolves_a_doubtful_reading() {
    for edit in [
        RegionEdit::SourceText(OptionalFieldEdit::Confirm),
        set_text("corregido"),
    ] {
        let mut desk = Desk::new(SourceLanguage::Japanese);
        desk.reader.set("ドン", Some(0.2));
        desk.run();
        assert!(desk.is_doubtful(SOUND));
        desk.edit(SOUND, edit.clone());
        assert!(!desk.is_doubtful(SOUND), "{edit:?}");
        // Al reabrirlo se vuelve a leer, y la duda vuelve con la lectura.
        desk.edit(SOUND, REACTIVATE);
        desk.run();
        assert!(desk.is_doubtful(SOUND), "{edit:?}");
        assert_eq!(desk.text(SOUND).as_deref(), Some("ドン"));
    }
}

/// Despejar el texto no confirma la lectura, por buena que fuera (§4.4). Lo que cambia al
/// aprobarla está en `summary.rs`.
#[test]
fn a_cleared_sound_effect_is_still_unconfirmed() {
    let clear_text = || RegionEdit::SourceText(OptionalFieldEdit::Clear);
    for confidence in [Some(0.2), Some(0.9)] {
        let mut desk = Desk::new(SourceLanguage::Japanese);
        desk.reader.set("ドン", confidence);
        desk.run();
        for bbox in [SOUND, SPEECH] {
            desk.edit(bbox, clear_text());
        }
        assert!(desk.is_doubtful(SOUND));
        assert!(!desk.is_doubtful(SPEECH));

        desk.edit(SOUND, set_text("ドン"));
        assert!(!desk.is_doubtful(SOUND));
    }
}

/// `translate` la guarda con el aviso `ocr_dudoso`, también en un globo (A.2).
#[test]
fn a_doubt_saved_by_the_translation_is_kept() {
    let mut desk = Desk::completed();
    let doubt = Issue::LowOcrConfidence;
    for bbox in [SPEECH, SOUND] {
        let id = desk.at(bbox).id();
        let seen = desk.project.revisions().unwrap().expect_all();
        desk.project
            .commit(seen, &command("test.flag"), |writer| {
                writer.update_region(id, |region| {
                    region.issues_mut().insert(doubt);
                    Ok(())
                })
            })
            .unwrap();
        assert!(desk.item(bbox).unwrap().issues.contains(&doubt));
    }
    // Repetir la lectura no la retira.
    desk.repeat("otra");
    assert!(desk.item(SPEECH).unwrap().issues.contains(&doubt));
}

// ---------------------------------------------------------------------------
// Cancelación y fallos

#[test]
fn a_cancelled_reading_is_discarded_and_resumed() {
    let mut desk = Desk::new(SourceLanguage::Japanese);
    desk.edit(LAST, set_text("del editor"));
    let options = RunOptions::default();
    let cancel = options.cancellation();
    desk.reader.during(move || cancel.cancel());
    let report = desk.run_with(&options);
    assert!(report.cancelled);
    assert_eq!((report.executed, report.failed), (0, 0));
    assert_eq!(desk.reader.take().len(), 1);
    for bbox in [SPEECH, SOUND] {
        assert_eq!((desk.unit(bbox), desk.text(bbox)), (None, None));
    }

    assert_eq!(desk.run().executed, 2);
    assert_eq!(desk.reader.take().len(), 2);
    desk.assert_nothing_left();
}

/// Un corte entre dos regiones conserva la que ya se confirmó.
#[test]
fn a_run_cut_between_two_regions_does_not_read_the_first_again() {
    let mut desk = Desk::new(SourceLanguage::Japanese);
    let options = RunOptions::default();
    let cancel = options.cancellation();
    let sink = CallbackProgress(move |event: ProgressEvent| {
        if event.state == UnitProgress::Confirmed {
            cancel.cancel();
        }
    });
    let report = desk
        .orchestrator()
        .run_blocking(&mut desk.project, &options, Some(&sink))
        .unwrap();
    assert!(report.cancelled);
    assert_eq!(report.executed, 1);
    let first = desk.reader.take();
    assert_eq!(first.len(), 1);

    let (project, _) = Project::open(&desk.root).unwrap();
    desk.project = project;
    let report = desk.run();
    assert_eq!((report.executed, report.reused), (2, 1));
    let rest = desk.reader.take();
    assert_eq!(rest.len(), 2);
    assert!(rest.iter().all(|request| request.region != first[0].region));
}

#[test]
fn a_failed_reading_keeps_the_previous_text() {
    let mut desk = Desk::completed();
    let before = desk.at(SPEECH);
    *desk.reader.error.lock().unwrap() = Some(|| VisionError::Inference(AdapterFailure::Runtime));
    let report = desk.repeat("otra");
    assert_eq!((report.failed, report.executed), (3, 0));
    assert_eq!(desk.at(SPEECH), before);
    assert_eq!(desk.unit(SPEECH), Some(UnitStatus::Failed));
}

#[test]
fn the_model_files_do_not_show_their_paths() {
    let files = model_files(Path::new("C:/privada"));
    let shown = format!("{files:?} {:?} {:?}", files.ocr, files.ocr.english);
    assert!(
        shown.contains("ModelFiles") && !shown.contains("privada"),
        "{shown}"
    );
}
