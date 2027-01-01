//! Etapa `bubble_seg` con un detector y un segmentador falsos, sobre proyectos
//! importados de verdad, y las incidencias de las máscaras (§4.4, §5, §6.4).

mod support;

use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, DetectInput, DetectOutput, Detection, DetectionClass,
    Detector, InvalidVisionInput, MaskProposal, TextMaskInput, VisionError,
};
use musubi_domain::{Issue, MaskBitmap, PixelPoint, PixelRect};
use musubi_pipeline::{
    BubbleSegStage, DetectStage, EditedMask, EditorialCommand, FieldEdit, OptionalFieldEdit,
    PageDetections, ProjectSummary, QueueTarget, RegionEdit, ReviewTarget,
};
use musubi_store::CheckDepth;
use support::*;

const WIDTH: u32 = 200;
const HEIGHT: u32 = 300;

const BUBBLE: [f32; 4] = [10.0, 10.0, 100.0, 80.0];
const SPEECH: [f32; 4] = [30.0, 30.0, 40.0, 25.0];
const SOUND: [f32; 4] = [120.0, 200.0, 50.0, 60.0];
const MOVED: [f32; 4] = [32.0, 33.0, 42.0, 25.0];

type Hook = Box<dyn Fn() + Send + Sync>;

/// Lo que devuelven los adaptadores al buscar una máscara.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Found {
    Usable,
    Provisional,
    Nothing,
    Empty,
    /// Una máscara de otra página.
    Foreign,
    Failure,
}

/// Lo que recibió para una región.
#[derive(Clone, Debug, PartialEq)]
struct Request {
    region: RegionId,
    bbox: Rect,
    container: Option<Rect>,
    text_mask: Option<MaskBitmap>,
    others: Vec<Rect>,
}

struct Vision {
    boxes: Mutex<Vec<Detection>>,
    detection_fails: AtomicBool,
    text: Mutex<Found>,
    found: Mutex<Found>,
    detected: Mutex<Vec<PageId>>,
    masked: Mutex<Vec<RegionId>>,
    segmented: Mutex<Vec<Request>>,
    /// Ocurre durante la siguiente segmentación, o durante la de una región.
    during: Mutex<Option<(Option<RegionId>, Hook)>>,
}

/// Trabajo desde la última vez.
#[derive(Debug, PartialEq, Default)]
struct Work {
    detected: usize,
    masked: BTreeSet<RegionId>,
    segmented: BTreeSet<RegionId>,
}

impl Vision {
    fn take(&self) -> Work {
        let detected = std::mem::take(&mut *self.detected.lock().unwrap());
        let masked = std::mem::take(&mut *self.masked.lock().unwrap());
        let segmented = std::mem::take(&mut *self.segmented.lock().unwrap());
        let work = Work {
            detected: detected.len(),
            masked: masked.iter().copied().collect(),
            segmented: segmented.iter().map(|request| request.region).collect(),
        };
        assert_eq!(work.masked.len(), masked.len(), "una máscara se repitió");
        assert_eq!(work.segmented.len(), segmented.len(), "un globo se repitió");
        work
    }

    fn request(&self, region: RegionId) -> Request {
        let requests = self.segmented.lock().unwrap();
        let found = requests.iter().rfind(|request| request.region == region);
        found.expect("se segmentó").clone()
    }
}

fn filled(bbox: Rect, page: PixelSize, set: bool, quality: MaskQuality) -> MaskProposal {
    let origin = PixelPoint {
        x: bbox.x() as u32,
        y: bbox.y() as u32,
    };
    let size = PixelSize::new(bbox.width() as u32, bbox.height() as u32).unwrap();
    let extent = MaskExtent::Crop(PixelRect::new(origin, size).unwrap());
    let bits = (0..size.pixel_count()).map(|bit| set && bit % 7 != 3);
    MaskProposal {
        mask: MaskBitmap::new(extent, page, bits.collect()).unwrap(),
        quality,
        confidence: None,
    }
}

impl Detector for Vision {
    fn detect(&self, input: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        self.detected.lock().unwrap().push(input.page_id);
        if self.detection_fails.load(Ordering::SeqCst) {
            return Err(VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge));
        }
        let detections = self.boxes.lock().unwrap().clone();
        Ok(DetectOutput { detections })
    }

    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        self.masked.lock().unwrap().push(input.region_id);
        proposal(*self.text.lock().unwrap(), input.bbox, input.image.size())
    }
}

impl BubbleSegmenter for Vision {
    fn segment(&self, input: &BubbleSegmentInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        self.segmented.lock().unwrap().push(Request {
            region: input.region_id,
            bbox: input.region_bbox,
            container: input.container,
            text_mask: input.text_mask.cloned(),
            others: input.other_text_boxes.to_vec(),
        });
        let hook = self
            .during
            .lock()
            .unwrap()
            .take_if(|(region, _)| region.is_none_or(|region| region == input.region_id));
        if let Some((_, hook)) = hook {
            hook();
        }
        let page = input.image.size();
        assert_eq!((page.width(), page.height()), (WIDTH, HEIGHT));
        let area = input.container.unwrap_or(input.region_bbox);
        proposal(*self.found.lock().unwrap(), area, page)
    }
}

fn proposal(
    found: Found,
    area: Rect,
    page: PixelSize,
) -> Result<Option<MaskProposal>, VisionError> {
    Ok(Some(match found {
        Found::Usable => filled(area, page, true, MaskQuality::Usable),
        Found::Provisional => filled(area, page, true, MaskQuality::Provisional),
        Found::Empty => filled(area, page, false, MaskQuality::Usable),
        Found::Foreign => {
            let page = PixelSize::new(WIDTH + 1, HEIGHT).unwrap();
            let bits = vec![true; page.pixel_count() as usize];
            MaskProposal {
                mask: MaskBitmap::new(MaskExtent::FullPage, page, bits).unwrap(),
                quality: MaskQuality::Usable,
                confidence: None,
            }
        }
        Found::Nothing => return Ok(None),
        Found::Failure => return Err(VisionError::Inference(AdapterFailure::Runtime)),
    }))
}

fn boxed([x, y, width, height]: [f32; 4]) -> Rect {
    rect(x, y, width, height)
}

fn detection(class: DetectionClass, confidence: f32, bbox: [f32; 4]) -> Detection {
    Detection {
        bbox: boxed(bbox),
        class,
        confidence: Confidence::new(confidence).unwrap(),
        is_class_doubtful: false,
    }
}

fn page_boxes(confidence: f32, bubble: [f32; 4]) -> Vec<Detection> {
    vec![
        detection(DetectionClass::TextFree, confidence, SOUND),
        detection(DetectionClass::Bubble, confidence, bubble),
        detection(DetectionClass::TextBubble, confidence, SPEECH),
    ]
}

/// Proyecto con dos páginas iguales: un globo con texto y una onomatopeya.
struct Desk {
    vision: Arc<Vision>,
    config: PipelineConfig,
    project: Project,
    root: PathBuf,
    pages: Vec<PageId>,
    /// Al final: el proyecto debe cerrarse antes de borrar la carpeta.
    _directory: tempfile::TempDir,
}

impl Desk {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("entrada");
        std::fs::create_dir(&input).unwrap();
        for number in 1..=2 {
            std::fs::write(
                input.join(format!("{number}.png")),
                png(WIDTH, HEIGHT, 40 * number),
            )
            .unwrap();
        }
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
        let content = project.load().unwrap().0;
        Self {
            vision: Arc::new(Vision {
                boxes: Mutex::new(page_boxes(0.9, BUBBLE)),
                detection_fails: AtomicBool::new(false),
                text: Mutex::new(Found::Usable),
                found: Mutex::new(Found::Usable),
                detected: Mutex::default(),
                masked: Mutex::default(),
                segmented: Mutex::default(),
                during: Mutex::default(),
            }),
            config: PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()),
            pages: content.pages.iter().map(|page| page.page.id()).collect(),
            project,
            root,
            _directory: directory,
        }
    }

    /// Con todo calculado y `found` como resultado de los globos.
    fn completed(found: Found) -> Self {
        let mut desk = Self::new();
        desk.set_found(found);
        let report = desk.run();
        assert_eq!((report.executed, report.failed), (10, 0), "{report:?}");
        desk.vision.take();
        desk
    }

    fn set_found(&self, found: Found) {
        *self.vision.found.lock().unwrap() = found;
    }

    fn set_text(&self, found: Found) {
        *self.vision.text.lock().unwrap() = found;
    }

    fn set_boxes(&mut self, boxes: Vec<Detection>, version: &str) {
        *self.vision.boxes.lock().unwrap() = boxes;
        self.config
            .set_version(StageVersion::new(StageKind::Detect, version, "", "", ""));
    }

    fn set_version(&mut self, version: &str) {
        self.config
            .set_version(StageVersion::new(StageKind::BubbleSeg, version, "", "", ""));
    }

    fn orchestrator(&self) -> Orchestrator {
        let mut orchestrator = Orchestrator::new(self.config.clone());
        orchestrator
            .register(DetectStage::new(self.vision.clone()))
            .register(BubbleSegStage::new(self.vision.clone()));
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

    /// Regiones de una página: la del globo y la de la onomatopeya.
    fn regions(&self, page: usize) -> [TextRegion; 2] {
        let mut regions = self.project.page(self.pages[page]).unwrap().0.regions;
        regions.sort_by(|a, b| {
            let top = |region: &TextRegion| region.geometry().value().bbox().y();
            top(a).total_cmp(&top(b))
        });
        regions.try_into().unwrap()
    }

    fn region(&self, id: RegionId) -> TextRegion {
        let content = self.project.load().unwrap().0;
        content
            .pages
            .into_iter()
            .flat_map(|page| page.regions)
            .find(|region| region.id() == id)
            .unwrap()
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

    /// Región que añade el editor a la primera página.
    fn create(&mut self, bbox: [f32; 4]) -> RegionId {
        let ids = |desk: &Self| {
            let regions = desk.project.page(desk.pages[0]).unwrap().0.regions;
            regions.iter().map(TextRegion::id).collect::<Vec<_>>()
        };
        let before = ids(self);
        self.command(&EditorialCommand::CreateRegion {
            page: self.pages[0],
            geometry: RegionGeometry::from_bbox(boxed(bbox)),
            kind: RegionKind::DialogueBubble,
        });
        let mut created = ids(self);
        created.retain(|id| !before.contains(id));
        created[0]
    }

    /// Lo que se sabe de si el texto está fuera de un globo.
    fn outside(&self, region: RegionId) -> UnitResult {
        let scope = UnitScope::Region(region);
        self.unit(StageKind::BubbleSeg, scope).unwrap().result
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

    fn move_to(&mut self, region: RegionId, bbox: [f32; 4]) {
        let geometry = RegionGeometry::from_bbox(boxed(bbox));
        self.edit(region, RegionEdit::Geometry(FieldEdit::Set(geometry)));
    }

    fn status(&self, region: RegionId) -> Option<UnitStatus> {
        self.unit(StageKind::BubbleSeg, UnitScope::Region(region))
            .map(|unit| unit.state.status)
    }

    fn unit(&self, stage: StageKind, scope: UnitScope) -> Option<StoredUnit> {
        self.project
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| unit.state.stage == stage && unit.state.scope == scope)
    }

    fn summary(&self) -> ProjectSummary {
        self.orchestrator()
            .summary(&self.project, CheckDepth::Full)
            .unwrap()
    }

    /// Incidencias de una región en la cola. Comprueba que calcularlas no cambia
    /// el proyecto y que los contadores del capítulo coinciden con la cola.
    #[track_caller]
    fn issues(&self, region: RegionId) -> Vec<Issue> {
        let before = self.project.revisions().unwrap();
        let summary = self.summary();
        assert_eq!(self.project.revisions().unwrap(), before);
        for issue in [Issue::MissingTextMask, Issue::MissingBubbleMask] {
            let queued = summary.queue.iter();
            assert_eq!(
                summary.chapter.issues.get(&issue).copied().unwrap_or(0),
                queued.filter(|item| item.issues.contains(&issue)).count()
            );
        }
        let target = QueueTarget::Review(ReviewTarget::Region(region));
        let item = summary.queue.into_iter().find(|item| item.target == target);
        let item = item.expect("la región espera revisión");
        assert_eq!(item.blocks_publication, !item.issues.is_empty());
        item.issues
    }

    fn assert_nothing_left(&mut self) {
        let report = self.run();
        assert_eq!(self.vision.take(), Work::default());
        assert_eq!(report.reused + report.skipped, report.units.len());
    }

    /// Publica los bytes como máscara pintada por el editor.
    fn painted(&self, bytes: &[u8], extent: MaskExtent) -> EditedMask {
        let asset = self.project.assets().publish(self.pages[0], bytes).unwrap();
        EditedMask { asset, extent }
    }
}

fn set<const N: usize>(regions: [RegionId; N]) -> BTreeSet<RegionId> {
    regions.into_iter().collect()
}

// ---------------------------------------------------------------------------
// Resultado y entradas

#[test]
fn each_region_is_segmented_with_its_text_and_its_bubble() {
    let mut desk = Desk::new();
    desk.config = PipelineConfig::default();
    assert_eq!(desk.run().executed, 10);
    for page in 0..2 {
        let [speech, sound] = desk.regions(page);
        for (region, bbox, other, container) in [
            (&speech, SPEECH, SOUND, Some(boxed(BUBBLE))),
            (&sound, SOUND, SPEECH, None),
        ] {
            let request = desk.vision.request(region.id());
            let size = PixelSize::new(WIDTH, HEIGHT).unwrap();
            let text = filled(boxed(bbox), size, true, MaskQuality::Usable).mask;
            let expected = Request {
                region: region.id(),
                bbox: boxed(bbox),
                container,
                text_mask: Some(text),
                others: vec![boxed(other)],
            };
            assert_eq!(request, expected);

            let field = region.bubble_mask().tracked().unwrap();
            assert_eq!(field.provenance(), musubi_domain::Provenance::Heuristic);
            let mask = field.value();
            assert_eq!(mask.asset.role, AssetRole::BubbleMask);
            assert_eq!(mask.page_id(), region.page_id());
            let png = desk.project.read_asset(&mask.asset).unwrap();
            assert_eq!(png[24..26], [1, 0], "gris de 1 bit");
            let area = filled(
                container.unwrap_or(boxed(bbox)),
                size,
                true,
                MaskQuality::Usable,
            );
            assert_eq!(mask.extent, area.mask.extent());
            let read = image::load_from_memory(&png).unwrap().into_luma8();
            let read: Vec<bool> = read.iter().map(|value| *value == 255).collect();
            assert_eq!(read, area.mask.bits());
        }
        assert_eq!(desk.issues(speech.id()), []);
        assert_eq!(desk.issues(sound.id()), []);
    }
    desk.vision.take();
    desk.assert_nothing_left();
}

#[test]
fn a_result_that_does_not_fit_the_page_changes_nothing() {
    let mut desk = Desk::completed(Found::Usable);
    let before = desk.regions(0);
    desk.set_found(Found::Foreign);
    desk.set_version("otra");
    let report = desk.run();
    assert_eq!((report.failed, report.executed), (4, 0));
    assert_eq!(desk.regions(0), before);
    assert_eq!(desk.status(before[0].id()), Some(UnitStatus::Failed));
    // La máscara anterior sigue siendo apta.
    assert_eq!(desk.issues(before[0].id()), []);
}

// ---------------------------------------------------------------------------
// Incidencias

/// Solo las tiene la región que habría que limpiar, y solo tras intentarlo.
#[test]
fn a_bubble_without_a_usable_mask_has_an_issue() {
    for (found, status, issues) in [
        (Found::Usable, UnitStatus::Current, vec![]),
        (
            Found::Provisional,
            UnitStatus::Current,
            vec![Issue::MissingBubbleMask],
        ),
        (
            Found::Nothing,
            UnitStatus::Current,
            vec![Issue::MissingBubbleMask],
        ),
        (
            Found::Empty,
            UnitStatus::Current,
            vec![Issue::MissingBubbleMask],
        ),
        (
            Found::Failure,
            UnitStatus::Failed,
            vec![Issue::MissingBubbleMask],
        ),
    ] {
        let mut desk = Desk::new();
        desk.set_found(found);
        desk.run_with(&RunOptions::default().between(None, Some(StageKind::Detect)));
        let [speech, sound] = desk.regions(0);
        assert_eq!(desk.issues(speech.id()), [], "aún no se ha intentado");
        desk.run();
        assert_eq!(desk.issues(speech.id()), issues, "{found:?}");
        assert_eq!(desk.issues(sound.id()), [], "un SFX no se limpia");
        let mask = desk.region(speech.id()).bubble_mask().clone();
        assert_eq!(
            mask.tracked().is_some_and(Tracked::allows_cleaning),
            found == Found::Usable
        );
        let has_mask = matches!(found, Found::Usable | Found::Provisional);
        assert_eq!(mask.is_unset(), !has_mask, "{found:?}");
        assert_eq!(desk.status(speech.id()), Some(status), "{found:?}");
    }
}

#[test]
fn a_mask_that_is_no_longer_found_is_withdrawn() {
    let mut desk = Desk::completed(Found::Usable);
    let [speech, _] = desk.regions(0);
    desk.set_found(Found::Nothing);
    desk.set_version("otra");
    assert_eq!(desk.run().executed, 4);
    let after = desk.region(speech.id());
    assert!(after.bubble_mask().is_unset());
    assert_eq!(after.text_mask(), speech.text_mask());
    assert_eq!(desk.issues(speech.id()), [Issue::MissingBubbleMask]);
}

/// Sin máscara de texto pasa, por ejemplo, con una caja demasiado grande para
/// buscarlo. Si falla su cálculo, el globo lo espera.
#[test]
fn a_bubble_without_a_usable_text_mask_has_an_issue() {
    for (text, status, issue, bubble) in [
        (Found::Usable, UnitStatus::Current, false, true),
        (Found::Provisional, UnitStatus::Current, true, true),
        (Found::Nothing, UnitStatus::Current, true, true),
        (Found::Empty, UnitStatus::Current, true, true),
        (Found::Failure, UnitStatus::Failed, true, false),
    ] {
        let mut desk = Desk::new();
        desk.set_text(text);
        desk.run();
        let [speech, sound] = desk.regions(0);
        let id = speech.id();
        let expected: &[Issue] = if issue {
            &[Issue::MissingTextMask]
        } else {
            &[]
        };
        assert_eq!(desk.issues(id), expected, "{text:?}");
        assert_eq!(desk.issues(sound.id()), [], "un SFX no se limpia");
        let unit = desk.unit(StageKind::Detect, UnitScope::Region(id)).unwrap();
        assert_eq!(unit.state.status, status, "{text:?}");
        let mask = speech.text_mask();
        assert_eq!(
            mask.tracked().is_some_and(Tracked::allows_cleaning),
            text == Found::Usable
        );
        let has_mask = matches!(text, Found::Usable | Found::Provisional);
        assert_eq!(mask.is_unset(), !has_mask, "{text:?}");
        assert_eq!(speech.bubble_mask().is_unset(), !bubble, "{text:?}");
        if bubble {
            let read = desk.vision.request(id).text_mask;
            assert_eq!(read.is_some(), has_mask, "{text:?}");
        }

        if has_mask {
            desk.edit(id, RegionEdit::TextMask(OptionalFieldEdit::Confirm));
        } else {
            // Otro cálculo que sí la encuentra.
            desk.set_text(Found::Usable);
            desk.config.set_text_mask_version(OTHER_TEXT_MASK);
            desk.run();
        }
        assert_eq!(desk.issues(id), [], "{text:?}");
    }
}

#[test]
fn the_issue_follows_the_decisions_of_the_editor_and_their_undo() {
    let mut desk = Desk::completed(Found::Provisional);
    let [speech, _] = desk.regions(0);
    let id = speech.id();
    let missing = [Issue::MissingBubbleMask];
    let allows = |desk: &Desk| {
        let region = desk.region(id);
        let mask = region.bubble_mask().tracked();
        mask.is_some_and(Tracked::allows_cleaning)
    };
    assert_eq!(
        (desk.issues(id).as_slice(), allows(&desk)),
        (&missing[..], false)
    );

    desk.edit(id, RegionEdit::BubbleMask(OptionalFieldEdit::Confirm));
    assert_eq!((desk.issues(id).as_slice(), allows(&desk)), (&[][..], true));
    desk.undo();
    assert_eq!(
        (desk.issues(id).as_slice(), allows(&desk)),
        (&missing[..], false)
    );
    desk.redo();
    assert_eq!((desk.issues(id).as_slice(), allows(&desk)), (&[][..], true));

    desk.edit(id, RegionEdit::BubbleMask(OptionalFieldEdit::Clear));
    assert_eq!(desk.issues(id), missing);
    let painted = desk.painted(b"pintada", MaskExtent::FullPage);
    desk.edit(id, RegionEdit::BubbleMask(OptionalFieldEdit::Set(painted)));
    assert_eq!(desk.issues(id), []);
    desk.undo();
    assert_eq!(desk.issues(id), missing);

    // La de texto, igual. El descarte del globo leyó la anterior.
    desk.edit(id, RegionEdit::TextMask(OptionalFieldEdit::Clear));
    let all = [
        Issue::MissingBubbleMask,
        Issue::MissingTextMask,
        Issue::StaleHumanField,
    ];
    assert_eq!(desk.issues(id), all);
    desk.undo();
    assert_eq!(desk.issues(id), missing);

    // El tipo también decide si hace falta.
    desk.edit(
        id,
        RegionEdit::Kind(FieldEdit::Set(RegionKind::SfxFloating)),
    );
    assert_eq!(desk.issues(id), []);
    desk.undo();
    assert_eq!(desk.issues(id), missing);
}

/// `classify` cambia el tipo automático después: la incidencia sigue al tipo sin
/// repetir la segmentación.
#[test]
fn the_issue_follows_the_automatic_kind_without_segmenting_again() {
    let mut desk = Desk::completed(Found::Nothing);
    let [speech, sound] = desk.regions(0);
    let ids = [speech.id(), sound.id()];
    assert_eq!(desk.issues(ids[0]), [Issue::MissingBubbleMask]);
    for (version, kind, issues) in [
        ("otra", RegionKind::SfxFloating, &[][..]),
        (
            "otra-2",
            RegionKind::NarrationBox,
            &[Issue::MissingBubbleMask],
        ),
    ] {
        desk.config
            .set_version(StageVersion::new(StageKind::Classify, version, "", "", ""));
        let classify = TestDriver::new(StageKind::Classify, move |input| {
            let UnitScope::Region(region_id) = input.unit.scope else {
                return Err(StageError::Rejected);
            };
            Ok(Box::new(ProposeKindOutcome { region_id, kind }))
        });
        let mut orchestrator = desk.orchestrator();
        orchestrator.register_shared(classify);
        let report = orchestrator
            .run_blocking(&mut desk.project, &RunOptions::default(), None)
            .unwrap();
        assert_eq!(report.executed, 4);
        assert_eq!(desk.issues(ids[0]), issues);
        // La otra está fuera de todo globo: no le falta ninguno con ningún tipo.
        assert_eq!(desk.issues(ids[1]), []);
    }
    desk.assert_nothing_left();
}

// ---------------------------------------------------------------------------
// Qué se repite

#[test]
fn a_moved_box_repeats_its_masks_and_the_bubbles_of_its_page() {
    let mut desk = Desk::completed(Found::Usable);
    let [speech, sound] = desk.regions(0);
    desk.move_to(speech.id(), MOVED);
    let report = desk.run();
    assert_eq!((report.executed, report.reused), (3, 7));
    assert_eq!(desk.vision.request(speech.id()).bbox, boxed(MOVED));
    let text = desk.vision.request(speech.id()).text_mask.unwrap();
    assert_eq!(
        text.extent(),
        desk.region(speech.id()).text_mask().value().unwrap().extent
    );
    assert_eq!(desk.vision.request(sound.id()).others, [boxed(MOVED)]);
    let expected = Work {
        detected: 0,
        masked: set([speech.id()]),
        segmented: set([speech.id(), sound.id()]),
    };
    assert_eq!(desk.vision.take(), expected);

    // Mover la otra solo repite sus máscaras y el globo de esta.
    desk.move_to(sound.id(), [110.0, 210.0, 50.0, 60.0]);
    desk.run();
    let expected = Work {
        masked: set([sound.id()]),
        ..expected
    };
    assert_eq!(desk.vision.take(), expected);
    desk.assert_nothing_left();
}

/// Otras confianzas repiten los globos, pero con las mismas máscaras no cambia nada más.
#[test]
fn a_new_detection_repeats_the_bubbles_only_if_it_changed() {
    let mut desk = Desk::completed(Found::Usable);
    desk.set_boxes(page_boxes(0.9, BUBBLE), "otra");
    assert_eq!(desk.run().executed, 2);
    assert_eq!(desk.vision.take().segmented, BTreeSet::new());

    let masks = |desk: &Desk| desk.regions(0).map(|region| region.bubble_mask().clone());
    let before = masks(&desk);
    desk.set_boxes(page_boxes(0.7, BUBBLE), "otra-2");
    let report = desk.run();
    assert_eq!((report.executed, report.reused), (6, 4));
    let work = desk.vision.take();
    assert_eq!((work.masked.len(), work.segmented.len()), (0, 4));
    assert_eq!(masks(&desk), before);
    desk.assert_nothing_left();

    let bubble = [12.0, 10.0, 100.0, 80.0];
    desk.set_boxes(page_boxes(0.7, bubble), "otra-3");
    assert_eq!(desk.run().executed, 6);
    let [speech, _] = desk.regions(0);
    let request = desk.vision.request(speech.id());
    assert_eq!(request.container, Some(boxed(bubble)));
    desk.vision.take();
    desk.assert_nothing_left();
}

// ---------------------------------------------------------------------------
// Texto fuera de un globo

/// Está fuera si ningún globo lo contiene y el detector no lo vio dentro de uno.
#[test]
fn a_text_is_loose_only_if_nothing_says_it_is_in_a_bubble() {
    let missing = &[Issue::MissingBubbleMask][..];
    let bubble = detection(DetectionClass::Bubble, 0.9, BUBBLE);
    for (class, in_bubble, outside) in [
        (DetectionClass::TextFree, false, true),
        (DetectionClass::TextFree, true, false),
        (DetectionClass::TextBubble, false, false),
        (DetectionClass::TextBubble, true, false),
    ] {
        for found in [Found::Nothing, Found::Provisional, Found::Usable] {
            let mut desk = Desk::new();
            desk.set_found(found);
            let mut boxes = vec![detection(class, 0.9, SPEECH)];
            boxes.extend(in_bubble.then_some(bubble));
            desk.set_boxes(boxes, "otra");
            desk.run();
            let id = desk.project.page(desk.pages[0]).unwrap().0.regions[0].id();
            assert_eq!(desk.outside(id), UnitResult::OutsideBubble(outside));
            desk.edit(
                id,
                RegionEdit::Kind(FieldEdit::Set(RegionKind::NarrationBox)),
            );
            desk.run();
            // Una máscara provisional sí dice que hay un globo.
            let expected = match found {
                Found::Usable => &[][..],
                Found::Nothing if outside => &[],
                _ => missing,
            };
            assert_eq!(desk.issues(id), expected, "{class:?} {in_bubble} {found:?}");
        }
    }
}

/// Descartar la máscara no llama al segmentador, pero sí dice si es un texto suelto.
#[test]
fn a_loose_text_without_its_mask_is_not_missing_a_bubble() {
    let mut desk = Desk::completed(Found::Provisional);
    let [speech, sound] = desk.regions(0).map(|region| region.id());
    for id in [speech, sound] {
        desk.edit(
            id,
            RegionEdit::Kind(FieldEdit::Set(RegionKind::DialogueBubble)),
        );
        assert_eq!(desk.issues(id), [Issue::MissingBubbleMask]);
        desk.edit(id, RegionEdit::BubbleMask(OptionalFieldEdit::Clear));
    }
    let report = desk.run();
    assert_eq!((report.executed, report.skipped), (2, 0));
    assert_eq!(desk.vision.take(), Work::default());
    assert_eq!(desk.outside(speech), UnitResult::OutsideBubble(false));
    assert_eq!(desk.outside(sound), UnitResult::OutsideBubble(true));
    assert_eq!(desk.issues(speech), [Issue::MissingBubbleMask]);
    assert_eq!(desk.issues(sound), []);
    desk.assert_nothing_left();

    // Si aparece un globo alrededor, le falta.
    let mut boxes = page_boxes(0.9, BUBBLE);
    boxes.push(detection(
        DetectionClass::Bubble,
        0.9,
        [100.0, 180.0, 90.0, 100.0],
    ));
    desk.set_boxes(boxes, "otra");
    desk.run();
    assert_eq!(desk.issues(sound), [Issue::MissingBubbleMask]);
    assert!(desk.region(sound).bubble_mask().is_cleared_by_human());
}

/// Una caja del editor no tiene una detección propia: cuenta dónde está.
#[test]
fn a_box_of_the_editor_is_loose_only_outside_every_bubble() {
    let mut desk = Desk::completed(Found::Nothing);
    for (bbox, outside, issues) in [
        ([10.0, 250.0, 30.0, 20.0], true, &[][..]),
        ([75.0, 60.0, 25.0, 20.0], false, &[Issue::MissingBubbleMask]),
    ] {
        let id = desk.create(bbox);
        desk.run();
        assert_eq!(desk.outside(id), UnitResult::OutsideBubble(outside));
        assert_eq!(desk.issues(id), issues);
    }
}

/// Sin detección no se sabe si hay un globo.
#[test]
fn without_a_detection_no_text_is_loose() {
    let mut desk = Desk::new();
    desk.set_found(Found::Nothing);
    desk.vision.detection_fails.store(true, Ordering::SeqCst);
    let id = desk.create(SOUND);
    assert_eq!(desk.run().failed, 2);
    assert_eq!(desk.outside(id), UnitResult::OutsideBubble(false));
    assert_eq!(desk.issues(id), [Issue::MissingBubbleMask]);
}

/// Lo que se sabía de la caja anterior ya no cuenta.
#[test]
fn a_loose_text_moved_into_a_bubble_is_missing_it_at_once() {
    let mut desk = Desk::completed(Found::Nothing);
    let [_, sound] = desk.regions(0).map(|region| region.id());
    let kind = RegionKind::DialogueBubble;
    desk.edit(sound, RegionEdit::Kind(FieldEdit::Set(kind)));
    assert_eq!(desk.issues(sound), []);
    desk.move_to(sound, [75.0, 60.0, 25.0, 20.0]);
    // El tipo lo decidió el editor con la otra caja.
    let issues = [Issue::MissingBubbleMask, Issue::StaleHumanField];
    assert_eq!(desk.issues(sound), issues);
    desk.run();
    assert_eq!(desk.outside(sound), UnitResult::OutsideBubble(false));
    assert_eq!(desk.issues(sound), issues);
}

/// Un proyecto de la versión anterior, con un resumen en la detección y nada en los
/// globos: solo se repiten los globos, y una vez.
#[test]
fn a_project_of_the_previous_version_only_repeats_its_bubbles() {
    let mut desk = Desk::completed(Found::Usable);
    let units = desk.project.unit_states().unwrap();
    edit_from_another_opening(&desk.root, move |writer| {
        for unit in units {
            let mut state = unit.state;
            let result = match (state.stage, &state.scope) {
                (StageKind::Detect, UnitScope::Page(_)) => UnitResult::Digest(hash(1)),
                (StageKind::BubbleSeg, _) => {
                    state.input_key = Some(hash(2));
                    UnitResult::None
                }
                _ => continue,
            };
            writer.put_unit_state(&state, &unit.outputs, result)?;
        }
        Ok(())
    });
    let report = desk.run();
    assert_eq!((report.executed, report.reused), (4, 6));
    let work = desk.vision.take();
    assert_eq!((work.detected, work.masked.len()), (0, 0));
    assert_eq!(work.segmented.len(), 4);
    desk.assert_nothing_left();
}

/// Un proyecto anterior no sabe si el texto está suelto hasta que repite la etapa.
#[test]
fn a_result_of_a_previous_version_does_not_say_that_a_text_is_loose() {
    let mut desk = Desk::completed(Found::Nothing);
    let [_, sound] = desk.regions(0).map(|region| region.id());
    desk.edit(
        sound,
        RegionEdit::Kind(FieldEdit::Set(RegionKind::DialogueBubble)),
    );
    assert_eq!(desk.issues(sound), []);
    let scope = UnitScope::Region(sound);
    let unit = desk.unit(StageKind::BubbleSeg, scope).unwrap();
    edit_from_another_opening(&desk.root, move |writer| {
        writer.put_unit_state(&unit.state, &unit.outputs, UnitResult::None)
    });
    assert_eq!(desk.issues(sound), [Issue::MissingBubbleMask]);
    // Con otra huella se repite y se sabe.
    desk.set_version("otra");
    desk.run();
    assert_eq!(desk.issues(sound), []);
}

// ---------------------------------------------------------------------------
// Decisiones del editor

#[test]
fn a_mask_of_the_editor_is_never_replaced() {
    let painted = |desk: &Desk| desk.painted(b"pintada", MaskExtent::FullPage);
    type Decide = fn(EditedMask) -> OptionalFieldEdit<EditedMask>;
    let decisions: [Decide; 3] = [
        OptionalFieldEdit::Set,
        |_| OptionalFieldEdit::Confirm,
        |_| OptionalFieldEdit::Clear,
    ];
    for decide in decisions {
        let mut desk = Desk::completed(Found::Usable);
        let [speech, sound] = desk.regions(0);
        let id = speech.id();
        let edit = decide(painted(&desk));
        desk.edit(id, RegionEdit::BubbleMask(edit));
        let decided = desk.region(id).bubble_mask().clone();
        assert!(decided.is_human_decision());
        // Sin máscara aún se mira si el texto está fuera de un globo.
        let skipped = !decided.is_cleared_by_human();
        assert_eq!(desk.run().skipped, usize::from(skipped));
        let status = if skipped {
            UnitStatus::Skipped
        } else {
            UnitStatus::Current
        };
        assert_eq!(desk.status(id), Some(status));

        // Ni con otra caja, ni con otros globos, ni con otro algoritmo.
        desk.move_to(id, MOVED);
        desk.set_boxes(page_boxes(0.8, [8.0, 8.0, 104.0, 84.0]), "otra");
        desk.set_version("otra");
        desk.set_found(Found::Nothing);
        desk.run();
        let work = desk.vision.take();
        assert_eq!(work.segmented.len(), 3);
        assert!(!work.segmented.contains(&id) && work.segmented.contains(&sound.id()));
        assert_eq!(desk.region(id).bubble_mask(), &decided);
        desk.assert_nothing_left();

        desk.set_found(Found::Usable);
        desk.edit(id, RegionEdit::BubbleMask(OptionalFieldEdit::Reactivate));
        desk.run();
        assert_eq!(desk.vision.take().segmented, set([id]));
        assert!(!desk.region(id).bubble_mask().is_human_decision());
        assert_eq!(desk.issues(id), []);
        desk.assert_nothing_left();
    }
}

#[test]
fn an_ignored_region_is_not_segmented() {
    let mut desk = Desk::completed(Found::Nothing);
    let [speech, sound] = desk.regions(0);
    let kind = |kind| RegionEdit::Kind(FieldEdit::Set(kind));
    desk.edit(sound.id(), kind(RegionKind::Ignore));
    desk.move_to(sound.id(), [110.0, 210.0, 50.0, 60.0]);
    let report = desk.run();
    // Sus dos máscaras.
    assert_eq!((report.skipped, report.blocked), (2, 0));
    assert_eq!(desk.vision.take().segmented, set([speech.id()]));

    // Al recuperarla como globo no le falta nada hasta que se calcula.
    desk.edit(sound.id(), kind(RegionKind::DialogueBubble));
    assert_eq!(desk.issues(sound.id()), []);
    desk.run();
    assert_eq!(desk.vision.take().segmented, set([sound.id()]));
    // Está fuera de todo globo.
    assert_eq!(desk.issues(sound.id()), []);
}

// ---------------------------------------------------------------------------
// Regiones sin detección

#[test]
fn a_region_of_the_editor_does_not_need_the_detection_of_its_page() {
    let mut desk = Desk::new();
    desk.vision.detection_fails.store(true, Ordering::SeqCst);
    desk.command(&EditorialCommand::CreateRegion {
        page: desk.pages[0],
        geometry: RegionGeometry::from_bbox(boxed(SPEECH)),
        kind: RegionKind::DialogueBubble,
    });
    let report = desk.run();
    assert_eq!((report.failed, report.executed, report.blocked), (2, 2, 0));
    let id = desk.project.page(desk.pages[0]).unwrap().0.regions[0].id();
    let request = desk.vision.request(id);
    assert_eq!((request.container, request.others.len()), (None, 0));
    assert!(request.text_mask.is_some());
    desk.vision.take();

    // En cuanto hay una detección, se usa.
    desk.vision.detection_fails.store(false, Ordering::SeqCst);
    desk.run();
    assert_eq!(
        desk.vision.request(id).container,
        Some(boxed(BUBBLE)),
        "la caja del editor también está en el globo"
    );
    desk.vision.take();
    desk.assert_nothing_left();

    // Si la siguiente falla, conserva la máscara y espera, en lugar de
    // sustituirla por otra calculada sin el globo.
    let mask = desk.region(id).bubble_mask().clone();
    desk.set_boxes(page_boxes(0.9, BUBBLE), "otra");
    desk.vision.detection_fails.store(true, Ordering::SeqCst);
    let report = desk.run();
    assert_eq!((report.failed, report.executed), (2, 0));
    assert!(desk.vision.take().segmented.is_empty());
    assert_eq!(desk.region(id).bubble_mask(), &mask);
}

// ---------------------------------------------------------------------------
// Interrupciones y recursos dañados

#[test]
fn a_cancelled_segmentation_is_not_saved_and_the_run_resumes_there() {
    let mut desk = Desk::new();
    let options = RunOptions::default();
    let cancel = options.cancellation();
    *desk.vision.during.lock().unwrap() = Some((None, Box::new(move || cancel.cancel())));
    let report = desk.run_with(&options);
    assert!(report.cancelled);
    assert_eq!(report.executed, 6);
    let work = desk.vision.take();
    assert_eq!(work.segmented.len(), 1);
    let first = *work.segmented.first().unwrap();
    assert!(desk.region(first).bubble_mask().is_unset());
    assert_eq!(desk.status(first), None);

    assert_eq!(desk.run().executed, 4);
    let work = desk.vision.take();
    assert_eq!((work.detected, work.masked.len()), (0, 0));
    assert_eq!(work.segmented.len(), 4);
    desk.assert_nothing_left();
}

/// El editor cambia la región mientras se calcula su globo: lo calculado se
/// descarta y no llega a guardarse.
#[test]
fn an_edit_during_the_segmentation_wins() {
    let edits: [fn(&mut TextRegion); 3] = [
        |region| region.bubble_mask_mut().clear_by_human(None),
        |region| {
            let geometry = RegionGeometry::from_bbox(boxed(MOVED));
            region.geometry_mut().set_by_human(geometry, None);
        },
        |region| region.text_mask_mut().clear_by_human(None),
    ];
    for (case, edit) in edits.into_iter().enumerate() {
        let mut desk = Desk::completed(Found::Usable);
        let [speech, _] = desk.regions(0);
        let id = speech.id();
        let root = desk.root.clone();
        let hook = move || {
            edit_from_another_opening(&root, |writer| {
                writer.update_region(id, |region| {
                    edit(region);
                    Ok(())
                })
            });
        };
        *desk.vision.during.lock().unwrap() = Some((Some(id), Box::new(hook)));
        // Lo que se está calculando se distingue de lo que había.
        desk.set_found(Found::Provisional);
        desk.set_version("otra");
        let report = desk.run();
        assert_eq!(report.failed, 0, "{case}");
        assert!(desk.vision.during.lock().unwrap().is_none(), "{case}");
        let times = |desk: &Desk| {
            let segmented = desk.vision.segmented.lock().unwrap();
            segmented.iter().filter(|one| one.region == id).count()
        };
        let after = desk.region(id);
        if case == 0 {
            // Al descartarla ya no se busca.
            assert_eq!((times(&desk), report.skipped), (1, 0));
            assert_eq!(desk.status(id), Some(UnitStatus::Current));
            assert!(after.bubble_mask().is_cleared_by_human());
            assert_eq!(desk.issues(id), [Issue::MissingBubbleMask]);
        } else {
            if case == 1 {
                // Con otra caja hay que buscar antes el texto: el globo lo espera
                // hasta la ejecución siguiente.
                assert_eq!(times(&desk), 1);
                assert_eq!(after.bubble_mask(), speech.bubble_mask());
                assert_ne!(desk.status(id), Some(UnitStatus::Current));
                desk.vision.segmented.lock().unwrap().clear();
                desk.run();
                assert_eq!(times(&desk), 1);
            } else {
                // Sin nada pendiente antes, se repite en la misma ejecución.
                assert_eq!(times(&desk), 2);
                let mut segmented = desk.vision.segmented.lock().unwrap();
                let first = segmented.iter().position(|one| one.region == id);
                assert!(segmented.remove(first.unwrap()).text_mask.is_some());
            }
            let request = desk.vision.request(id);
            let bbox = if case == 1 { MOVED } else { SPEECH };
            assert_eq!(request.bbox, boxed(bbox));
            assert_eq!(request.text_mask.is_some(), case == 1);
            assert_eq!(desk.status(id), Some(UnitStatus::Current));
            assert_ne!(desk.region(id).bubble_mask(), speech.bubble_mask());
        }
        desk.vision.take();
        desk.assert_nothing_left();
    }
}

/// Lo que se puede volver a calcular se repone antes de segmentar.
#[test]
fn lost_automatic_inputs_are_calculated_again() {
    for damage in [false, true] {
        let mut desk = Desk::completed(Found::Usable);
        let [speech, _] = desk.regions(0);
        let page = UnitScope::Page(desk.pages[0]);
        let detections = desk.unit(StageKind::Detect, page).unwrap().outputs[0];
        for asset in [detections, speech.text_mask().value().unwrap().asset] {
            let path = asset_ref_path(&desk.root, &asset);
            make_writable(&path);
            if damage {
                std::fs::write(&path, b"roto").unwrap();
            } else {
                std::fs::remove_file(&path).unwrap();
            }
        }
        desk.set_version("otra");
        let report = desk.run();
        assert_eq!((report.failed, report.executed), (0, 6));
        let work = desk.vision.take();
        assert_eq!((work.detected, work.masked), (1, set([speech.id()])));
        assert_eq!(work.segmented.len(), 4);
        assert_eq!(desk.issues(speech.id()), []);
        desk.assert_nothing_left();
    }
}

/// La propia máscara del globo se repone sin repetir nada más. La del editor no se
/// sustituye por una calculada.
#[test]
fn a_lost_bubble_mask_is_only_replaced_if_it_was_automatic() {
    for (damage, human) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut desk = Desk::completed(Found::Usable);
        let [speech, _] = desk.regions(0);
        let id = speech.id();
        if human {
            desk.edit(id, RegionEdit::BubbleMask(OptionalFieldEdit::Confirm));
            desk.run();
        }
        let before = desk.region(id).bubble_mask().clone();
        let asset = before.value().unwrap().asset;
        let path = asset_ref_path(&desk.root, &asset);
        make_writable(&path);
        if damage {
            std::fs::write(&path, b"roto").unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
        assert_eq!(desk.summary().pages[0].overview.assets.len(), 1);
        let report = desk.run();
        let work = desk.vision.take();
        assert_eq!((report.failed, work.detected, work.masked.len()), (0, 0, 0));
        assert_eq!(desk.region(id).bubble_mask(), &before);
        if human {
            assert_eq!(work.segmented, set([]));
            assert_eq!(desk.summary().pages[0].overview.assets.len(), 1);
        } else {
            assert_eq!(work.segmented, set([id]));
            assert!(desk.project.read_asset(&asset).is_ok());
            assert!(desk.summary().pages[0].overview.assets.is_empty());
        }
        desk.assert_nothing_left();
    }
}

/// El recurso coincide con su huella, así que no se da por perdido, pero su
/// contenido no sirve. Puede venir en un proyecto ajeno.
#[test]
fn intact_detections_with_invalid_content_fail_the_bubbles_of_their_page() {
    let other_page = PixelSize::new(WIDTH + 1, HEIGHT).unwrap();
    let foreign = PageDetections::new(other_page, page_boxes(0.9, BUBBLE)).unwrap();
    for bytes in [b"{}".to_vec(), foreign.encode().unwrap()] {
        let mut desk = Desk::completed(Found::Usable);
        let before = desk.regions(0);
        let page = desk.pages[0];
        let mut unit = desk.unit(StageKind::Detect, UnitScope::Page(page)).unwrap();
        let asset = desk.project.assets().publish(page, &bytes).unwrap();
        unit.outputs[0].fingerprint = asset.fingerprint();
        edit_from_another_opening(&desk.root, move |writer| {
            writer.confirm_asset(&asset)?;
            writer.put_unit_state(&unit.state, &unit.outputs, unit.result)
        });
        desk.set_version("otra");
        let report = desk.run();
        assert_eq!((report.failed, report.executed), (2, 2));
        let segmented = desk.vision.take().segmented;
        assert_eq!(segmented, set(desk.regions(1).map(|region| region.id())));
        assert_eq!(desk.regions(0), before);
        for region in before {
            assert_eq!(desk.status(region.id()), Some(UnitStatus::Failed));
        }
    }
}

/// La del editor no se puede reponer: la unidad falla y no se segmenta como si
/// no hubiera texto.
#[test]
fn an_unreadable_text_mask_of_the_editor_only_fails_its_bubble() {
    let whole = |bits: usize| {
        let page = PixelSize::new(WIDTH, HEIGHT).unwrap();
        assert_eq!(bits as u64, page.pixel_count());
        png(WIDTH, HEIGHT, 255)
    };
    let gray = whole((WIDTH * HEIGHT) as usize);
    for (bytes, lost) in [
        (b"no es un PNG".to_vec(), None),
        // No es de 1 bit.
        (gray, None),
        (b"borrada".to_vec(), Some(false)),
        (b"cambiada".to_vec(), Some(true)),
    ] {
        let mut desk = Desk::completed(Found::Usable);
        let [speech, sound] = desk.regions(0);
        let id = speech.id();
        let painted = desk.painted(&bytes, MaskExtent::FullPage);
        desk.edit(id, RegionEdit::TextMask(OptionalFieldEdit::Set(painted)));
        if let Some(changed) = lost {
            let mask = desk.region(id).text_mask().value().unwrap().asset;
            let path = asset_ref_path(&desk.root, &mask);
            make_writable(&path);
            if changed {
                std::fs::write(&path, b"otra cosa").unwrap();
            } else {
                std::fs::remove_file(&path).unwrap();
            }
        }
        desk.set_version("otra");
        let report = desk.run();
        assert_eq!((report.failed, report.executed), (1, 3));
        assert_eq!(desk.status(id), Some(UnitStatus::Failed));
        assert!(!desk.vision.take().segmented.contains(&id));
        assert_eq!(desk.region(id).bubble_mask(), speech.bubble_mask());
        assert_eq!(desk.status(sound.id()), Some(UnitStatus::Current));

        desk.edit(id, RegionEdit::TextMask(OptionalFieldEdit::Reactivate));
        assert_eq!(desk.run().failed, 0);
        assert_eq!(desk.vision.take().segmented, set([id]));
        desk.assert_nothing_left();
    }
}

#[test]
fn a_painted_text_mask_is_the_one_that_is_read() {
    let mut desk = Desk::completed(Found::Usable);
    let [speech, sound] = desk.regions(0);
    // La de otra región, que es un PNG del proyecto.
    let other = *sound.text_mask().value().unwrap();
    let bytes = desk.project.read_asset(&other.asset).unwrap();
    let painted = desk.painted(&bytes, other.extent);
    desk.edit(
        speech.id(),
        RegionEdit::TextMask(OptionalFieldEdit::Set(painted)),
    );
    let report = desk.run();
    assert_eq!((report.executed, report.skipped), (1, 1));
    let read = desk.vision.request(speech.id()).text_mask.unwrap();
    let page = PixelSize::new(WIDTH, HEIGHT).unwrap();
    let expected = filled(boxed(SOUND), page, true, MaskQuality::Usable);
    assert_eq!(read, expected.mask);
}

// ---------------------------------------------------------------------------
// Registro

#[test]
fn the_program_has_its_segmenter_without_any_model() {
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    let is_missing = |orchestrator: &Orchestrator| {
        orchestrator
            .unavailable_stages()
            .contains(&StageKind::BubbleSeg)
    };
    assert!(is_missing(&orchestrator));
    orchestrator.register_bubble_segmenter();
    assert!(!is_missing(&orchestrator));
    let version = orchestrator.config().version(StageKind::BubbleSeg).unwrap();
    assert_eq!(version.version, musubi_vision::BUBBLE_SEG_VERSION);
}
