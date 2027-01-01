//! Etapa `detect` con un detector falso, sobre proyectos importados de verdad
//! (§4.2, §4.4, §5, §6.4).

mod support;

use std::sync::Barrier;

use musubi_domain::stages::vision::{
    DetectInput, DetectOutput, Detection, DetectionClass, Detector, InvalidVisionInput,
    MaskProposal, TextMaskInput, VisionError,
};
use musubi_domain::{MaskBitmap, OwnedImage, PixelPoint, PixelRect};
use musubi_pipeline::DetectionSettings;
use musubi_pipeline::{
    DetectStage, EditorialCommand, FieldEdit, MAX_DETECTIONS_BYTES, OptionalFieldEdit,
    PageDetections, PageImageFailure, RegionEdit, WorkImageFailure,
};
use musubi_vision::detector::TEXT_MASK_VERSION;
use support::*;

const WIDTH: u32 = 200;
const HEIGHT: u32 = 300;
/// Gris de cada página de la entrada.
const GRAYS: [u8; 3] = [10, 60, 110];

const BUBBLE: [f32; 4] = [10.0, 10.0, 100.0, 80.0];
const SPEECH: [f32; 4] = [30.5, 30.0, 40.0, 25.0];
const SOUND: [f32; 4] = [120.0, 200.0, 50.0, 60.0];

type Failure = fn() -> VisionError;
type Hook = Box<dyn Fn() + Send + Sync>;
type MaskOf = fn(&TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError>;

/// Devuelve las cajas y máscaras que le indique la prueba y anota lo que se le
/// pide.
struct FakeDetector {
    boxes: Mutex<Vec<Detection>>,
    mask: Mutex<MaskOf>,
    without_model: AtomicBool,
    /// Ocurre durante el siguiente cálculo de una máscara.
    during_mask: Mutex<Option<Hook>>,
    during_detection: Mutex<Option<Hook>>,
    /// Página cuya detección falla, y cómo.
    failing: Mutex<Option<(PageId, Failure)>>,
    detected: Mutex<Vec<PageId>>,
    masked: Mutex<Vec<RegionId>>,
}

impl FakeDetector {
    /// Páginas detectadas y regiones con máscara calculada desde la última vez.
    fn take(&self) -> (Vec<PageId>, Vec<RegionId>) {
        let mut detected = std::mem::take(&mut *self.detected.lock().unwrap());
        let mut masked = std::mem::take(&mut *self.masked.lock().unwrap());
        detected.sort();
        masked.sort();
        (detected, masked)
    }
}

impl Detector for FakeDetector {
    fn detect(&self, input: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        self.detected.lock().unwrap().push(input.page_id);
        if let Some(hook) = self.during_detection.lock().unwrap().take() {
            hook();
        }
        if self.without_model.load(Ordering::SeqCst) {
            return Err(VisionError::ModelUnavailable);
        }
        assert!(GRAYS.contains(&input.image.data()[0]));
        if let Some((page, error)) = *self.failing.lock().unwrap()
            && page == input.page_id
        {
            return Err(error());
        }
        let detections = self.boxes.lock().unwrap().clone();
        Ok(DetectOutput { detections })
    }

    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        self.masked.lock().unwrap().push(input.region_id);
        if let Some(hook) = self.during_mask.lock().unwrap().take() {
            hook();
        }
        let mask = *self.mask.lock().unwrap();
        mask(input)
    }
}

fn found(class: DetectionClass, confidence: f32, bbox: [f32; 4]) -> Detection {
    let [x, y, width, height] = bbox;
    Detection {
        bbox: rect(x, y, width, height),
        class,
        confidence: Confidence::new(confidence).unwrap(),
        is_class_doubtful: false,
    }
}

/// Píxeles de la caja, sin salir de la página.
fn crop(bbox: Rect, page: PixelSize) -> PixelRect {
    let x = bbox.x() as u32;
    let y = bbox.y() as u32;
    let right = (bbox.right().ceil() as u32).min(page.width());
    let bottom = (bbox.bottom().ceil() as u32).min(page.height());
    let size = PixelSize::new(right - x, bottom - y).unwrap();
    PixelRect::new(PixelPoint { x, y }, size).unwrap()
}

/// Dibujo que depende de la posición en la página y de su gris.
fn is_text(x: u32, y: u32, gray: u8) -> bool {
    (x * 7 + y * 3 + u32::from(gray)) % 5 < 2
}

fn cropped(input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
    let page = input.image.size();
    let area = crop(input.bbox, page);
    Ok(Some(proposal(MaskExtent::Crop(area), page, input)))
}

fn whole_page(input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
    let page = input.image.size();
    Ok(Some(proposal(MaskExtent::FullPage, page, input)))
}

fn proposal(extent: MaskExtent, page: PixelSize, input: &TextMaskInput<'_>) -> MaskProposal {
    let (x0, y0, size) = match extent {
        MaskExtent::FullPage => (0, 0, page),
        MaskExtent::Crop(area) => (area.origin().x, area.origin().y, area.size()),
    };
    let gray = input.image.data()[0];
    let bits = (0..size.height())
        .flat_map(|y| (0..size.width()).map(move |x| is_text(x0 + x, y0 + y, gray)))
        .collect();
    MaskProposal {
        mask: MaskBitmap::new(extent, page, bits).unwrap(),
        quality: MaskQuality::Usable,
        confidence: Some(Confidence::new(0.75).unwrap()),
    }
}

/// Proyecto importado con tres páginas y su detector.
struct Desk {
    detector: Arc<FakeDetector>,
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
        for (number, gray) in GRAYS.iter().enumerate() {
            let page = png(WIDTH, HEIGHT, *gray);
            std::fs::write(input.join(format!("{number}.png")), page).unwrap();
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
        let pages = project
            .load()
            .unwrap()
            .0
            .pages
            .iter()
            .map(|page| page.page.id())
            .collect();
        let detector = FakeDetector {
            boxes: Mutex::new(vec![
                found(DetectionClass::TextFree, 0.5, SOUND),
                found(DetectionClass::Bubble, 0.95, BUBBLE),
                found(DetectionClass::TextBubble, 0.9, SPEECH),
            ]),
            mask: Mutex::new(cropped),
            without_model: AtomicBool::new(false),
            during_mask: Mutex::new(None),
            during_detection: Mutex::new(None),
            failing: Mutex::new(None),
            detected: Mutex::default(),
            masked: Mutex::default(),
        };
        Self {
            detector: Arc::new(detector),
            config: PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()),
            project,
            root,
            pages,
            _directory: directory,
        }
    }

    /// Con todo detectado y el registro del detector vacío.
    fn detected() -> Self {
        let mut desk = Self::new();
        let report = desk.run();
        assert_eq!(report.executed, 9, "{report:?}");
        desk.detector.take();
        desk
    }

    fn orchestrator(&self) -> Orchestrator {
        let mut orchestrator = Orchestrator::new(self.config.clone());
        orchestrator.register(DetectStage::new(self.detector.clone()));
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

    fn edit(&mut self, region: RegionId, edit: RegionEdit) {
        self.command(&EditorialCommand::EditRegion { region, edit });
    }

    fn region_ids(&self, page: PageId) -> Vec<RegionId> {
        let regions = self.project.page(page).unwrap().0.regions;
        regions.iter().map(TextRegion::id).collect()
    }

    fn command(&mut self, command: &EditorialCommand) {
        let seen = self.project.revisions().unwrap();
        self.orchestrator()
            .edit(&mut self.project, command, &seen)
            .unwrap();
    }

    fn move_to(&mut self, region: RegionId, bbox: [f32; 4]) {
        let [x, y, width, height] = bbox;
        let geometry = RegionGeometry::from_bbox(rect(x, y, width, height));
        self.edit(region, RegionEdit::Geometry(FieldEdit::Set(geometry)));
    }

    fn unit(&self, scope: UnitScope) -> Option<StoredUnit> {
        self.project
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| unit.state.stage == StageKind::Detect && unit.state.scope == scope)
    }

    fn status(&self, scope: UnitScope) -> Option<UnitStatus> {
        self.unit(scope).map(|unit| unit.state.status)
    }

    fn assert_nothing_left(&mut self) {
        let report = self.run();
        assert_eq!(self.detector.take(), (Vec::new(), Vec::new()));
        assert_eq!(report.reused + report.skipped, report.units.len());
    }

    /// La máscara guardada es la del dibujo del detector en esa zona.
    #[track_caller]
    fn assert_mask(&self, region: &TextRegion, extent: MaskExtent, gray: u8) {
        let mask = region.text_mask().value().expect("la región tiene máscara");
        assert_eq!(mask.extent, extent);
        assert_eq!(mask.asset.role, AssetRole::TextMask);
        assert_eq!(mask.page_id(), region.page_id());
        let png = self.project.read_asset(&mask.asset).unwrap();
        assert_eq!(png[24..26], [1, 0], "gris de 1 bit");
        let read = image::load_from_memory(&png).unwrap().into_luma8();
        let page = PixelSize::new(WIDTH, HEIGHT).unwrap();
        let size = extent.pixel_size(page);
        assert_eq!(read.dimensions(), (size.width(), size.height()));
        let (x0, y0) = match extent {
            MaskExtent::FullPage => (0, 0),
            MaskExtent::Crop(area) => (area.origin().x, area.origin().y),
        };
        for (x, y, pixel) in read.enumerate_pixels() {
            assert_eq!(pixel.0[0] == 255, is_text(x0 + x, y0 + y, gray));
        }
    }
}

/// Las dos versiones de `detect` salen de `musubi-vision`.
#[test]
fn the_default_versions_are_the_ones_of_the_detector() {
    for config in [
        PipelineConfig::default(),
        PipelineConfig::new(ConcurrencyLimits::new(1, 1).unwrap()),
    ] {
        assert_eq!(config.text_mask_version(), TEXT_MASK_VERSION);
        assert_ne!(config.text_mask_version(), OTHER_TEXT_MASK);
        assert_eq!(*config.detection(), DetectionSettings::default());
    }
}

fn page_size() -> PixelSize {
    PixelSize::new(WIDTH, HEIGHT).unwrap()
}

fn area([x, y, width, height]: [f32; 4]) -> MaskExtent {
    MaskExtent::Crop(crop(rect(x, y, width, height), page_size()))
}

// ---------------------------------------------------------------------------
// Resultado

#[test]
fn a_chapter_gets_its_regions_masks_and_detections() {
    let mut desk = Desk::new();
    desk.config = PipelineConfig::default();
    let report = desk.run();
    assert_eq!(report.executed, 9);
    for (index, gray) in GRAYS.into_iter().enumerate() {
        let [speech, sound] = desk.regions(index);
        for (region, bbox, confidence, kind) in [
            (&speech, SPEECH, 0.9, RegionKind::DialogueBubble),
            (&sound, SOUND, 0.5, RegionKind::SfxFloating),
        ] {
            let geometry = region.geometry();
            assert_eq!(geometry.provenance(), musubi_domain::Provenance::Model);
            assert_eq!(geometry.confidence().unwrap().value(), confidence);
            let [x, y, width, height] = bbox;
            assert_eq!(geometry.value().bbox(), rect(x, y, width, height));
            assert_eq!(*region.kind().value(), kind);
            assert_eq!(region.kind().provenance(), musubi_domain::Provenance::Model);
            assert_eq!(region.kind().confidence(), None);
            desk.assert_mask(region, area(bbox), gray);
            let mask = region.text_mask().tracked().unwrap();
            assert_eq!(mask.confidence().unwrap().value(), 0.75);
            assert_eq!(mask.provenance(), musubi_domain::Provenance::Heuristic);
        }
        let outputs = desk
            .unit(UnitScope::Page(desk.pages[index]))
            .unwrap()
            .outputs;
        let [stored] = outputs[..] else {
            panic!("la página produce un recurso");
        };
        assert_eq!(stored.role, AssetRole::Detections);
        let bytes = desk
            .project
            .read_asset_within(&stored, MAX_DETECTIONS_BYTES)
            .unwrap();
        let read = PageDetections::decode(&bytes, page_size()).unwrap();
        assert_eq!(
            read.detections(),
            [
                found(DetectionClass::Bubble, 0.95, BUBBLE),
                found(DetectionClass::TextBubble, 0.9, SPEECH),
                found(DetectionClass::TextFree, 0.5, SOUND),
            ]
        );
    }
    desk.detector.take();
    desk.assert_nothing_left();
    // Los recursos se conservan sanos al reabrir.
    let (_, assets) = Project::open(&desk.root).unwrap();
    assert!(assets.problems.is_empty(), "{assets:?}");
}

#[test]
fn boxes_that_overlap_or_touch_the_edge_have_their_own_mask() {
    let mut desk = Desk::new();
    let corner = [150.25, 260.5, 49.75, 39.5];
    let first = [20.0, 20.0, 60.0, 60.0];
    let second = [50.0, 50.0, 60.0, 60.0];
    *desk.detector.boxes.lock().unwrap() = [first, second, corner]
        .map(|bbox| found(DetectionClass::TextBubble, 0.9, bbox))
        .to_vec();
    assert_eq!(desk.run().executed, 12);
    let mut regions = desk.project.page(desk.pages[0]).unwrap().0.regions;
    regions.sort_by(|a, b| {
        let top = |region: &TextRegion| region.geometry().value().bbox().y();
        top(a).total_cmp(&top(b))
    });
    assert_eq!(regions.len(), 3);
    for (region, bbox) in regions.iter().zip([first, second, corner]) {
        desk.assert_mask(region, area(bbox), GRAYS[0]);
    }

    // Una máscara también puede cubrir la página entera.
    *desk.detector.mask.lock().unwrap() = whole_page;
    desk.config.set_text_mask_version(OTHER_TEXT_MASK);
    desk.run();
    for region in &regions {
        desk.assert_mask(&desk.region(region.id()), MaskExtent::FullPage, GRAYS[0]);
    }
}

/// Un detector que no cumple su contrato no deja nada a medias.
#[test]
fn an_output_that_does_not_fit_the_page_is_a_failure() {
    let mut desk = Desk::new();
    *desk.detector.boxes.lock().unwrap() =
        vec![found(DetectionClass::Bubble, 0.9, [150.0, 0.0, 60.0, 10.0])];
    let report = desk.run();
    assert_eq!((report.failed, report.executed), (3, 0));
    assert!(
        desk.project
            .page(desk.pages[0])
            .unwrap()
            .0
            .regions
            .is_empty()
    );

    let mut desk = Desk::detected();
    let before = desk.regions(0);
    *desk.detector.mask.lock().unwrap() = |input| {
        // Es de una página más grande.
        let page = PixelSize::new(WIDTH + 1, HEIGHT).unwrap();
        Ok(Some(proposal(MaskExtent::FullPage, page, input)))
    };
    desk.config.set_text_mask_version(OTHER_TEXT_MASK);
    let report = desk.run();
    assert_eq!((report.failed, report.executed), (6, 0));
    assert_eq!(desk.regions(0), before);
}

// ---------------------------------------------------------------------------
// Ediciones

#[test]
fn a_moved_box_only_repeats_its_mask() {
    let mut desk = Desk::detected();
    let [speech, sound] = desk.regions(0);
    let moved = [15.0, 40.0, 70.0, 33.0];
    desk.move_to(speech.id(), moved);
    let report = desk.run();
    assert_eq!(desk.detector.take(), (vec![], vec![speech.id()]));
    assert_eq!((report.executed, report.reused), (1, 8));
    let after = desk.region(speech.id());
    assert!(after.geometry().is_protected());
    desk.assert_mask(&after, area(moved), GRAYS[0]);
    assert_eq!(desk.region(sound.id()), sound);

    // Otra detección, con las cajas un poco corridas. La del editor se queda.
    let shifted = [122.0, 201.0, 50.0, 60.0];
    *desk.detector.boxes.lock().unwrap() = vec![
        found(DetectionClass::TextBubble, 0.8, [16.0, 41.0, 69.0, 33.0]),
        found(DetectionClass::TextFree, 0.6, shifted),
    ];
    desk.config
        .set_version(StageVersion::new(StageKind::Detect, "otra", "", "", ""));
    desk.run();
    let (detected, masked) = desk.detector.take();
    assert_eq!(detected.len(), 3);
    assert!(!masked.contains(&speech.id()));
    assert!(masked.contains(&sound.id()));
    let redetected = desk.region(speech.id());
    assert_eq!(redetected.geometry(), after.geometry());
    assert_eq!(redetected.text_mask(), after.text_mask());
    desk.assert_mask(&desk.region(sound.id()), area(shifted), GRAYS[0]);
    desk.assert_nothing_left();
}

/// Un texto borrado no vuelve aunque se repita la detección, ni pide trabajo;
/// deshacer el borrado o restaurarlo lo recupera (§4.4).
#[test]
fn an_archived_text_does_not_come_back_until_it_is_restored() {
    let mut desk = Desk::detected();
    let page = desk.pages[0];
    let [speech, sound] = desk.regions(0).map(|region| region.id());
    let detect_again = |desk: &mut Desk, version: &str| {
        desk.config
            .set_version(StageVersion::new(StageKind::Detect, version, "", "", ""));
        desk.run();
        let (detected, masked) = desk.detector.take();
        assert_eq!(detected.len(), 3);
        desk.assert_nothing_left();
        masked
    };
    desk.command(&EditorialCommand::ArchiveRegion(sound));
    // Corrida o igual, la detección coincide con lo que borró el editor.
    for (version, bbox) in [("otra", SOUND), ("otra-2", [122.0, 201.0, 50.0, 60.0])] {
        desk.detector.boxes.lock().unwrap()[0].bbox = {
            let [x, y, width, height] = bbox;
            rect(x, y, width, height)
        };
        assert!(!detect_again(&mut desk, version).contains(&sound));
        assert_eq!(desk.region_ids(page), [speech]);
        // Las demás páginas conservan los dos.
        assert_eq!(desk.regions(1).len(), 2);
    }

    desk.command(&EditorialCommand::RestoreRegion(sound));
    detect_again(&mut desk, "otra-3");
    assert_eq!(desk.regions(0).map(|region| region.id()), [speech, sound]);

    // Deshacer el borrado también lo recupera.
    desk.command(&EditorialCommand::ArchiveRegion(sound));
    let seen = desk.project.revisions().unwrap();
    let target = desk.project.next_edits().unwrap().0.undo.unwrap().revision;
    desk.orchestrator()
        .undo(&mut desk.project, target, &seen)
        .unwrap();
    detect_again(&mut desk, "otra-4");
    assert_eq!(desk.regions(0).map(|region| region.id()), [speech, sound]);
}

/// Aunque el editor lo haya corregido o dibujado y la detección de la página esté
/// por repetir o haya fallado: conserva el resultado anterior.
#[test]
fn a_corrected_text_archived_before_repeating_the_detection_does_not_come_back() {
    let pending: fn(&mut Desk) = |desk| {
        // Reactivar una caja corregida pide otra detección de la página.
        let [speech, _] = desk.regions(0).map(|region| region.id());
        desk.move_to(speech, [31.0, 30.0, 40.0, 25.0]);
        desk.run();
        desk.edit(speech, RegionEdit::Geometry(FieldEdit::Reactivate));
    };
    let failed: fn(&mut Desk) = |desk| {
        *desk.detector.failing.lock().unwrap() = Some((desk.pages[0], || {
            VisionError::Inference(AdapterFailure::Runtime)
        }));
        desk.config
            .set_version(StageVersion::new(StageKind::Detect, "otra", "", "", ""));
        desk.run();
        *desk.detector.failing.lock().unwrap() = None;
    };
    for (prepare, status) in [(pending, UnitStatus::Pending), (failed, UnitStatus::Failed)] {
        let mut desk = Desk::detected();
        let page = desk.pages[0];
        let [speech, sound] = desk.regions(0).map(|region| region.id());
        desk.move_to(sound, [121.0, 200.0, 50.0, 60.0]);
        desk.edit(
            sound,
            RegionEdit::Kind(FieldEdit::Set(RegionKind::BackgroundText)),
        );
        prepare(&mut desk);
        assert_eq!(desk.status(UnitScope::Page(page)), Some(status));
        desk.command(&EditorialCommand::ArchiveRegion(sound));
        desk.detector.take();
        desk.run();
        assert!(desk.detector.take().0.contains(&page), "{status:?}");
        assert_eq!(desk.region_ids(page), [speech], "{status:?}");
    }
}

/// El editor marcó tres textos con una caja y el detector los separa. Al borrarla,
/// la detección se repite y aparecen los tres (§4.4).
#[test]
fn archiving_a_box_that_the_detector_split_shows_its_texts() {
    let mut desk = Desk::new();
    let page = desk.pages[0];
    let third = found(DetectionClass::TextFree, 0.9, [40.0, 120.0, 40.0, 30.0]);
    desk.detector.boxes.lock().unwrap().push(third);
    desk.command(&EditorialCommand::CreateRegion {
        page,
        geometry: RegionGeometry::from_bbox(rect(20.0, 20.0, 160.0, 250.0)),
        kind: RegionKind::DialogueBubble,
    });
    let drawn = desk.region_ids(page);
    desk.run();
    assert_eq!(desk.region_ids(page), drawn);
    let conflicts = desk.project.conflicts(page).unwrap().0.regions;
    assert_eq!(conflicts[0].proposals.len(), 3);

    desk.command(&EditorialCommand::ArchiveRegion(drawn[0]));
    assert!(desk.region_ids(page).is_empty());
    desk.run();
    let found = desk.region_ids(page);
    assert_eq!(found.len(), 3);

    // Uno de los tres, borrado, ya no vuelve.
    desk.command(&EditorialCommand::ArchiveRegion(found[0]));
    desk.config
        .set_version(StageVersion::new(StageKind::Detect, "otra", "", "", ""));
    desk.run();
    assert_eq!(desk.region_ids(page), found[1..]);
}

/// Una de las partes choca también con otra caja del editor. Al borrar la dividida,
/// la otra parte aparece y la caja que queda sigue en conflicto.
#[test]
fn archiving_a_split_box_repeats_the_detection_though_another_stays_in_conflict() {
    let mut desk = Desk::new();
    let page = desk.pages[0];
    let part = [0.0, 0.0, 150.0, 85.0];
    *desk.detector.boxes.lock().unwrap() = vec![
        found(DetectionClass::TextFree, 0.9, part),
        found(DetectionClass::TextFree, 0.9, [0.0, 95.0, 150.0, 140.0]),
    ];
    let [split, below] = [[0.0, 0.0, 150.0, 200.0], [0.0, 200.0, 150.0, 40.0]].map(|bbox| {
        let before = desk.region_ids(page);
        let [x, y, width, height] = bbox;
        desk.command(&EditorialCommand::CreateRegion {
            page,
            geometry: RegionGeometry::from_bbox(rect(x, y, width, height)),
            kind: RegionKind::DialogueBubble,
        });
        let after = desk.region_ids(page);
        *after.iter().find(|id| !before.contains(id)).unwrap()
    });
    desk.run();
    let conflicts = |desk: &Desk| desk.project.conflicts(page).unwrap().0.regions;
    let [conflict] = &conflicts(&desk)[..] else {
        panic!("{:?}", conflicts(&desk));
    };
    assert_eq!(
        (conflict.existing.len(), conflict.proposals.len()),
        (2, 2),
        "{conflict:?}"
    );

    let scope = UnitScope::Page(page);
    desk.command(&EditorialCommand::ArchiveRegion(split));
    assert_eq!(desk.status(scope.clone()), Some(UnitStatus::Pending));
    // Rehacer el borrado también pide repetirla.
    for is_undo in [true, false] {
        let seen = desk.project.revisions().unwrap();
        let next = desk.project.next_edits().unwrap().0;
        let orchestrator = desk.orchestrator();
        if is_undo {
            let target = next.undo.unwrap().revision;
            orchestrator.undo(&mut desk.project, target, &seen).unwrap();
            desk.run();
            assert_eq!(desk.status(scope.clone()), Some(UnitStatus::Current));
        } else {
            let target = next.redo.unwrap().revision;
            orchestrator.redo(&mut desk.project, target, &seen).unwrap();
        }
    }
    assert_eq!(desk.status(scope), Some(UnitStatus::Pending));
    desk.run();
    let regions = desk.project.page(page).unwrap().0.regions;
    assert_eq!(regions.len(), 2);
    let created = regions.iter().find(|region| region.id() != below).unwrap();
    let [x, y, width, height] = part;
    assert_eq!(created.geometry().value().bbox(), rect(x, y, width, height));
    assert_eq!(conflicts(&desk)[0].existing, [below]);
}

/// Límite conocido (§4.4): cuenta la última caja, no la que propuso el detector.
#[test]
fn a_text_archived_after_moving_its_box_away_comes_back() {
    let mut desk = Desk::detected();
    let page = desk.pages[0];
    let [_, sound] = desk.regions(0).map(|region| region.id());
    desk.move_to(sound, [20.0, 220.0, 40.0, 40.0]);
    desk.command(&EditorialCommand::ArchiveRegion(sound));
    desk.config
        .set_version(StageVersion::new(StageKind::Detect, "otra", "", "", ""));
    desk.run();
    let regions = desk.region_ids(page);
    assert!(regions.len() == 2 && !regions.contains(&sound));
}

/// Lo que se dibuja y se borra antes de la primera detección no la tapa; después,
/// sí.
#[test]
fn a_drawn_text_archived_before_the_first_detection_can_still_be_found() {
    let mut desk = Desk::new();
    let page = desk.pages[0];
    let draw = |desk: &mut Desk, [x, y, width, height]: [f32; 4]| {
        let before = desk.region_ids(page);
        desk.command(&EditorialCommand::CreateRegion {
            page,
            geometry: RegionGeometry::from_bbox(rect(x, y, width, height)),
            kind: RegionKind::SfxFloating,
        });
        let after = desk.region_ids(page);
        *after.iter().find(|id| !before.contains(id)).unwrap()
    };
    let drawn = draw(&mut desk, SOUND);
    desk.command(&EditorialCommand::ArchiveRegion(drawn));
    desk.run();
    let detected = desk.region_ids(page);
    assert_eq!(detected.len(), 2);

    let elsewhere = [20.0, 220.0, 40.0, 40.0];
    let drawn = draw(&mut desk, elsewhere);
    desk.command(&EditorialCommand::ArchiveRegion(drawn));
    let found = found(DetectionClass::TextFree, 0.9, elsewhere);
    desk.detector.boxes.lock().unwrap().push(found);
    desk.config
        .set_version(StageVersion::new(StageKind::Detect, "otra", "", "", ""));
    desk.run();
    assert_eq!(desk.region_ids(page), detected);
    // En las demás páginas sí aparece.
    assert_eq!(desk.region_ids(desk.pages[1]).len(), 3);
}

#[test]
fn without_a_usable_mask_the_previous_one_is_withdrawn() {
    let mut desk = Desk::detected();
    let [speech, _] = desk.regions(0);
    *desk.detector.mask.lock().unwrap() = |_| Ok(None);
    desk.move_to(speech.id(), [15.0, 40.0, 70.0, 33.0]);
    assert_eq!(desk.run().executed, 1);
    let after = desk.region(speech.id());
    assert!(after.text_mask().is_unset());
    // La incidencia no se guarda: se calcula al leer (`tests/bubble_seg.rs`).
    assert!(after.issues().is_empty());
    let scope = UnitScope::Region(speech.id());
    assert_eq!(desk.status(scope), Some(UnitStatus::Current));
    desk.detector.take();
    desk.assert_nothing_left();
}

#[test]
fn a_mask_decided_by_the_editor_is_not_calculated_until_it_is_released() {
    for edit in [OptionalFieldEdit::Confirm, OptionalFieldEdit::Clear] {
        let mut desk = Desk::detected();
        let [speech, _] = desk.regions(0);
        let scope = UnitScope::Region(speech.id());
        desk.edit(speech.id(), RegionEdit::TextMask(edit.clone()));
        let decided = desk.region(speech.id()).text_mask().clone();
        let report = desk.run();
        assert_eq!(report.skipped, 1, "{edit:?}");
        assert_eq!(desk.status(scope.clone()), Some(UnitStatus::Skipped));

        // Ni con otra caja ni con otro algoritmo.
        let moved = [15.0, 40.0, 70.0, 33.0];
        desk.move_to(speech.id(), moved);
        desk.config.set_text_mask_version(OTHER_TEXT_MASK);
        desk.run();
        let (detected, masked) = desk.detector.take();
        assert_eq!(detected, []);
        assert_eq!(masked.len(), 5, "las de las demás regiones");
        assert!(!masked.contains(&speech.id()));
        assert_eq!(desk.region(speech.id()).text_mask(), &decided);
        desk.assert_nothing_left();

        desk.edit(
            speech.id(),
            RegionEdit::TextMask(OptionalFieldEdit::Reactivate),
        );
        desk.run();
        assert_eq!(desk.detector.take(), (vec![], vec![speech.id()]));
        let released = desk.region(speech.id());
        assert!(!released.text_mask().is_human_decision());
        desk.assert_mask(&released, area(moved), GRAYS[0]);
        assert_eq!(desk.status(scope), Some(UnitStatus::Current));
        desk.assert_nothing_left();
    }
}

#[test]
fn an_ignored_region_has_no_mask_work_and_does_not_block_the_page() {
    let mut desk = Desk::detected();
    let [_, sound] = desk.regions(0);
    desk.edit(
        sound.id(),
        RegionEdit::Kind(FieldEdit::Set(RegionKind::Ignore)),
    );
    desk.move_to(sound.id(), [100.0, 150.0, 60.0, 70.0]);
    // Las etapas que leen la máscara no esperan a una unidad omitida.
    let mut orchestrator = desk.orchestrator();
    let readers: Vec<_> = [StageKind::BubbleSeg, StageKind::Classify, StageKind::Clean]
        .into_iter()
        .map(|stage| TestDriver::new(stage, |_| noop()))
        .collect();
    for reader in &readers {
        orchestrator.register_shared(reader.clone());
    }
    let report = orchestrator
        .run_blocking(&mut desk.project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!((report.skipped, report.blocked), (1, 0));
    assert_eq!(readers.iter().map(|r| r.calls()).sum::<usize>(), 6 + 6 + 3);
    assert_eq!(desk.detector.take(), (vec![], vec![]));
    assert_eq!(desk.region(sound.id()).text_mask(), sound.text_mask());

    desk.edit(
        sound.id(),
        RegionEdit::Kind(FieldEdit::Set(RegionKind::SfxFloating)),
    );
    desk.run();
    assert_eq!(desk.detector.take(), (vec![], vec![sound.id()]));
    let extent = area([100.0, 150.0, 60.0, 70.0]);
    desk.assert_mask(&desk.region(sound.id()), extent, GRAYS[0]);
}

/// El editor cambia la región mientras se calcula su máscara: lo calculado se
/// descarta y vale lo que él dejó.
#[test]
fn an_edit_during_the_calculation_wins() {
    let mut desk = Desk::detected();
    let [speech, _] = desk.regions(0);
    let id = speech.id();
    let during = |desk: &Desk, edit: fn(&mut TextRegion)| {
        let root = desk.root.clone();
        *desk.detector.during_mask.lock().unwrap() = Some(Box::new(move || {
            edit_from_another_opening(&root, |writer| {
                writer.update_region(id, |region| {
                    edit(region);
                    Ok(())
                })
            });
        }));
    };
    during(&desk, |region| {
        let bbox = rect(60.0, 70.0, 30.0, 20.0);
        region
            .geometry_mut()
            .set_by_human(RegionGeometry::from_bbox(bbox), None);
    });
    desk.move_to(id, [15.0, 40.0, 70.0, 33.0]);
    desk.run();
    assert_eq!(desk.detector.take(), (vec![], vec![id, id]));
    let extent = area([60.0, 70.0, 30.0, 20.0]);
    desk.assert_mask(&desk.region(id), extent, GRAYS[0]);

    during(&desk, |region| region.text_mask_mut().clear_by_human(None));
    desk.move_to(id, [15.0, 40.0, 70.0, 33.0]);
    let report = desk.run();
    assert_eq!(desk.detector.take(), (vec![], vec![id]));
    assert_eq!(report.skipped, 1);
    assert!(desk.region(id).text_mask().is_cleared_by_human());
    desk.assert_nothing_left();
}

/// Lo que el editor mueve en otras regiones, de la misma página o de otra, llega
/// a las que aún esperan en la misma ejecución, y no se repite ningún cálculo.
#[test]
fn an_edit_reaches_the_regions_that_are_still_waiting() {
    for limits in [[1, 1], [2, 2]] {
        let mut desk = Desk::detected();
        let [pages, tasks] = limits;
        desk.config
            .set_limits(ConcurrencyLimits::new(pages, tasks).unwrap());
        desk.config.set_text_mask_version(OTHER_TEXT_MASK);
        let moved = [desk.regions(0)[1].id(), desk.regions(2)[0].id()];
        let bbox = [15.0, 40.0, 70.0, 33.0];
        let root = desk.root.clone();
        *desk.detector.during_mask.lock().unwrap() = Some(Box::new(move || {
            edit_from_another_opening(&root, |writer| {
                for region in moved {
                    let [x, y, width, height] = bbox;
                    let geometry = RegionGeometry::from_bbox(rect(x, y, width, height));
                    writer.update_region(region, |region| {
                        region.geometry_mut().set_by_human(geometry, None);
                        Ok(())
                    })?;
                }
                Ok(())
            });
        }));
        let report = desk.run();
        assert_eq!((report.executed, report.failed), (6, 0), "{limits:?}");
        let (_, masked) = desk.detector.take();
        let all: BTreeSet<_> = masked.iter().collect();
        assert_eq!((masked.len(), all.len()), (6, 6), "{limits:?}");
        for (region, gray) in moved.into_iter().zip([GRAYS[0], GRAYS[2]]) {
            desk.assert_mask(&desk.region(region), area(bbox), gray);
        }
        desk.assert_nothing_left();
    }
}

// ---------------------------------------------------------------------------
// Interrupciones y fallos

#[test]
fn a_cancelled_run_is_resumed_without_repeating_work() {
    let mut desk = Desk::new();
    // Se cancela durante la detección de la primera página: no se guarda.
    let options = RunOptions::default();
    let cancel = options.cancellation();
    *desk.detector.during_detection.lock().unwrap() = Some(Box::new(move || cancel.cancel()));
    let report = desk.run_with(&options);
    assert!(report.cancelled);
    assert_eq!(report.executed, 0);
    let (first, _) = desk.detector.take();
    assert_eq!(first.len(), 1);
    assert_eq!(desk.status(UnitScope::Page(first[0])), None);

    // Y durante la primera máscara, que sigue a la detección de su página.
    let options = RunOptions::default();
    let cancel = options.cancellation();
    *desk.detector.during_mask.lock().unwrap() = Some(Box::new(move || cancel.cancel()));
    let report = desk.run_with(&options);
    assert!(report.cancelled);
    assert_eq!(report.executed, 1);
    let (detected, masked) = desk.detector.take();
    assert_eq!((detected.len(), masked.len()), (1, 1));

    assert_eq!(desk.run().executed, 8);
    let (detected, masked) = desk.detector.take();
    assert_eq!((detected.len(), masked.len()), (2, 6));
    desk.assert_nothing_left();
}

#[test]
fn a_missing_model_is_not_a_failure_of_the_pages() {
    let mut desk = Desk::detected();
    let [speech, sound] = desk.regions(0);
    // Una caja del editor no necesita el modelo; la automática espera a la
    // detección.
    desk.move_to(speech.id(), [15.0, 40.0, 70.0, 33.0]);
    desk.config
        .set_version(StageVersion::new(StageKind::Detect, "otra", "", "", ""))
        .set_text_mask_version(OTHER_TEXT_MASK);
    desk.detector.without_model.store(true, Ordering::SeqCst);
    let events = EventLog::default();
    let report = desk
        .orchestrator()
        .run_blocking(&mut desk.project, &RunOptions::default(), Some(&events))
        .unwrap();
    let (detected, masked) = desk.detector.take();
    assert_eq!(detected.len(), 1, "no se intenta en cada página");
    assert_eq!(masked, [speech.id()]);
    assert_eq!((report.model_unavailable, report.failed), (3, 0));
    assert_eq!((report.executed, report.blocked), (1, 5));
    assert_eq!(report.units.len(), 9);
    for page in desk.pages.clone() {
        let key = unit_key(StageKind::Detect, UnitScope::Page(page));
        assert_eq!(
            events.of(&key).last(),
            Some(&UnitProgress::ModelUnavailable)
        );
        assert_eq!(
            report.outcome_for(&key),
            Some(UnitOutcome::ModelUnavailable)
        );
        // Conserva lo que tenía.
        assert_eq!(desk.status(key.scope), Some(UnitStatus::Stale));
    }
    assert_eq!(desk.region(sound.id()), sound);

    // Con el modelo se sigue donde se quedó.
    desk.detector.without_model.store(false, Ordering::SeqCst);
    let report = desk.run();
    assert_eq!((report.executed, report.reused), (8, 1));
    desk.detector.take();
    desk.assert_nothing_left();
}

/// También si lo piden dos hilos a la vez.
#[test]
fn a_missing_model_stops_every_page_in_flight() {
    let mut desk = Desk::new();
    desk.config
        .set_limits(ConcurrencyLimits::new(2, 2).unwrap());
    desk.detector.without_model.store(true, Ordering::SeqCst);
    let report = desk.run();
    assert_eq!(report.model_unavailable, 3);
    assert!(desk.detector.take().0.len() <= 2);
    assert!(stage_units(&desk.project).is_empty());
}

/// Un fallo del modelo, o una página que no admite, no afecta a las demás.
#[test]
fn a_failed_detection_only_fails_its_page_and_is_the_only_one_retried() {
    let inference = || VisionError::Inference(AdapterFailure::Runtime);
    let too_large = || VisionError::InvalidInput(InvalidVisionInput::ImageTooLarge);
    for error in [inference as Failure, too_large] {
        let mut desk = Desk::new();
        let failing = desk.pages[1];
        *desk.detector.failing.lock().unwrap() = Some((failing, error));
        let report = desk.run();
        assert_eq!((report.failed, report.model_unavailable), (1, 0));
        assert_eq!(report.executed, 6);
        // Solo el tamaño se distingue: repetir no lo resuelve.
        let is_too_large = matches!(error(), VisionError::InvalidInput(_));
        for unit in &report.units {
            let expected = is_too_large && unit.key.scope == UnitScope::Page(failing);
            assert_eq!(unit.too_large, expected);
        }
        assert_eq!(
            desk.status(UnitScope::Page(failing)),
            Some(UnitStatus::Failed)
        );
        let content = desk.project.page(failing).unwrap().0;
        assert!(content.regions.is_empty());
        for (page, gray) in [(0, GRAYS[0]), (2, GRAYS[2])] {
            let [speech, sound] = desk.regions(page);
            desk.assert_mask(&speech, area(SPEECH), gray);
            desk.assert_mask(&sound, area(SOUND), gray);
        }
        let (detected, masked) = desk.detector.take();
        assert_eq!((detected.len(), masked.len()), (3, 4));

        *desk.detector.failing.lock().unwrap() = None;
        let report = desk.run();
        assert_eq!((report.failed, report.executed), (0, 3));
        assert!(!report.units.iter().any(|unit| unit.too_large));
        let (detected, masked) = desk.detector.take();
        assert_eq!((detected, masked.len()), (vec![failing], 2));
        desk.assert_nothing_left();
    }
}

#[test]
fn a_damaged_source_only_fails_its_page() {
    let mut desk = Desk::new();
    let damaged = desk.pages[1];
    let source = *desk.project.page(damaged).unwrap().0.page.source();
    let path = asset_ref_path(&desk.root, &source);
    make_writable(&path);
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() / 2;
    bytes[last] ^= 0xff;
    std::fs::write(&path, bytes).unwrap();
    let report = desk.run();
    assert_eq!((report.failed, report.executed), (1, 6));
    assert_eq!(
        desk.status(UnitScope::Page(damaged)),
        Some(UnitStatus::Failed)
    );
    assert!(!desk.detector.take().0.contains(&damaged));
}

/// El límite se comprueba con el tamaño del archivo, antes de leerlo: si se
/// leyera, el error sería el de un recurso dañado.
#[test]
fn an_image_file_that_is_too_large_is_not_read() {
    let mut desk = Desk::new();
    let page = desk.pages[1];
    let source = *desk.project.page(page).unwrap().0.page.source();
    let path = asset_ref_path(&desk.root, &source);
    make_writable(&path);
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_len(257 * 1024 * 1024 + 1).unwrap();
    drop(file);
    let seen = Arc::new(Mutex::new(None));
    let handler_seen = Arc::clone(&seen);
    let driver = TestDriver::new(StageKind::PanelsOrder, move |input| {
        if input.unit.scope == UnitScope::Page(page) {
            let error = input.page_image(page).unwrap_err();
            *handler_seen.lock().unwrap() = Some(error);
            return Err(error);
        }
        noop()
    });
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    orchestrator.register_shared(driver);
    let report = orchestrator
        .run_blocking(&mut desk.project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!((report.failed, report.executed), (1, 2));
    let expected = WorkImageFailure::Rejected(PageImageFailure::TooLarge);
    assert_eq!(*seen.lock().unwrap(), Some(StageError::PageImage(expected)));
}

/// Imágenes que el proyecto puede traer de otra persona.
#[test]
fn an_unusable_image_is_an_error_without_paths() {
    let size = dimensions();
    let (width, height) = (size.work().width(), size.work().height());
    let good = png(width, height, 10);
    let mut transparent = Vec::new();
    image::RgbaImage::new(width, height)
        .write_to(
            &mut std::io::Cursor::new(&mut transparent),
            image::ImageFormat::Png,
        )
        .unwrap();
    for (source, expected) in [
        (
            b"no es un PNG".to_vec(),
            WorkImageFailure::Rejected(PageImageFailure::NotPng),
        ),
        (
            png(width, height + 1, 10),
            WorkImageFailure::Rejected(PageImageFailure::WrongSize),
        ),
        (good[..good.len() - 40].to_vec(), WorkImageFailure::Damaged),
        (transparent, WorkImageFailure::UnsupportedFormat),
    ] {
        let mut fx = fixture_with_parts(StyleGuide::default(), [size, size], &source, &good);
        let p1 = fx.page_ids[0];
        let seen = Arc::new(Mutex::new(None));
        let handler_seen = Arc::clone(&seen);
        let driver = TestDriver::new(StageKind::PanelsOrder, move |input| {
            if input.unit.scope != UnitScope::Page(p1) {
                return noop();
            }
            let error = input.page_image(p1).unwrap_err();
            *handler_seen.lock().unwrap() = Some(error);
            Err(error)
        });
        let mut orchestrator = Orchestrator::new(PipelineConfig::default());
        orchestrator.register_shared(driver);
        let report = orchestrator
            .run_blocking(fx.project_mut(), &RunOptions::default(), None)
            .unwrap();
        assert_eq!((report.failed, report.executed), (1, 1));
        let error = seen.lock().unwrap().unwrap();
        assert_eq!(error, StageError::PageImage(expected));
        let shown = format!("{error} {error:?}");
        let id = p1.to_string();
        assert!(!shown.contains("musubi") && !shown.contains(&id), "{shown}");
    }
}

// ---------------------------------------------------------------------------
// Imágenes compartidas

type ReadImages = Arc<Mutex<Vec<(PageId, Arc<OwnedImage>)>>>;

/// Pide la imagen de su página en cada región y anota las que recibe.
fn image_reader(images: &ReadImages) -> Arc<TestDriver> {
    let images = Arc::clone(images);
    TestDriver::new(StageKind::Ocr, move |input| {
        let UnitScope::Region(region) = input.unit.scope else {
            return Err(StageError::Rejected);
        };
        let page = input
            .chapter
            .pages
            .iter()
            .find(|page| page.regions.iter().any(|other| other.id() == region))
            .unwrap()
            .page
            .id();
        // Varios hilos a la vez.
        let start = Barrier::new(4);
        let read: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        input.page_image(page).unwrap()
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        images
            .lock()
            .unwrap()
            .extend(read.into_iter().map(|image| (page, image)));
        noop()
    })
}

#[test]
fn a_page_is_decoded_once_for_all_its_regions() {
    let mut desk = Desk::detected();
    let images = ReadImages::default();
    let reader = image_reader(&images);
    let mut orchestrator = Orchestrator::new(desk.config.clone());
    orchestrator.register_shared(reader.clone());
    orchestrator
        .run_blocking(&mut desk.project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!(reader.calls(), 6);
    let images = images.lock().unwrap();
    assert_eq!(images.len(), 24);
    for (page, image) in images.iter() {
        assert_eq!(image.size(), page_size());
        for (other_page, other) in images.iter() {
            assert_eq!(page == other_page, Arc::ptr_eq(image, other));
        }
    }
}

/// Solo se conserva una imagen por página en vuelo.
#[test]
fn the_images_kept_are_bounded_by_the_pages_in_flight() {
    for (limit, decoded_again) in [(1, true), (2, false)] {
        let mut desk = Desk::detected();
        let [first, second, _] = desk.pages[..] else {
            panic!("hay tres páginas");
        };
        let alive = Arc::new(Mutex::new(Vec::new()));
        let handler_alive = Arc::clone(&alive);
        let driver = TestDriver::new(StageKind::PanelsOrder, move |input| {
            if input.unit.scope == UnitScope::Page(first) {
                let kept = Arc::downgrade(&input.page_image(first)?);
                input.page_image(second)?;
                *handler_alive.lock().unwrap() = vec![kept.upgrade().is_none()];
            }
            noop()
        });
        let mut orchestrator = Orchestrator::new(PipelineConfig::new(
            ConcurrencyLimits::new(limit, 1).unwrap(),
        ));
        orchestrator.register_shared(driver);
        orchestrator
            .run_blocking(&mut desk.project, &RunOptions::default(), None)
            .unwrap();
        assert_eq!(*alive.lock().unwrap(), [decoded_again], "{limit}");
    }
}

/// Al terminar se suelta el bloqueo de los recursos.
#[test]
fn the_reader_does_not_outlive_the_run() {
    let mut desk = Desk::detected();
    desk.project.remove_orphans().unwrap();
}
