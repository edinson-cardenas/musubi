//! Los rellenos de verdad, sobre páginas dibujadas: plano y de degradado sin ningún modelo
//! instalado, y `lama-manga` donde hace falta (§6.4). Lo demás de la etapa se prueba con un
//! relleno falso en `clean.rs`.

mod support;

use musubi_domain::stages::vision::{
    BubbleSegmentInput, BubbleSegmenter, ClassifyInput, DetectInput, DetectOutput, Detection,
    DetectionClass, Detector, KindProposal, MaskProposal, RegionClassifier, TextMaskInput,
    VisionError,
};
use musubi_domain::{MaskBitmap, PixelFormat, PixelPoint, PixelRect};
use musubi_pipeline::{
    BubbleSegStage, ClassifyStage, DetectStage, EffectiveClassificationStage, InpaintSettings,
    ModelFailureKind, PatchFailure,
};
use support::*;

type Box4 = [u32; 4];

const WIDTH: u32 = 400;
const HEIGHT: u32 = 560;

/// En la primera página, el fondo del globo de arriba es una trama; en la segunda, liso. El
/// del otro es un degradado en las dos.
const BUBBLES: [Box4; 2] = [[40, 40, 300, 200], [40, 300, 300, 200]];
const SPEECHES: [Box4; 2] = [[120, 100, 100, 60], [120, 360, 100, 60]];
/// Una onomatopeya que entra en el globo de arriba y toca el margen de su texto.
const SOUND: Box4 = [223, 110, 140, 30];

/// Tinta de los textos.
const INK: u8 = 10;
/// Lo que se dilata una máscara a 300 ppp.
const MARGIN: u32 = 3;

fn contains([left, top, width, height]: Box4, x: u32, y: u32) -> bool {
    (left..left + width).contains(&x) && (top..top + height).contains(&y)
}

/// Letras: barras de 4 píxeles cada 8, que al dilatarlas llenan la caja.
fn is_letter(bbox: Box4, x: u32, y: u32) -> bool {
    contains(bbox, x, y) && (x - bbox[0]) % 8 < 4
}

/// El píxel está en la caja o en su margen.
fn reaches([left, top, width, height]: Box4, x: u32, y: u32) -> bool {
    let distance = |at: u32, start: u32, length: u32| {
        start
            .saturating_sub(at)
            .max((at + 1).saturating_sub(start + length))
    };
    let (across, down) = (distance(x, left, width), distance(y, top, height));
    4 * (across * across + down * down) <= (2 * MARGIN + 1).pow(2)
}

/// Lo único que puede cambiar del texto `index`.
fn is_authorized(index: usize, x: u32, y: u32) -> bool {
    reaches(SPEECHES[index], x, y) && !reaches(SOUND, x, y)
}

fn points() -> impl Iterator<Item = (u32, u32)> {
    (0..HEIGHT).flat_map(|y| (0..WIDTH).map(move |x| (x, y)))
}

/// El fondo de la página, sin textos.
fn background(page: usize, x: u32, y: u32, channel: u32) -> u8 {
    let level = if contains(BUBBLES[0], x, y) {
        let is_dot = (x % 8).abs_diff(4).pow(2) + (y % 8).abs_diff(4).pow(2) < 6;
        if page == 0 && is_dot {
            60
        } else {
            240 - 15 * channel
        }
    } else if contains(BUBBLES[1], x, y) {
        20 + (x + y) / 4 + 10 * channel
    } else {
        (x * 7 + y * 13 + channel * 29 + x * y) % 200 + 20
    };
    level as u8
}

fn drawn(page: usize, format: PixelFormat) -> Vec<u8> {
    let pixels = points().flat_map(|(x, y)| {
        let has_ink = SPEECHES
            .iter()
            .chain([&SOUND])
            .any(|bbox| is_letter(*bbox, x, y));
        let level = move |channel| background(page, x, y, channel);
        (0..format.channels() as u32).map(move |channel| if has_ink { INK } else { level(channel) })
    });
    pixels.collect()
}

/// Encuentra lo que se ha dibujado.
struct Known;

fn boxed([x, y, width, height]: Box4) -> Rect {
    rect(x as f32, y as f32, width as f32, height as f32)
}

fn mask(bbox: Box4, is_set: impl Fn(u32, u32) -> bool) -> Option<MaskProposal> {
    let [x, y, width, height] = bbox;
    let size = PixelSize::new(width, height).unwrap();
    let extent = MaskExtent::Crop(PixelRect::new(PixelPoint { x, y }, size).unwrap());
    let bits = (y..y + height).flat_map(|y| (x..x + width).map(move |x| (x, y)));
    let bits = bits.map(|(x, y)| is_set(x, y)).collect();
    Some(MaskProposal {
        mask: MaskBitmap::new(extent, PixelSize::new(WIDTH, HEIGHT).unwrap(), bits).unwrap(),
        quality: MaskQuality::Usable,
        confidence: None,
    })
}

impl Detector for Known {
    fn detect(&self, _: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        let classes = [
            (DetectionClass::Bubble, &BUBBLES[..]),
            (DetectionClass::TextBubble, &SPEECHES[..]),
            (DetectionClass::TextFree, &[SOUND][..]),
        ];
        let detections = classes.into_iter().flat_map(|(class, boxes)| {
            boxes.iter().map(move |bbox| Detection {
                bbox: boxed(*bbox),
                class,
                confidence: Confidence::new(0.9).unwrap(),
                is_class_doubtful: false,
            })
        });
        Ok(DetectOutput {
            detections: detections.collect(),
        })
    }

    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        let mut texts = SPEECHES.into_iter().chain([SOUND]);
        let bbox = texts.find(|bbox| boxed(*bbox) == input.bbox).unwrap();
        Ok(mask(bbox, |x, y| is_letter(bbox, x, y)))
    }
}

impl BubbleSegmenter for Known {
    fn segment(&self, input: &BubbleSegmentInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        let mut pairs = SPEECHES.into_iter().zip(BUBBLES);
        let found = pairs.find(|(text, _)| boxed(*text) == input.region_bbox);
        Ok(found.and_then(|(_, bubble)| mask(bubble, |_, _| true)))
    }
}

impl RegionClassifier for Known {
    fn classify(&self, input: &ClassifyInput<'_>) -> Result<KindProposal, VisionError> {
        let is_sound = input.region_bbox == boxed(SOUND);
        Ok(KindProposal {
            kind: if is_sound {
                RegionKind::SfxFloating
            } else {
                RegionKind::DialogueBubble
            },
            confidence: Confidence::new(0.9).unwrap(),
            has_cleaning_doubt: false,
        })
    }
}

struct Desk {
    project: Project,
    format: PixelFormat,
    pages: Vec<PageId>,
    /// Al final: el proyecto debe cerrarse antes de borrar la carpeta.
    folder: tempfile::TempDir,
}

impl Desk {
    fn new(format: PixelFormat) -> Self {
        Self::with_ink(format, None)
    }

    /// Con una mancha de tinta en las dos páginas.
    fn with_ink(format: PixelFormat, stain: Option<Box4>) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let input = folder.path().join("paginas");
        std::fs::create_dir(&input).unwrap();
        let color = match format {
            PixelFormat::Gray8 => image::ColorType::L8,
            _ => image::ColorType::Rgb8,
        };
        for page in 0..2 {
            let file = input.join(format!("{page}.png"));
            let mut pixels = drawn(page, format);
            let inked = points().zip(pixels.chunks_exact_mut(format.channels()));
            for ((x, y), pixel) in inked {
                if stain.is_some_and(|stain| contains(stain, x, y)) {
                    pixel.fill(INK);
                }
            }
            image::save_buffer(file, &pixels, WIDTH, HEIGHT, color).unwrap();
        }
        let request = ImportRequest {
            project: folder.path().join("cap.musubi"),
            input,
            series: None,
            source_language: SourceLanguage::Japanese,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        let project = import_project(&request, &CancellationToken::new())
            .unwrap()
            .project;
        let pages = project.load().unwrap().0.pages;
        Self {
            pages: pages.iter().map(|page| page.page.id()).collect(),
            project,
            format,
            folder,
        }
    }

    fn without_model(&self) -> ModelFiles {
        model_files(&self.folder.path().join("sin-instalar"))
    }

    /// Resultado de cada página, tras ejecutar hasta `clean`.
    fn run(&mut self, orchestrator: &Orchestrator) -> Vec<UnitOutcome> {
        let report = orchestrator
            .run_blocking(&mut self.project, &RunOptions::default(), None)
            .unwrap();
        let outcome = |page| report.outcome_for(&unit_key(StageKind::Clean, UnitScope::Page(page)));
        let outcomes = self.pages.iter().map(|page| outcome(*page).unwrap());
        outcomes.collect()
    }

    fn art(&self, page: usize) -> Option<AssetRef> {
        let scope = UnitScope::Page(self.pages[page]);
        let units = self.project.unit_states().unwrap();
        let clean = units
            .into_iter()
            .find(|unit| unit.state.stage == StageKind::Clean && unit.state.scope == scope)?;
        clean.outputs.first().copied()
    }

    /// Cambio de cada canal del arte que está en el área del texto `index`, con el fondo
    /// que había debajo. Fuera de las áreas autorizadas no cambia ninguno.
    #[track_caller]
    fn filled(&self, page: usize) -> [Vec<(u8, u8)>; 2] {
        let bytes = self.project.read_asset(&self.art(page).unwrap()).unwrap();
        let art = image::load_from_memory(&bytes).unwrap();
        let channels = self.format.channels();
        assert_eq!(usize::from(art.color().channel_count()), channels);
        let (art, original) = (art.into_bytes(), drawn(page, self.format));
        assert_eq!(art.len(), original.len());
        let mut filled = [vec![], vec![]];
        let pixels = art
            .chunks_exact(channels)
            .zip(original.chunks_exact(channels));
        for ((x, y), (found, original)) in points().zip(pixels) {
            match (0..2).find(|index| is_authorized(*index, x, y)) {
                Some(index) => {
                    let under = (0..).map(|channel| background(page, x, y, channel));
                    filled[index].extend(found.iter().copied().zip(under));
                }
                None => assert_eq!(found, original, "({x}, {y}) no se podía tocar"),
            }
        }
        filled
    }
}

/// Las etapas del programa, salvo que encuentran lo dibujado sin buscarlo.
fn orchestrator(config: PipelineConfig, files: ModelFiles) -> Orchestrator {
    let mut orchestrator = Orchestrator::new(config);
    let known = Arc::new(Known);
    orchestrator
        .register_models(files)
        .register(DetectStage::new(known.clone()))
        .register(BubbleSegStage::new(known.clone()))
        .register(ClassifyStage::new(known))
        .register(EffectiveClassificationStage);
    orchestrator
}

#[track_caller]
fn assert_close(filled: &[(u8, u8)], tolerance: u8) {
    assert!(!filled.is_empty());
    for (found, under) in filled {
        assert!(found.abs_diff(*under) <= tolerance, "{found} y {under}");
    }
}

/// Sin ningún modelo se limpian los fondos lisos y los degradados. Solo espera la página con
/// una trama, que no se publica a medias aunque su otro globo no lo necesite.
#[test]
fn only_a_page_with_screentone_waits_for_the_model() {
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let mut desk = Desk::new(format);
        let orchestrator = orchestrator(PipelineConfig::default(), desk.without_model());
        let missing = [UnitOutcome::ModelUnavailable, UnitOutcome::Executed];
        assert_eq!(desk.run(&orchestrator), missing);
        assert_eq!(desk.art(0), None);
        let [flat, gradient] = desk.filled(1);
        assert_close(&flat, 0);
        assert_close(&gradient, 1);

        let failure = orchestrator.model_failure(StageKind::Clean, SourceLanguage::Japanese);
        let failure = failure.unwrap();
        if cfg!(all(windows, target_arch = "x86_64")) {
            assert_eq!(failure.kind(), ModelFailureKind::NotInstalled);
            assert!(failure.to_string().contains("init-models"));
        }
        let missing = [UnitOutcome::ModelUnavailable, UnitOutcome::Reused];
        assert_eq!(desk.run(&orchestrator), missing);
    }
}

/// Una mancha en el fondo liso de un globo, en otro sitio que su texto, se rellena sin
/// modelo con los niveles que la rodean. En la trama hace falta, y no se guarda nada.
#[test]
fn a_zone_marked_by_the_editor_uses_the_same_fills() {
    const STAIN: Box4 = [60, 60, 30, 20];
    let bits = points().map(|(x, y)| contains(STAIN, x, y)).collect();
    let size = PixelSize::new(WIDTH, HEIGHT).unwrap();
    let zone = MaskBitmap::new(MaskExtent::FullPage, size, bits).unwrap();
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let mut desk = Desk::with_ink(format, Some(STAIN));
        let orchestrator = orchestrator(PipelineConfig::default(), desk.without_model());
        desk.run(&orchestrator);
        let [screentone, flat] = desk.pages[..] else {
            panic!("hay dos páginas");
        };
        let cancel = CancellationToken::new();
        let mut fill = |page| {
            let seen = desk.project.revisions().unwrap();
            orchestrator.fill_zone(&mut desk.project, page, &zone, &seen, &cancel)
        };
        assert!(matches!(
            fill(screentone),
            Err(PipelineError::Patch(PatchFailure::Stage(
                StageError::ModelUnavailable
            )))
        ));
        assert!(!fill(flat).unwrap().is_clipped);
        assert_eq!(desk.project.load().unwrap().0.patches.len(), 1);

        desk.run(&orchestrator);
        let bytes = desk.project.read_asset(&desk.art(1).unwrap()).unwrap();
        let art = image::load_from_memory(&bytes).unwrap().into_bytes();
        let found = points().zip(art.chunks_exact(format.channels()));
        for ((x, y), found) in found.filter(|((x, y), _)| contains(STAIN, *x, *y)) {
            let under = (0..).map(|channel| background(1, x, y, channel));
            assert!(found.iter().copied().eq(under.take(found.len())));
        }
    }
}

/// Con otro umbral se ejecuta ese relleno, no el de siempre.
#[test]
fn the_configured_fill_is_the_one_that_runs() {
    let mut config = PipelineConfig::default();
    config.set_inpaint(InpaintSettings::new(95).unwrap());
    let mut desk = Desk::new(PixelFormat::Gray8);
    let orchestrator = orchestrator(config, desk.without_model());
    let expected = [UnitOutcome::ModelUnavailable, UnitOutcome::Executed];
    assert_eq!(desk.run(&orchestrator), expected);
}

/// Con el modelo instalado se completa la que esperaba. Tampoco él cambia nada fuera del
/// área, y repetirlo da los mismos bytes.
#[test]
fn the_installed_model_fills_the_screentone_and_nothing_else() {
    // Un solo relleno para todo: cargar el modelo es lento.
    let installed = orchestrator(PipelineConfig::default(), installed_models());
    let mut config = PipelineConfig::default();
    config.set_version(StageVersion::new(StageKind::Clean, "otra", "", "", ""));
    let mut again = orchestrator(config, installed_models());
    let clean = installed.registry().driver(StageKind::Clean).unwrap();
    again.register_shared(Arc::clone(clean));
    for format in [PixelFormat::Gray8, PixelFormat::Rgb8] {
        let mut desk = Desk::new(format);
        desk.run(&orchestrator(
            PipelineConfig::default(),
            desk.without_model(),
        ));
        let completed = [UnitOutcome::Executed, UnitOutcome::Reused];
        assert_eq!(desk.run(&installed), completed);
        let [screentone, gradient] = desk.filled(0);
        assert_close(&gradient, 1);
        // La trama sigue, con sus puntos y su nivel, y las letras no.
        let mean = |levels: &mut dyn Iterator<Item = u8>| {
            let levels: Vec<f64> = levels.map(f64::from).collect();
            levels.iter().sum::<f64>() / levels.len() as f64
        };
        let found = mean(&mut screentone.iter().map(|(found, _)| *found));
        let under = mean(&mut screentone.iter().map(|(_, under)| *under));
        assert!((found - under).abs() < 12.0, "{found} y {under}");
        let error = mean(
            &mut screentone
                .iter()
                .map(|(found, under)| found.abs_diff(*under)),
        );
        assert!(error < 40.0, "{error}");

        let art = desk.art(0);
        assert_eq!(desk.run(&again), [UnitOutcome::Executed; 2]);
        assert_eq!(desk.art(0), art);
    }
}

/// El arte no se guarda nunca con la huella de otros ajustes ni de otro relleno.
#[test]
fn a_fill_that_is_not_the_one_of_the_fingerprint_is_rejected() {
    let mut desk = Desk::new(PixelFormat::Gray8);
    let mut settings = PipelineConfig::default();
    settings.set_inpaint(InpaintSettings::new(95).unwrap());
    let mut identity = PipelineConfig::default();
    identity.set_inpainter("otro");
    for config in [settings, identity] {
        let other = orchestrator(PipelineConfig::default(), desk.without_model());
        let clean = other.registry().driver(StageKind::Clean).unwrap();
        let mut mixed = orchestrator(config, desk.without_model());
        mixed.register_shared(Arc::clone(clean));
        assert_eq!(desk.run(&mixed), [UnitOutcome::Failed; 2]);
    }
}
