//! Etapas `panels_order` y `classify` y clasificación efectiva, con adaptadores falsos
//! sobre proyectos importados de verdad (§4.4, §5, §5.1, §6.4).

mod support;

use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, ClassifyInput, DetectInput, DetectOutput, DetectedText,
    Detection, DetectionClass, Detector, InvalidVisionInput, KindProposal, MaskProposal,
    PanelCandidate, PanelDetector, PanelInput, RegionClassifier, TextMaskInput, VisionError,
};
use musubi_domain::{Issue, MaskBitmap, PixelPoint, PixelRect};
use musubi_pipeline::{
    BubbleSegStage, ClassifyStage, ConflictResolution, DetectStage, DetectionSettings,
    DetectionsError, EditorialCommand, EffectiveClassificationStage, FieldEdit, OptionalFieldEdit,
    PageDetections, PageEdit, PanelsOrderStage, ProjectSummary, QueueTarget, RegionEdit,
    ReviewTarget,
};
use musubi_store::CheckDepth;
use support::*;

const WIDTH: u32 = 200;
const HEIGHT: u32 = 300;

/// Dos viñetas arriba y una abajo. Se leen A, B y C.
const PANEL_A: [f32; 4] = [105.0, 0.0, 95.0, 140.0];
const PANEL_B: [f32; 4] = [0.0, 0.0, 95.0, 140.0];
const PANEL_C: [f32; 4] = [0.0, 150.0, 200.0, 100.0];

const BUBBLE: [f32; 4] = [110.0, 10.0, 80.0, 80.0];
const SPEECH: [f32; 4] = [130.0, 30.0, 40.0, 25.0];
const SOUND: [f32; 4] = [20.0, 40.0, 50.0, 60.0];
/// Lejos de cualquier viñeta.
const LOOSE: [f32; 4] = [80.0, 285.0, 20.0, 10.0];
const BOXES: [[f32; 4]; 3] = [SPEECH, SOUND, LOOSE];

const STAGES: [StageKind; 5] = [
    StageKind::Detect,
    StageKind::BubbleSeg,
    StageKind::PanelsOrder,
    StageKind::Classify,
    StageKind::EffectiveClassification,
];

type Hook = Box<dyn FnOnce() + Send + Sync>;

/// Lo que recibió el clasificador para una región.
#[derive(Clone, Debug, PartialEq)]
struct Request {
    region: RegionId,
    bbox: Rect,
    detected: Option<(DetectionClass, bool)>,
    container: Option<Rect>,
    has_text_mask: bool,
    bubble: Option<MaskQuality>,
}

struct Vision {
    boxes: Mutex<Vec<Detection>>,
    panels: Mutex<Vec<[f32; 4]>>,
    bubble_quality: Mutex<MaskQuality>,
    /// Tipo y duda de la región con esa caja. Para las demás, según la clase.
    answers: Mutex<Vec<([f32; 4], RegionKind, bool)>>,
    detection_fails: AtomicBool,
    /// Trabajo desde la última vez, en orden.
    work: Mutex<Vec<StageKind>>,
    requests: Mutex<Vec<Request>>,
    panel_boxes: Mutex<Vec<Rect>>,
    /// Ocurre durante la siguiente llamada de esa etapa.
    during: Mutex<Option<(StageKind, Hook)>>,
}

impl Vision {
    fn new() -> Self {
        Self {
            boxes: Mutex::new(page_boxes(0.9, false)),
            panels: Mutex::new(vec![PANEL_C, PANEL_B, PANEL_A]),
            bubble_quality: Mutex::new(MaskQuality::Usable),
            answers: Mutex::default(),
            detection_fails: AtomicBool::new(false),
            work: Mutex::default(),
            requests: Mutex::default(),
            panel_boxes: Mutex::default(),
            during: Mutex::default(),
        }
    }

    fn called(&self, stage: StageKind) {
        self.work.lock().unwrap().push(stage);
        let hook = self
            .during
            .lock()
            .unwrap()
            .take_if(|(during, _)| *during == stage);
        if let Some((_, hook)) = hook {
            hook();
        }
    }

    /// Llamadas a los adaptadores por etapa desde la última vez.
    fn take(&self) -> BTreeMap<StageKind, usize> {
        let mut calls = BTreeMap::new();
        for stage in std::mem::take(&mut *self.work.lock().unwrap()) {
            *calls.entry(stage).or_default() += 1;
        }
        self.requests.lock().unwrap().clear();
        calls
    }

    #[track_caller]
    fn request(&self, region: RegionId) -> Request {
        let requests = self.requests.lock().unwrap();
        let found = requests.iter().rfind(|request| request.region == region);
        found.expect("se clasificó").clone()
    }
}

fn boxed([x, y, width, height]: [f32; 4]) -> Rect {
    rect(x, y, width, height)
}

fn mask(bbox: Rect, page: PixelSize, quality: MaskQuality) -> MaskProposal {
    let origin = PixelPoint {
        x: bbox.x() as u32,
        y: bbox.y() as u32,
    };
    let size = PixelSize::new(bbox.width() as u32, bbox.height() as u32).unwrap();
    let extent = MaskExtent::Crop(PixelRect::new(origin, size).unwrap());
    let bits = (0..size.pixel_count()).map(|bit| bit % 7 != 3).collect();
    MaskProposal {
        mask: MaskBitmap::new(extent, page, bits).unwrap(),
        quality,
        confidence: None,
    }
}

impl Detector for Vision {
    fn detect(&self, _: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        self.called(StageKind::Detect);
        if self.detection_fails.load(Ordering::SeqCst) {
            return Err(VisionError::Inference(AdapterFailure::Runtime));
        }
        let detections = self.boxes.lock().unwrap().clone();
        Ok(DetectOutput { detections })
    }

    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        Ok(Some(mask(
            input.bbox,
            input.image.size(),
            MaskQuality::Usable,
        )))
    }
}

impl BubbleSegmenter for Vision {
    fn segment(&self, input: &BubbleSegmentInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        self.called(StageKind::BubbleSeg);
        let area = input.container.unwrap_or(input.region_bbox);
        let quality = *self.bubble_quality.lock().unwrap();
        Ok(Some(mask(area, input.image.size(), quality)))
    }
}

impl PanelDetector for Vision {
    fn panels(&self, input: &PanelInput<'_>) -> Result<Vec<PanelCandidate>, VisionError> {
        self.called(StageKind::PanelsOrder);
        *self.panel_boxes.lock().unwrap() = input.text_boxes.to_vec();
        let panels = self.panels.lock().unwrap();
        Ok(panels
            .iter()
            .map(|bbox| PanelCandidate {
                geometry: RegionGeometry::from_bbox(boxed(*bbox)),
                confidence: Some(Confidence::new(0.8).unwrap()),
            })
            .collect())
    }
}

impl RegionClassifier for Vision {
    fn classify(&self, input: &ClassifyInput<'_>) -> Result<KindProposal, VisionError> {
        self.called(StageKind::Classify);
        let detected = input.detected;
        self.requests.lock().unwrap().push(Request {
            region: input.region_id,
            bbox: input.region_bbox,
            detected: detected.map(|text| (text.class, text.is_class_doubtful)),
            container: input.container,
            has_text_mask: input.text_mask.is_some(),
            bubble: input.bubble_mask.map(|bubble| bubble.quality),
        });
        let answers = self.answers.lock().unwrap();
        let answer = answers
            .iter()
            .find(|(bbox, ..)| boxed(*bbox) == input.region_bbox);
        let (kind, doubt) = match (answer, detected) {
            (Some((_, kind, doubt)), _) => (*kind, *doubt),
            (
                None,
                Some(DetectedText {
                    class: DetectionClass::TextBubble,
                    is_class_doubtful,
                }),
            ) => (RegionKind::DialogueBubble, is_class_doubtful),
            (None, Some(free)) => (RegionKind::SfxFloating, free.is_class_doubtful),
            (None, None) => (RegionKind::NarrationBox, true),
        };
        Ok(KindProposal {
            kind,
            confidence: Confidence::new(0.6).unwrap(),
            has_cleaning_doubt: doubt,
        })
    }
}

/// Un globo con texto, una onomatopeya y otra suelta.
fn page_boxes(confidence: f32, speech_doubtful: bool) -> Vec<Detection> {
    [
        (DetectionClass::TextFree, SOUND, false),
        (DetectionClass::Bubble, BUBBLE, false),
        (DetectionClass::TextBubble, SPEECH, speech_doubtful),
        (DetectionClass::TextFree, LOOSE, false),
    ]
    .into_iter()
    .map(|(class, bbox, is_class_doubtful)| Detection {
        bbox: boxed(bbox),
        class,
        confidence: Confidence::new(confidence).unwrap(),
        is_class_doubtful,
    })
    .collect()
}

/// Proyecto con una página.
struct Desk {
    vision: Arc<Vision>,
    config: PipelineConfig,
    project: Project,
    root: PathBuf,
    page: PageId,
    /// Al final: el proyecto debe cerrarse antes de borrar la carpeta.
    _directory: tempfile::TempDir,
}

impl Desk {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("entrada");
        std::fs::create_dir(&input).unwrap();
        std::fs::write(input.join("1.png"), png(WIDTH, HEIGHT, 90)).unwrap();
        let root = directory.path().join("cap01.musubi");
        let request = ImportRequest {
            project: root.clone(),
            input,
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        let project = import_project(&request, &CancellationToken::new())
            .unwrap()
            .project;
        Self {
            vision: Arc::new(Vision::new()),
            config: PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()),
            page: project.load().unwrap().0.pages[0].page.id(),
            project,
            root,
            _directory: directory,
        }
    }

    /// Con todo calculado.
    fn completed() -> Self {
        Self::completed_with(|_| {})
    }

    fn completed_with(change: impl FnOnce(&Vision)) -> Self {
        let mut desk = Self::new();
        change(&desk.vision);
        let report = desk.run();
        // Página: detección y orden. Región: dos máscaras, tipo y tipo efectivo.
        assert_eq!((report.executed, report.failed), (2 + 3 * 4, 0));
        desk.vision.take();
        desk
    }

    fn orchestrator(&self) -> Orchestrator {
        let mut orchestrator = Orchestrator::new(self.config.clone());
        orchestrator
            .register(DetectStage::new(self.vision.clone()))
            .register(BubbleSegStage::new(self.vision.clone()))
            .register(PanelsOrderStage::new(self.vision.clone()))
            .register(ClassifyStage::new(self.vision.clone()))
            .register(EffectiveClassificationStage);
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

    fn repeat(&mut self, stages: &[StageKind], version: &str) -> RunReport {
        for stage in stages {
            self.config
                .set_version(StageVersion::new(*stage, version, "", "", ""));
        }
        self.run()
    }

    fn content(&self) -> PageContent {
        self.project.page(self.page).unwrap().0
    }

    /// Región que ocupa una caja.
    #[track_caller]
    fn at(&self, bbox: [f32; 4]) -> TextRegion {
        let regions = self.content().regions;
        let mut found = regions
            .into_iter()
            .filter(|region| region.geometry().value().bbox() == boxed(bbox));
        found.next().expect("hay una región en la caja")
    }

    #[track_caller]
    fn panel_at(&self, bbox: [f32; 4]) -> Panel {
        let panels = self.content().panels;
        let mut found = panels
            .into_iter()
            .filter(|panel| panel.geometry().value().bbox() == boxed(bbox));
        found.next().expect("hay una viñeta en la caja")
    }

    /// Cajas de las viñetas en orden de lectura.
    fn panel_order(&self) -> Vec<Rect> {
        let mut panels = self.content().panels;
        panels.sort_by_key(Panel::reading_order);
        let boxes = panels.iter().map(|panel| panel.geometry().value().bbox());
        boxes.collect()
    }

    fn region_order(&self) -> Vec<RegionId> {
        let mut regions = self.content().regions;
        regions.sort_by_key(TextRegion::reading_order);
        regions.iter().map(TextRegion::id).collect()
    }

    fn ids<const N: usize>(&self, boxes: [[f32; 4]; N]) -> [RegionId; N] {
        boxes.map(|bbox| self.at(bbox).id())
    }

    fn command(&mut self, command: &EditorialCommand) {
        let seen = self.project.revisions().unwrap();
        self.orchestrator()
            .edit(&mut self.project, command, &seen)
            .unwrap();
    }

    fn edit(&mut self, region: RegionId, edit: RegionEdit) {
        self.command(&EditorialCommand::EditRegion { region, edit });
    }

    fn edit_page(&mut self, edit: PageEdit) {
        let page = self.page;
        self.command(&EditorialCommand::EditPage { page, edit });
    }

    fn undo(&mut self) {
        let target = self.project.next_edits().unwrap().0.undo.unwrap().revision;
        let seen = self.project.revisions().unwrap();
        self.orchestrator()
            .undo(&mut self.project, target, &seen)
            .unwrap();
    }

    fn redo(&mut self) {
        let target = self.project.next_edits().unwrap().0.redo.unwrap().revision;
        let seen = self.project.revisions().unwrap();
        self.orchestrator()
            .redo(&mut self.project, target, &seen)
            .unwrap();
    }

    fn unit(&self, stage: StageKind, scope: UnitScope) -> Option<StoredUnit> {
        self.project
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| unit.state.stage == stage && unit.state.scope == scope)
    }

    fn result(&self, stage: StageKind, region: RegionId) -> UnitResult {
        self.unit(stage, UnitScope::Region(region)).unwrap().result
    }

    fn summary(&self) -> ProjectSummary {
        self.orchestrator()
            .summary(&self.project, CheckDepth::Full)
            .unwrap()
    }

    /// La región tiene un tipo dudoso, y cuántas de la página se pueden limpiar.
    /// Comprueba que calcularlo no escribe nada y que la duda impide publicar.
    #[track_caller]
    fn doubt(&self, region: RegionId) -> (bool, usize) {
        let before = self.project.revisions().unwrap();
        let summary = self.summary();
        assert_eq!(self.project.revisions().unwrap(), before);
        assert_eq!(
            summary.chapter.cleanable,
            summary.pages[0].overview.cleanable
        );
        let target = QueueTarget::Review(ReviewTarget::Region(region));
        let item = summary.queue.iter().find(|item| item.target == target);
        let is_doubtful = item.is_some_and(|item| item.issues.contains(&Issue::LowKindConfidence));
        assert!(!is_doubtful || item.unwrap().blocks_publication);
        (is_doubtful, summary.chapter.cleanable)
    }

    #[track_caller]
    fn assert_nothing_left(&mut self) {
        let before = self.project.revisions().unwrap();
        let report = self.run();
        assert_eq!(report.reused + report.skipped, report.units.len());
        assert_eq!(self.vision.take(), BTreeMap::new());
        assert_eq!(self.project.revisions().unwrap(), before);
    }
}

fn set_kind(kind: RegionKind) -> RegionEdit {
    RegionEdit::Kind(FieldEdit::Set(kind))
}

// ---------------------------------------------------------------------------
// Viñetas y orden

#[test]
fn panels_are_numbered_and_each_region_goes_to_its_own() {
    let mut desk = Desk::completed();
    assert_eq!(desk.panel_order(), [PANEL_A, PANEL_B, PANEL_C].map(boxed));
    let content = desk.content();
    for panel in &content.panels {
        let geometry = panel.geometry();
        assert_eq!(geometry.provenance(), musubi_domain::Provenance::Heuristic);
        assert_eq!(geometry.confidence(), Confidence::new(0.8).ok());
    }
    for (bbox, panel) in [(SPEECH, PANEL_A), (SOUND, PANEL_B)] {
        let expected = desk.panel_at(panel).id();
        assert_eq!(desk.at(bbox).panel_id().value(), Some(&expected));
    }
    // Sin una viñeta clara se queda sin ninguna, pero también se ordena.
    assert!(desk.at(LOOSE).panel_id().is_unset());
    assert_eq!(desk.region_order(), desk.ids(BOXES));
    // El segmentador recibe las cajas de todas las regiones.
    let sorted = |mut boxes: Vec<Rect>| {
        boxes.sort_by(|a, b| a.y().total_cmp(&b.y()));
        boxes
    };
    let received = sorted(desk.vision.panel_boxes.lock().unwrap().clone());
    assert_eq!(received, [SPEECH, SOUND, LOOSE].map(boxed));
    desk.assert_nothing_left();
}

#[test]
fn finding_the_same_again_changes_nothing() {
    let mut desk = Desk::completed();
    let before = desk.project.page(desk.page).unwrap();
    let report = desk.repeat(&[StageKind::Detect, StageKind::PanelsOrder], "otra");
    assert_eq!((report.executed, report.failed), (2, 0));
    let calls = [(StageKind::Detect, 1), (StageKind::PanelsOrder, 1)];
    assert_eq!(desk.vision.take(), BTreeMap::from(calls));
    let after = desk.project.page(desk.page).unwrap();
    assert_eq!(after.0, before.0);
    assert_eq!(after.1.page(desk.page), before.1.page(desk.page));

    // Lo mismo con los tipos.
    let report = desk.repeat(&[StageKind::Classify], "otra");
    assert_eq!(report.executed, 3);
    assert_eq!(desk.content(), before.0);
    desk.vision.take();
    desk.assert_nothing_left();
}

/// Dos viñetas que se pisan: un texto que está entero en una y en parte en la otra es
/// de la primera, y uno repartido entre ambas, de ninguna.
#[test]
fn overlapping_panels_are_told_apart() {
    let left = [0.0, 0.0, 120.0, 140.0];
    let right = [85.0, 0.0, 115.0, 140.0];
    for (text, is_left) in [
        ([60.0, 110.0, 50.0, 20.0], true),
        ([20.0, 110.0, 170.0, 20.0], false),
    ] {
        let mut desk = Desk::completed_with(|vision| {
            *vision.panels.lock().unwrap() = vec![left, right];
            vision.boxes.lock().unwrap()[3].bbox = boxed(text);
        });
        assert_eq!(desk.panel_order(), [right, left].map(boxed));
        let panel = |desk: &Desk, bbox| desk.at(bbox).panel_id().value().copied();
        let [left, right] = [left, right].map(|bbox| desk.panel_at(bbox).id());
        assert_eq!(panel(&desk, SPEECH), Some(right));
        assert_eq!(panel(&desk, SOUND), Some(left));
        let automatic = is_left.then_some(left);
        assert_eq!(panel(&desk, text), automatic);
        desk.repeat(&STAGES, "otra");
        assert_eq!(panel(&desk, text), automatic);

        // El editor decide, y ninguna repetición lo cambia.
        let id = desk.at(text).id();
        for (edit, expected) in [
            (OptionalFieldEdit::Set(left), Some(left)),
            (OptionalFieldEdit::Set(right), Some(right)),
            (OptionalFieldEdit::Clear, None),
        ] {
            desk.edit(id, RegionEdit::Panel(edit));
            assert_eq!(panel(&desk, text), expected);
            let version = format!("{expected:?}");
            assert_eq!(desk.repeat(&STAGES, &version).failed, 0);
            assert_eq!(panel(&desk, text), expected);
            assert!(desk.at(text).panel_id().is_human_decision());
        }
        desk.edit(id, RegionEdit::Panel(OptionalFieldEdit::Reactivate));
        desk.run();
        assert_eq!(panel(&desk, text), automatic);
    }
}

/// Un texto al pie de la viñeta derecha se lee antes que uno arriba en la izquierda.
/// Repetir la detección no lo cambia mientras no se ordena otra vez.
#[test]
fn detecting_again_keeps_the_order_given_by_the_panels() {
    let (foot, top) = ([130.0, 110.0, 40.0, 25.0], [20.0, 10.0, 50.0, 30.0]);
    let mut desk = Desk::completed_with(|vision| {
        let mut boxes = page_boxes(0.9, false);
        boxes[0].bbox = boxed(top);
        boxes[2].bbox = boxed(foot);
        *vision.boxes.lock().unwrap() = boxes;
    });
    let order = desk.ids([foot, top, LOOSE]);
    assert_eq!(desk.region_order(), order);
    let before = desk.content();
    for (version, confidence) in [("otra", 0.9), ("otra-2", 0.8)] {
        let mut boxes = desk.vision.boxes.lock().unwrap();
        for found in boxes.iter_mut() {
            found.confidence = Confidence::new(confidence).unwrap();
        }
        drop(boxes);
        desk.config
            .set_version(StageVersion::new(StageKind::Detect, version, "", "", ""));
        let options = RunOptions::default().between(None, Some(StageKind::Detect));
        assert_eq!(desk.run_with(&options).executed, 1);
        assert_eq!(desk.region_order(), order);
        assert_eq!(desk.content().panels, before.panels);
        for (now, before) in desk.content().regions.iter().zip(&before.regions) {
            assert_eq!(now.panel_id(), before.panel_id());
        }
    }
}

#[test]
fn a_manual_order_survives_repeating_every_stage() {
    let mut desk = Desk::completed();
    let [speech, sound, loose] = desk.ids(BOXES);
    let [a, b, c] = [PANEL_A, PANEL_B, PANEL_C].map(|bbox| desk.panel_at(bbox).id());
    desk.edit_page(PageEdit::PanelSequence(vec![c, a]));
    desk.edit_page(PageEdit::RegionSequence(vec![loose, sound, speech]));
    let panels = desk.panel_order();
    assert_eq!(panels, [PANEL_C, PANEL_A, PANEL_B].map(boxed));
    assert_eq!(desk.region_order(), [loose, sound, speech]);

    for version in ["otra", "otra-2"] {
        let report = desk.repeat(&STAGES, version);
        assert_eq!((report.failed, report.blocked), (0, 0));
        assert_eq!(desk.panel_order(), panels);
        assert_eq!(desk.region_order(), [loose, sound, speech]);
    }
    // Una región nueva entra sin mover las que ordenó el editor.
    let extra = [20.0, 170.0, 30.0, 30.0];
    let mut boxes = page_boxes(0.9, false);
    boxes[3].bbox = boxed(extra);
    boxes.push(page_boxes(0.9, false)[3]);
    *desk.vision.boxes.lock().unwrap() = boxes;
    desk.repeat(&STAGES, "otra-3");
    let new = desk.at(extra).id();
    assert_eq!(desk.region_order(), [new, loose, sound, speech]);
    assert_eq!(desk.at(extra).panel_id().value(), Some(&c));
    assert_ne!(desk.at(SOUND).panel_id().value(), Some(&a));
    assert_eq!(desk.at(SOUND).panel_id().value(), Some(&b));
}

/// Mover una región a otra viñeta cambia su lectura en el mismo comando, sin
/// ejecutar ninguna etapa, y deshacer la devuelve.
#[test]
fn putting_a_region_in_another_panel_moves_it_at_once() {
    let mut desk = Desk::completed();
    let [speech, sound, loose] = desk.ids(BOXES);
    let last = desk.panel_at(PANEL_C).id();
    let before = desk.content();
    desk.edit(speech, RegionEdit::Panel(OptionalFieldEdit::Set(last)));
    assert_eq!(desk.region_order(), [sound, speech, loose]);
    let moved = desk.content();
    desk.undo();
    assert_eq!(desk.content(), before);
    desk.redo();
    assert_eq!(desk.content(), moved);
    desk.run();
    assert_eq!(desk.content(), moved);

    // Al liberarla vuelve a la suya cuando se ordena otra vez.
    desk.vision.take();
    desk.edit(speech, RegionEdit::Panel(OptionalFieldEdit::Reactivate));
    desk.run();
    assert_eq!(
        desk.vision.take(),
        BTreeMap::from([(StageKind::PanelsOrder, 1)])
    );
    assert_eq!(desk.region_order(), [speech, sound, loose]);
}

#[test]
fn a_dismissed_panel_does_not_come_back_until_it_is_restored() {
    let mut desk = Desk::completed();
    let sound = desk.at(SOUND).id();
    let dismissed = desk.panel_at(PANEL_B).id();
    let has_it = |desk: &Desk| {
        let panels = desk.content().panels;
        panels.iter().any(|panel| panel.id() == dismissed)
    };
    desk.command(&EditorialCommand::ArchivePanel(dismissed));
    for version in ["otra", "otra-2"] {
        desk.repeat(&STAGES, version);
        assert_eq!(desk.panel_order(), [PANEL_A, PANEL_C].map(boxed));
        assert!(!has_it(&desk));
        assert_ne!(desk.at(SOUND).panel_id().value(), Some(&dismissed));
    }
    desk.vision.take();

    // Al restaurarla se vuelve a asociar la región que contiene.
    desk.command(&EditorialCommand::RestorePanel(dismissed));
    assert!(has_it(&desk));
    desk.run();
    assert_eq!(
        desk.vision.take(),
        BTreeMap::from([(StageKind::PanelsOrder, 1)])
    );
    assert_eq!(desk.at(SOUND).panel_id().value(), Some(&dismissed));
    assert_eq!(desk.at(SOUND).id(), sound);
    desk.assert_nothing_left();
}

/// Si entre archivar una viñeta y deshacerlo se ordenó la página, hay que hacerlo
/// otra vez: puede haber regiones que no la tuvieron en cuenta.
#[test]
fn undoing_an_archived_panel_orders_again_only_if_it_was_ordered_without_it() {
    let mut desk = Desk::completed();
    let panel = desk.panel_at(PANEL_B).id();
    let before = desk.content();
    desk.command(&EditorialCommand::ArchivePanel(panel));
    desk.undo();
    assert_eq!(desk.content(), before);
    desk.assert_nothing_left();

    desk.command(&EditorialCommand::ArchivePanel(panel));
    desk.run();
    desk.vision.take();
    desk.undo();
    desk.run();
    assert_eq!(
        desk.vision.take(),
        BTreeMap::from([(StageKind::PanelsOrder, 1)])
    );
    assert_eq!(desk.at(SOUND).panel_id().value(), Some(&panel));
    desk.assert_nothing_left();
}

/// Un texto repartido entre dos viñetas no es de ninguna. Si se archiva una, pasa a la
/// otra aunque no perdiera la suya.
#[test]
fn archiving_a_panel_gives_its_shared_text_to_the_other() {
    let [left, right] = [[0.0, 0.0, 98.0, 140.0], [102.0, 0.0, 98.0, 140.0]];
    let text = [84.0, 110.0, 40.0, 20.0];
    let mut desk = Desk::completed_with(|vision| {
        *vision.panels.lock().unwrap() = vec![left, right];
        vision.boxes.lock().unwrap()[3].bbox = boxed(text);
    });
    let panel = |desk: &Desk| desk.at(text).panel_id().value().copied();
    let [left, right] = [left, right].map(|bbox| desk.panel_at(bbox).id());
    let only_order = BTreeMap::from([(StageKind::PanelsOrder, 1)]);
    assert_eq!(panel(&desk), None);
    desk.command(&EditorialCommand::ArchivePanel(right));
    desk.undo();
    desk.assert_nothing_left();
    // Rehacer sin haber ejecutado nada también deja el orden pendiente.
    desk.redo();
    for _ in 0..2 {
        desk.run();
        assert_eq!(desk.vision.take(), only_order);
        assert_eq!(panel(&desk), Some(left));
        desk.undo();
        desk.run();
        assert_eq!(desk.vision.take(), only_order);
        assert_eq!(panel(&desk), None);
        desk.redo();
    }
}

#[test]
fn a_panel_of_the_editor_that_is_split_is_a_conflict() {
    let mut desk = Desk::completed();
    let panel = desk.panel_at(PANEL_C).id();
    desk.command(&EditorialCommand::EditPanel {
        panel,
        geometry: FieldEdit::Confirm,
    });
    let before = desk.content().panels;
    let halves = [[0.0, 150.0, 100.0, 100.0], [100.0, 150.0, 100.0, 100.0]];
    *desk.vision.panels.lock().unwrap() = vec![PANEL_A, PANEL_B, halves[0], halves[1]];
    for version in ["otra", "otra-2"] {
        assert_eq!(desk.repeat(&[StageKind::PanelsOrder], version).failed, 0);
        assert_eq!(desk.content().panels, before);
        let conflicts = desk.project.conflicts(desk.page).unwrap().0.panels;
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].existing, [panel]);
    }
    let summary = desk.summary();
    let target = QueueTarget::Conflict(ElementRef::Panel(panel));
    assert!(summary.queue.iter().any(|item| item.target == target));

    // Al aceptar las dos mitades, cada texto pasa a la suya.
    let text = [120.0, 170.0, 40.0, 25.0];
    desk.command(&EditorialCommand::CreateRegion {
        page: desk.page,
        geometry: RegionGeometry::from_bbox(boxed(text)),
        kind: RegionKind::NarrationBox,
    });
    desk.run();
    assert_eq!(desk.at(text).panel_id().value(), Some(&panel));
    desk.command(&EditorialCommand::ResolvePanelConflict {
        panel,
        resolution: ConflictResolution::AcceptDetections,
    });
    assert_eq!(desk.project.conflicts(desk.page).unwrap().0.panels, []);
    desk.run();
    let expected = [PANEL_A, PANEL_B, halves[1], halves[0]].map(boxed);
    assert_eq!(desk.panel_order(), expected);
    let half = desk.panel_at(halves[1]).id();
    assert_eq!(desk.at(text).panel_id().value(), Some(&half));
    desk.vision.take();
    desk.assert_nothing_left();
}

/// Lo que mueve el editor cambia las entradas de su página (§5.1).
#[test]
fn moving_a_panel_or_a_region_repeats_only_what_reads_it() {
    let mut desk = Desk::completed();
    let panel = desk.panel_at(PANEL_B).id();
    desk.command(&EditorialCommand::EditPanel {
        panel,
        geometry: FieldEdit::Set(RegionGeometry::from_bbox(boxed([0.0, 0.0, 90.0, 30.0]))),
    });
    // La viñeta movida ya no contiene el texto y no se sustituye por la detectada.
    desk.run();
    assert_eq!(
        desk.vision.take(),
        BTreeMap::from([(StageKind::PanelsOrder, 1)])
    );
    let speech = desk.at(SPEECH).id();
    let geometry = RegionGeometry::from_bbox(boxed([130.0, 32.0, 40.0, 25.0]));
    desk.edit(speech, RegionEdit::Geometry(FieldEdit::Set(geometry)));
    desk.run();
    // Los globos de la página se separan con las cajas de los demás textos. De los
    // tipos solo se repiten los que leen una máscara que cambió.
    let calls = desk.vision.take();
    assert_eq!(calls[&StageKind::PanelsOrder], 1);
    assert_eq!(calls[&StageKind::BubbleSeg], 3);
    assert_eq!(calls[&StageKind::Classify], 1);
    assert!(!calls.contains_key(&StageKind::Detect));
    desk.assert_nothing_left();
}

/// Como el globo de una región del editor: sin ninguna detección no espera, y si la
/// página ya tuvo una, sí.
#[test]
fn the_order_waits_for_the_detection_only_if_there_was_one() {
    let mut desk = Desk::new();
    desk.vision.detection_fails.store(true, Ordering::SeqCst);
    let report = desk.run();
    assert_eq!((report.failed, report.executed, report.blocked), (1, 1, 0));
    assert_eq!(desk.content().panels.len(), 3);

    desk.vision.detection_fails.store(false, Ordering::SeqCst);
    assert_eq!(desk.run().failed, 0);
    assert_eq!(desk.content().panels.len(), 3);
    assert!(desk.at(SPEECH).panel_id().value().is_some());

    desk.vision.detection_fails.store(true, Ordering::SeqCst);
    let before = desk.content();
    let report = desk.repeat(&[StageKind::Detect, StageKind::PanelsOrder], "otra");
    assert_eq!((report.failed, report.executed), (1, 0));
    let order = UnitKey::new(StageKind::PanelsOrder, UnitScope::Page(desk.page));
    assert_eq!(report.outcome_for(&order), Some(UnitOutcome::Blocked));
    assert_eq!(desk.content(), before);
}

// ---------------------------------------------------------------------------
// Tipo de cada región

#[test]
fn each_region_is_classified_with_what_was_found_in_it() {
    let mut desk = Desk::completed_with(|vision| {
        *vision.boxes.lock().unwrap() = page_boxes(0.9, true);
        vision
            .answers
            .lock()
            .unwrap()
            .push((SOUND, RegionKind::BackgroundText, false));
    });
    // El trabajo de `completed_with` ya se olvidó: se repite solo el tipo.
    desk.repeat(&[StageKind::Classify], "otra");
    let [speech, sound, _] = desk.ids(BOXES);
    let expected = Request {
        region: speech,
        bbox: boxed(SPEECH),
        detected: Some((DetectionClass::TextBubble, true)),
        container: Some(boxed(BUBBLE)),
        has_text_mask: true,
        bubble: Some(MaskQuality::Usable),
    };
    assert_eq!(desk.vision.request(speech), expected);
    let expected = Request {
        region: sound,
        bbox: boxed(SOUND),
        detected: Some((DetectionClass::TextFree, false)),
        container: None,
        ..expected
    };
    assert_eq!(desk.vision.request(sound), expected);
    for (bbox, kind, doubt) in [
        (SPEECH, RegionKind::DialogueBubble, true),
        (SOUND, RegionKind::BackgroundText, false),
        (LOOSE, RegionKind::SfxFloating, false),
    ] {
        let region = desk.at(bbox);
        assert_eq!(region.kind().value(), &kind);
        assert_eq!(
            region.kind().provenance(),
            musubi_domain::Provenance::Heuristic
        );
        assert_eq!(region.kind().confidence(), Confidence::new(0.6).ok());
        for stage in [StageKind::Classify, StageKind::EffectiveClassification] {
            let result = desk.result(stage, region.id());
            assert_eq!(result, UnitResult::CleaningDoubt(doubt), "{stage:?}");
        }
    }
}

/// Una región que añadió el editor donde el detector no vio nada.
#[test]
fn a_region_of_the_editor_is_classified_without_a_detection() {
    let mut desk = Desk::completed();
    let added = [30.0, 180.0, 60.0, 40.0];
    desk.command(&EditorialCommand::CreateRegion {
        page: desk.page,
        geometry: RegionGeometry::from_bbox(boxed(added)),
        kind: RegionKind::ThoughtBubble,
    });
    let id = desk.at(added).id();
    // El tipo que eligió se respeta.
    assert_eq!(desk.run().skipped, 1);
    assert_eq!(desk.at(added).kind().value(), &RegionKind::ThoughtBubble);
    assert_eq!(
        desk.result(StageKind::EffectiveClassification, id),
        UnitResult::CleaningDoubt(false)
    );
    desk.edit(id, RegionEdit::Kind(FieldEdit::Reactivate));
    desk.run();
    let request = desk.vision.request(id);
    assert_eq!((request.detected, request.container), (None, None));
    assert_eq!(desk.at(added).kind().value(), &RegionKind::NarrationBox);
    assert_eq!(desk.doubt(id), (true, 1));
}

/// Una región del editor en una página que no tiene ninguna detección, porque nadie la
/// hace o porque falla, se clasifica sin ella. Si la tuvo, espera.
#[test]
fn a_region_of_the_editor_does_not_wait_for_a_detection_that_never_was() {
    let added = [30.0, 180.0, 60.0, 40.0];
    for has_detector in [false, true] {
        let mut desk = Desk::new();
        desk.vision.detection_fails.store(true, Ordering::SeqCst);
        desk.command(&EditorialCommand::CreateRegion {
            page: desk.page,
            geometry: RegionGeometry::from_bbox(boxed(added)),
            kind: RegionKind::ThoughtBubble,
        });
        let id = desk.at(added).id();
        desk.edit(id, RegionEdit::Kind(FieldEdit::Reactivate));
        let mut orchestrator = desk.orchestrator();
        if !has_detector {
            orchestrator = Orchestrator::new(desk.config.clone());
            orchestrator
                .register(BubbleSegStage::new(desk.vision.clone()))
                .register(ClassifyStage::new(desk.vision.clone()))
                .register(EffectiveClassificationStage);
        }
        let report = orchestrator
            .run_blocking(&mut desk.project, &RunOptions::default(), None)
            .unwrap();
        assert_eq!(report.failed, usize::from(has_detector));
        let classify = UnitKey::new(StageKind::Classify, UnitScope::Region(id));
        assert_eq!(report.outcome_for(&classify), Some(UnitOutcome::Executed));
        let request = desk.vision.request(id);
        assert_eq!((request.detected, request.container), (None, None));
        assert_eq!(request.has_text_mask, has_detector);
        assert_eq!(desk.at(added).kind().value(), &RegionKind::NarrationBox);
        assert_eq!(desk.doubt(id), (true, 0));

        desk.vision.detection_fails.store(false, Ordering::SeqCst);
        assert_eq!(desk.run().failed, 0);
        desk.vision.detection_fails.store(true, Ordering::SeqCst);
        let report = desk.repeat(&[StageKind::Detect, StageKind::Classify], "otra");
        assert_eq!(report.outcome_for(&classify), Some(UnitOutcome::Blocked));
    }
}

/// El tipo depende de la clase del texto, su duda y los globos. Una confianza
/// distinta repite los tipos y los globos, y nada más.
#[test]
fn a_new_detection_repeats_the_kinds_only_if_it_changed() {
    let mut desk = Desk::completed();
    let speech = desk.at(SPEECH).id();
    let detect = [StageKind::Detect];
    desk.repeat(&detect, "otra");
    let only_detection = BTreeMap::from([(StageKind::Detect, 1)]);
    assert_eq!(desk.vision.take(), only_detection);

    *desk.vision.boxes.lock().unwrap() = page_boxes(0.8, false);
    let before = desk.content();
    desk.repeat(&detect, "otra-2");
    let mut with_kinds = only_detection.clone();
    with_kinds.insert(StageKind::BubbleSeg, 3);
    with_kinds.insert(StageKind::Classify, 3);
    assert_eq!(desk.vision.take(), with_kinds);
    let kinds = |content: &PageContent| -> Vec<_> {
        let regions = content.regions.iter();
        regions.map(|region| region.kind().clone()).collect()
    };
    assert_eq!(kinds(&desk.content()), kinds(&before));

    *desk.vision.boxes.lock().unwrap() = page_boxes(0.8, true);
    desk.repeat(&detect, "otra-3");
    assert_eq!(desk.vision.take(), with_kinds);
    assert_eq!(desk.doubt(speech), (true, 0));
    // La clasificación efectiva solo se repite si cambia el tipo o la duda.
    desk.assert_nothing_left();
}

#[test]
fn the_kind_of_the_editor_is_never_replaced() {
    for edit in [
        set_kind(RegionKind::BackgroundText),
        RegionEdit::Kind(FieldEdit::Confirm),
        set_kind(RegionKind::Ignore),
    ] {
        let mut desk = Desk::completed();
        let id = desk.at(SPEECH).id();
        desk.edit(id, edit.clone());
        let decided = desk.at(SPEECH).kind().clone();
        assert!(decided.is_protected());
        desk.vision
            .answers
            .lock()
            .unwrap()
            .push((SPEECH, RegionKind::ThoughtBubble, true));
        for version in ["otra", "otra-2"] {
            assert_eq!(desk.repeat(&STAGES, version).failed, 0);
            assert_eq!(desk.at(SPEECH).kind(), &decided, "{edit:?}");
            assert_eq!(desk.vision.take()[&StageKind::Classify], 2);
        }
        let unit = desk
            .unit(StageKind::Classify, UnitScope::Region(id))
            .unwrap();
        assert_eq!(unit.state.status, UnitStatus::Skipped);
        assert!(!desk.doubt(id).0);

        // Al liberarlo se propone otro en una sola ejecución, también si la región
        // estaba descartada y le faltaban las máscaras.
        desk.edit(id, RegionEdit::Kind(FieldEdit::Reactivate));
        desk.run();
        assert_eq!(desk.at(SPEECH).kind().value(), &RegionKind::ThoughtBubble);
        assert!(desk.vision.request(id).has_text_mask);
        assert_eq!(desk.doubt(id), (true, 0), "{edit:?}");
        desk.vision.take();
        desk.assert_nothing_left();
    }
}

#[test]
fn proposals_that_the_editor_must_make_are_rejected() {
    let mut desk = Desk::completed();
    let before = desk.content();
    desk.vision
        .answers
        .lock()
        .unwrap()
        .push((SPEECH, RegionKind::Ignore, false));
    // Una viñeta que sale de la página.
    *desk.vision.panels.lock().unwrap() = vec![PANEL_A, [150.0, 0.0, 60.0, 100.0]];
    let report = desk.repeat(&[StageKind::Classify, StageKind::PanelsOrder], "otra");
    assert_eq!((report.failed, report.executed, report.blocked), (2, 2, 1));
    assert_eq!(desk.content(), before);
}

// ---------------------------------------------------------------------------
// Dudas y limpieza

/// Dudar entre dos tipos que se limpian no impide nada (§5): se propone con poca
/// confianza y sin duda. Si puede ser arte protegido, sí.
#[test]
fn only_a_doubt_about_protected_art_stops_the_cleaning() {
    for (kind, doubt, expected) in [
        (RegionKind::ThoughtBubble, false, (false, 1)),
        (RegionKind::NarrationBox, true, (true, 0)),
        (RegionKind::SfxFloating, true, (true, 0)),
        (RegionKind::SfxFloating, false, (false, 0)),
    ] {
        let desk = Desk::completed_with(|vision| {
            vision.answers.lock().unwrap().push((SPEECH, kind, doubt));
        });
        let region = desk.at(SPEECH);
        assert_eq!(region.kind().value(), &kind);
        assert_eq!(desk.doubt(region.id()), expected, "{kind:?} {doubt}");
        assert!(!region.issues().contains(&Issue::LowKindConfidence));
    }
}

/// Solo la resuelve el editor, y la duda vuelve al deshacer o liberar su decisión,
/// sin ejecutar nada.
#[test]
fn the_doubt_follows_the_decisions_of_the_editor_and_their_undo() {
    let mut desk = Desk::completed_with(|vision| {
        *vision.boxes.lock().unwrap() = page_boxes(0.9, true);
    });
    let id = desk.at(SPEECH).id();
    assert_eq!(desk.doubt(id), (true, 0));
    for edit in [
        RegionEdit::Kind(FieldEdit::Confirm),
        set_kind(RegionKind::SfxFloating),
    ] {
        // Se puede limpiar cuando se confirma que la decisión se aplicó.
        desk.edit(id, edit);
        assert_eq!(desk.doubt(id), (false, 0));
        desk.undo();
        assert_eq!(desk.doubt(id), (true, 0));
        desk.redo();
        assert_eq!(desk.doubt(id), (false, 0));
        desk.edit(id, RegionEdit::Kind(FieldEdit::Reactivate));
        assert_eq!(desk.doubt(id), (true, 0));
        desk.undo();
        assert_eq!(desk.doubt(id), (false, 0));
        desk.undo();
    }
    desk.edit(id, RegionEdit::Kind(FieldEdit::Confirm));
    let report = desk.run();
    // Su tipo pasa a omitirse y el efectivo se repite.
    assert_eq!((report.executed, report.skipped), (1, 1));
    assert_eq!(desk.doubt(id), (false, 1));
    // Tras ejecutar, el resultado anterior ya no está: la duda espera al cálculo.
    desk.undo();
    assert_eq!(desk.doubt(id), (false, 0));
    desk.run();
    assert_eq!(desk.doubt(id), (true, 0));
}

/// Ampliar la caja de un texto dudoso no lo hace un diálogo claro, aunque ya no
/// corresponda a lo que se detectó.
#[test]
fn a_larger_box_keeps_the_doubt() {
    let mut desk = Desk::completed_with(|vision| {
        *vision.boxes.lock().unwrap() = page_boxes(0.9, true);
    });
    let id = desk.at(SPEECH).id();
    let larger = [115.0, 15.0, 70.0, 70.0];
    let geometry = RegionGeometry::from_bbox(boxed(larger));
    desk.edit(id, RegionEdit::Geometry(FieldEdit::Set(geometry)));
    desk.run();
    let request = desk.vision.request(id);
    assert_eq!(request.detected, Some((DetectionClass::TextBubble, true)));
    assert_eq!(request.container, Some(boxed(BUBBLE)));
    assert_eq!(request.bubble, Some(MaskQuality::Usable));
    assert_eq!(desk.doubt(id), (true, 0));
}

/// Sin nadie que clasifique, nadie sabe si hay duda: no se limpia.
#[test]
fn without_a_classifier_every_kind_is_doubtful() {
    let mut desk = Desk::new();
    let mut orchestrator = Orchestrator::new(desk.config.clone());
    orchestrator
        .register(DetectStage::new(desk.vision.clone()))
        .register(BubbleSegStage::new(desk.vision.clone()))
        .register(PanelsOrderStage::new(desk.vision.clone()))
        .register(EffectiveClassificationStage);
    let report = orchestrator
        .run_blocking(&mut desk.project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!((report.failed, report.executed), (0, 2 + 3 * 3));
    let region = desk.at(SPEECH);
    assert!(region.kind().value().is_cleanable());
    let result = desk.result(StageKind::EffectiveClassification, region.id());
    assert_eq!(result, UnitResult::CleaningDoubt(true));
    assert_eq!(desk.doubt(region.id()), (true, 0));
}

/// Un tipo propio de la clasificación efectiva aún no lo sabe leer nadie (S5.3).
#[test]
fn a_kind_that_cannot_be_read_is_not_cleaned() {
    let mut desk = Desk::completed();
    let id = desk.at(SPEECH).id();
    let own = |desk: &mut Desk| {
        let scope = UnitScope::Region(id);
        let unit = desk
            .unit(StageKind::EffectiveClassification, scope)
            .unwrap();
        edit_from_another_opening(&desk.root, |writer| {
            writer.put_unit_state(&unit.state, &unit.outputs, UnitResult::Digest(hash(1)))
        });
    };
    assert_eq!(desk.doubt(id), (false, 1));
    own(&mut desk);
    assert_eq!(desk.doubt(id), (false, 0));
    desk.edit(id, RegionEdit::Kind(FieldEdit::Confirm));
    desk.run();
    assert_eq!(desk.doubt(id), (false, 1));
    own(&mut desk);
    assert_eq!(desk.doubt(id), (false, 0));
}

/// Un fallo al clasificar conserva lo último que se supo.
#[test]
fn a_failed_classification_keeps_the_last_doubt() {
    let mut desk = Desk::completed_with(|vision| {
        *vision.boxes.lock().unwrap() = page_boxes(0.9, true);
    });
    let id = desk.at(SPEECH).id();
    desk.vision
        .answers
        .lock()
        .unwrap()
        .push((SPEECH, RegionKind::Ignore, false));
    assert_eq!(desk.repeat(&[StageKind::Classify], "otra").failed, 1);
    assert_eq!(desk.doubt(id), (true, 0));
}

/// Hacen falta el tipo, las dos máscaras aptas y todo vigente (§5, §6.4).
#[test]
fn a_region_is_only_cleanable_with_everything_current() {
    let mut desk = Desk::new();
    let cleanable = |desk: &Desk| desk.summary().chapter.cleanable;
    for until in [
        StageKind::Detect,
        StageKind::BubbleSeg,
        StageKind::PanelsOrder,
        StageKind::Classify,
    ] {
        desk.run_with(&RunOptions::default().between(None, Some(until)));
        assert_eq!(cleanable(&desk), 0, "{until:?}");
    }
    desk.run();
    assert_eq!(cleanable(&desk), 1);
    let id = desk.at(SPEECH).id();

    // Cada unidad obsoleta de la que depende.
    let config = desk.config.clone();
    for stage in STAGES {
        desk.config
            .set_version(StageVersion::new(stage, "otra", "", "", ""));
        let expected = usize::from(stage == StageKind::PanelsOrder);
        assert_eq!(cleanable(&desk), expected, "{stage:?}");
        desk.config = config.clone();
    }
    desk.config.set_text_mask_version(OTHER_TEXT_MASK);
    assert_eq!(cleanable(&desk), 0);
    desk.config = config;
    assert_eq!(cleanable(&desk), 1);

    // Un descarte de cualquiera de las dos máscaras.
    for edit in [
        RegionEdit::TextMask(OptionalFieldEdit::Clear),
        RegionEdit::BubbleMask(OptionalFieldEdit::Clear),
    ] {
        desk.edit(id, edit);
        desk.run();
        assert_eq!(cleanable(&desk), 0);
        desk.undo();
        desk.run();
        assert_eq!(cleanable(&desk), 1);
    }

    // Una provisional no basta hasta que el editor la confirma.
    let mut desk = Desk::completed_with(|vision| {
        *vision.bubble_quality.lock().unwrap() = MaskQuality::Provisional;
    });
    assert_eq!(cleanable(&desk), 0);
    let id = desk.at(SPEECH).id();
    desk.repeat(&[StageKind::Classify], "otra");
    let quality = desk.vision.request(id).bubble;
    assert_eq!(quality, Some(MaskQuality::Provisional));
    desk.edit(id, RegionEdit::BubbleMask(OptionalFieldEdit::Confirm));
    assert_eq!(cleanable(&desk), 0, "la clasificación leyó la provisional");
    desk.run();
    assert_eq!(desk.vision.request(id).bubble, Some(MaskQuality::Usable));
    assert_eq!(cleanable(&desk), 1);
}

/// Una decisión del editor anterior al último cambio de la caja no limpia hasta que la
/// revisa. Las que no leen la limpieza no cuentan.
#[test]
fn an_outdated_decision_is_not_cleaned_until_it_is_reviewed() {
    let kind = || RegionEdit::Kind(FieldEdit::Confirm);
    let text = || RegionEdit::TextMask(OptionalFieldEdit::Confirm);
    let bubble = || RegionEdit::BubbleMask(OptionalFieldEdit::Confirm);
    let source = || RegionEdit::SourceText(OptionalFieldEdit::Clear);
    let decisions: [(fn() -> RegionEdit, usize); 4] =
        [(kind, 0), (text, 0), (bubble, 0), (source, 1)];
    for (decide, expected) in decisions {
        let mut desk = Desk::completed();
        let cleanable = |desk: &Desk| desk.summary().chapter.cleanable;
        let id = desk.at(SPEECH).id();
        desk.edit(id, decide());
        desk.run();
        assert_eq!(cleanable(&desk), 1);

        let mut moved = SPEECH;
        moved[0] += 2.0;
        let geometry = RegionGeometry::from_bbox(boxed(moved));
        desk.edit(id, RegionEdit::Geometry(FieldEdit::Set(geometry)));
        desk.run();
        let region = desk.at(moved);
        assert!(region.issues().contains(&Issue::StaleHumanField));
        assert_eq!(cleanable(&desk), expected, "{:?}", decide());

        desk.edit(id, decide());
        desk.run();
        assert_eq!(cleanable(&desk), 1, "{:?}", decide());
    }
}

/// Con las máscaras del editor, el tipo aún lee la caja, y la caja automática aún
/// tiene que salir de la detección vigente.
#[test]
fn the_masks_of_the_editor_do_not_vouch_for_the_box() {
    let mut desk = Desk::completed();
    let id = desk.at(SPEECH).id();
    for edit in [
        RegionEdit::TextMask(OptionalFieldEdit::Confirm),
        RegionEdit::BubbleMask(OptionalFieldEdit::Confirm),
    ] {
        desk.edit(id, edit);
    }
    desk.run();
    desk.vision.take();
    let moved = RegionGeometry::from_bbox(boxed([130.0, 32.0, 40.0, 25.0]));
    desk.edit(id, RegionEdit::Geometry(FieldEdit::Set(moved)));
    desk.run();
    assert_eq!(desk.vision.take()[&StageKind::Classify], 1);
    desk.undo();
    desk.edit(id, RegionEdit::Kind(FieldEdit::Confirm));
    desk.run();
    assert_eq!(desk.doubt(id), (false, 1));

    desk.config
        .set_version(StageVersion::new(StageKind::Detect, "otra", "", "", ""));
    assert_eq!(desk.doubt(id), (false, 0));
    desk.edit(id, RegionEdit::Geometry(FieldEdit::Confirm));
    assert_eq!(desk.doubt(id), (false, 1));
}

/// `bible` lee el tipo de la región: la clasificación efectiva no lo escribe.
#[test]
fn the_effective_classification_does_not_touch_the_region() {
    let mut desk = Desk::completed();
    let before = desk.project.page(desk.page).unwrap();
    let report = desk.repeat(&[StageKind::EffectiveClassification], "otra");
    assert_eq!(report.executed, 3);
    let after = desk.project.page(desk.page).unwrap();
    assert_eq!(after.0, before.0);
    assert_eq!(after.1.page(desk.page), before.1.page(desk.page));
}

// ---------------------------------------------------------------------------
// Interrupciones y ediciones simultáneas

#[test]
fn a_cancelled_run_resumes_where_it_stopped() {
    for (stage, done) in [(StageKind::PanelsOrder, 7), (StageKind::Classify, 8)] {
        let mut desk = Desk::new();
        let options = RunOptions::default();
        let cancel = options.cancellation();
        *desk.vision.during.lock().unwrap() = Some((stage, Box::new(move || cancel.cancel())));
        let report = desk.run_with(&options);
        assert!(report.cancelled);
        assert_eq!(report.executed, done, "{stage:?}");
        let has_panels = stage == StageKind::Classify;
        assert_eq!(desk.content().panels.is_empty(), !has_panels);
        assert!(
            desk.project
                .unit_states()
                .unwrap()
                .iter()
                .all(|unit| unit.state.stage != stage),
            "lo cancelado no se guarda"
        );
        desk.vision.take();
        let report = desk.run();
        assert_eq!(report.executed, 2 + 3 * 4 - done);
        assert_eq!(desk.vision.take().get(&StageKind::Detect), None);
        desk.assert_nothing_left();
    }
}

/// El editor cambia algo mientras se calcula: gana su decisión y lo calculado con
/// lo anterior no llega a guardarse.
#[test]
fn an_edit_during_the_calculation_wins() {
    let mut desk = Desk::completed();
    let id = desk.at(SPEECH).id();
    let root = desk.root.clone();
    let hook = move || {
        edit_from_another_opening(&root, |writer| {
            writer.update_region(id, |region| {
                region.kind_mut().set_by_human(RegionKind::Ignore, None);
                Ok(())
            })
        });
    };
    // La primera región que se clasifica es la primera en orden de lectura.
    *desk.vision.during.lock().unwrap() = Some((StageKind::Classify, Box::new(hook)));
    let report = desk.repeat(&[StageKind::Classify], "otra");
    assert_eq!(report.failed, 0);
    let region = desk.at(SPEECH);
    assert_eq!(region.kind().value(), &RegionKind::Ignore);
    assert!(region.kind().is_protected());

    let mut desk = Desk::completed();
    let panel = desk.panel_at(PANEL_B).id();
    let drawn = [0.0, 0.0, 80.0, 130.0];
    let root = desk.root.clone();
    let hook = move || {
        edit_from_another_opening(&root, |writer| {
            writer.update_panel(panel, |panel| {
                let geometry = RegionGeometry::from_bbox(boxed(drawn));
                panel.geometry_mut().set_by_human(geometry, None);
                Ok(())
            })
        });
    };
    *desk.vision.during.lock().unwrap() = Some((StageKind::PanelsOrder, Box::new(hook)));
    let report = desk.repeat(&[StageKind::PanelsOrder], "otra");
    assert_eq!(report.failed, 0);
    assert_eq!(desk.panel_at(drawn).id(), panel);
    assert_eq!(desk.vision.take()[&StageKind::PanelsOrder], 2);
    assert_eq!(desk.content().panels.len(), 3);
}

#[test]
fn an_image_that_is_too_large_is_reported_for_its_page() {
    struct Small;
    impl PanelDetector for Small {
        fn panels(&self, _: &PanelInput<'_>) -> Result<Vec<PanelCandidate>, VisionError> {
            Err(VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge))
        }
    }
    let mut desk = Desk::new();
    let mut orchestrator = desk.orchestrator();
    orchestrator.register(PanelsOrderStage::new(Arc::new(Small)));
    let report = orchestrator
        .run_blocking(&mut desk.project, &RunOptions::default(), None)
        .unwrap();
    let order = UnitKey::new(StageKind::PanelsOrder, UnitScope::Page(desk.page));
    assert_eq!(report.outcome_for(&order), Some(UnitOutcome::Failed));
    assert!(report.unit(&order).unwrap().too_large);
    // Los tipos no dependen de las viñetas.
    assert_eq!(report.failed, 1);
    assert_eq!(desk.at(SPEECH).kind().value(), &RegionKind::DialogueBubble);
}

// ---------------------------------------------------------------------------
// Proyectos anteriores

/// Las detecciones que guardaba S3.3, sin la duda de clase.
fn first_format(boxes: &[Detection]) -> String {
    let boxes: Vec<String> = boxes
        .iter()
        .map(|found| {
            let class = match found.class {
                DetectionClass::Bubble => "bubble",
                DetectionClass::TextBubble => "text_bubble",
                DetectionClass::TextFree => "text_free",
            };
            let (bbox, confidence) = (found.bbox, found.confidence.value());
            format!(
                r#"{{"class":"{class}","confidence":{confidence},"bbox":[{},{},{},{}]}}"#,
                bbox.x(),
                bbox.y(),
                bbox.width(),
                bbox.height()
            )
        })
        .collect();
    let boxes = boxes.join(",");
    format!(r#"{{"format_version":1,"page":[{WIDTH},{HEIGHT}],"detections":[{boxes}]}}"#)
}

/// Un capítulo de S3.3 tiene regiones y máscaras, pero no viñetas ni tipos, y sus
/// detecciones están en el formato anterior.
#[test]
fn a_chapter_detected_before_these_stages_is_completed() {
    let mut desk = Desk::new();
    let current = desk.config.clone();
    // Otra identidad del detector, como la versión que había entonces.
    desk.config.set_detection(DetectionSettings {
        min_confidence: Confidence::new(0.45).unwrap(),
    });
    let mut orchestrator = Orchestrator::new(desk.config.clone());
    orchestrator
        .register(DetectStage::new(desk.vision.clone()))
        .register(BubbleSegStage::new(desk.vision.clone()));
    let report = orchestrator
        .run_blocking(&mut desk.project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!((report.failed, report.executed), (0, 1 + 3 * 2));
    let [speech, sound, loose] = desk.ids(BOXES);
    let old = first_format(&desk.vision.boxes.lock().unwrap());
    let size = PixelSize::new(WIDTH, HEIGHT).unwrap();
    let unreadable = PageDetections::decode(old.as_bytes(), size);
    assert_eq!(unreadable, Err(DetectionsError::UnsupportedVersion));
    let assets = desk.project.assets();
    let old = assets.publish(desk.page, old.as_bytes()).unwrap();
    let detect = desk
        .unit(StageKind::Detect, UnitScope::Page(desk.page))
        .unwrap();
    let output = AssetRef {
        fingerprint: old.fingerprint(),
        ..detect.outputs[0]
    };
    edit_from_another_opening(&desk.root, |writer| {
        writer.confirm_asset(&old)?;
        writer.put_unit_state(&detect.state, &[output], detect.result)
    });
    desk.edit(speech, set_kind(RegionKind::ThoughtBubble));
    let drawn = RegionGeometry::from_bbox(boxed([22.0, 41.0, 50.0, 60.0]));
    desk.edit(sound, RegionEdit::Geometry(FieldEdit::Set(drawn.clone())));
    desk.edit(loose, set_kind(RegionKind::Ignore));

    desk.config = current;
    desk.vision.take();
    let report = desk.run();
    assert_eq!((report.failed, report.blocked), (0, 0));
    assert_eq!(desk.vision.take()[&StageKind::Detect], 1);
    let detect = desk
        .unit(StageKind::Detect, UnitScope::Page(desk.page))
        .unwrap();
    assert_ne!(detect.outputs, [output]);
    let regions = desk.content().regions;
    assert_eq!(regions.len(), 3);
    assert_eq!(desk.region_order(), [speech, sound, loose]);
    for (bbox, expected) in [
        (SPEECH, RegionKind::ThoughtBubble),
        (LOOSE, RegionKind::Ignore),
    ] {
        let kind = desk.at(bbox).kind().clone();
        assert_eq!(kind.value(), &expected);
        assert!(kind.is_protected());
    }
    let moved = regions.iter().find(|region| region.id() == sound).unwrap();
    assert_eq!(moved.geometry().value(), &drawn);
    assert_eq!(moved.kind().value(), &RegionKind::SfxFloating);
    assert_eq!(desk.panel_order(), [PANEL_A, PANEL_B, PANEL_C].map(boxed));
    desk.assert_nothing_left();
}

// ---------------------------------------------------------------------------
// Registro

#[test]
fn the_program_has_these_stages_without_any_model() {
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    let stages = [
        StageKind::PanelsOrder,
        StageKind::Classify,
        StageKind::EffectiveClassification,
    ];
    let missing = |orchestrator: &Orchestrator| {
        let unavailable = orchestrator.unavailable_stages();
        stages.map(|stage| unavailable.contains(&stage))
    };
    assert_eq!(missing(&orchestrator), [true; 3]);
    orchestrator.register_panel_detector();
    assert_eq!(missing(&orchestrator), [false, true, true]);
    orchestrator.register_classifier();
    assert_eq!(missing(&orchestrator), [false; 3]);
    for (stage, version) in [
        (StageKind::PanelsOrder, musubi_vision::PANELS_VERSION),
        (StageKind::Classify, musubi_vision::CLASSIFY_VERSION),
    ] {
        let configured = orchestrator.config().version(stage).unwrap();
        assert_eq!(configured.version, version);
    }
}

/// Con reglas nuevas, los proyectos existentes tienen que recalcular su orden.
#[test]
fn new_order_rules_repeat_only_the_panels_and_the_order() {
    let mut desk = Desk::completed();
    let current = desk.config.reading_order_version().to_owned();
    assert_eq!(current, musubi_domain::order::READING_ORDER_VERSION);
    assert_eq!(desk.run().executed, 0);
    desk.config.set_reading_order_version("otras-reglas");
    let report = desk.run();
    let repeated: Vec<_> = report
        .units
        .iter()
        .filter(|unit| unit.outcome == UnitOutcome::Executed)
        .map(|unit| unit.key.stage)
        .collect();
    assert_eq!(repeated, [StageKind::PanelsOrder]);
}
