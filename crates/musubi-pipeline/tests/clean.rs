//! Etapa `clean` con un relleno falso y muy visible, sobre proyectos importados de verdad:
//! qué se limpia, qué se protege y por qué se conservó algo (§4.4, §5, §6.4).

mod support;

use std::io::Cursor;

use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, ClassifyInput, DetectInput, DetectOutput, Detection,
    DetectionClass, Detector, InpaintInput, InpaintOutput, Inpainter, KindProposal, MaskProposal,
    RegionClassifier, TextMaskInput, VisionError,
};
use musubi_domain::{Issue, MaskBitmap, OwnedImage, PixelFormat, PixelPoint, PixelRect, Review};
use musubi_pipeline::{
    BubbleSegStage, ClassifyStage, CleanStage, DetectStage, EditOutcome, EditedMask, EditedPatch,
    EditorialCommand, EffectiveClassificationStage, FieldEdit, FillOutcome, InpaintSettings,
    OptionalFieldEdit, PatchFailure, ProjectSummary, QueueItem, QueueTarget, RegionEdit,
    ReviewTarget,
};
use musubi_store::{CheckDepth, Revisions};
use support::*;

type Box4 = [u32; 4];

const WIDTH: u32 = 240;
const HEIGHT: u32 = 320;

/// Un globo con su texto. Las letras ocupan la mitad central de la caja.
const BUBBLE: Box4 = [20, 20, 120, 100];
const SPEECH: Box4 = [40, 40, 60, 40];
/// Una onomatopeya sobre el globo: su caja tapa letras del texto, y sus letras, solo el
/// margen que se dilata.
const SOUND: Box4 = [75, 40, 60, 60];
/// Otro globo, lejos de los anteriores.
const OTHER_BUBBLE: Box4 = [20, 180, 120, 100];
const OTHER_SPEECH: Box4 = [40, 200, 60, 40];

/// Lo que se dilata una máscara a 300 ppp.
const MARGIN: u32 = 3;

/// Con esto pinta el relleno. La página no lo usa.
const PAINT: [u8; 3] = [255, 0, 254];

const USABLE: MaskQuality = MaskQuality::Usable;
const PROVISIONAL: MaskQuality = MaskQuality::Provisional;

const TEXT_MISSING: &[Issue] = &[Issue::MissingTextMask];
const BUBBLE_MISSING: &[Issue] = &[Issue::MissingBubbleMask];
const OVERLAP: &[Issue] = &[Issue::ProtectedArtOverlap];
const FAILED: &[Issue] = &[Issue::InpaintFailed];

fn boxed([x, y, width, height]: Box4) -> Rect {
    rect(x as f32, y as f32, width as f32, height as f32)
}

fn letters([x, y, width, height]: Box4) -> Box4 {
    [x + width / 4, y + height / 4, width / 2, height / 2]
}

fn page_size() -> PixelSize {
    PixelSize::new(WIDTH, HEIGHT).unwrap()
}

fn crop([x, y, width, height]: Box4) -> PixelRect {
    PixelRect::new(PixelPoint { x, y }, PixelSize::new(width, height).unwrap()).unwrap()
}

// ---------------------------------------------------------------------------
// Página dibujada

/// Valores que cambian de un píxel a otro y nunca son los de [`PAINT`].
fn drawn(format: PixelFormat) -> Vec<u8> {
    let channels = format.channels() as u32;
    (0..HEIGHT)
        .flat_map(|y| (0..WIDTH).map(move |x| (x, y)))
        .flat_map(|(x, y)| (0..channels).map(move |c| (x * 7 + y * 13 + c * 29 + x * y) % 200 + 20))
        .map(|value| value as u8)
        .collect()
}

/// Píxeles por metro de 150 ppp.
const PER_METER_150_DPI: u32 = 5906;

/// PNG de la página. Sin resolución, la importación supone 300 ppp.
fn encoded(format: PixelFormat, pixels: &[u8], per_meter: Option<u32>) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, WIDTH, HEIGHT);
    encoder.set_color(match format {
        PixelFormat::Rgb8 => png::ColorType::Rgb,
        _ => png::ColorType::Grayscale,
    });
    encoder.set_pixel_dims(per_meter.map(|pixels| png::PixelDimensions {
        xppu: pixels,
        yppu: pixels,
        unit: png::Unit::Meter,
    }));
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

/// PNG de 1 bit de una máscara pintada por el editor.
fn mask_png(size: PixelSize, is_set: impl Fn(u32, u32) -> bool) -> Vec<u8> {
    let (width, height) = (size.width(), size.height());
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::One);
    let row = width.div_ceil(8);
    let mut packed = vec![0_u8; (row * height) as usize];
    for (x, y) in (0..height).flat_map(|y| (0..width).map(move |x| (x, y))) {
        if is_set(x, y) {
            packed[(y * row + x / 8) as usize] |= 0x80 >> (x % 8);
        }
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&packed).unwrap();
    writer.finish().unwrap();
    bytes
}

// ---------------------------------------------------------------------------
// Adaptadores

/// Un texto de la página: lo que dicen de él los adaptadores.
#[derive(Clone)]
struct Text {
    bbox: Box4,
    class: DetectionClass,
    kind: RegionKind,
    doubt: bool,
    /// Recorte de la máscara de texto, si es mayor que las letras.
    crop: Option<Box4>,
    /// Lo que marca cada máscara, y su calidad. `None` si no se encuentra.
    text: Option<(Box4, MaskQuality)>,
    bubble: Option<(Box4, MaskQuality)>,
}

fn speech(bbox: Box4, bubble: Box4) -> Text {
    Text {
        bbox,
        class: DetectionClass::TextBubble,
        kind: RegionKind::DialogueBubble,
        doubt: false,
        crop: None,
        text: Some((letters(bbox), USABLE)),
        bubble: Some((bubble, USABLE)),
    }
}

fn free(bbox: Box4, kind: RegionKind) -> Text {
    Text {
        class: DetectionClass::TextFree,
        kind,
        bubble: None,
        ..speech(bbox, bbox)
    }
}

type Hook = Box<dyn FnOnce() + Send + Sync>;

#[derive(Default)]
struct Vision {
    bubbles: Mutex<Vec<Box4>>,
    texts: Mutex<Vec<Text>>,
    segmented: AtomicUsize,
    inpainted: AtomicUsize,
    /// Lo que devuelve el relleno en lugar de pintar.
    failure: Mutex<Option<fn() -> VisionError>>,
    /// Si no están vacíos, solo falla con las letras de estas cajas o en estas páginas.
    broken: Mutex<Vec<Box4>>,
    broken_pages: Mutex<Vec<PageId>>,
    /// Globo y letras que recibió cada relleno.
    received: Mutex<Vec<[MaskBitmap; 2]>>,
    /// Imagen y letras que recibió el último relleno de una zona del editor.
    filled_from: Mutex<Option<(Vec<u8>, MaskBitmap)>>,
    /// Ocurre durante el relleno que hace ese número, desde 1.
    during: Mutex<Option<(usize, Hook)>>,
    format: Mutex<Option<PixelFormat>>,
}

impl Vision {
    fn text(&self, bbox: Rect) -> Option<Text> {
        let texts = self.texts.lock().unwrap();
        texts.iter().find(|text| boxed(text.bbox) == bbox).cloned()
    }

    fn fail_with(&self, failure: fn() -> VisionError) {
        *self.failure.lock().unwrap() = Some(failure);
    }

    /// Cambia lo que se encuentra de un texto.
    fn change(&self, bbox: Box4, change: impl FnOnce(&mut Text)) {
        let mut texts = self.texts.lock().unwrap();
        change(texts.iter_mut().find(|text| text.bbox == bbox).unwrap());
    }
}

fn found(mask: Option<(Box4, MaskQuality)>, extent: Option<Box4>) -> Option<MaskProposal> {
    let (area, quality) = mask?;
    let extent = extent.unwrap_or(area);
    let [left, top, width, height] = extent;
    let bits = (top..top + height)
        .flat_map(|y| (left..left + width).map(move |x| contains(area, x, y)))
        .collect();
    let extent = MaskExtent::Crop(crop(extent));
    Some(MaskProposal {
        mask: MaskBitmap::new(extent, page_size(), bits).unwrap(),
        quality,
        confidence: None,
    })
}

impl Detector for Vision {
    fn detect(&self, _: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        let bubbles = self.bubbles.lock().unwrap().clone();
        let bubbles = bubbles
            .into_iter()
            .map(|bbox| (DetectionClass::Bubble, bbox));
        let texts = self.texts.lock().unwrap().clone();
        let texts = texts.into_iter().map(|text| (text.class, text.bbox));
        let detections = bubbles.chain(texts).map(|(class, bbox)| Detection {
            bbox: boxed(bbox),
            class,
            confidence: Confidence::new(0.9).unwrap(),
            is_class_doubtful: false,
        });
        Ok(DetectOutput {
            detections: detections.collect(),
        })
    }

    /// En una caja que movió el editor, las letras están en su mitad central.
    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        let bbox = input.bbox;
        let moved = [bbox.x(), bbox.y(), bbox.width(), bbox.height()].map(|side| side as u32);
        Ok(match self.text(bbox) {
            Some(text) => found(text.text, text.crop),
            None => found(Some((letters(moved), USABLE)), None),
        })
    }
}

impl BubbleSegmenter for Vision {
    fn segment(&self, input: &BubbleSegmentInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        self.segmented.fetch_add(1, Ordering::SeqCst);
        Ok(found(
            self.text(input.region_bbox).and_then(|text| text.bubble),
            None,
        ))
    }
}

impl RegionClassifier for Vision {
    fn classify(&self, input: &ClassifyInput<'_>) -> Result<KindProposal, VisionError> {
        let text = self.text(input.region_bbox);
        Ok(KindProposal {
            kind: text
                .as_ref()
                .map_or(RegionKind::SfxFloating, |text| text.kind),
            confidence: Confidence::new(0.8).unwrap(),
            has_cleaning_doubt: text.is_some_and(|text| text.doubt),
        })
    }
}

impl Inpainter for Vision {
    /// Pinta entero un recorte mucho mayor que el área.
    fn inpaint(&self, input: &InpaintInput<'_>) -> Result<InpaintOutput, VisionError> {
        let call = self.inpainted.fetch_add(1, Ordering::SeqCst) + 1;
        let format = input.image.format();
        if input.bubble.is_some() {
            // Siempre parte del original, no de lo que se limpió antes.
            assert_eq!(input.image.data(), drawn(format));
        } else {
            let received = (input.image.data().to_vec(), input.text.clone());
            *self.filled_from.lock().unwrap() = Some(received);
        }
        let hook = self.during.lock().unwrap().take_if(|(at, _)| *at == call);
        if let Some((_, hook)) = hook {
            hook();
        }
        // Una zona que marca el editor no está en ningún globo.
        if let Some(bubble) = input.bubble {
            let masks = [bubble, input.text].map(Clone::clone);
            self.received.lock().unwrap().push(masks);
        }
        let MaskExtent::Crop(area) = input.authorized.extent() else {
            panic!("el área va recortada");
        };
        let (origin, size) = (area.origin(), area.size());
        if let Some(failure) = *self.failure.lock().unwrap() {
            let (broken, pages) = (
                self.broken.lock().unwrap(),
                self.broken_pages.lock().unwrap(),
            );
            let is_broken = broken.iter().any(|bbox| {
                let [x, y, width, height] = letters(*bbox);
                let grown = [width, height].map(|side| side + 2 * MARGIN);
                (origin.x + MARGIN, origin.y + MARGIN) == (x, y)
                    && [size.width(), size.height()] == grown
            });
            if (broken.is_empty() || is_broken)
                && (pages.is_empty() || pages.contains(&input.page_id))
            {
                return Err(failure());
            }
        }
        let (left, top) = (origin.x.saturating_sub(30), origin.y.saturating_sub(30));
        let right = (origin.x + size.width() + 30).min(WIDTH);
        let bottom = (origin.y + size.height() + 30).min(HEIGHT);
        let size = PixelSize::new(right - left, bottom - top).unwrap();
        let format = self.format.lock().unwrap().unwrap_or(format);
        let pixels = size.pixel_count() as usize;
        let data = PAINT[..format.channels()].repeat(pixels);
        Ok(InpaintOutput {
            origin: PixelPoint { x: left, y: top },
            pixels: OwnedImage::new(size, format, data).unwrap(),
        })
    }
}

// ---------------------------------------------------------------------------
// Lo que debe salir

#[derive(Clone, Copy, Debug)]
enum Zone {
    Letters(Box4),
    Box(Box4),
}

/// El píxel está en unas letras o en su margen: los que caen en un círculo de radio
/// `margin` más medio píxel.
fn reaches([left, top, width, height]: Box4, margin: u32, x: u32, y: u32) -> bool {
    let distance = |at: u32, start: u32, length: u32| {
        start
            .saturating_sub(at)
            .max((at + 1).saturating_sub(start + length))
    };
    let (across, down) = (distance(x, left, width), distance(y, top, height));
    4 * (across * across + down * down) <= (2 * margin + 1).pow(2)
}

fn contains([left, top, width, height]: Box4, x: u32, y: u32) -> bool {
    (left..left + width).contains(&x) && (top..top + height).contains(&y)
}

/// El arte con las letras de cada globo pintadas y las zonas protegidas intactas.
fn expected(
    format: PixelFormat,
    margin: u32,
    cleaned: &[(Box4, Box4)],
    protected: &[Zone],
) -> Vec<u8> {
    let mut pixels = drawn(format);
    let channels = format.channels();
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let is_cleaned = cleaned
                .iter()
                .any(|(text, bubble)| reaches(*text, margin, x, y) && contains(*bubble, x, y));
            let is_protected = protected.iter().any(|zone| match *zone {
                Zone::Letters(text) => reaches(text, margin, x, y),
                Zone::Box(bbox) => contains(bbox, x, y),
            });
            if is_cleaned && !is_protected {
                let start = (y * WIDTH + x) as usize * channels;
                pixels[start..start + channels].copy_from_slice(&PAINT[..channels]);
            }
        }
    }
    pixels
}

// ---------------------------------------------------------------------------
// Proyecto

struct Desk {
    vision: Arc<Vision>,
    config: PipelineConfig,
    project: Project,
    root: PathBuf,
    page: PageId,
    format: PixelFormat,
    margin: u32,
    /// Al final: el proyecto debe cerrarse antes de borrar la carpeta.
    _directory: tempfile::TempDir,
}

impl Desk {
    /// Una página con esos globos y textos, sin calcular nada.
    fn new(format: PixelFormat, bubbles: &[Box4], texts: &[Text]) -> Self {
        Self::imported(1, format, None, bubbles, texts)
    }

    /// Páginas iguales. Se trabaja con la primera hasta cambiar `page`.
    fn imported(
        pages: usize,
        format: PixelFormat,
        per_meter: Option<u32>,
        bubbles: &[Box4],
        texts: &[Text],
    ) -> Self {
        let page = encoded(format, &drawn(format), per_meter);
        Self::from_files(&vec![page; pages], format, bubbles, texts)
    }

    fn from_files(
        files: &[Vec<u8>],
        format: PixelFormat,
        bubbles: &[Box4],
        texts: &[Text],
    ) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("entrada");
        std::fs::create_dir(&input).unwrap();
        for (index, bytes) in files.iter().enumerate() {
            std::fs::write(input.join(format!("{}.png", index + 1)), bytes).unwrap();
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
        let vision = Vision::default();
        *vision.bubbles.lock().unwrap() = bubbles.to_vec();
        *vision.texts.lock().unwrap() = texts.to_vec();
        Self {
            vision: Arc::new(vision),
            config: PipelineConfig::default(),
            page: project.load().unwrap().0.pages[0].page.id(),
            project,
            root,
            format,
            margin: MARGIN,
            _directory: directory,
        }
    }

    /// En gris y con todo calculado.
    fn completed(bubbles: &[Box4], texts: &[Text]) -> Self {
        let mut desk = Self::new(PixelFormat::Gray8, bubbles, texts);
        assert_eq!(desk.run().failed, 0);
        desk
    }

    fn orchestrator(&self) -> Orchestrator {
        let mut orchestrator = self.without_detector();
        orchestrator.register(DetectStage::new(self.vision.clone()));
        orchestrator
    }

    fn without_detector(&self) -> Orchestrator {
        let mut orchestrator = Orchestrator::new(self.config.clone());
        orchestrator
            .register(BubbleSegStage::new(self.vision.clone()))
            .register(ClassifyStage::new(self.vision.clone()))
            .register(EffectiveClassificationStage)
            .register(CleanStage::new(self.vision.clone()))
            .register_inpainter(self.vision.clone());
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

    #[track_caller]
    fn at(&self, bbox: Box4) -> TextRegion {
        let regions = self.project.page(self.page).unwrap().0.regions;
        let mut found = regions
            .into_iter()
            .filter(|region| region.geometry().value().bbox() == boxed(bbox));
        found.next().expect("hay una región en la caja")
    }

    fn command(&mut self, command: &EditorialCommand) -> EditOutcome {
        self.try_command(command).unwrap()
    }

    fn try_command(&mut self, command: &EditorialCommand) -> Result<EditOutcome, PipelineError> {
        let seen = self.project.revisions().unwrap();
        self.orchestrator().edit(&mut self.project, command, &seen)
    }

    fn edit(&mut self, region: RegionId, edit: RegionEdit) {
        self.command(&EditorialCommand::EditRegion { region, edit });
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

    /// Publica una máscara pintada por el editor en ese rectángulo, llena o vacía.
    fn painted(&self, area: Box4, set: bool) -> OptionalFieldEdit<EditedMask> {
        let rect = crop(area);
        let bytes = mask_png(rect.size(), |_, _| set);
        self.edited_mask(&bytes, MaskExtent::Crop(rect))
    }

    /// Como [`Self::painted`], con una máscara del tamaño de la página.
    fn painted_page(&self, letters: Box4) -> OptionalFieldEdit<EditedMask> {
        let bytes = mask_png(page_size(), |x, y| contains(letters, x, y));
        self.edited_mask(&bytes, MaskExtent::FullPage)
    }

    fn edited_mask(&self, bytes: &[u8], extent: MaskExtent) -> OptionalFieldEdit<EditedMask> {
        let asset = self.project.assets().publish(self.page, bytes).unwrap();
        OptionalFieldEdit::Set(EditedMask { asset, extent })
    }

    /// Máscara de un parche que marca toda la caja.
    fn patch_mask(&self, area: Box4) -> EditedMask {
        let rect = crop(area);
        EditedMask {
            asset: self.publish(&mask_png(rect.size(), |_, _| true)),
            extent: MaskExtent::Crop(rect),
        }
    }

    fn publish(&self, bytes: &[u8]) -> PublishedAsset {
        self.project.assets().publish(self.page, bytes).unwrap()
    }

    /// Comando que pinta la caja con niveles que cambian de un píxel a otro, desde `level`.
    fn paint_command(&self, area: Box4, level: u8) -> EditorialCommand {
        let paint = paint_png(self.format, area, level);
        EditorialCommand::CreatePatch {
            page: self.page,
            mask: self.patch_mask(area),
            patch: EditedPatch::Paint(self.publish(&paint)),
        }
    }

    fn restore_command(&self, area: Box4) -> EditorialCommand {
        EditorialCommand::CreatePatch {
            page: self.page,
            mask: self.patch_mask(area),
            patch: EditedPatch::Restore,
        }
    }

    fn paint(&mut self, area: Box4, level: u8) -> PatchId {
        let command = self.paint_command(area, level);
        created_patch(&self.command(&command))
    }

    fn restore(&mut self, area: Box4) -> PatchId {
        let command = self.restore_command(area);
        created_patch(&self.command(&command))
    }

    fn fill(&mut self, zone: &MaskBitmap) -> Result<FillOutcome, PipelineError> {
        let seen = self.project.revisions().unwrap();
        self.fill_with(zone, &seen, &CancellationToken::new())
    }

    fn fill_with(
        &mut self,
        zone: &MaskBitmap,
        seen: &Revisions,
        cancel: &CancellationToken,
    ) -> Result<FillOutcome, PipelineError> {
        self.orchestrator()
            .fill_zone(&mut self.project, self.page, zone, seen, cancel)
    }

    fn patches(&self) -> Vec<CleanPatch> {
        self.project.load().unwrap().0.patches
    }

    /// Lee el proyecto con otra apertura y cierra la anterior.
    fn reopen(mut self) -> Self {
        self.project = Project::open(&self.root).unwrap().0;
        self
    }

    /// Compara el arte con esos píxeles en toda la página.
    #[track_caller]
    fn assert_pixels(&self, expected: &[u8]) {
        let art = self.art().expect("hay arte limpio");
        let different = art.iter().zip(expected).filter(|(a, b)| a != b).count();
        assert_eq!((art.len(), different), (expected.len(), 0));
    }

    fn unit(&self, stage: StageKind, scope: UnitScope) -> Option<StoredUnit> {
        self.project
            .unit_states()
            .unwrap()
            .into_iter()
            .find(|unit| unit.state.stage == stage && unit.state.scope == scope)
    }

    fn clean(&self) -> StoredUnit {
        self.unit(StageKind::Clean, UnitScope::Page(self.page))
            .expect("se limpió la página")
    }

    fn clean_key(&self) -> Fingerprint {
        let plan = self.orchestrator().plan(&self.project).unwrap();
        fingerprint_of(&plan, StageKind::Clean, UnitScope::Page(self.page))
    }

    fn outcome(&self, report: &RunReport) -> Option<UnitOutcome> {
        report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(self.page)))
    }

    /// Píxeles del arte publicado, o `None` si no hay. La unidad está vigente.
    #[track_caller]
    fn art(&self) -> Option<Vec<u8>> {
        let unit = self.clean();
        assert_eq!(unit.state.status, UnitStatus::Current);
        assert_eq!(unit.result, UnitResult::None);
        let [art] = unit.outputs[..] else {
            assert_eq!(unit.outputs, []);
            return None;
        };
        assert_eq!((art.role, art.page_id), (AssetRole::CleanArt, self.page));
        let bytes = self.project.read_asset(&art).unwrap();
        // Solo cabecera, píxeles y final: ningún metadato.
        let image = image::load_from_memory(&bytes).unwrap();
        assert_eq!((image.width(), image.height()), (WIDTH, HEIGHT));
        let color = match self.format {
            PixelFormat::Gray8 => image::ColorType::L8,
            _ => image::ColorType::Rgb8,
        };
        assert_eq!(image.color(), color);
        Some(image.into_bytes())
    }

    /// Compara el arte con el esperado canal a canal, en toda la página.
    #[track_caller]
    fn assert_art(&self, cleaned: &[(Box4, Box4)], protected: &[Zone]) {
        let expected = expected(self.format, self.margin, cleaned, protected);
        assert_ne!(expected, drawn(self.format), "el caso limpia algo");
        let art = self.art().expect("hay arte limpio");
        let different = art.iter().zip(&expected).filter(|(a, b)| a != b).count();
        assert_eq!((art.len(), different), (expected.len(), 0));
    }

    #[track_caller]
    fn assert_untouched(&self) {
        assert_eq!(self.art(), None);
    }

    fn summary(&self) -> ProjectSummary {
        self.orchestrator()
            .summary(&self.project, CheckDepth::Full)
            .unwrap()
    }

    /// Incidencias de una región en la cola. Todas impiden publicar.
    #[track_caller]
    fn issues(&self, region: RegionId) -> Vec<Issue> {
        let target = QueueTarget::Review(ReviewTarget::Region(region));
        let queue = self.summary().queue;
        let item = queue.into_iter().find(|item| item.target == target);
        let item = item.expect("la región espera revisión");
        assert_eq!(item.blocks_publication, !item.issues.is_empty());
        item.issues
    }

    #[track_caller]
    fn assert_nothing_left(&mut self) {
        let before = self.project.revisions().unwrap();
        let painted = self.vision.inpainted.load(Ordering::SeqCst);
        let report = self.run();
        assert_eq!(report.reused + report.skipped, report.units.len());
        assert_eq!(self.vision.inpainted.load(Ordering::SeqCst), painted);
        assert_eq!(self.project.revisions().unwrap(), before);
    }
}

fn set_kind(kind: RegionKind) -> RegionEdit {
    RegionEdit::Kind(FieldEdit::Set(kind))
}

fn move_to(bbox: Box4) -> RegionEdit {
    RegionEdit::Geometry(FieldEdit::Set(RegionGeometry::from_bbox(boxed(bbox))))
}

const CLEANED: (Box4, Box4) = ([55, 50, 30, 20], BUBBLE);
const OTHER_CLEANED: (Box4, Box4) = ([55, 210, 30, 20], OTHER_BUBBLE);

// ---------------------------------------------------------------------------
// Qué se protege

/// La máscara del globo cubre también una onomatopeya. Con una máscara de texto fiable
/// solo se conservan sus letras; con una provisional, su caja, que tapa texto del globo.
#[test]
fn a_sound_inside_the_bubble_keeps_all_its_pixels() {
    assert_eq!(CLEANED.0, letters(SPEECH));
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let mut sound = free(SOUND, RegionKind::SfxFloating);
        let texts = [speech(SPEECH, BUBBLE), sound.clone()];
        let mut desk = Desk::new(format, &[BUBBLE], &texts);
        assert_eq!(desk.run().failed, 0);
        desk.assert_art(&[CLEANED], &[Zone::Letters(letters(SOUND))]);
        // La onomatopeya quita parte del margen, pero no tapa ninguna letra.
        assert_ne!(
            expected(format, MARGIN, &[CLEANED], &[]),
            expected(format, MARGIN, &[CLEANED], &[Zone::Letters(letters(SOUND))])
        );
        assert_eq!(desk.issues(desk.at(SPEECH).id()), []);
        assert_eq!(desk.issues(desk.at(SOUND).id()), []);
        desk.assert_nothing_left();

        sound.text = Some((letters(SOUND), PROVISIONAL));
        let mut desk = Desk::new(format, &[BUBBLE], &[speech(SPEECH, BUBBLE), sound]);
        assert_eq!(desk.run().failed, 0);
        desk.assert_art(&[CLEANED], &[Zone::Box(SOUND)]);
        let (speech, sound) = (desk.at(SPEECH).id(), desk.at(SOUND).id());
        assert_eq!(desk.issues(speech), OVERLAP);
        assert_eq!(desk.issues(sound), []);
        desk.assert_nothing_left();

        // Al confirmarla basta con sus letras, y deja de impedir la publicación sin esperar
        // a limpiar otra vez.
        desk.edit(sound, RegionEdit::TextMask(OptionalFieldEdit::Confirm));
        assert_eq!(desk.issues(speech), []);
        assert!(!desk.at(SPEECH).issues().is_empty());
        desk.run();
        desk.assert_art(&[CLEANED], &[Zone::Letters(letters(SOUND))]);
        assert_eq!(desk.issues(speech), []);
        desk.assert_nothing_left();
    }
}

/// Cuatro textos protegidos de maneras distintas sobre el mismo globo. Los recortes de las
/// dos primeras máscaras cubren también las letras de la otra, sin marcarlas.
#[test]
fn every_protected_text_of_a_bubble_keeps_its_pixels() {
    let bubble = [10, 10, 220, 200];
    let text = [70, 75, 110, 30];
    let both = Some([72, 60, 48, 60]);
    let [first, second, painted, boxed] = [
        [70, 60, 20, 60],
        [95, 60, 20, 60],
        [122, 60, 18, 60],
        [150, 85, 12, 12],
    ];
    let (first_letters, second_letters) = ([76, 65, 8, 50], [101, 65, 8, 50]);
    let sound = |bbox| free(bbox, RegionKind::SfxFloating);
    let texts = [
        Text {
            text: Some((text, USABLE)),
            ..speech([20, 125, 200, 40], bubble)
        },
        Text {
            text: Some((first_letters, USABLE)),
            crop: both,
            ..sound(first)
        },
        Text {
            text: Some((second_letters, USABLE)),
            crop: both,
            ..sound(second)
        },
        sound(painted),
        Text {
            text: Some((letters(boxed), PROVISIONAL)),
            ..sound(boxed)
        },
    ];
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let mut desk = Desk::new(format, &[bubble], &texts);
        desk.run();
        let painted_letters = [127, 65, 8, 50];
        let edit = desk.painted_page(painted_letters);
        desk.edit(desk.at(painted).id(), RegionEdit::TextMask(edit));
        desk.run();
        let letters = [first_letters, second_letters, painted_letters].map(Zone::Letters);
        let [first, second, third] = letters;
        desk.assert_art(&[(text, bubble)], &[first, second, third, Zone::Box(boxed)]);
        desk.assert_nothing_left();
    }
}

/// A 150 ppp el margen es menor.
#[test]
fn the_margin_follows_the_resolution_of_the_page() {
    let texts = [speech(SPEECH, BUBBLE), free(SOUND, RegionKind::SfxFloating)];
    let per_meter = Some(PER_METER_150_DPI);
    let mut desk = Desk::imported(1, PixelFormat::Gray8, per_meter, &[BUBBLE], &texts);
    desk.margin = 2;
    assert_eq!(desk.run().failed, 0);
    desk.assert_art(&[CLEANED], &[Zone::Letters(letters(SOUND))]);
    assert_eq!(desk.issues(desk.at(SPEECH).id()), []);
}

/// Si la zona protegida tapa todo el texto, no cambia nada y se dice por qué.
#[test]
fn a_text_that_is_entirely_protected_is_kept() {
    let covering = [30, 30, 90, 70];
    let sound = Text {
        text: None,
        ..free(covering, RegionKind::SfxFloating)
    };
    let desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE), sound]);
    desk.assert_untouched();
    assert_eq!(desk.issues(desk.at(SPEECH).id()), OVERLAP);
    assert_eq!(desk.vision.inpainted.load(Ordering::SeqCst), 0);
}

/// Un cartel dibujado dentro de lo que cubre la máscara del globo.
#[test]
fn background_text_is_protected() {
    let sign = free(SOUND, RegionKind::BackgroundText);
    let desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE), sign]);
    desk.assert_art(&[CLEANED], &[Zone::Letters(letters(SOUND))]);
    assert_eq!(desk.issues(desk.at(SPEECH).id()), []);
    assert_eq!(desk.issues(desk.at(SOUND).id()), []);
}

/// Mientras se duda de su tipo, el texto no se limpia ni deja que otro lo toque.
#[test]
fn a_doubtful_text_is_kept_until_its_kind_is_decided() {
    for quality in [USABLE, PROVISIONAL] {
        let doubtful = Text {
            doubt: true,
            text: Some((letters(SOUND), quality)),
            ..speech(SOUND, BUBBLE)
        };
        let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE), doubtful]);
        let (speech, doubtful) = (desk.at(SPEECH).id(), desk.at(SOUND).id());
        let (zone, issues) = if quality == USABLE {
            (Zone::Letters(letters(SOUND)), &[][..])
        } else {
            (Zone::Box(SOUND), OVERLAP)
        };
        desk.assert_art(&[CLEANED], &[zone]);
        assert_eq!(desk.issues(speech), issues);
        let doubts: &[Issue] = if quality == USABLE {
            &[Issue::LowKindConfidence]
        } else {
            &[Issue::LowKindConfidence, Issue::MissingTextMask]
        };
        assert_eq!(desk.issues(doubtful), doubts);

        desk.edit(doubtful, RegionEdit::Kind(FieldEdit::Confirm));
        desk.edit(doubtful, RegionEdit::TextMask(OptionalFieldEdit::Confirm));
        desk.run();
        desk.assert_art(&[CLEANED, (letters(SOUND), BUBBLE)], &[]);
        assert_eq!(desk.issues(speech), []);
        assert_eq!(desk.issues(doubtful), []);
        desk.assert_nothing_left();
    }
}

/// Una región descartada no vuelve a calcular su máscara: se protege su caja actual, salvo
/// que el editor haya fijado una máscara para ella.
#[test]
fn a_discarded_region_is_protected_by_its_current_box() {
    let sound = free(SOUND, RegionKind::SfxFloating);
    let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE), sound]);
    let (speech, sound) = (desk.at(SPEECH).id(), desk.at(SOUND).id());
    desk.edit(sound, set_kind(RegionKind::Ignore));
    desk.run();
    desk.assert_art(&[CLEANED], &[Zone::Box(SOUND)]);
    assert_eq!(desk.issues(speech), OVERLAP);

    // Su máscara automática sigue siendo apta, pero es de la caja anterior.
    let moved = [70, 60, 60, 60];
    desk.edit(sound, move_to(moved));
    desk.run();
    let old = desk.at(moved).text_mask().value().unwrap().extent;
    assert_eq!(old, MaskExtent::Crop(crop(letters(SOUND))));
    desk.assert_art(&[CLEANED], &[Zone::Box(moved)]);
    assert_eq!(desk.issues(speech), OVERLAP);

    let small = [90, 80, 20, 20];
    let painted = desk.painted(small, true);
    desk.edit(sound, RegionEdit::TextMask(painted));
    desk.run();
    desk.assert_art(&[CLEANED], &[Zone::Letters(small)]);
    assert_eq!(desk.issues(speech), []);

    // Una vacía no dice dónde está el dibujo.
    let empty = desk.painted(small, false);
    desk.edit(sound, RegionEdit::TextMask(empty));
    desk.run();
    desk.assert_art(&[CLEANED], &[Zone::Box(moved)]);
    assert_eq!(desk.issues(speech), OVERLAP);
    desk.assert_nothing_left();
}

/// Lo que borró el editor ya no es un texto de la página: no se protege (decisión del
/// 2027-01-01). Marcado como `Ignore`, sí.
#[test]
fn a_deleted_region_is_not_protected_but_an_ignored_one_is() {
    let sound = free(SOUND, RegionKind::SfxFloating);
    let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE), sound]);
    let (speech, sound) = (desk.at(SPEECH).id(), desk.at(SOUND).id());
    desk.edit(sound, set_kind(RegionKind::Ignore));
    desk.run();
    desk.assert_art(&[CLEANED], &[Zone::Box(SOUND)]);
    assert_eq!(desk.issues(speech), OVERLAP);

    desk.command(&EditorialCommand::ArchiveRegion(sound));
    desk.run();
    desk.assert_art(&[CLEANED], &[]);
    assert_eq!(desk.issues(speech), []);
    desk.assert_nothing_left();

    desk.command(&EditorialCommand::RestoreRegion(sound));
    desk.run();
    desk.assert_art(&[CLEANED], &[Zone::Box(SOUND)]);
}

/// Sin nada que limpiar no se lee ninguna máscara, así que una dañada no importa.
#[test]
fn a_page_with_nothing_to_clean_does_not_read_its_masks() {
    let mut desk = Desk::completed(&[], &[free(SOUND, RegionKind::SfxFloating)]);
    let id = desk.at(SOUND).id();
    let extent = MaskExtent::Crop(crop(letters(SOUND)));
    desk.edit(id, set_kind(RegionKind::SfxFloating));
    let bubble = desk.painted(SOUND, true);
    desk.edit(id, RegionEdit::BubbleMask(bubble));
    let unreadable = desk.edited_mask(b"no es un PNG", extent);
    desk.edit(id, RegionEdit::TextMask(unreadable));
    let report = desk.run();
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::Executed));
    desk.assert_untouched();
}

/// Un diálogo fuera de todo globo no se toca y no le falta nada.
#[test]
fn a_loose_text_is_kept_without_an_issue() {
    let loose = free(SOUND, RegionKind::ThoughtBubble);
    let desk = Desk::completed(&[], std::slice::from_ref(&loose));
    desk.assert_untouched();
    assert_eq!(desk.issues(desk.at(SOUND).id()), []);

    // Tampoco lo toca un globo vecino.
    let desk = Desk::completed(&[], &[speech(SPEECH, BUBBLE), loose]);
    desk.assert_art(&[CLEANED], &[Zone::Letters(letters(SOUND))]);
    assert_eq!(desk.issues(desk.at(SOUND).id()), []);
}

/// El globo existe, pero no se encontró su contorno.
#[test]
fn a_bubble_whose_mask_failed_is_kept_with_an_issue() {
    for bubble in [None, Some((BUBBLE, PROVISIONAL))] {
        let text = Text {
            bubble,
            ..speech(SPEECH, BUBBLE)
        };
        let mut desk = Desk::completed(&[BUBBLE], &[text]);
        let id = desk.at(SPEECH).id();
        desk.assert_untouched();
        assert_eq!(desk.issues(id), BUBBLE_MISSING);

        let edit = match bubble {
            None => desk.painted(BUBBLE, true),
            Some(_) => OptionalFieldEdit::Confirm,
        };
        desk.edit(id, RegionEdit::BubbleMask(edit));
        assert_eq!(desk.issues(id), []);
        desk.run();
        desk.assert_art(&[CLEANED], &[]);
        assert_eq!(desk.issues(id), []);
        desk.assert_nothing_left();
    }
}

#[test]
fn a_bubble_without_a_usable_text_mask_is_kept_with_an_issue() {
    for text in [None, Some((letters(SPEECH), PROVISIONAL))] {
        let found = Text {
            text,
            ..speech(SPEECH, BUBBLE)
        };
        let mut desk = Desk::completed(&[BUBBLE], &[found]);
        let id = desk.at(SPEECH).id();
        desk.assert_untouched();
        assert_eq!(desk.issues(id), TEXT_MISSING);
        let edit = match text {
            None => desk.painted(letters(SPEECH), true),
            Some(_) => OptionalFieldEdit::Confirm,
        };
        desk.edit(id, RegionEdit::TextMask(edit));
        desk.run();
        desk.assert_art(&[CLEANED], &[]);
        assert_eq!(desk.issues(id), []);
    }
}

/// Una máscara del editor cuenta como apta, así que solo al leerla se sabe que no sirve.
#[test]
fn a_mask_of_the_editor_that_marks_nothing_has_an_issue_until_it_is_corrected() {
    type Edit = fn(OptionalFieldEdit<EditedMask>) -> RegionEdit;
    let outside = [110, 90, 20, 20];
    let cases: [(Edit, Box4, bool, &[Issue], Box4); 3] = [
        (
            RegionEdit::TextMask,
            CLEANED.0,
            false,
            TEXT_MISSING,
            CLEANED.0,
        ),
        (
            RegionEdit::BubbleMask,
            BUBBLE,
            false,
            BUBBLE_MISSING,
            BUBBLE,
        ),
        // Marca una parte del globo sin letras.
        (
            RegionEdit::BubbleMask,
            outside,
            true,
            BUBBLE_MISSING,
            BUBBLE,
        ),
    ];
    for (edit, area, set, issues, corrected) in cases {
        let texts = [speech(SPEECH, BUBBLE), speech(OTHER_SPEECH, OTHER_BUBBLE)];
        let mut desk = Desk::completed(&[BUBBLE, OTHER_BUBBLE], &texts);
        let id = desk.at(SPEECH).id();
        desk.assert_art(&[CLEANED, OTHER_CLEANED], &[]);

        let useless = desk.painted(area, set);
        desk.edit(id, edit(useless));
        // Nadie la ha leído todavía.
        assert_eq!(desk.issues(id), []);
        desk.run();
        assert_eq!(desk.issues(id), issues);
        // La otra se limpia igual.
        desk.assert_art(&[OTHER_CLEANED], &[]);
        desk.assert_nothing_left();
        assert_eq!(desk.issues(id), issues);

        // Deja de mostrarse al corregirla, sin esperar a limpiar otra vez.
        let good = desk.painted(corrected, true);
        desk.edit(id, edit(good));
        assert_eq!(desk.issues(id), []);
        desk.undo();
        assert_eq!(desk.issues(id), issues);
        desk.redo();
        desk.run();
        assert_eq!(desk.issues(id), []);
        assert!(desk.at(SPEECH).issues().is_empty());
        desk.assert_art(&[CLEANED, OTHER_CLEANED], &[]);

        // Al deshacer después, se vuelve a mirar.
        desk.undo();
        desk.run();
        assert_eq!(desk.issues(id), issues);
        desk.redo();
        desk.run();
        assert_eq!(desk.issues(id), []);
    }
}

/// Una región que se conserva al mirar sus máscaras tampoco la toca un diálogo vecino cuyo
/// texto se cruza con el suyo, se mire primero la que se mire.
#[test]
fn a_kept_text_is_also_protected_from_its_neighbours() {
    type Edit = fn(OptionalFieldEdit<EditedMask>) -> RegionEdit;
    let cases: [(Edit, Box4, bool, &[Issue], Zone); 3] = [
        (
            RegionEdit::TextMask,
            CLEANED.0,
            false,
            TEXT_MISSING,
            Zone::Box(SPEECH),
        ),
        (
            RegionEdit::BubbleMask,
            BUBBLE,
            false,
            BUBBLE_MISSING,
            Zone::Letters(CLEANED.0),
        ),
        (
            RegionEdit::BubbleMask,
            [110, 90, 20, 20],
            true,
            BUBBLE_MISSING,
            Zone::Letters(CLEANED.0),
        ),
    ];
    // Las regiones van de arriba abajo: la vecina se limpia después o antes.
    for (next, is_first) in [([60, 50, 70, 60], false), ([60, 30, 70, 60], true)] {
        let crossing = (letters(next), BUBBLE);
        let texts = [SPEECH, next].map(|bbox| speech(bbox, BUBBLE));
        for (edit, area, set, issues, zone) in cases {
            let mut desk = Desk::completed(&[BUBBLE], &texts);
            desk.assert_art(&[CLEANED, crossing], &[]);
            let (kept, neighbour) = (desk.at(SPEECH).id(), desk.at(next).id());
            let regions = desk.project.page(desk.page).unwrap().0.regions;
            assert_eq!(regions[0].id() == neighbour, is_first);

            let useless = desk.painted(area, set);
            desk.edit(kept, edit(useless));
            desk.run();
            desk.assert_art(&[crossing], &[zone]);
            assert_eq!(desk.issues(kept), issues);
            assert_eq!(desk.issues(neighbour), OVERLAP);
            desk.assert_nothing_left();
        }
    }
}

/// La decisión quedó obsoleta: no se limpia hasta que el editor la revise, y tampoco vale
/// para proteger.
#[test]
fn an_outdated_decision_of_the_editor_is_not_used() {
    let sound = free(SOUND, RegionKind::SfxFloating);
    let texts = [speech(SPEECH, BUBBLE), sound];
    let mut desk = Desk::completed(&[BUBBLE], &texts);
    let (speech, sound) = (desk.at(SPEECH).id(), desk.at(SOUND).id());

    // La de la onomatopeya, que protege.
    desk.edit(sound, RegionEdit::TextMask(OptionalFieldEdit::Confirm));
    let moved = [80, 40, 60, 60];
    desk.edit(sound, move_to(moved));
    desk.run();
    desk.assert_art(&[CLEANED], &[Zone::Box(moved)]);
    assert_eq!(desk.issues(sound), [Issue::StaleHumanField]);
    assert_eq!(desk.issues(speech), OVERLAP);

    // Confirmarla solo cambia su fiabilidad, y con ella la huella.
    let before = desk.clean_key();
    desk.edit(sound, RegionEdit::TextMask(OptionalFieldEdit::Confirm));
    assert_ne!(desk.clean_key(), before);
    desk.run();
    desk.assert_art(&[CLEANED], &[Zone::Letters(letters(SOUND))]);
    assert_eq!(desk.issues(speech), []);

    // El tipo y cada máscara de la que se limpia.
    let confirm: [fn() -> RegionEdit; 3] = [
        || RegionEdit::Kind(FieldEdit::Confirm),
        || RegionEdit::TextMask(OptionalFieldEdit::Confirm),
        || RegionEdit::BubbleMask(OptionalFieldEdit::Confirm),
    ];
    for confirm in confirm {
        let mut desk = Desk::completed(&[BUBBLE], &texts[..1]);
        let id = desk.at(SPEECH).id();
        desk.edit(id, confirm());
        desk.run();
        desk.assert_art(&[CLEANED], &[]);

        let moved = [42, 40, 60, 40];
        desk.vision.change(SPEECH, |text| text.bbox = moved);
        desk.edit(id, move_to(moved));
        desk.run();
        desk.assert_untouched();
        assert_eq!(desk.issues(id), [Issue::StaleHumanField]);
        desk.edit(id, confirm());
        desk.run();
        desk.assert_art(&[CLEANED], &[]);
        assert_eq!(desk.issues(id), []);
    }
}

/// Las áreas llegan hasta el límite de los dos globos, y cada una se queda en el suyo.
#[test]
fn two_bubbles_that_touch_are_cleaned_apart() {
    let (left, right) = ([20, 20, 60, 80], [80, 20, 60, 80]);
    let texts = [
        Text {
            text: Some(([40, 45, 39, 20], USABLE)),
            ..speech([30, 40, 50, 30], left)
        },
        Text {
            text: Some(([81, 50, 39, 20], USABLE)),
            ..speech([80, 45, 50, 30], right)
        },
    ];
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let mut desk = Desk::new(format, &[left, right], &texts);
        desk.run();
        desk.assert_art(&[([40, 45, 39, 20], left), ([81, 50, 39, 20], right)], &[]);
        assert_eq!(desk.vision.inpainted.load(Ordering::SeqCst), 2);
    }
}

// ---------------------------------------------------------------------------
// Qué se repite

#[test]
fn a_text_that_becomes_a_sound_recovers_its_pixels() {
    let texts = [speech(SPEECH, BUBBLE), speech(OTHER_SPEECH, OTHER_BUBBLE)];
    let mut desk = Desk::completed(&[BUBBLE, OTHER_BUBBLE], &texts);
    let first = desk.clean().outputs;
    let id = desk.at(SPEECH).id();

    desk.edit(id, set_kind(RegionKind::SfxFloating));
    let report = desk.run();
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::Executed));
    desk.assert_art(&[OTHER_CLEANED], &[]);
    let other = desk.at(OTHER_SPEECH).id();
    desk.edit(other, set_kind(RegionKind::SfxFloating));
    desk.run();
    desk.assert_untouched();

    // Lo mismo da siempre el mismo recurso.
    desk.undo();
    desk.undo();
    desk.run();
    assert_eq!(desk.clean().outputs, first);
    desk.assert_nothing_left();
}

/// La incidencia se retira también de la región que dejó de limpiarse.
#[test]
fn the_overlap_is_withdrawn_from_a_text_that_is_no_longer_cleaned() {
    let sound = Text {
        text: None,
        ..free(SOUND, RegionKind::SfxFloating)
    };
    let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE), sound]);
    let id = desk.at(SPEECH).id();
    assert_eq!(desk.issues(id), OVERLAP);
    desk.edit(id, set_kind(RegionKind::BackgroundText));
    desk.run();
    desk.assert_untouched();
    assert_eq!(desk.issues(id), []);
    assert!(desk.at(SPEECH).issues().is_empty());
}

/// Lo que protege deja de estar al día sin que cambie ningún valor de la región.
#[test]
fn an_outdated_automatic_mask_no_longer_protects() {
    let sound = free(SOUND, RegionKind::SfxFloating);
    let mut desk = Desk::completed(&[BUBBLE], &[sound, speech(OTHER_SPEECH, OTHER_BUBBLE)]);
    // La otra se limpia con decisiones del editor, que no dependen de ningún cálculo, y su
    // globo llega hasta la onomatopeya.
    let id = desk.at(OTHER_SPEECH).id();
    desk.edit(id, RegionEdit::Geometry(FieldEdit::Confirm));
    let wide = [60, 50, 50, 170];
    let text = desk.painted(wide, true);
    desk.edit(id, RegionEdit::TextMask(text));
    let all = desk.painted([0, 0, WIDTH, HEIGHT], true);
    desk.edit(id, RegionEdit::BubbleMask(all));
    desk.run();
    let whole = (wide, [0, 0, WIDTH, HEIGHT]);
    desk.assert_art(&[whole], &[Zone::Letters(letters(SOUND))]);

    desk.config.set_text_mask_version(OTHER_TEXT_MASK);
    let report = desk
        .without_detector()
        .run_blocking(&mut desk.project, &RunOptions::default(), None)
        .unwrap();
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::Executed));
    desk.assert_art(&[whole], &[Zone::Box(SOUND)]);
    desk.run();
    desk.assert_art(&[whole], &[Zone::Letters(letters(SOUND))]);
}

/// Guardar una incidencia no da trabajo a ninguna etapa ni retira una aprobación.
#[test]
fn saving_an_issue_changes_no_key_and_no_review() {
    let sound = Text {
        text: None,
        ..free(SOUND, RegionKind::SfxFloating)
    };
    let texts = [speech(SPEECH, BUBBLE), sound];
    let mut desk = Desk::new(PixelFormat::Gray8, &[BUBBLE], &texts);
    let until = Some(StageKind::EffectiveClassification);
    desk.run_with(&RunOptions::default().between(None, until));
    let ids = [desk.at(SPEECH).id(), desk.at(SOUND).id()];
    edit_from_another_opening(&desk.root, |writer| {
        for id in ids {
            writer.update_region(id, |region| {
                region.approve(hash(1), hash(1)).unwrap();
                Ok(())
            })?;
        }
        Ok(())
    });
    let plan = desk.orchestrator().plan(&desk.project).unwrap();
    let report = desk.run();
    assert_eq!(
        (report.executed, desk.outcome(&report)),
        (1, Some(UnitOutcome::Executed))
    );
    let region = desk.at(SPEECH);
    assert!(region.issues().contains(&Issue::ProtectedArtOverlap));
    for id in ids {
        let regions = desk.project.page(desk.page).unwrap().0.regions;
        let region = regions
            .into_iter()
            .find(|region| region.id() == id)
            .unwrap();
        assert_ne!(*region.review(), Review::pending());
    }
    let after = desk.orchestrator().plan(&desk.project).unwrap();
    // `typeset` y `export` leen el resultado de `clean`, no sus incidencias.
    let reads_art = |key: &UnitKey| matches!(key.stage, StageKind::Typeset | StageKind::Export);
    let changed = changed_keys(&key_map(&plan), &key_map(&after));
    assert!(changed.iter().all(reads_art), "{changed:?}");
    desk.assert_nothing_left();
}

#[test]
fn the_key_has_the_version_of_the_algorithm() {
    let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE)]);
    let version = desk.config.version(StageKind::Clean).unwrap();
    assert_eq!(version.version, musubi_vision::CLEAN_VERSION);
    let (key, art) = (desk.clean_key(), desk.clean().outputs);
    desk.config
        .set_version(StageVersion::new(StageKind::Clean, "otra", "", "", ""));
    assert_ne!(desk.clean_key(), key);
    let report = desk.run();
    assert_eq!(report.executed, 1);
    assert_eq!(desk.clean().outputs, art);

    // Ni con otro umbral ni con otro relleno vale lo que ya se hizo. Lo demás no se repite.
    let plan = |desk: &Desk| key_map(&desk.orchestrator().plan(&desk.project).unwrap());
    assert_eq!(desk.config.inpaint().uniform_percent(), 92);
    assert_eq!(
        desk.config.inpainter(),
        musubi_vision::lama_manga::identity()
    );
    let changes: [fn(&mut PipelineConfig); 2] = [
        |config| {
            config.set_inpaint(InpaintSettings::new(93).unwrap());
        },
        |config| {
            config.set_inpainter("otro");
        },
    ];
    for change in changes {
        let before = plan(&desk);
        change(&mut desk.config);
        let report = desk.run();
        assert_eq!(report.executed, 1);
        assert_eq!(desk.outcome(&report), Some(UnitOutcome::Executed));
        let changed = changed_keys(&before, &plan(&desk));
        assert!(changed.iter().all(|key| key.stage >= StageKind::Clean));
    }
}

/// Sin nada que limpiar, la escena se compone sobre la imagen de origen.
#[test]
fn without_art_the_scene_depends_on_the_source_image() {
    let mut desk = Desk::completed(&[], &[free(SOUND, RegionKind::SfxFloating)]);
    desk.assert_untouched();
    let scene = |desk: &Desk| {
        let plan = desk.orchestrator().plan(&desk.project).unwrap();
        fingerprint_of(&plan, StageKind::Typeset, UnitScope::Page(desk.page))
    };
    let before = scene(&desk);
    let mut pixels = drawn(PixelFormat::Gray8);
    pixels.reverse();
    let bytes = encoded(PixelFormat::Gray8, &pixels, None);
    let image = desk.project.assets().publish(desk.page, &bytes).unwrap();
    let mut parts = desk.project.page(desk.page).unwrap().0.page.into_parts();
    parts.source.fingerprint = image.fingerprint();
    edit_from_another_opening(&desk.root, |writer| {
        writer.confirm_asset(&image)?;
        writer.put_page(&Page::from_persisted(parts))
    });
    desk.run();
    desk.assert_untouched();
    assert_ne!(scene(&desk), before);
}

// ---------------------------------------------------------------------------
// Interrupciones

#[test]
fn without_any_fill_no_art_is_published() {
    let texts = [speech(SPEECH, BUBBLE), speech(OTHER_SPEECH, OTHER_BUBBLE)];
    let new = || Desk::new(PixelFormat::Gray8, &[BUBBLE, OTHER_BUBBLE], &texts);
    for at in [1, 2] {
        let mut desk = new();
        let options = RunOptions::default();
        let cancel = options.cancellation();
        *desk.vision.during.lock().unwrap() = Some((at, Box::new(move || cancel.cancel())));
        assert!(desk.run_with(&options).cancelled);
        assert_eq!(desk.vision.inpainted.load(Ordering::SeqCst), at);
        assert_eq!(
            desk.unit(StageKind::Clean, UnitScope::Page(desk.page)),
            None
        );
        assert_eq!(desk.run().executed, 1);
        desk.assert_art(&[CLEANED, OTHER_CLEANED], &[]);
    }

    // Ni con un error ni con un relleno en otro formato.
    for format in [None, Some(PixelFormat::Rgb8)] {
        let mut desk = new();
        *desk.vision.format.lock().unwrap() = format;
        if format.is_none() {
            desk.vision.fail_with(RUNTIME);
        }
        assert_eq!(desk.run().failed, 0);
        desk.assert_untouched();
        for bbox in [SPEECH, OTHER_SPEECH] {
            assert_eq!(desk.issues(desk.at(bbox).id()), FAILED);
        }
    }
}

const RUNTIME: fn() -> VisionError = || VisionError::Inference(AdapterFailure::Runtime);

/// La región que falla conserva todos sus píxeles, también los que cubriría el área de una
/// vecina, se rellene antes o después. Las demás se limpian.
#[test]
fn a_failed_fill_keeps_its_region_and_cleans_the_others() {
    const ABOVE: Box4 = [60, 30, 70, 60];
    let crossing = (letters(ABOVE), BUBBLE);
    let mut texts = [ABOVE, SPEECH].map(|bbox| speech(bbox, BUBBLE)).to_vec();
    texts.push(speech(OTHER_SPEECH, OTHER_BUBBLE));
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        for (broken, neighbour, cleaned) in [(ABOVE, SPEECH, CLEANED), (SPEECH, ABOVE, crossing)] {
            let mut desk = Desk::new(format, &[BUBBLE, OTHER_BUBBLE], &texts);
            desk.vision.fail_with(RUNTIME);
            desk.vision.broken.lock().unwrap().push(broken);
            let report = desk.run();
            assert_eq!(desk.outcome(&report), Some(UnitOutcome::Executed));
            let kept = Zone::Letters(letters(broken));
            desk.assert_art(&[cleaned, OTHER_CLEANED], &[kept]);
            assert_eq!(desk.issues(desk.at(broken).id()), FAILED);
            assert_eq!(desk.issues(desk.at(neighbour).id()), OVERLAP);
            assert_eq!(desk.issues(desk.at(OTHER_SPEECH).id()), []);
            // Está vigente: no se repite sola (§5).
            desk.assert_nothing_left();

            // Cuando se repite y sale bien, no queda nada de aquello. Antes de repetirla ya no
            // se muestra: se refiere a un arte que no vale.
            *desk.vision.failure.lock().unwrap() = None;
            desk.config
                .set_version(StageVersion::new(StageKind::Clean, "otra", "", "", ""));
            assert_eq!(desk.issues(desk.at(broken).id()), []);
            desk.run();
            desk.assert_art(&[CLEANED, crossing, OTHER_CLEANED], &[]);
            for bbox in [ABOVE, SPEECH, OTHER_SPEECH] {
                assert_eq!(desk.issues(desk.at(bbox).id()), []);
            }
        }
    }
}

/// Corregir la máscara retira la incidencia y repite el relleno.
#[test]
fn a_corrected_region_is_filled_again() {
    let mut desk = Desk::new(PixelFormat::Gray8, &[BUBBLE], &[speech(SPEECH, BUBBLE)]);
    desk.vision.fail_with(RUNTIME);
    desk.run();
    let id = desk.at(SPEECH).id();
    assert_eq!(desk.issues(id), FAILED);
    *desk.vision.failure.lock().unwrap() = None;
    desk.assert_nothing_left();
    let painted = desk.painted(letters(SPEECH), true);
    desk.edit(id, RegionEdit::TextMask(painted));
    desk.run();
    desk.assert_art(&[CLEANED], &[]);
    assert_eq!(desk.issues(id), []);
}

/// El texto de la que falla tapa toda el área de la otra: no queda nada limpio que guardar.
#[test]
fn a_failure_that_covers_the_other_region_leaves_no_art() {
    let mut inside = speech(OTHER_SPEECH, BUBBLE);
    inside.bbox = [50, 45, 40, 30];
    inside.text = Some(([60, 55, 10, 8], USABLE));
    let desk_texts = [speech(SPEECH, BUBBLE), inside];
    let mut desk = Desk::new(PixelFormat::Gray8, &[BUBBLE], &desk_texts);
    desk.vision.fail_with(RUNTIME);
    desk.vision.broken.lock().unwrap().push(SPEECH);
    assert_eq!(desk.run().failed, 0);
    assert_eq!(desk.vision.inpainted.load(Ordering::SeqCst), 2);
    desk.assert_untouched();
    assert_eq!(desk.issues(desk.at(SPEECH).id()), FAILED);
    assert_eq!(desk.issues(desk.at([50, 45, 40, 30]).id()), OVERLAP);
}

/// El modelo solo se echa en falta en la página que lo necesita, que no se publica a medias
/// ni se intenta dos veces. Las demás se limpian, también las que van después.
#[test]
fn a_missing_model_only_stops_the_page_that_needs_it() {
    let texts = [speech(SPEECH, BUBBLE), speech(OTHER_SPEECH, OTHER_BUBBLE)];
    let bubbles = [BUBBLE, OTHER_BUBBLE];
    let mut desk = Desk::imported(3, PixelFormat::Gray8, None, &bubbles, &texts);
    let pages = desk.project.load().unwrap().0.pages;
    let pages: Vec<_> = pages.iter().map(|page| page.page.id()).collect();
    desk.vision.fail_with(|| VisionError::ModelUnavailable);
    desk.vision.broken.lock().unwrap().push(OTHER_SPEECH);
    desk.vision.broken_pages.lock().unwrap().push(pages[0]);
    let report = desk.run();
    assert_eq!((report.failed, report.model_unavailable), (0, 1));
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::ModelUnavailable));
    let scope = UnitScope::Page(desk.page);
    assert_eq!(desk.unit(StageKind::Clean, scope), None);
    assert_eq!(desk.issues(desk.at(OTHER_SPEECH).id()), []);
    assert_eq!(desk.vision.inpainted.load(Ordering::SeqCst), 6);
    for page in &pages[1..] {
        desk.page = *page;
        desk.assert_art(&[CLEANED, OTHER_CLEANED], &[]);
    }

    // Con el modelo, solo falta esa.
    *desk.vision.failure.lock().unwrap() = None;
    assert_eq!(desk.run().executed, 1);
    desk.page = pages[0];
    desk.assert_art(&[CLEANED, OTHER_CLEANED], &[]);
}

/// El relleno sabe qué es letra en toda la página, también la que se protege y la de una
/// máscara poco fiable, y cuál es el globo de la región.
#[test]
fn the_fill_receives_its_bubble_and_every_text_of_the_page() {
    let provisional = Text {
        text: Some((letters(SOUND), PROVISIONAL)),
        ..free(SOUND, RegionKind::SfxFloating)
    };
    const SIGN: Box4 = [160, 20, 60, 40];
    let texts = [
        speech(SPEECH, BUBBLE),
        speech(OTHER_SPEECH, OTHER_BUBBLE),
        provisional,
        free(SIGN, RegionKind::BackgroundText),
    ];
    let desk = Desk::completed(&[BUBBLE, OTHER_BUBBLE], &texts);
    let received = desk.vision.received.lock().unwrap();
    assert_eq!(received.len(), 2);
    let all = [SPEECH, OTHER_SPEECH, SOUND, SIGN].map(letters);
    for ([found, text], bubble) in received.iter().zip([BUBBLE, OTHER_BUBBLE]) {
        assert_eq!(found.extent(), MaskExtent::Crop(crop(bubble)));
        assert!(found.bits().iter().all(|set| *set));
        assert_eq!(text.extent(), MaskExtent::FullPage);
        let pixels = (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y)));
        for ((x, y), set) in pixels.zip(text.bits()) {
            assert_eq!(all.iter().any(|bbox| contains(*bbox, x, y)), *set);
        }
    }
}

/// El editor protege otro texto mientras se limpia la página.
#[test]
fn an_edit_during_the_cleaning_wins() {
    let texts = [speech(SPEECH, BUBBLE), speech(OTHER_SPEECH, OTHER_BUBBLE)];
    let mut desk = Desk::new(PixelFormat::Gray8, &[BUBBLE, OTHER_BUBBLE], &texts);
    let until = Some(StageKind::EffectiveClassification);
    desk.run_with(&RunOptions::default().between(None, until));
    let id = desk.at(SPEECH).id();
    let root = desk.root.clone();
    let hook = move || {
        edit_from_another_opening(&root, |writer| {
            writer.update_region(id, |region| {
                region.text_mask_mut().clear_by_human(None);
                Ok(())
            })
        });
    };
    *desk.vision.during.lock().unwrap() = Some((2, Box::new(hook)));
    desk.run();
    desk.run();
    desk.assert_art(&[OTHER_CLEANED], &[]);
}

/// Lo que se hace en una página no afecta a las demás, ni al arte ni a las incidencias.
#[test]
fn each_page_is_cleaned_on_its_own() {
    let sound = Text {
        text: None,
        ..free(SOUND, RegionKind::SfxFloating)
    };
    let texts = [speech(SPEECH, BUBBLE), sound];
    let mut desk = Desk::imported(2, PixelFormat::Gray8, None, &[BUBBLE], &texts);
    assert_eq!(desk.run().failed, 0);
    let pages = desk.project.load().unwrap().0.pages;
    let [first, second] = [0, 1].map(|index: usize| pages[index].page.id());
    for page in [first, second] {
        desk.page = page;
        desk.assert_art(&[CLEANED], &[Zone::Box(SOUND)]);
        assert_eq!(desk.issues(desk.at(SPEECH).id()), OVERLAP);
    }
    let state = |desk: &mut Desk, page| {
        desk.page = page;
        (desk.clean(), desk.project.page(page).unwrap().0)
    };

    // En la segunda, el solape desaparece. La primera no cambia.
    let before = state(&mut desk, first);
    desk.page = second;
    let painted = desk.painted(letters(SOUND), true);
    desk.edit(desk.at(SOUND).id(), RegionEdit::TextMask(painted));
    let report = desk.run();
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::Executed));
    desk.assert_art(&[CLEANED], &[Zone::Letters(letters(SOUND))]);
    assert_eq!(desk.issues(desk.at(SPEECH).id()), []);
    desk.page = first;
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::Reused));
    assert_eq!(state(&mut desk, first), before);
    assert_eq!(desk.issues(desk.at(SPEECH).id()), OVERLAP);

    // Un parche en la segunda solo la cambia a ella.
    let before = state(&mut desk, first);
    desk.page = second;
    desk.paint(BLANK, 1);
    let report = desk.run();
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::Executed));
    desk.page = first;
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::Reused));
    assert_eq!(state(&mut desk, first), before);
    // Tampoco al limpiarla otra vez, aunque las dos tengan la misma imagen.
    desk.config
        .set_version(StageVersion::new(StageKind::Clean, "otra", "", "", ""));
    let report = desk.run();
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::Executed));
    desk.assert_art(&[CLEANED], &[Zone::Box(SOUND)]);
}

// ---------------------------------------------------------------------------
// Parches del editor

/// Una zona sin ningún texto.
const BLANK: Box4 = [160, 200, 40, 30];

/// Nivel de un canal de la pintura en un píxel de la página. Nunca es el de [`PAINT`].
fn paint_value(x: u32, y: u32, channel: u32, level: u8) -> u8 {
    level + ((x * 3 + y * 5 + channel) % 7) as u8
}

fn paint_png(format: PixelFormat, [left, top, width, height]: Box4, level: u8) -> Vec<u8> {
    let channels = format.channels() as u32;
    let pixels: Vec<u8> = (top..top + height)
        .flat_map(|y| (left..left + width).map(move |x| (x, y)))
        .flat_map(|(x, y)| (0..channels).map(move |c| paint_value(x, y, c, level)))
        .collect();
    let image = match format {
        PixelFormat::Rgb8 => image::ColorType::Rgb8,
        _ => image::ColorType::L8,
    };
    let mut bytes = Cursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut bytes,
        &pixels,
        width,
        height,
        image,
        image::ImageFormat::Png,
    )
    .unwrap();
    bytes.into_inner()
}

fn created_patch(outcome: &EditOutcome) -> PatchId {
    match outcome.activated[..] {
        [ElementRef::Patch(id)] => id,
        ref other => panic!("se creó un parche: {other:?}"),
    }
}

/// Lo que pone un parche en la página que se espera.
#[derive(Clone, Copy)]
enum Put {
    Level(u8),
    Original,
    /// Lo del relleno falso.
    Fill,
}

/// Aplica `put` en la caja, salvo donde `is_protected`.
fn put(
    pixels: &mut [u8],
    format: PixelFormat,
    area: Box4,
    put: Put,
    is_protected: impl Fn(u32, u32) -> bool,
) {
    let (original, channels) = (drawn(format), format.channels());
    for (x, y) in (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y))) {
        if !contains(area, x, y) || is_protected(x, y) {
            continue;
        }
        let start = (y * WIDTH + x) as usize * channels;
        for channel in 0..channels {
            pixels[start + channel] = match put {
                Put::Level(level) => paint_value(x, y, channel as u32, level),
                Put::Original => original[start + channel],
                Put::Fill => PAINT[channel],
            };
        }
    }
}

/// Cambia el contenido de un recurso guardado.
fn damage(desk: &Desk, asset: &AssetRef) {
    let path = asset_ref_path(&desk.root, asset);
    make_writable(&path);
    std::fs::write(path, b"otra cosa").unwrap();
}

fn nowhere(_: u32, _: u32) -> bool {
    false
}

/// Zona que marca el editor en la caja, con una máscara de página entera.
fn zone(area: Box4) -> MaskBitmap {
    marked(|x, y| contains(area, x, y))
}

fn marked(is_set: impl Fn(u32, u32) -> bool) -> MaskBitmap {
    let points = (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y)));
    let bits = points.map(|(x, y)| is_set(x, y)).collect();
    MaskBitmap::new(MaskExtent::FullPage, page_size(), bits).unwrap()
}

/// La máscara marca justo esos píxeles de la página.
#[track_caller]
fn assert_marks(mask: &MaskBitmap, is_set: impl Fn(u32, u32) -> bool) {
    for (x, y) in (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y))) {
        let found = mask.is_set_at_page(PixelPoint { x, y });
        assert_eq!(found, is_set(x, y), "({x}, {y})");
    }
}

/// Lo que se marca con un pincel no es un rectángulo: lo que rodea sin marcarlo se queda
/// como estaba en el arte limpio.
#[test]
fn a_filled_zone_keeps_what_it_surrounds() {
    let (around, hole) = ([30, 30, 100, 80], [50, 45, 40, 30]);
    let gray = PixelFormat::Gray8;
    let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE)]);
    let in_hole = |x, y| contains(hole, x, y);
    let zone = marked(|x, y| contains(around, x, y) && !in_hole(x, y));
    assert!(!desk.fill(&zone).unwrap().is_clipped);
    desk.run();
    let mut pixels = expected(gray, MARGIN, &[CLEANED], &[]);
    put(&mut pixels, gray, around, Put::Fill, in_hole);
    desk.assert_pixels(&pixels);
}

/// Tres parches que se pisan entre sí y pisan el texto limpio: gana el último en cada
/// píxel. Se deshacen, se rehacen, se archivan y se restauran sin perder su puesto, y
/// siguen al reabrir el proyecto y al volver a limpiar la página.
#[test]
fn patches_are_applied_in_the_order_of_their_commands() {
    let (first, second, third) = ([50, 45, 30, 30], [60, 55, 60, 30], [70, 40, 20, 60]);
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let mut desk = Desk::new(format, &[BUBBLE], &[speech(SPEECH, BUBBLE)]);
        desk.run();
        let clean = expected(format, MARGIN, &[CLEANED], &[]);
        let with = |patches: &[(Box4, Put)]| {
            let mut pixels = clean.clone();
            for (area, action) in patches {
                put(&mut pixels, format, *area, *action, nowhere);
            }
            pixels
        };
        let (a, b, c) = (
            (first, Put::Level(1)),
            (second, Put::Level(100)),
            (third, Put::Original),
        );
        let first = desk.paint(first, 1);
        desk.paint(second, 100);
        desk.restore(third);
        // Hasta que se vuelve a limpiar, el arte anterior no está vigente.
        desk.run();
        desk.assert_pixels(&with(&[a, b, c]));
        // El orden importa, y cada uno deja algo a la vista.
        for other in [&[b, a, c][..], &[a, c, b], &[a, b], &[b, c], &[a, c]] {
            assert_ne!(with(&[a, b, c]), with(other));
        }
        desk.assert_nothing_left();

        let mut desk = desk.reopen();
        desk.assert_nothing_left();
        desk.assert_pixels(&with(&[a, b, c]));

        desk.undo();
        desk.run();
        desk.assert_pixels(&with(&[a, b]));
        desk.undo();
        desk.run();
        desk.assert_pixels(&with(&[a]));
        desk.redo();
        desk.redo();
        desk.run();
        desk.assert_pixels(&with(&[a, b, c]));

        // Al volver, ocupa su puesto y no el último.
        desk.command(&EditorialCommand::ArchivePatch(first));
        desk.run();
        desk.assert_pixels(&with(&[b, c]));
        let next = desk.project.next_edits().unwrap().0;
        desk.command(&EditorialCommand::RestorePatch(first));
        assert_eq!(desk.project.next_edits().unwrap().0, next);
        desk.run();
        desk.assert_pixels(&with(&[a, b, c]));

        // Se mueve el texto: cambia lo que se limpia, y los parches se vuelven a aplicar.
        let moved = [40, 80, 60, 40];
        desk.vision
            .texts
            .lock()
            .unwrap()
            .push(speech(moved, BUBBLE));
        desk.edit(desk.at(SPEECH).id(), move_to(moved));
        desk.run();
        let mut pixels = expected(format, MARGIN, &[(letters(moved), BUBBLE)], &[]);
        for (area, action) in [a, b, c] {
            put(&mut pixels, format, area, action, nowhere);
        }
        assert_ne!(pixels, with(&[a, b, c]));
        desk.assert_pixels(&pixels);
        desk.assert_nothing_left();
    }
}

/// Un parche basta para publicar el arte, pero uno que no cambia nada no publica una copia
/// del original.
#[test]
fn only_a_patch_that_changes_something_publishes_art() {
    let mut desk = Desk::completed(&[], &[]);
    desk.assert_untouched();
    desk.restore(BLANK);
    desk.run();
    desk.assert_untouched();

    desk.paint(BLANK, 50);
    desk.run();
    let mut pixels = drawn(PixelFormat::Gray8);
    put(
        &mut pixels,
        PixelFormat::Gray8,
        BLANK,
        Put::Level(50),
        nowhere,
    );
    desk.assert_pixels(&pixels);
    desk.restore(BLANK);
    desk.run();
    desk.assert_untouched();

    // También si devuelve todo lo que se había limpiado.
    let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE)]);
    desk.restore(BUBBLE);
    desk.run();
    desk.assert_untouched();
    assert_eq!(desk.issues(desk.at(SPEECH).id()), []);
}

/// Un parche no cambia el arte protegido (§6.4), con las mismas máscaras y cajas que la
/// limpieza. Un diálogo que solo está pendiente de limpiar no lo limita.
#[test]
fn a_patch_never_touches_protected_art() {
    let whole = [0, 0, WIDTH, HEIGHT];
    let painted = |zones: &[Zone]| {
        let mut pixels = drawn(PixelFormat::Gray8);
        put(
            &mut pixels,
            PixelFormat::Gray8,
            whole,
            Put::Level(3),
            |x, y| {
                zones.iter().any(|zone| match *zone {
                    Zone::Letters(text) => reaches(text, MARGIN, x, y),
                    Zone::Box(bbox) => contains(bbox, x, y),
                })
            },
        );
        pixels
    };
    let no_mask = |text: Text| Text { text: None, ..text };
    let letters = Zone::Letters(letters(SOUND));
    let doubtful = Text {
        doubt: true,
        ..speech(SOUND, BUBBLE)
    };
    let cases = [
        (free(SOUND, RegionKind::SfxFloating), Some(letters)),
        (free(SOUND, RegionKind::BackgroundText), Some(letters)),
        (
            no_mask(free(SOUND, RegionKind::SfxFloating)),
            Some(Zone::Box(SOUND)),
        ),
        // Un texto suelto: fuera de todo globo.
        (free(SOUND, RegionKind::DialogueBubble), Some(letters)),
        (doubtful, Some(letters)),
        // Se conserva porque falta una máscara, no por lo que es.
        (no_mask(speech(SOUND, BUBBLE)), None),
        (
            Text {
                bubble: None,
                ..speech(SOUND, BUBBLE)
            },
            None,
        ),
    ];
    for (index, (text, zone)) in cases.into_iter().enumerate() {
        let bubbles = match text.class {
            DetectionClass::TextFree => vec![],
            _ => vec![BUBBLE],
        };
        let mut desk = Desk::completed(&bubbles, &[text]);
        desk.assert_untouched();
        desk.paint(whole, 3);
        desk.run();
        let expected = painted(zone.as_slice());
        assert!(desk.art().unwrap() == expected, "caso {index}");
        desk.assert_nothing_left();

        // Al descartarla, se protege siempre, por su caja.
        desk.edit(desk.at(SOUND).id(), set_kind(RegionKind::Ignore));
        desk.run();
        assert!(
            desk.art().unwrap() == painted(&[Zone::Box(SOUND)]),
            "caso {index}"
        );

        // Y al decidir que es un diálogo, deja de estarlo. El texto se pinta encima.
        desk.edit(desk.at(SOUND).id(), set_kind(RegionKind::DialogueBubble));
        desk.run();
        let is_loose = bubbles.is_empty();
        let has_mask = desk.at(SOUND).text_mask().value().is_some();
        let zones = match (is_loose, has_mask) {
            (false, _) => vec![],
            (true, true) => vec![letters],
            (true, false) => vec![Zone::Box(SOUND)],
        };
        assert!(desk.art().unwrap() == painted(&zones), "caso {index}");
    }
}

/// Resolver una duda, o encontrar el globo de un texto suelto, libera los parches aunque el
/// texto siga sin poderse limpiar.
#[test]
fn a_patch_is_applied_when_its_text_is_no_longer_protected() {
    let mut pixels = drawn(PixelFormat::Gray8);
    put(
        &mut pixels,
        PixelFormat::Gray8,
        SOUND,
        Put::Level(9),
        nowhere,
    );

    let doubtful = Text {
        doubt: true,
        text: None,
        ..speech(SOUND, BUBBLE)
    };
    let mut desk = Desk::completed(&[BUBBLE], &[doubtful]);
    desk.paint(SOUND, 9);
    desk.run();
    desk.assert_untouched();
    let doubtful = desk.at(SOUND).id();
    desk.edit(doubtful, RegionEdit::Kind(FieldEdit::Confirm));
    desk.run();
    desk.assert_pixels(&pixels);

    let loose = Text {
        text: None,
        ..free(SOUND, RegionKind::DialogueBubble)
    };
    let mut desk = Desk::completed(&[], &[loose]);
    desk.edit(desk.at(SOUND).id(), RegionEdit::Kind(FieldEdit::Confirm));
    desk.paint(SOUND, 9);
    desk.run();
    desk.assert_untouched();
    // La detección se repite y ahora encuentra su globo.
    desk.vision.bubbles.lock().unwrap().push(BUBBLE);
    desk.config
        .set_version(StageVersion::new(StageKind::Detect, "otra", "", "", ""));
    desk.run();
    desk.assert_pixels(&pixels);
}

/// De un diálogo que dibujó el editor en una página sin detectar no se sabe si está en un
/// globo: se protege hasta que se buscan, o hasta que el editor marca el suyo.
#[test]
fn a_text_is_protected_until_its_bubble_is_known() {
    let whole = [0, 0, WIDTH, HEIGHT];
    for marks_bubble in [false, true] {
        let mut desk = Desk::new(PixelFormat::Gray8, &[BUBBLE], &[]);
        desk.command(&EditorialCommand::CreateRegion {
            page: desk.page,
            geometry: RegionGeometry::from_bbox(boxed(SPEECH)),
            kind: RegionKind::DialogueBubble,
        });
        desk.paint(whole, 3);
        let run = |desk: &mut Desk, orchestrator: Orchestrator| {
            orchestrator
                .run_blocking(&mut desk.project, &RunOptions::default(), None)
                .unwrap();
        };
        let mut everything = drawn(PixelFormat::Gray8);
        put(
            &mut everything,
            PixelFormat::Gray8,
            whole,
            Put::Level(3),
            nowhere,
        );
        let mut around = drawn(PixelFormat::Gray8);
        let in_text = |x, y| contains(SPEECH, x, y);
        put(
            &mut around,
            PixelFormat::Gray8,
            whole,
            Put::Level(3),
            in_text,
        );

        let orchestrator = desk.without_detector();
        run(&mut desk, orchestrator);
        desk.assert_pixels(&around);
        let orchestrator = if marks_bubble {
            let bubble = desk.painted(BUBBLE, true);
            desk.edit(desk.at(SPEECH).id(), RegionEdit::BubbleMask(bubble));
            desk.without_detector()
        } else {
            desk.orchestrator()
        };
        run(&mut desk, orchestrator);
        desk.assert_pixels(&everything);
    }
}

/// Lo que se supo del globo vale para la caja que se buscó: al moverla, se protege hasta
/// buscarlo otra vez.
#[test]
fn a_moved_text_is_protected_until_its_bubble_is_searched_again() {
    let text = Text {
        bubble: None,
        ..speech(SPEECH, BUBBLE)
    };
    let mut desk = Desk::completed(&[BUBBLE], &[text]);
    assert!(!desk.fill(&zone([45, 75, 40, 20])).unwrap().is_clipped);
    desk.edit(desk.at(SPEECH).id(), move_to([40, 60, 60, 40]));
    assert!(desk.fill(&zone([45, 75, 40, 30])).unwrap().is_clipped);
}

/// Un tipo propio de la clasificación efectiva aún no lo sabe leer nadie (S5.3): podría ser
/// uno protegido.
#[test]
fn a_kind_that_cannot_be_read_is_protected_from_patches() {
    let whole = [0, 0, WIDTH, HEIGHT];
    let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE)]);
    desk.paint(whole, 3);
    let scope = UnitScope::Region(desk.at(SPEECH).id());
    let unit = desk
        .unit(StageKind::EffectiveClassification, scope)
        .unwrap();
    edit_from_another_opening(&desk.root, |writer| {
        let own = UnitResult::Digest(Fingerprint::from_bytes([1; 32]));
        writer.put_unit_state(&unit.state, &unit.outputs, own)
    });
    desk.run();
    let mut pixels = drawn(PixelFormat::Gray8);
    let in_text = |x, y| reaches(letters(SPEECH), MARGIN, x, y);
    put(
        &mut pixels,
        PixelFormat::Gray8,
        whole,
        Put::Level(3),
        in_text,
    );
    desk.assert_pixels(&pixels);
}

/// Un parche definido sobre otra imagen se conserva sin aplicarse, aunque su máscara ya no
/// quepa, y espera al editor, que lo confirma o lo archiva.
#[test]
fn a_patch_of_another_image_waits_for_the_editor() {
    let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE)]);
    let (fits, outside) = (desk.paint(BLANK, 50), desk.restore(OTHER_BUBBLE));
    // Se crea después que `fits` y lo pisa: sigue vigente.
    let [x, y, ..] = BLANK;
    let over = [x + 5, y + 5, 10, 10];
    desk.paint(over, 90);
    edit_from_another_opening(&desk.root, |writer| {
        for id in [fits, outside] {
            writer.update_patch(id, |patch| {
                patch.source_hash = Fingerprint::from_bytes([7; 32]);
                if id == outside {
                    patch.mask.extent = MaskExtent::Crop(crop([WIDTH, 0, 120, 100]));
                }
                Ok(())
            })?;
        }
        Ok(())
    });
    desk.run();
    let gray = PixelFormat::Gray8;
    let mut without = expected(gray, MARGIN, &[CLEANED], &[]);
    let mut pixels = without.clone();
    put(&mut without, gray, over, Put::Level(90), nowhere);
    put(&mut pixels, gray, BLANK, Put::Level(50), nowhere);
    put(&mut pixels, gray, over, Put::Level(90), nowhere);
    desk.assert_pixels(&without);
    assert_eq!(desk.patches().len(), 3);
    let waiting = |desk: &Desk| {
        let summary = desk.summary();
        let stale = summary.chapter.issues.get(&Issue::StaleHumanField).copied();
        let queue = summary.queue.into_iter().filter_map(|item| {
            let QueueTarget::Patch(id) = item.target else {
                return None;
            };
            assert!(item.blocks_publication);
            assert_eq!((item.page, item.position, item.status), (1, None, None));
            assert_eq!(item.issues, [Issue::StaleHumanField]);
            Some(id)
        });
        let queue: BTreeSet<PatchId> = queue.collect();
        assert_eq!(stale.unwrap_or_default(), queue.len());
        queue
    };
    assert_eq!(waiting(&desk), BTreeSet::from([fits, outside]));

    // El que no cabe no se puede confirmar.
    let error = desk.try_command(&EditorialCommand::ConfirmPatch(outside));
    assert!(matches!(
        error,
        Err(PipelineError::Patch(PatchFailure::InvalidMask))
    ));
    // Al confirmar el otro se aplica, en su puesto.
    desk.command(&EditorialCommand::ConfirmPatch(fits));
    assert_eq!(waiting(&desk), BTreeSet::from([outside]));
    desk.run();
    desk.assert_pixels(&pixels);
    desk.command(&EditorialCommand::ArchivePatch(outside));
    assert_eq!(waiting(&desk), BTreeSet::new());

    // Confirmarlo otra vez no cambia nada, y deshacerlo lo devuelve a la espera.
    let again = desk.command(&EditorialCommand::ConfirmPatch(fits));
    assert!(!again.changed);
    desk.undo();
    desk.undo();
    assert_eq!(waiting(&desk), BTreeSet::from([fits, outside]));
    desk.run();
    desk.assert_pixels(&without);
}

/// Un parche de una página no está pendiente en las demás, que tienen otra imagen.
#[test]
fn a_patch_only_concerns_its_page() {
    let gray = PixelFormat::Gray8;
    let other = encoded(gray, &vec![200; (WIDTH * HEIGHT) as usize], None);
    let pages = [encoded(gray, &drawn(gray), None), other];
    let mut desk = Desk::from_files(&pages, gray, &[], &[]);
    desk.paint(BLANK, 1);
    desk.run();
    let summary = desk.summary();
    let is_patch = |item: &QueueItem| matches!(item.target, QueueTarget::Patch(_));
    assert!(!summary.queue.iter().any(is_patch));
    assert!(!summary.chapter.issues.contains_key(&Issue::StaleHumanField));
}

/// Una máscara de página entera de otro tamaño, o una pintura de otro formato, encajan con
/// la imagen nueva si solo se mira el recorte. Tampoco se pueden confirmar.
#[test]
fn a_patch_that_cannot_be_applied_is_not_confirmed() {
    let mut desk = Desk::completed(&[], &[]);
    let (whole, painted) = (desk.paint(BLANK, 1), desk.paint(BLANK, 2));
    let small = mask_png(PixelSize::new(WIDTH - 1, HEIGHT).unwrap(), |_, _| true);
    let small = desk.publish(&small);
    let color = paint_png(PixelFormat::Rgb8, BLANK, 1);
    let color = desk.publish(&color);
    edit_from_another_opening(&desk.root, |writer| {
        writer.confirm_asset(&small)?;
        writer.confirm_asset(&color)?;
        for id in [whole, painted] {
            writer.update_patch(id, |patch| {
                patch.source_hash = Fingerprint::from_bytes([7; 32]);
                if id == whole {
                    patch.mask.extent = MaskExtent::FullPage;
                    patch.mask.asset.fingerprint = small.fingerprint();
                } else if let PatchAction::Paint(paint) = &mut patch.action {
                    paint.fingerprint = color.fingerprint();
                }
                Ok(())
            })?;
        }
        Ok(())
    });
    for (id, failure) in [
        (whole, PatchFailure::InvalidMask),
        (painted, PatchFailure::InvalidPaint),
    ] {
        let error = desk.try_command(&EditorialCommand::ConfirmPatch(id));
        assert!(matches!(error, Err(PipelineError::Patch(found)) if found == failure));
    }
    desk.run();
    desk.assert_untouched();
}

/// Un parche que no se podría aplicar se rechaza al crearlo, sin guardar nada.
#[test]
fn a_patch_that_cannot_be_applied_is_rejected() {
    let mut desk = Desk::completed(&[], &[]);
    let before = desk.project.revisions().unwrap();
    let [x, y, width, height] = BLANK;
    let create = |mask, patch| EditorialCommand::CreatePatch {
        page: desk.page,
        mask,
        patch,
    };
    let mask = desk.patch_mask(BLANK);
    let paint = |format, area| EditedPatch::Paint(desk.publish(&paint_png(format, area, 1)));
    let empty = EditedMask {
        asset: desk.publish(&mask_png(crop(BLANK).size(), |_, _| false)),
        ..mask
    };
    let outside = EditedMask {
        extent: MaskExtent::Crop(crop([WIDTH - 1, y, width, height])),
        ..mask
    };
    let other_size = EditedMask {
        extent: MaskExtent::Crop(crop([x, y, width, height + 1])),
        ..mask
    };
    let gray = PixelFormat::Gray8;
    let cases = [
        (create(empty, EditedPatch::Restore), PatchFailure::EmptyZone),
        (
            create(outside, EditedPatch::Restore),
            PatchFailure::InvalidMask,
        ),
        (
            create(other_size, EditedPatch::Restore),
            PatchFailure::InvalidMask,
        ),
        (
            create(mask, paint(PixelFormat::Rgb8, BLANK)),
            PatchFailure::InvalidPaint,
        ),
        (
            create(mask, paint(gray, [x, y, width + 1, height])),
            PatchFailure::InvalidPaint,
        ),
        (
            create(mask, EditedPatch::Paint(mask.asset)),
            PatchFailure::InvalidPaint,
        ),
    ];
    for (command, failure) in cases {
        let error = desk.try_command(&command).unwrap_err();
        assert!(
            matches!(error, PipelineError::Patch(found) if found == failure),
            "{error} en lugar de {failure}"
        );
    }
    assert_eq!(desk.project.revisions().unwrap(), before);
    assert_eq!(desk.patches(), []);

    let missing = PatchId::generate(&mut SequentialIdGenerator::new(1));
    for command in [
        EditorialCommand::ArchivePatch(missing),
        EditorialCommand::ConfirmPatch(missing),
        EditorialCommand::RestorePatch(missing),
    ] {
        assert!(matches!(
            desk.try_command(&command),
            Err(PipelineError::Element {
                element: ElementRef::Patch(id),
                error: StoreError::NotFound { .. },
            }) if id == missing
        ));
    }
    let active = desk.paint(BLANK, 1);
    assert!(matches!(
        desk.try_command(&EditorialCommand::RestorePatch(active)),
        Err(PipelineError::Element {
            error: StoreError::NotArchived { .. },
            ..
        })
    ));
    desk.command(&EditorialCommand::ArchivePatch(active));
    assert!(matches!(
        desk.try_command(&EditorialCommand::ArchivePatch(active)),
        Err(PipelineError::Element {
            error: StoreError::Archived { .. },
            ..
        })
    ));
}

/// Si se daña la pintura de un parche, la página falla: no se publica un arte sin él.
#[test]
fn a_damaged_patch_does_not_disappear_silently() {
    let mut desk = Desk::completed(&[BUBBLE], &[speech(SPEECH, BUBBLE)]);
    desk.paint(BLANK, 50);
    let PatchAction::Paint(paint) = desk.patches()[0].action else {
        panic!("el parche pinta");
    };
    damage(&desk, &paint);
    let report = desk.run();
    assert_eq!(desk.outcome(&report), Some(UnitOutcome::Failed));
    assert_eq!(desk.clean().state.status, UnitStatus::Failed);
}

/// Un relleno que falló deja de impedir la publicación cuando el editor tapa el texto con
/// pintura, y vuelve a hacerlo si destapa alguna letra.
#[test]
fn painting_over_a_text_that_was_not_filled_resolves_it() {
    let mut desk = Desk::new(PixelFormat::Gray8, &[BUBBLE], &[speech(SPEECH, BUBBLE)]);
    desk.vision.fail_with(|| {
        VisionError::InvalidInput(musubi_domain::stages::vision::InvalidVisionInput::ImageTooLarge)
    });
    desk.run();
    let id = desk.at(SPEECH).id();
    assert_eq!(desk.issues(id), FAILED);

    let [x, y, width, height] = letters(SPEECH);
    desk.paint([x, y, width - 1, height], 200);
    desk.run();
    assert_eq!(desk.issues(id), FAILED);
    desk.paint([x + width - 1, y, 1, height], 200);
    desk.run();
    assert_eq!(desk.issues(id), []);
    desk.assert_nothing_left();

    let restored = desk.restore([x + 3, y + 3, 1, 1]);
    desk.run();
    assert_eq!(desk.issues(id), FAILED);
    desk.command(&EditorialCommand::ArchivePatch(restored));
    desk.run();
    assert_eq!(desk.issues(id), []);
}

/// Solo cuenta el texto que está en su globo, y tapar uno no resuelve los demás.
#[test]
fn painting_over_a_text_only_resolves_what_it_covers() {
    // Las letras sobresalen del globo por la derecha.
    let sticking_out = [110, 50, 60, 40];
    let texts = [
        speech(sticking_out, BUBBLE),
        speech(OTHER_SPEECH, OTHER_BUBBLE),
    ];
    let mut desk = Desk::new(PixelFormat::Gray8, &[BUBBLE, OTHER_BUBBLE], &texts);
    desk.vision
        .fail_with(|| VisionError::Inference(AdapterFailure::Other));
    desk.run();
    let [first, second] = [sticking_out, OTHER_SPEECH].map(|bbox| desk.at(bbox).id());
    assert_eq!([first, second].map(|id| desk.issues(id)), [FAILED, FAILED]);

    let [x, y, width, height] = letters(sticking_out);
    let inside = BUBBLE[0] + BUBBLE[2] - x;
    assert!((1..width).contains(&inside));
    desk.paint([x, y, inside, height], 200);
    desk.run();
    assert_eq!([first, second].map(|id| desk.issues(id)), [&[], FAILED]);
}

// ---------------------------------------------------------------------------
// Relleno de una zona

/// Rellenar una zona la guarda como un parche que se puede deshacer. Solo cambia sus
/// píxeles, parte del original con los parches anteriores y no repite lo ya limpiado.
#[test]
fn a_filled_zone_changes_nothing_outside() {
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let mut desk = Desk::new(format, &[BUBBLE], &[speech(SPEECH, BUBBLE)]);
        desk.run();
        let [x, y, ..] = BLANK;
        let earlier = [x - 10, y - 10, 30, 30];
        desk.paint(earlier, 60);
        let outcome = desk.fill(&zone(BLANK)).unwrap();
        assert!(!outcome.is_clipped);
        created_patch(&outcome.edit);
        let mut base = drawn(format);
        put(&mut base, format, earlier, Put::Level(60), nowhere);
        let (image, text) = desk.vision.filled_from.lock().unwrap().take().unwrap();
        assert!(image == base);
        // Para que no cuente las letras como fondo.
        assert_marks(&text, |x, y| contains(letters(SPEECH), x, y));

        desk.run();
        let mut pixels = expected(format, MARGIN, &[CLEANED], &[]);
        put(&mut pixels, format, earlier, Put::Level(60), nowhere);
        let without = pixels.clone();
        put(&mut pixels, format, BLANK, Put::Fill, nowhere);
        desk.assert_pixels(&pixels);
        desk.assert_nothing_left();

        // Guarda solo lo que marcó el editor.
        let patch = desk.patches()[1];
        assert_eq!(patch.mask.extent, MaskExtent::Crop(crop(BLANK)));
        let mut desk = desk.reopen();
        desk.undo();
        desk.run();
        desk.assert_pixels(&without);
        desk.redo();
        desk.run();
        desk.assert_pixels(&pixels);
    }
}

/// Lo protegido de la zona queda como estaba, y se avisa.
#[test]
fn a_filled_zone_keeps_the_protected_art() {
    let mut desk = Desk::completed(&[], &[free(SOUND, RegionKind::SfxFloating)]);
    let around = [60, 30, 100, 90];
    let outcome = desk.fill(&zone(around)).unwrap();
    assert!(outcome.is_clipped);
    desk.run();
    let mut pixels = drawn(PixelFormat::Gray8);
    let protected = |x, y| reaches(letters(SOUND), MARGIN, x, y);
    put(
        &mut pixels,
        PixelFormat::Gray8,
        around,
        Put::Fill,
        protected,
    );
    desk.assert_pixels(&pixels);

    let before = desk.project.revisions().unwrap();
    let [x, y, ..] = letters(SOUND);
    let size = PixelSize::new(4, 4).unwrap();
    let small = MaskBitmap::new(MaskExtent::FullPage, size, vec![true; 16]).unwrap();
    let failures = [
        (zone([x + 2, y + 2, 5, 5]), PatchFailure::ProtectedZone),
        (zone([0, 0, 0, 0]), PatchFailure::EmptyZone),
        (small, PatchFailure::InvalidMask),
    ];
    for (zone, failure) in failures {
        let error = desk.fill(&zone).unwrap_err();
        assert!(matches!(error, PipelineError::Patch(found) if found == failure));
    }
    assert_eq!(desk.project.revisions().unwrap(), before);
}

/// Si el relleno no termina, no se guarda nada y se dice por qué.
#[test]
fn a_zone_that_is_not_filled_saves_nothing() {
    use musubi_domain::stages::vision::InvalidVisionInput::ImageTooLarge;

    let mut desk = Desk::completed(&[], &[]);
    let before = desk.project.revisions().unwrap();
    let failures: [(fn() -> VisionError, PatchFailure); 2] = [
        (
            || VisionError::InvalidInput(ImageTooLarge),
            PatchFailure::ZoneTooLarge,
        ),
        (
            || VisionError::ModelUnavailable,
            PatchFailure::Stage(StageError::ModelUnavailable),
        ),
    ];
    for (error, failure) in failures {
        desk.vision.fail_with(error);
        let error = desk.fill(&zone(BLANK)).unwrap_err();
        assert!(matches!(error, PipelineError::Patch(found) if found == failure));
    }
    *desk.vision.failure.lock().unwrap() = None;

    // Una página que no existe no es una que ha cambiado.
    let missing = PageId::generate(&mut SequentialIdGenerator::new(1));
    let page = std::mem::replace(&mut desk.page, missing);
    assert!(matches!(
        desk.fill(&zone(BLANK)),
        Err(PipelineError::Element {
            element: ElementRef::Page(id),
            error: StoreError::NotFound { .. },
        }) if id == missing
    ));
    desk.page = page;

    // Sin ningún relleno registrado.
    let error = Orchestrator::new(PipelineConfig::default()).fill_zone(
        &mut desk.project,
        desk.page,
        &zone(BLANK),
        &before,
        &CancellationToken::new(),
    );
    assert!(matches!(
        error,
        Err(PipelineError::Patch(PatchFailure::Stage(
            StageError::ModelUnavailable
        )))
    ));

    // Cancelado durante el relleno.
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let call = desk.vision.inpainted.load(Ordering::SeqCst) + 1;
    *desk.vision.during.lock().unwrap() = Some((call, Box::new(move || token.cancel())));
    let error = desk.fill_with(&zone(BLANK), &before, &cancel);
    assert!(matches!(error, Err(PipelineError::Cancelled)));
    assert_eq!(desk.project.revisions().unwrap(), before);
    assert_eq!(desk.patches(), []);

    // La página cambia durante el relleno, o ya había cambiado antes de empezar.
    let root = desk.root.clone();
    let hook = move || {
        edit_from_another_opening(&root, |writer| {
            let page = writer.content()?.pages[0].page.id();
            writer.update_page(page, |page| {
                page.note_band_mut().clear_by_human(None);
                Ok(())
            })
        });
    };
    *desk.vision.during.lock().unwrap() = Some((call + 1, Box::new(hook)));
    for calls in [call + 1, call + 1] {
        let error = desk.fill_with(&zone(BLANK), &before, &CancellationToken::new());
        assert!(matches!(
            error,
            Err(PipelineError::Store(StoreError::ScopeConflict { .. }))
        ));
        assert_eq!(desk.vision.inpainted.load(Ordering::SeqCst), calls);
    }
    assert_eq!(desk.patches(), []);
}
