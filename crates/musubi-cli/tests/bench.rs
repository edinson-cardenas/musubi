//! `musubi bench` con páginas dibujadas: la referencia se conoce píxel a píxel (S3.6, §9).

mod support;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use musubi_cli::corpus::{CorpusSplit, export_annotations, read_corpus_chapter};
use musubi_cli::{Locations, Session, command, execute};
use musubi_pipeline::{
    BubbleSegStage, BubbleSegmentInput, BubbleSegmenter, CancellationToken, Confidence,
    DetectInput, DetectOutput, DetectStage, Detection, DetectionClass, Detector, EditorialText,
    ImportRequest, MaskBitmap, MaskExtent, MaskProposal, MaskQuality, ModelFailure,
    ModelFailureKind, OcrEngine, OcrInput, OcrOutput, OcrStage, Orchestrator, PipelineConfig, Rect,
    SourceLanguage, StageDriver, StageError, StageInput, StageKind, StageOutcome, TargetLanguage,
    TextMaskInput, VisionError,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const SIZE: (u32, u32) = (400, 600);
/// Nada de esto puede aparecer en pantalla ni en el informe.
const SECRET: &str = "秘密";
const FOLDER: &str = "titulo-privado";

/// Caja de un texto: izquierda, arriba, ancho y alto.
type Area = [u32; 4];

/// Los dos globos, de derecha a izquierda, y una onomatopeya sobre el dibujo.
const FIRST: Area = [250, 70, 60, 100];
const SECOND: Area = [80, 80, 60, 100];
const SFX: Area = [150, 420, 100, 60];
/// Donde el detector ve un texto que no hay.
const NOTHING: Area = [20, 500, 60, 60];

fn rect([x, y, width, height]: Area) -> Rect {
    Rect::new(x as f32, y as f32, width as f32, height as f32).unwrap()
}

fn is_stroke(x: u32, y: u32, [left, top, width, height]: Area) -> bool {
    let (inner_x, inner_y) = (x.wrapping_sub(left + 10), y.wrapping_sub(top + 10));
    inner_x < width - 20 && inner_y < height - 20 && inner_x % 12 < 4 && inner_y % 14 < 9
}

/// Elipse del globo de un texto, con un margen fuera de su borde.
fn is_in_balloon(x: u32, y: u32, [left, top, width, height]: Area, margin: f32) -> bool {
    let center = |start: u32, length: u32| start as f32 + length as f32 / 2.0;
    let dx = (x as f32 - center(left, width)) / (width as f32 * 0.9 + margin);
    let dy = (y as f32 - center(top, height)) / (height as f32 * 0.85 + margin);
    dx * dx + dy * dy <= 1.0
}

fn is_inside(x: u32, y: u32, [left, top, width, height]: Area) -> bool {
    (left..left + width).contains(&x) && (top..top + height).contains(&y)
}

fn strokes(area: Area) -> usize {
    (0..SIZE.1)
        .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
        .filter(|(x, y)| is_stroke(*x, *y, area))
        .count()
}

fn gray_png(pixel: impl Fn(u32, u32) -> u8) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(Cursor::new(&mut out), SIZE.0, SIZE.1);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    let pixels: Vec<u8> = (0..SIZE.1)
        .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
        .map(|(x, y)| pixel(x, y))
        .collect();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    out
}

/// Página con dos globos blancos sobre un fondo gris. `shade` distingue las páginas.
fn page(shade: u8) -> Vec<u8> {
    gray_png(|x, y| {
        let texts = [FIRST, SECOND, SFX];
        if texts.iter().any(|text| is_stroke(x, y, *text)) {
            0
        } else if [FIRST, SECOND]
            .iter()
            .any(|text| is_in_balloon(x, y, *text, 0.0))
        {
            255
        } else if [FIRST, SECOND]
            .iter()
            .any(|text| is_in_balloon(x, y, *text, 4.0))
        {
            0
        } else {
            shade
        }
    })
}

/// Detector que encuentra lo que se le dice en todas las páginas con globos.
struct FakeDetector {
    detections: Vec<(Area, DetectionClass, f32)>,
    /// Texto que podría ser de la otra clase.
    doubtful: Option<Area>,
    /// Texto cuya máscara no es apta para limpiar.
    provisional: Option<Area>,
}

impl Detector for FakeDetector {
    fn detect(&self, _: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        let detections = self
            .detections
            .iter()
            .map(|(area, class, confidence)| Detection {
                bbox: rect(*area),
                class: *class,
                confidence: Confidence::new(*confidence).unwrap(),
                is_class_doubtful: self.doubtful == Some(*area),
            });
        Ok(DetectOutput {
            detections: detections.collect(),
        })
    }

    /// Marca los trazos dibujados, y nada donde no hay texto.
    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        let texts = [FIRST, SECOND, SFX];
        let Some(area) = texts.into_iter().find(|area| rect(*area) == input.bbox) else {
            return Ok(None);
        };
        let bits = (0..SIZE.1)
            .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
            .map(|(x, y)| is_stroke(x, y, area))
            .collect();
        Ok(Some(MaskProposal {
            mask: MaskBitmap::new(MaskExtent::FullPage, input.image.size(), bits).unwrap(),
            quality: if self.provisional == Some(area) {
                MaskQuality::Provisional
            } else {
                MaskQuality::Usable
            },
            confidence: None,
        }))
    }
}

/// Segmentador que da el mismo globo a todos los textos.
struct FakeSegmenter(Area, MaskQuality);

impl BubbleSegmenter for FakeSegmenter {
    fn segment(&self, input: &BubbleSegmentInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        let bits = (0..SIZE.1)
            .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
            .map(|(x, y)| is_inside(x, y, self.0))
            .collect();
        Ok(Some(MaskProposal {
            mask: MaskBitmap::new(MaskExtent::FullPage, input.image.size(), bits).unwrap(),
            quality: self.1,
            confidence: None,
        }))
    }
}

type Before = Arc<dyn Fn() -> Result<(), VisionError> + Send + Sync>;

/// Lector que conoce el texto de cada caja.
struct FakeReader {
    language: SourceLanguage,
    texts: Vec<(Area, &'static str, f32)>,
    before: Before,
}

impl OcrEngine for FakeReader {
    fn recognize(&self, input: &OcrInput<'_>) -> Result<OcrOutput, VisionError> {
        (self.before)()?;
        assert_eq!(input.language, self.language);
        let known = self.texts.iter().find(|(area, ..)| {
            let area = rect(*area);
            area.iou(input.bbox) > 0.5
        });
        let (text, confidence) = known.map_or(("", 0.1), |(_, text, trust)| (*text, *trust));
        Ok(OcrOutput {
            text: EditorialText::new(text),
            confidence: Confidence::new(confidence).ok(),
            raw_text: None,
        })
    }
}

/// Etapa que siempre falla.
struct Broken(StageKind, StageError);

impl StageDriver for Broken {
    fn stage(&self) -> StageKind {
        self.0
    }

    fn execute(&self, _: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        Err(self.1)
    }
}

/// Lector al que le falta el modelo inglés.
struct WithoutEnglish(OcrStage);

impl StageDriver for WithoutEnglish {
    fn stage(&self) -> StageKind {
        self.0.stage()
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        self.0.execute(input)
    }

    fn model_failure(&self, language: SourceLanguage) -> Option<ModelFailure> {
        (language == SourceLanguage::English)
            .then(|| ModelFailure::new(ModelFailureKind::NotInstalled, "falta el lector"))
    }
}

struct Output {
    code: i32,
    out: String,
    err: String,
}

/// Corpus y proyecto de los que salen las páginas.
struct Desk {
    folder: TempDir,
    detections: Vec<(Area, DetectionClass, f32)>,
    doubtful: Option<Area>,
    texts: Vec<(Area, &'static str, f32)>,
    english: Vec<(Area, &'static str, f32)>,
    provisional: Option<Area>,
    /// Lo que se da por globo de cualquier texto.
    balloon: Option<(Area, MaskQuality)>,
    has_english: bool,
    /// Etapa que falla, y cómo.
    broken: Option<(StageKind, StageError)>,
    /// Etapa sin ejecutor.
    has_classifier: bool,
    synced: Vec<PathBuf>,
    before: Before,
    cancel: CancellationToken,
}

impl Desk {
    fn new() -> Self {
        let folder = tempfile::Builder::new().prefix(FOLDER).tempdir().unwrap();
        fs::create_dir(folder.path().join("temporal")).unwrap();
        Self {
            folder,
            // La onomatopeya no se detecta.
            detections: vec![
                (FIRST, DetectionClass::TextBubble, 0.95),
                (SECOND, DetectionClass::TextBubble, 0.55),
                (NOTHING, DetectionClass::TextFree, 0.35),
                ([222, 31, 116, 178], DetectionClass::Bubble, 0.97),
            ],
            doubtful: None,
            texts: vec![
                (FIRST, "秘密です!?", 0.99),
                (SECOND, "さよなら", 0.45),
                (SFX, "ドン", 0.90),
            ],
            english: vec![(FIRST, "HELLO THERE", 0.99), (SECOND, "GOODBYE", 0.99)],
            provisional: None,
            balloon: None,
            has_english: true,
            broken: None,
            has_classifier: true,
            synced: Vec::new(),
            before: Arc::new(|| Ok(())),
            cancel: CancellationToken::new(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// Capítulo de una página por cada tono, con todo anotado.
    fn chapter(&self, alias: &str, split: CorpusSplit, language: SourceLanguage, shades: &[u8]) {
        let pages: Vec<_> = shades.iter().map(|shade| page(*shade)).collect();
        self.chapter_of(alias, split, language, &pages);
    }

    fn chapter_of(
        &self,
        alias: &str,
        split: CorpusSplit,
        language: SourceLanguage,
        pages: &[Vec<u8>],
    ) {
        let input = self.path(&format!("{alias}-paginas"));
        fs::create_dir(&input).unwrap();
        for (number, page) in (1..).zip(pages) {
            fs::write(input.join(format!("{number}.png")), page).unwrap();
        }
        let request = ImportRequest {
            project: self.project(alias),
            input,
            series: None,
            source_language: language,
            target_language: TargetLanguage::LatinAmericanSpanish,
            from: None,
        };
        let project = Orchestrator::new(PipelineConfig::default())
            .import_project(&request, &CancellationToken::new(), || {})
            .unwrap()
            .project;
        let out = self.corpus(alias, split);
        fs::create_dir_all(out.parent().unwrap()).unwrap();
        export_annotations(&project, &out, alias, split).unwrap();
        let text = gray_png(|x, y| {
            let is_text = [FIRST, SECOND].iter().any(|text| is_stroke(x, y, *text));
            if is_text { 255 } else { 0 }
        });
        let balloons = gray_png(|x, y| {
            let mut grays = [(FIRST, 1), (SECOND, 2)].into_iter();
            grays
                .find(|(area, _)| is_in_balloon(x, y, *area, 0.0))
                .map_or(0, |(_, gray)| gray)
        });
        for number in 1..=pages.len() {
            let name = format!("{number:03}");
            change(&out.join(format!("pages/{name}.json")), |page| {
                let [first, second] = match language {
                    SourceLanguage::Japanese => ["秘密です！？", "さようなら♥"],
                    _ => ["HELLO THERE", "GOOD BYE"],
                };
                page["regions"] = json!([
                    region(1, "DialogueBubble", FIRST, first),
                    region(2, "DialogueBubble", SECOND, second),
                    region(3, "SfxFloating", SFX, "ドン"),
                    region(4, "Ignore", [300, 500, 40, 40], ""),
                ]);
            });
            fs::write(out.join(format!("masks/{name}.png")), &text).unwrap();
            fs::write(out.join(format!("balloons/{name}.png")), &balloons).unwrap();
            change(&out.join("manifest.json"), |manifest| {
                let page = &mut manifest["pages"][number - 1];
                page["complete"] = json!(true);
                for (field, folder) in [("text_mask", "masks"), ("balloon_mask", "balloons")] {
                    let file = format!("{folder}/{name}.png");
                    page[field] = json!({ "state": "reviewed", "file": file });
                }
            });
        }
    }

    fn project(&self, alias: &str) -> PathBuf {
        self.path(&format!("{alias}.musubi"))
    }

    fn corpus(&self, alias: &str, split: CorpusSplit) -> PathBuf {
        let split = match split {
            CorpusSplit::Calibration => "calibration",
            CorpusSplit::Evaluation => "evaluation",
        };
        self.path("corpus").join(split).join(alias)
    }

    /// Un capítulo japonés de calibración, `cap-01`, con una página.
    fn with_chapter() -> Self {
        let desk = Self::new();
        desk.chapter(
            "cap-01",
            CorpusSplit::Calibration,
            SourceLanguage::Japanese,
            &[180],
        );
        desk
    }

    fn arguments(&self, projects: &[&str]) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = vec!["bench".into()];
        arguments.extend(["--dataset".into(), self.path("corpus").into()]);
        for project in projects {
            arguments.extend(["--project".into(), self.project(project).into()]);
        }
        arguments.extend(["--report".into(), self.path("informe.json").into()]);
        arguments
    }

    fn bench(&self, projects: &[&str]) -> Output {
        self.musubi(&self.arguments(projects))
    }

    fn musubi(&self, arguments: &[OsString]) -> Output {
        let program = OsString::from("musubi");
        let matches = command()
            .try_get_matches_from([&program].into_iter().chain(arguments))
            .unwrap();
        let detector = FakeDetector {
            detections: self.detections.clone(),
            doubtful: self.doubtful,
            provisional: self.provisional,
        };
        let mut orchestrator = Orchestrator::new(PipelineConfig::default());
        orchestrator
            .register(DetectStage::new(Arc::new(detector)))
            .register_bubble_segmenter()
            .register_panel_detector();
        if let Some((balloon, quality)) = self.balloon {
            let segmenter = Arc::new(FakeSegmenter(balloon, quality));
            orchestrator.register(BubbleSegStage::new(segmenter));
        }
        if self.has_classifier {
            orchestrator.register_classifier();
        }
        let readers = [
            (SourceLanguage::Japanese, &self.texts),
            (SourceLanguage::English, &self.english),
        ];
        let ocr = OcrStage::new(readers.map(|(language, texts)| {
            let reader: Arc<dyn OcrEngine> = Arc::new(FakeReader {
                language,
                texts: texts.clone(),
                before: Arc::clone(&self.before),
            });
            (language, reader)
        }));
        if self.has_english {
            orchestrator.register(ocr);
        } else {
            orchestrator.register(WithoutEnglish(ocr));
        }
        if let Some((stage, error)) = self.broken {
            orchestrator.register(Broken(stage, error));
        }
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let exit = execute(
            &matches,
            &mut Session {
                orchestrator,
                labels: &|_| Vec::new(),
                cancel: self.cancel.clone(),
                locations: Locations::new(self.synced.clone(), support::canonicalize),
                temporary: self.path("temporal"),
                out: &mut out,
                err: &mut err,
            },
        );
        let output = Output {
            code: exit.expect("una orden de proyecto").code().into(),
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        };
        self.assert_private(&format!("{}{}", output.out, output.err));
        // `musubi-bench-otra` lo pone una prueba.
        let left = fs::read_dir(self.path("temporal")).unwrap();
        let mut left = left.map(|entry| entry.unwrap().file_name());
        assert!(
            left.all(|name| name == "musubi-bench-otra"),
            "queda una copia de las páginas"
        );
        output
    }

    #[track_caller]
    fn assert_private(&self, shown: &str) {
        for private in [SECRET, FOLDER, "さよなら", ".musubi", "paginas"] {
            assert!(!shown.contains(private), "{private}: {shown}");
        }
    }

    fn report(&self) -> Value {
        let text = fs::read_to_string(self.path("informe.json")).unwrap();
        self.assert_private(&text);
        serde_json::from_str(&text).unwrap()
    }
}

fn region(order: u32, kind: &str, [x, y, width, height]: Area, text: &str) -> Value {
    let text = match text {
        "" => json!({ "state": "unset" }),
        text => json!({ "state": "set", "value": text }),
    };
    json!({
        "id": format!("01ARZ3NDEKTSV4RRFFQ69G5F{order:02}"),
        "panel_id": null,
        "reading_order": order,
        "kind": kind,
        "background": null,
        "bbox": { "x": x, "y": y, "width": width, "height": height },
        "polygon": null,
        "source_text": text,
    })
}

fn change(path: &Path, change: impl FnOnce(&mut Value)) {
    let mut value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    change(&mut value);
    fs::write(path, value.to_string()).unwrap();
}

fn outcome<'a>(group: &'a Value, metric: &str) -> &'a Value {
    let outcomes = group["outcomes"].as_array().unwrap();
    outcomes
        .iter()
        .find(|found| found["metric"] == metric)
        .unwrap()
}

fn close(found: &Value, expected: f64) -> bool {
    (found.as_f64().unwrap() - expected).abs() < 1e-9
}

#[test]
fn known_pages_give_the_known_counts() {
    let desk = Desk::with_chapter();
    // La referencia de D7 marca 100 píxeles que Musubi no ve en el primer texto, y no marca
    // uno de los trazos del segundo.
    let more = |x: u32, y: u32| (250..260).contains(&x) && (70..80).contains(&y);
    let less = |x: u32, y: u32| (90..94).contains(&x) && (90..99).contains(&y);
    let is_reference = |x, y| {
        let is_text = [FIRST, SECOND].iter().any(|text| is_stroke(x, y, *text));
        (is_text && !less(x, y)) || more(x, y)
    };
    let mask = gray_png(|x, y| u8::from(is_reference(x, y)) * 255);
    let corpus = desk.corpus("cap-01", CorpusSplit::Calibration);
    fs::write(corpus.join("masks/001.png"), mask).unwrap();
    let output = desk.bench(&["cap-01"]);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    let report = desk.report();
    let group = &report["groups"][0];
    let counts = &group["counts"];
    assert_eq!(counts["failed_units"], json!({}));
    assert_eq!(counts["failed_units_with_reference_boxes"], json!({}));

    // La onomatopeya no se detecta, y hay una detección donde no hay texto.
    let detection = &counts["detection"];
    assert_eq!(
        [
            &detection["references"],
            &detection["detections"],
            &detection["matched"]
        ],
        [3, 3, 2]
    );
    assert_eq!(
        detection["by_kind"],
        json!({
            "DialogueBubble": { "references": 2, "matched": 2 },
            "SfxFloating": { "references": 1, "matched": 0 },
        })
    );
    for (minimum, detections, matched) in [
        ("0.30", 3, 2),
        ("0.50", 2, 2),
        ("0.60", 1, 1),
        // El límite es inclusivo, y el globo, con 0,97, no es un texto.
        ("0.95", 1, 1),
    ] {
        assert_eq!(
            detection["by_confidence"][minimum],
            json!({ "detections": detections, "matched": matched })
        );
    }

    let classification = &counts["classification"];
    assert_eq!(
        classification["by_kind"],
        json!({
            "DialogueBubble": { "matched": 2, "correct_group": 2, "same_kind": 2, "doubtful": 0 },
        })
    );
    assert_eq!(classification["wrongly_cleanable"]["protected_regions"], 0);

    // El segundo par incluye el texto sin detectar.
    assert_eq!(
        counts["order"],
        json!({ "pairs": 2, "kept": 1, "kept_with_reference_boxes": 2 })
    );

    for field in ["balloons", "balloons_with_reference_boxes"] {
        let balloons = &counts[field];
        assert_eq!([&balloons["references"], &balloons["missing"]], [2, 0]);
        assert!(balloons["iou_sum"].as_f64().unwrap() > 1.98, "{balloons}");
        assert_eq!(balloons["masks"]["masks"], 2);
        assert_eq!(balloons["masks"]["usable"], 2);
    }
    let strokes = strokes(FIRST) + strokes(SECOND);
    assert_eq!(
        counts["text_mask"],
        json!({ "flat": {
            "regions": 2, "missing": 0, "usable": 2, "on_target": 1,
            "reference": strokes - 36 + 100, "predicted": strokes, "common": strokes - 36,
        }})
    );

    // «！？» y «!?» son iguales, «♥» no se compara y «さようなら» pierde una letra.
    let ocr = &counts["ocr"];
    let dialogue = json!({ "texts": 2, "exact": 1, "missing": 0, "characters": 11, "errors": 1 });
    let sfx = |exact: u32, missing: u32, errors: u32| json!({ "texts": 1, "exact": exact, "missing": missing, "characters": 2, "errors": errors });
    assert_eq!(
        ocr["with_reference_boxes"],
        json!({ "DialogueBubble": dialogue, "SfxFloating": sfx(1, 0, 0) })
    );
    assert_eq!(
        ocr["with_detected_boxes"],
        json!({ "DialogueBubble": dialogue, "SfxFloating": sfx(0, 1, 2) })
    );
    assert_eq!([&ocr["texts_with_symbols"], &ocr["only_symbols"]], [1, 0]);
    // La lectura errónea tiene 0,45 de confianza; la onomatopeya, 0,90.
    let trust = |kind: &str, minimum: &str| ocr["by_confidence"][kind][minimum].clone();
    let expected = |accepted: u32, wrong: u32, rejected: u32, right: u32| {
        json!({
            "accepted": accepted, "accepted_wrong": wrong,
            "rejected": rejected, "rejected_right": right,
        })
    };
    assert_eq!(trust("DialogueBubble", "0.40"), expected(2, 1, 0, 0));
    assert_eq!(trust("DialogueBubble", "0.50"), expected(1, 0, 1, 0));
    assert_eq!(trust("SfxFloating", "0.90"), expected(1, 0, 0, 0));
    assert_eq!(trust("SfxFloating", "0.95"), expected(0, 0, 1, 1));

    let common = (strokes - 36) as f64;
    let iou = |field: &str| counts[field]["iou_sum"].as_f64().unwrap();
    for (metric, numerator, denominator, met) in [
        ("detection_coverage", 2.0, 3, Some(false)),
        ("detection_precision", 2.0, 3, None),
        ("classification_group", 2.0, 2, Some(true)),
        ("balloon_iou", iou("balloons"), 2, Some(true)),
        (
            "balloon_iou_with_reference_boxes",
            iou("balloons_with_reference_boxes"),
            2,
            None,
        ),
        ("text_mask_coverage", common, strokes + 64, Some(false)),
        ("text_mask_precision", common, strokes, Some(true)),
        ("reading_order", 1.0, 2, Some(false)),
        ("reading_order_with_reference_boxes", 2.0, 2, None),
        ("ocr_cer_balloons", 1.0, 11, Some(true)),
        ("ocr_cer_balloons_with_detected_boxes", 1.0, 11, None),
    ] {
        let outcome = outcome(group, metric);
        assert!(close(&outcome["numerator"], numerator), "{outcome}");
        assert_eq!(outcome["denominator"], denominator, "{outcome}");
        assert!(
            close(&outcome["value"], numerator / denominator as f64),
            "{outcome}"
        );
        assert_eq!(outcome["met"].as_bool(), met, "{outcome}");
    }
    assert_eq!(group["outcomes"].as_array().unwrap().len(), 11);
    for line in [
        "Calibración en japonés: 1 capítulo, 1 página y 3 textos.",
        "Detección, cobertura: 66,66 % (2 de 3). Objetivo: al menos 95 %. No alcanzado.",
        "Lectura en globos, errores: 9,10 % (1 de 11). Objetivo: como máximo 10 %. Alcanzado.",
        "Orden de lectura, con las cajas anotadas: 100,00 % (2 de 2).",
    ] {
        assert!(output.out.contains(line), "{line}: {}", output.out);
    }

    let chapter = &report["chapters"][0];
    assert_eq!(chapter["alias"], "cap-01");
    let sample = read_corpus_chapter(&corpus).unwrap().sample.to_hex();
    assert_eq!(chapter["sample"], sample);
    assert_eq!(chapter["by_page"][0]["page"], 1);
    assert_eq!(chapter["by_page"][0]["detection"], *detection);
    let configuration = &report["configuration"];
    assert!(configuration["ocr"]["ja"].is_string() && configuration["ocr"]["en"].is_null());
    let config = PipelineConfig::default();
    assert_eq!(
        configuration["text_mask_version"],
        config.text_mask_version()
    );
    assert_eq!(
        configuration["reading_order_version"],
        config.reading_order_version()
    );
    let detection: BTreeMap<_, _> = config.detection().identity().into_iter().collect();
    assert_eq!(configuration["detection"], json!(detection));
    let versions = configuration["stage_versions"].as_object().unwrap();
    assert_eq!(
        versions.keys().collect::<Vec<_>>(),
        ["bubble_seg", "classify", "detect", "ocr", "panels_order"]
    );
}

#[test]
fn partitions_and_languages_are_never_added_up() {
    let desk = Desk::with_chapter();
    let (ja, en) = (SourceLanguage::Japanese, SourceLanguage::English);
    desk.chapter("cap-02", CorpusSplit::Calibration, ja, &[150, 160]);
    desk.chapter("cap-03", CorpusSplit::Calibration, en, &[140]);
    desk.chapter("cap-04", CorpusSplit::Evaluation, ja, &[130]);
    let output = desk.bench(&["cap-04", "cap-03", "cap-02", "cap-01"]);
    assert_eq!((output.code, output.err.as_str()), (0, ""));
    let report = desk.report();
    let groups: Vec<_> = report["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| {
            (
                group["split"].as_str().unwrap(),
                group["source_language"].as_str().unwrap(),
                group["chapters"].as_u64().unwrap(),
                group["counts"]["pages"].as_u64().unwrap(),
                group["counts"]["detection"]["references"].as_u64().unwrap(),
                outcome(group, "ocr_cer_balloons")["met"].as_bool(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        [
            ("calibration", "ja", 2, 3, 9, Some(true)),
            // El inglés no tiene objetivo.
            ("calibration", "en", 1, 1, 3, None),
            ("evaluation", "ja", 1, 1, 3, Some(true)),
        ]
    );
    // Cada idioma con su lector y su forma de comparar: falta un espacio.
    let reading = outcome(&report["groups"][1], "ocr_cer_balloons");
    assert_eq!(
        [&reading["numerator"], &reading["denominator"]],
        [&json!(1.0), &json!(19)]
    );
    // Un solo capítulo también se puede medir.
    let mut arguments = desk.arguments(&["cap-04"]);
    arguments[2] = desk.corpus("cap-04", CorpusSplit::Evaluation).into();
    assert_eq!(desk.musubi(&arguments).code, 0);
    assert_eq!(desk.report()["chapters"].as_array().unwrap().len(), 1);
}

#[test]
fn only_finished_pages_are_measured() {
    let desk = Desk::new();
    let split = CorpusSplit::Calibration;
    desk.chapter("cap-01", split, SourceLanguage::Japanese, &[180, 170, 160]);
    let manifest = desk.corpus("cap-01", split).join("manifest.json");
    change(&manifest, |manifest| {
        manifest["pages"][1]["complete"] = json!(false);
        manifest["pages"][2]["text_mask"] = json!({ "state": "todo", "file": null });
        manifest["pages"][2]["balloon_mask"] = json!({ "state": "not_applicable", "file": null });
    });
    let output = desk.bench(&["cap-01"]);
    assert_eq!(output.code, 0, "{}", output.err);
    assert!(
        output.out.contains("1 página sin terminar: no se mide."),
        "{}",
        output.out
    );
    let report = desk.report();
    let chapter = &report["chapters"][0];
    assert_eq!([&chapter["pages"], &chapter["measured_pages"]], [3, 2]);
    // Conservan su número, y sin máscaras no hay nada que medir de ellas.
    assert_eq!(
        [
            &chapter["by_page"][0]["page"],
            &chapter["by_page"][1]["page"]
        ],
        [1, 3]
    );
    assert_eq!(chapter["by_page"][1]["text_mask"], json!({}));
    let counts = &report["groups"][0]["counts"];
    assert_eq!(counts["balloons"]["references"], 2);
    assert_eq!(counts["text_mask"]["flat"]["regions"], 2);
    assert_eq!(
        counts["ocr"]["with_reference_boxes"]["DialogueBubble"]["texts"],
        4
    );

    change(&manifest, |manifest| {
        for page in manifest["pages"].as_array_mut().unwrap() {
            page["complete"] = json!(false);
        }
    });
    let output = desk.bench(&["cap-01"]);
    assert_eq!(output.code, 2);
    assert!(
        output.err.contains("ninguna página está terminada"),
        "{}",
        output.err
    );
}

#[test]
fn a_blank_page_counts_its_false_detections() {
    let desk = Desk::with_chapter();
    let out = desk.corpus("cap-01", CorpusSplit::Calibration);
    change(&out.join("pages/001.json"), |page| {
        page["regions"] = json!([])
    });
    fs::write(out.join("balloons/001.png"), gray_png(|_, _| 0)).unwrap();
    assert_eq!(desk.bench(&["cap-01"]).code, 0);
    let report = desk.report();
    let group = &report["groups"][0];
    assert_eq!(group["counts"]["detection"]["detections"], 3);
    assert_eq!(group["counts"]["order"]["pairs"], 0);
    let coverage = outcome(group, "detection_coverage");
    assert!(coverage["value"].is_null() && coverage["met"].is_null());
    assert_eq!(outcome(group, "detection_precision")["value"], 0.0);
}

/// Lo que se borraría sobre el dibujo es lo que D7 no ve.
#[test]
fn art_that_would_be_cleaned_is_counted() {
    let mut desk = Desk::with_chapter();
    let page = desk
        .corpus("cap-01", CorpusSplit::Calibration)
        .join("pages/001.json");
    let wrong = |desk: &Desk| {
        // Sin él en la referencia, su globo sobra en la máscara.
        let balloons = desk
            .corpus("cap-01", CorpusSplit::Calibration)
            .join("balloons/001.png");
        let first = gray_png(|x, y| u8::from(is_in_balloon(x, y, FIRST, 0.0)));
        fs::write(balloons, first).unwrap();
        assert_eq!(desk.bench(&["cap-01"]).code, 0);
        let report = desk.report();
        let counts = &report["groups"][0]["counts"];
        counts["classification"].clone()
    };
    change(&page, |page| {
        page["regions"][1]["kind"] = json!("BackgroundText")
    });
    let classification = wrong(&desk);
    assert_eq!(
        [&classification["matched"], &classification["correct_group"]],
        [2, 1]
    );
    assert_eq!(
        classification["wrongly_cleanable"],
        json!({
            "protected_regions": 1, "false_detections": 0,
            "doubtful": 0, "pixels": strokes(SECOND),
        })
    );
    // La misma detección sin referencia es falsa.
    change(&page, |page| {
        let regions = page["regions"].as_array_mut().unwrap();
        regions.remove(1);
        for (order, region) in (1..).zip(regions) {
            region["reading_order"] = json!(order);
        }
    });
    let classification = wrong(&desk);
    assert_eq!(
        [&classification["matched"], &classification["correct_group"]],
        [1, 1]
    );
    assert_eq!(
        classification["wrongly_cleanable"],
        json!({
            "protected_regions": 0, "false_detections": 1,
            "doubtful": 0, "pixels": strokes(SECOND),
        })
    );
    // Tampoco se borra lo que está fuera del globo, ni nada si una de las máscaras no es apta.
    let pixels = |desk: &Desk| wrong(desk)["wrongly_cleanable"]["pixels"].as_u64();
    let left = [SECOND[0], SECOND[1], 30, SECOND[3]];
    desk.balloon = Some((left, MaskQuality::Usable));
    let inside = (0..SIZE.1)
        .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
        .filter(|(x, y)| is_stroke(*x, *y, SECOND) && is_inside(*x, *y, left));
    let inside = inside.count();
    assert!(inside > 0 && inside < strokes(SECOND));
    assert_eq!(pixels(&desk), Some(inside as u64));
    // Con la caja de su globo, un contorno no apto no deja duda: la única es la del texto
    // que no hay.
    let balloon = ([52, 41, 116, 178], DetectionClass::Bubble, 0.97);
    desk.detections.push(balloon);
    desk.balloon = Some((left, MaskQuality::Provisional));
    assert_eq!(
        wrong(&desk)["wrongly_cleanable"],
        json!({ "protected_regions": 0, "false_detections": 2, "doubtful": 1, "pixels": 0 })
    );
    desk.balloon = None;
    desk.provisional = Some(SECOND);
    assert_eq!(pixels(&desk), Some(0));
    desk.provisional = None;
    // Con duda no se limpia: ninguno de sus píxeles está en riesgo.
    desk.doubtful = Some(SECOND);
    assert_eq!(
        wrong(&desk)["wrongly_cleanable"],
        json!({ "protected_regions": 0, "false_detections": 1, "doubtful": 1, "pixels": 0 })
    );
}

#[test]
fn texts_in_the_same_balloon_are_measured_together() {
    let desk = Desk::with_chapter();
    let path = desk
        .corpus("cap-01", CorpusSplit::Calibration)
        .join("balloons/001.png");
    let is_balloon = |x, y| {
        [FIRST, SECOND]
            .iter()
            .any(|area| is_in_balloon(x, y, *area, 0.0))
    };
    fs::write(path, gray_png(|x, y| u8::from(is_balloon(x, y)))).unwrap();
    assert_eq!(desk.bench(&["cap-01"]).code, 0);
    let balloons = desk.report()["groups"][0]["counts"]["balloons"].clone();
    assert_eq!(balloons["references"], 1);
    assert!(balloons["iou_sum"].as_f64().unwrap() > 0.99, "{balloons}");
}

#[test]
fn the_background_of_a_text_ends_with_its_balloon() {
    let desk = Desk::new();
    let split = CorpusSplit::Calibration;
    // Una banda oscura junto a los trazos de los dos textos, dentro del anillo.
    let is_band = |x: u32, area: Area| x >= area[0] + 53;
    let drawn = gray_png(|x, y| {
        let band = [FIRST, SECOND]
            .iter()
            .any(|area| is_in_balloon(x, y, *area, 0.0) && is_band(x, *area));
        let is_text = [FIRST, SECOND, SFX]
            .iter()
            .any(|text| is_stroke(x, y, *text));
        let is_white = [FIRST, SECOND]
            .iter()
            .any(|text| is_in_balloon(x, y, *text, 0.0));
        match (is_text, band, is_white) {
            (true, ..) => 0,
            (_, true, _) => 100,
            (.., true) => 255,
            _ => 180,
        }
    });
    desk.chapter_of("cap-01", split, SourceLanguage::Japanese, &[drawn]);
    // Solo del primero se dice que la banda no es de su globo.
    let balloons = gray_png(|x, y| {
        if is_in_balloon(x, y, FIRST, 0.0) && !is_band(x, FIRST) {
            1
        } else {
            u8::from(is_in_balloon(x, y, SECOND, 0.0)) * 2
        }
    });
    fs::write(
        desk.corpus("cap-01", split).join("balloons/001.png"),
        balloons,
    )
    .unwrap();
    assert_eq!(desk.bench(&["cap-01"]).code, 0);
    let pixels = desk.report()["groups"][0]["counts"]["text_mask"].clone();
    assert_eq!(
        [&pixels["flat"]["regions"], &pixels["not_flat"]["regions"]],
        [1, 1]
    );
}

#[test]
fn an_unusable_sample_is_rejected_before_measuring() {
    let desk = Desk::with_chapter();
    let (split, ja) = (CorpusSplit::Calibration, SourceLanguage::Japanese);
    desk.chapter("cap-02", split, ja, &[150, 160]);
    let rejected = |arguments: &[OsString], code: i32, expected: &[&str]| {
        let output = desk.musubi(arguments);
        assert_eq!(output.code, code, "{}", output.err);
        for expected in expected {
            assert!(output.err.contains(expected), "{expected}: {}", output.err);
        }
        assert!(!desk.path("informe.json").exists());
    };
    let all = desk.arguments(&["cap-01", "cap-02"]);
    // Falta un proyecto.
    rejected(
        &desk.arguments(&["cap-01"]),
        2,
        &[
            "«cap-02»: ningún proyecto tiene la imagen de las páginas 1, 2",
            "--project",
        ],
    );
    // Un capítulo en la partición equivocada.
    let (from, to) = (
        desk.corpus("cap-02", split),
        desk.corpus("cap-02", CorpusSplit::Evaluation),
    );
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::rename(&from, &to).unwrap();
    rejected(
        &all,
        2,
        &["el manifiesto de «cap-02» dice que es de otra partición"],
    );
    // Con la suya, repite el alias de otro.
    change(&to.join("manifest.json"), |manifest| {
        manifest["split"] = json!("evaluation");
        manifest["alias"] = json!("CAP-01");
    });
    rejected(&all, 2, &["dos capítulos tienen el alias «CAP-01»"]);
    change(&to.join("manifest.json"), |manifest| {
        manifest["alias"] = json!("cap-02")
    });
    // Un corpus no válido dice de qué capítulo es, sin citar lo que contiene.
    let page = to.join("pages/001.json");
    let original = fs::read(&page).unwrap();
    change(&page, |page| page["regions"][0]["kind"] = json!(SECRET));
    // El nombre de su carpeta podría ser un título.
    let titled = to.with_file_name(FOLDER);
    fs::rename(&to, &titled).unwrap();
    rejected(&all, 1, &["La carpeta 1 de evaluation: "]);
    fs::rename(&titled, &to).unwrap();
    fs::write(&page, original).unwrap();
    // La imagen no mide lo que dice la anotación.
    let resized = |value: &mut Value| value["work_size"]["height"] = json!(601);
    change(&page, resized);
    change(&to.join("manifest.json"), |manifest| {
        let page = &mut manifest["pages"][0];
        resized(page);
        for mask in ["text_mask", "balloon_mask"] {
            page[mask] = json!({ "state": "todo", "file": null });
        }
    });
    let expected = "«cap-02»: la imagen de la página 1 no se puede medir";
    rejected(&all, 1, &[expected]);

    let mut empty = desk.arguments(&["cap-01"]);
    empty[2] = desk.path("cap-01-paginas").into();
    rejected(&empty, 2, &["no tiene ningún capítulo"]);
}

#[test]
fn a_page_cannot_be_in_two_chapters() {
    let desk = Desk::with_chapter();
    let ja = SourceLanguage::Japanese;
    desk.chapter("cap-02", CorpusSplit::Evaluation, ja, &[150, 180]);
    let output = desk.bench(&["cap-01", "cap-02"]);
    assert_eq!(output.code, 2);
    let expected = "la página 2 de «cap-02» es la misma imagen que la 1 de «cap-01»";
    assert!(output.err.contains(expected), "{}", output.err);

    // Tampoco dos veces en el mismo, salvo que esté en blanco.
    let corpus = desk.corpus("cap-02", CorpusSplit::Evaluation);
    fs::remove_dir_all(desk.corpus("cap-01", CorpusSplit::Calibration)).unwrap();
    change(&corpus.join("manifest.json"), |manifest| {
        manifest["pages"][1]["image_sha256"] = manifest["pages"][0]["image_sha256"].clone();
    });
    let first: Value =
        serde_json::from_slice(&fs::read(corpus.join("pages/001.json")).unwrap()).unwrap();
    change(&corpus.join("pages/002.json"), |page| {
        page["image_sha256"] = first["image_sha256"].clone();
    });
    let output = desk.bench(&["cap-02"]);
    assert_eq!(output.code, 2);
    let expected = "la página 2 de «cap-02» es la misma imagen que la 1 de «cap-02»";
    assert!(output.err.contains(expected), "{}", output.err);
    for name in ["001", "002"] {
        change(&corpus.join(format!("pages/{name}.json")), |page| {
            page["regions"] = json!([])
        });
        fs::write(
            corpus.join(format!("balloons/{name}.png")),
            gray_png(|_, _| 0),
        )
        .unwrap();
    }
    assert_eq!(desk.bench(&["cap-02"]).code, 0);
}

#[test]
fn the_report_stays_out_of_the_corpus_and_the_projects() {
    let desk = Desk::with_chapter();
    let save = |report: PathBuf| {
        let mut arguments = desk.arguments(&["cap-01"]);
        *arguments.last_mut().unwrap() = report.into();
        desk.musubi(&arguments)
    };
    let inside = desk
        .corpus("cap-01", CorpusSplit::Calibration)
        .join("a.json");
    let output = save(inside.clone());
    assert!(
        output.code == 2 && output.err.contains("--dataset"),
        "{}",
        output.err
    );
    let internal = desk.project("cap-01").join("a.json");
    assert_eq!(save(internal.clone()).code, 2);
    assert!(!inside.exists() && !internal.exists());
    assert_eq!(save(desk.path("no-existe/a.json")).code, 2);
    // Un proyecto no se puede sustituir por un informe.
    let database = desk.path("cap-01.series.sqlite");
    let before = fs::read(&database).unwrap();
    assert_ne!(save(database.clone()).code, 0);
    assert_eq!(fs::read(&database).unwrap(), before);
    // Ni dentro de uno que no se nombró, ni en lugar de una anotación de otro corpus.
    let other = desk.path("otro.musubi");
    fs::create_dir(&other).unwrap();
    assert_eq!(save(other.join("a.json")).code, 2);
    let annotation = desk.path("001.json");
    fs::write(&annotation, "{\"schema_version\": 1}").unwrap();
    let output = save(annotation.clone());
    assert_eq!(output.code, 2);
    assert!(
        output.err.contains("no es un informe de bench"),
        "{}",
        output.err
    );
    assert!(fs::read_to_string(&annotation).unwrap().contains("schema"));
    // Un informe anterior, sí.
    let report = desk.path("informe.json");
    for _ in 0..2 {
        assert_eq!(save(report.clone()).code, 0);
    }
}

#[test]
fn nothing_is_left_of_a_cancelled_measurement() {
    let mut desk = Desk::with_chapter();
    let cancel = desk.cancel.clone();
    desk.before = Arc::new(move || {
        cancel.cancel();
        Ok(())
    });
    // `bench` comprueba que tampoco queda la carpeta temporal.
    let output = desk.bench(&["cap-01"]);
    assert_eq!(output.code, 130, "{}", output.err);
    assert!(
        output.err.contains("no se guardó ningún resultado"),
        "{}",
        output.err
    );
    assert!(!desk.path("informe.json").exists());
    // Ya cancelada, ni se empieza.
    assert_eq!(desk.bench(&["cap-01"]).code, 130);
}

#[test]
fn what_fails_counts_as_an_error() {
    let mut desk = Desk::with_chapter();
    desk.before = Arc::new(|| {
        Err(VisionError::InvalidInput(
            musubi_pipeline::InvalidVisionInput::ImageTooLarge,
        ))
    });
    let output = desk.bench(&["cap-01"]);
    assert_eq!(output.code, 1);
    assert!(
        output.err.contains("Algunas unidades fallaron"),
        "{}",
        output.err
    );
    let report = desk.report();
    let counts = &report["groups"][0]["counts"];
    // Tres textos en cada pasada: los dos globos y la detección falsa, y los tres anotados.
    let failed = json!({ "ocr": 3 });
    assert_eq!(counts["failed_units"], failed);
    assert_eq!(counts["failed_units_with_reference_boxes"], failed);
    assert_eq!(
        counts["ocr"]["with_reference_boxes"]["DialogueBubble"],
        json!({ "texts": 2, "exact": 0, "missing": 2, "characters": 11, "errors": 11 })
    );
    assert_eq!(counts["detection"]["matched"], 2);
}

/// Lo que dejó la etapa anterior es provisional: no puede contar como acierto.
#[test]
fn a_provisional_result_is_never_right() {
    let mut desk = Desk::with_chapter();
    let counts = |desk: &Desk| {
        let output = desk.bench(&["cap-01"]);
        assert_eq!(output.code, 1, "{}", output.err);
        desk.report()["groups"][0]["counts"].clone()
    };
    desk.broken = Some((StageKind::Classify, StageError::Rejected));
    let unclassified = counts(&desk);
    assert_eq!(
        unclassified["classification"],
        json!({
            "matched": 2, "correct_group": 0,
            "by_kind": { "DialogueBubble": {
                "matched": 2, "correct_group": 0, "same_kind": 0, "doubtful": 0,
            }},
            "wrongly_cleanable": {
                "protected_regions": 0, "false_detections": 0, "doubtful": 0, "pixels": 0,
            },
        })
    );
    assert_eq!(unclassified["failed_units"]["classify"], 3);

    desk.broken = Some((StageKind::PanelsOrder, StageError::Rejected));
    let unordered = counts(&desk);
    assert_eq!(
        unordered["order"],
        json!({ "pairs": 2, "kept": 0, "kept_with_reference_boxes": 0 })
    );

    // Sin detección no hay textos que procesar.
    desk.broken = Some((StageKind::Detect, StageError::Rejected));
    let undetected = counts(&desk);
    assert_eq!(undetected["detection"]["matched"], 0);
    assert_eq!(undetected["balloons"]["missing"], 2);
    assert_eq!(undetected["order"]["kept"], 0);
    assert_eq!(undetected["failed_units"], json!({ "detect": 1 }));
    // Lo que no se puede ejecutar porque falta lo anterior también cuenta.
    desk.broken = Some((StageKind::BubbleSeg, StageError::Rejected));
    let blocked = counts(&desk);
    assert_eq!(
        blocked["failed_units"],
        json!({ "bubble_seg": 3, "classify": 3 })
    );
    // La otra pasada no usa el detector.
    assert_eq!(undetected["failed_units_with_reference_boxes"], json!({}));
    assert_eq!(undetected["order"]["kept_with_reference_boxes"], 2);
}

#[test]
fn a_missing_mask_counts_as_nothing_found() {
    let mut desk = Desk::with_chapter();
    // El segundo globo no se detecta.
    desk.detections.remove(1);
    let corpus = desk.corpus("cap-01", CorpusSplit::Calibration);
    // Y donde no hay nada dibujado hay anotada una narración sin recuadro.
    change(&corpus.join("pages/001.json"), |page| {
        page["regions"][1]["kind"] = json!("ThoughtBubble");
        page["regions"][2] = region(3, "NarrationBox", NOTHING, "♥");
    });
    let is_painted = |x: u32, y: u32| (30..40).contains(&x) && (510..520).contains(&y);
    let is_text =
        |x, y| is_painted(x, y) || [FIRST, SECOND].iter().any(|text| is_stroke(x, y, *text));
    let mask = gray_png(|x, y| u8::from(is_text(x, y)) * 255);
    fs::write(corpus.join("masks/001.png"), mask).unwrap();
    assert_eq!(desk.bench(&["cap-01"]).code, 0);
    let report = desk.report();
    let counts = &report["groups"][0]["counts"];
    let balloons = &counts["balloons"];
    assert_eq!([&balloons["references"], &balloons["missing"]], [2, 1]);
    let iou = balloons["iou_sum"].as_f64().unwrap();
    assert!((0.99..=1.0).contains(&iou), "{balloons}");
    let annotated = &counts["balloons_with_reference_boxes"];
    assert_eq!([&annotated["references"], &annotated["missing"]], [2, 0]);
    assert!(annotated["iou_sum"].as_f64().unwrap() > 1.98, "{annotated}");
    let found = strokes(FIRST) + strokes(SECOND);
    assert_eq!(
        counts["text_mask"],
        json!({ "flat": {
            "regions": 3, "missing": 1, "usable": 2, "on_target": 2,
            "reference": found + 100, "predicted": found, "common": found,
        }})
    );
    // El pensamiento es un globo que se lee, y un texto de solo símbolos no se mide.
    let ocr = &counts["ocr"];
    assert_eq!([&ocr["texts_with_symbols"], &ocr["only_symbols"]], [2, 1]);
    assert_eq!(ocr["with_reference_boxes"]["ThoughtBubble"]["errors"], 1);
    assert!(ocr["with_reference_boxes"]["NarrationBox"].is_null());
    let read = outcome(&report["groups"][0], "ocr_cer_balloons");
    assert_eq!(read["denominator"], 11);
    let detected = outcome(&report["groups"][0], "ocr_cer_balloons_with_detected_boxes");
    assert_eq!(detected["numerator"], 5.0);
    let shape = |metric| outcome(&report["groups"][0], metric)["value"].as_f64();
    assert!(shape("balloon_iou").unwrap() < 0.51);
    assert!(shape("balloon_iou_with_reference_boxes").unwrap() > 0.99);
}

#[test]
fn a_similar_kind_and_a_doubt_are_told_apart() {
    let mut desk = Desk::with_chapter();
    desk.doubtful = Some(FIRST);
    let corpus = desk.corpus("cap-01", CorpusSplit::Calibration);
    change(&corpus.join("pages/001.json"), |page| {
        page["regions"][1]["kind"] = json!("ThoughtBubble");
        // «No tiene texto»: no hay nada que leer.
        page["regions"][1]["source_text"] = json!({ "state": "cleared" });
    });
    assert_eq!(desk.bench(&["cap-01"]).code, 0);
    let counts = desk.report()["groups"][0]["counts"].clone();
    let kinds = &counts["classification"]["by_kind"];
    assert_eq!(
        kinds["ThoughtBubble"],
        json!({ "matched": 1, "correct_group": 1, "same_kind": 0, "doubtful": 0 })
    );
    assert_eq!(kinds["DialogueBubble"]["doubtful"], 1);
    let read = counts["ocr"]["with_reference_boxes"].as_object().unwrap();
    assert!(!read.contains_key("ThoughtBubble"));
}

#[test]
fn no_figure_is_given_if_a_stage_cannot_run() {
    let mut desk = Desk::with_chapter();
    let rejected = |desk: &Desk, expected: &str| {
        let output = desk.bench(&["cap-01"]);
        assert_eq!(output.code, 1);
        assert!(output.err.contains(expected), "{expected}: {}", output.err);
        assert!(!desk.path("informe.json").exists());
    };
    desk.has_classifier = false;
    rejected(&desk, "no puede ejecutar la etapa");
    desk.has_classifier = true;
    desk.broken = Some((StageKind::Ocr, StageError::ModelUnavailable));
    rejected(&desk, "no se pudo cargar su modelo");
    desk.broken = Some((StageKind::Ocr, StageError::Interrupted));
    rejected(&desk, "se interrumpió");
}

#[test]
fn links_in_the_corpus_are_not_followed() {
    let desk = Desk::with_chapter();
    let rejected = |expected: &str| {
        let output = desk.bench(&["cap-01"]);
        assert_eq!(output.code, 1, "{}", output.err);
        assert!(output.err.contains(expected), "{expected}: {}", output.err);
    };
    let outside = desk.path("fuera");
    // Una partición, también si su destino ya no existe.
    fs::create_dir(&outside).unwrap();
    let evaluation = desk.path("corpus").join("evaluation");
    support::link_folder(&evaluation, &outside);
    rejected("evaluation");
    fs::remove_dir(&outside).unwrap();
    rejected("evaluation");
    support::remove_link(&evaluation);
    // Un capítulo.
    fs::create_dir(&outside).unwrap();
    let chapter = desk.path("corpus").join("calibration").join("cap-02");
    support::link_folder(&chapter, &outside);
    rejected("La carpeta 2 de calibration");
    fs::remove_dir(&outside).unwrap();
    rejected("La carpeta 2 de calibration");
    support::remove_link(&chapter);
    assert_eq!(desk.bench(&["cap-01"]).code, 0);
}

#[test]
fn copies_of_the_pages_are_not_left_unnoticed() {
    let mut desk = Desk::with_chapter();
    // Los de una medición que se cortó se avisan y no se tocan: puede haber otra en marcha.
    let left = desk.path("temporal").join("musubi-bench-otra");
    fs::create_dir(&left).unwrap();
    let output = desk.bench(&["cap-01"]);
    assert_eq!(output.code, 0);
    assert!(
        output.err.contains("copias de páginas de otra medición"),
        "{}",
        output.err
    );
    assert!(left.exists());
    // Una carpeta sincronizada las subiría.
    desk.synced = vec![support::canonicalize(&desk.path("temporal")).unwrap()];
    let output = desk.bench(&["cap-01"]);
    assert_eq!(output.code, 1);
    assert!(output.err.contains("OneDrive"), "{}", output.err);
}

/// Cada página se mide con su anotación, también si la anterior no está terminada.
#[test]
fn each_page_is_measured_with_its_own_annotation() {
    let desk = Desk::new();
    // La tercera tiene los mismos textos sin sus globos.
    let bare = gray_png(|x, y| {
        let texts = [FIRST, SECOND, SFX];
        let is_text = texts.iter().any(|text| is_stroke(x, y, *text));
        if is_text { 0 } else { 180 }
    });
    let pages = [page(150), page(160), bare];
    let calibration = CorpusSplit::Calibration;
    desk.chapter_of("cap-01", calibration, SourceLanguage::Japanese, &pages);
    let corpus = desk.corpus("cap-01", calibration);
    change(&corpus.join("manifest.json"), |manifest| {
        manifest["pages"][1]["complete"] = json!(false)
    });
    // Solo la caja de la tercera tiene la onomatopeya.
    for name in ["001", "002"] {
        change(&corpus.join(format!("pages/{name}.json")), |page| {
            page["regions"][2] = region(3, "SfxFloating", NOTHING, "ドン");
        });
    }
    assert_eq!(desk.bench(&["cap-01"]).code, 0);
    let report = desk.report();
    let found: Vec<_> = report["chapters"][0]["by_page"]
        .as_array()
        .unwrap()
        .iter()
        .map(|page| {
            let shape = page["balloons"]["iou_sum"].as_f64().unwrap();
            let read = &page["ocr"]["with_reference_boxes"]["SfxFloating"];
            let number = |value: &Value| value.as_u64().unwrap();
            (number(&page["page"]), shape > 1.9, number(&read["exact"]))
        })
        .collect();
    assert_eq!(found, [(1, true, 0), (3, false, 1)]);
}

#[test]
fn what_leaves_the_balloon_is_counted_apart() {
    let mut desk = Desk::with_chapter();
    // Los globos anotados son más pequeños que los dibujados.
    let area = |margin: f32| {
        let points = (0..SIZE.1).flat_map(|y| (0..SIZE.0).map(move |x| (x, y)));
        points
            .filter(|(x, y)| is_in_balloon(*x, *y, SECOND, margin))
            .count() as f64
    };
    let balloons = gray_png(|x, y| {
        let mut grays = [(FIRST, 1), (SECOND, 2)].into_iter();
        grays
            .find(|(area, _)| is_in_balloon(x, y, *area, -15.0))
            .map_or(0, |(_, gray)| gray)
    });
    let corpus = desk.corpus("cap-01", CorpusSplit::Calibration);
    fs::write(corpus.join("balloons/001.png"), balloons).unwrap();
    // La caja que da el detector corta el primer globo, y su máscara no es apta.
    let bubble = desk
        .detections
        .iter_mut()
        .find(|(_, class, _)| *class == DetectionClass::Bubble);
    bubble.unwrap().0 = [240, 40, 80, 160];
    assert_eq!(desk.bench(&["cap-01"]).code, 0);
    let counts = desk.report()["groups"][0]["counts"].clone();
    // El detector también da los globos cuando las cajas de los textos son las anotadas.
    for field in ["balloons", "balloons_with_reference_boxes"] {
        let masks = &counts[field]["masks"];
        assert_eq!(
            [
                &masks["masks"],
                &masks["usable"],
                &masks["usable_with_outside"]
            ],
            [2, 1, 1],
            "{field}"
        );
        let outside = masks["outside_pixels"].as_f64().unwrap();
        let expected = area(0.0) - area(-15.0);
        assert!(
            (outside / expected - 1.0).abs() < 0.05,
            "{outside} {expected}"
        );
    }
}

#[test]
fn everything_is_checked_before_the_first_chapter() {
    let mut desk = Desk::with_chapter();
    let english = SourceLanguage::English;
    desk.chapter("cap-02", CorpusSplit::Calibration, english, &[150]);
    desk.has_english = false;
    desk.before = Arc::new(|| panic!("no debe leer ningún texto"));
    let output = desk.bench(&["cap-01", "cap-02"]);
    assert_eq!(output.code, 1);
    assert!(
        output.err.contains("no está disponible: falta el lector"),
        "{}",
        output.err
    );
    // El número de capítulos se mira antes de leer ninguno.
    let evaluation = desk.path("corpus").join("evaluation");
    for number in 0..100 {
        fs::create_dir_all(evaluation.join(number.to_string())).unwrap();
    }
    let output = desk.bench(&["cap-01", "cap-02"]);
    assert_eq!(output.code, 2);
    assert!(
        output.err.contains("más de 100 capítulos"),
        "{}",
        output.err
    );
}

/// Los capítulos no se acumulan en el disco.
#[test]
fn a_measured_chapter_is_deleted_before_the_next_one() {
    let mut desk = Desk::with_chapter();
    let ja = SourceLanguage::Japanese;
    desk.chapter("cap-02", CorpusSplit::Calibration, ja, &[150]);
    let temporary = desk.path("temporal");
    let most = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&most);
    desk.before = Arc::new(move || {
        let run = fs::read_dir(&temporary).unwrap().next().unwrap().unwrap();
        let chapters = fs::read_dir(run.path()).unwrap().count();
        seen.fetch_max(chapters, Ordering::Relaxed);
        Ok(())
    });
    assert_eq!(desk.bench(&["cap-01", "cap-02"]).code, 0);
    assert_eq!(most.load(Ordering::Relaxed), 1);
}

#[test]
fn the_figures_are_shown_even_if_the_report_cannot_be_saved() {
    let mut desk = Desk::with_chapter();
    let report = desk.path("informe.json");
    let other = report.clone();
    // Otro programa crea ese archivo durante la medición.
    desk.before = Arc::new(move || {
        fs::write(&other, "ajeno").unwrap();
        Ok(())
    });
    let output = desk.bench(&["cap-01"]);
    assert_eq!(output.code, 2);
    assert!(
        output.out.contains("Detección, cobertura"),
        "{}",
        output.out
    );
    assert_eq!(fs::read_to_string(report).unwrap(), "ajeno");
}

#[test]
fn the_masks_have_to_be_the_ones_of_the_sample() {
    let mut desk = Desk::with_chapter();
    let mask = desk
        .corpus("cap-01", CorpusSplit::Calibration)
        .join("masks/001.png");
    desk.before = Arc::new(move || {
        fs::write(&mask, gray_png(|_, _| 0)).unwrap();
        Ok(())
    });
    let output = desk.bench(&["cap-01"]);
    assert_eq!(output.code, 1);
    let expected = "«cap-01»: las máscaras de la página 1 cambiaron";
    assert!(output.err.contains(expected), "{}", output.err);
}

/// Todo lo que hay en una carpeta, con su contenido.
fn files(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut pending = vec![folder.to_owned()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push((path.clone(), fs::read(path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn the_corpus_and_the_project_do_not_change() {
    let desk = Desk::with_chapter();
    let folders = [desk.path("corpus"), desk.project("cap-01")];
    let before = folders.each_ref().map(|folder| files(folder));
    let series = || fs::read(desk.path("cap-01.series.sqlite")).unwrap();
    let series_before = series();
    assert_eq!(desk.bench(&["cap-01"]).code, 0);
    let after = folders.each_ref().map(|folder| files(folder));
    for (before, after) in before.iter().zip(&after) {
        let names = |files: &[(PathBuf, Vec<u8>)]| -> Vec<PathBuf> {
            files.iter().map(|(path, _)| path.clone()).collect()
        };
        assert_eq!(names(before), names(after));
        assert!(before == after);
    }
    assert!(series() == series_before);
}

/// El binario, con los modelos de verdad. La carpeta temporal es la de la prueba.
#[test]
fn the_program_measures_with_the_installed_models() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(
        root.join("models/downloads/comic-detector").is_file(),
        "ejecuta `musubi init-models` en la raíz del repositorio"
    );
    let desk = Desk::with_chapter();
    let temporary = desk.path("temporal");
    let musubi = |folder: &Path| {
        let output = Command::new(env!("CARGO_BIN_EXE_musubi"))
            .current_dir(folder)
            .args(desk.arguments(&["cap-01"]))
            .envs(["TMP", "TEMP", "TMPDIR"].map(|name| (name, &temporary)))
            .env_remove("RUST_LOG")
            .env_remove("OneDrive")
            .env_remove("OneDriveConsumer")
            .env_remove("OneDriveCommercial")
            .output()
            .unwrap();
        let [out, err] =
            [output.stdout, output.stderr].map(|text| String::from_utf8(text).unwrap());
        desk.assert_private(&format!("{out}{err}"));
        assert_eq!(
            fs::read_dir(&temporary).unwrap().count(),
            0,
            "queda una copia"
        );
        (output.status.code().unwrap(), err)
    };
    let (code, err) = musubi(&root);
    assert_eq!((code, err.as_str()), (0, ""));
    let report = desk.report();
    let counts = &report["groups"][0]["counts"];
    assert_eq!(counts["pages"], 1);
    assert_eq!(counts["failed_units"], json!({}));
    // La máscara es la del detector de verdad, y las huellas, las de los modelos.
    assert_eq!(
        counts["text_mask"]["flat"]["predicted"],
        strokes(FIRST) + strokes(SECOND)
    );
    let config = PipelineConfig::default();
    let reader = config.ocr_reader(SourceLanguage::Japanese).unwrap();
    assert_eq!(report["configuration"]["ocr"]["ja"], reader);
    fs::remove_file(desk.path("informe.json")).unwrap();

    // Donde no están instalados, dice qué falta y no da una cifra.
    let (code, err) = musubi(desk.folder.path());
    assert_eq!(code, 1);
    assert!(err.contains("init-models"), "{err}");
    assert!(!desk.path("informe.json").exists());
}
