//! Los contratos de etapa se pueden implementar con dobles sin E/S, son
//! `Send + Sync`, y sus salidas entran en el dominio como propuestas
//! automáticas (S1.1, §6.1). Incluye el contrato de consentimiento (§6.5) y
//! la ausencia de contenido editorial en `Debug`.

mod common;

use std::error::Error;
use std::future::Future;
use std::num::NonZeroU32;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use common::{chapter_fixture, ids, rect};
use musubi_domain::stages::AdapterFailure;
use musubi_domain::stages::ingest::{
    IngestError, IngestOptions, IngestRequest, IngestSource, IngestedPage, Ingestor,
    NormalizedImage, OpenedSource, PageFailure, ProfileOutcome, SourceLocator, SourcePage,
    UnsupportedVariant,
};
use musubi_domain::stages::translation::{
    BatchRegion, BibleCharacter, BibleRegion, BibleRequest, BibleTerm, ChapterBible,
    CharacterAlias, CharacterRelation, ConsentDenial, DynTranslationProvider, FieldPath,
    FootnoteProposal, Gender, GlossaryEntry, KnownCharacter, Modalities, PageImageAttachment,
    ProviderCall, ProviderResponse, ProviderTarget, RegionTranslation, RemoteAuthorization,
    RemoteModality, ResponseViolation, TranslationBatch, TranslationBatchRequest, TranslationError,
    TranslationPrefix, TranslationProvider, ViolationCode, check_consent,
};
use musubi_domain::stages::typeset::{TypesetError, Typesetter};
use musubi_domain::stages::vision::{
    BubbleMask, BubbleSegmenter, ClassifyInput, DetectInput, DetectOutput, DetectedText, Detection,
    DetectionClass, Detector, InpaintInput, InpaintOutput, Inpainter, KindProposal, MaskProposal,
    OcrEngine, PanelCandidate, PanelDetector, PanelInput, RegionClassifier, TextMaskInput,
    VisionError,
};
use musubi_domain::{
    AutomaticProvenance, ChapterId, Confidence, CulturalNote, EditorialText, Fingerprint,
    ImageView, Issue, LlmFlag, MaskBitmap, MaskExtent, MaskQuality, NoteAnchor, NoteDisposition,
    NoteId, OwnedImage, PhysicalSize, PixelFormat, PixelPoint, PixelSize, Proposal, Provenance,
    Rect, RegionGeometry, RegionId, RegionKind, ResolutionOrigin, StyleGuide, TargetLanguage,
    TextRegion, Tracked,
};

const SOURCE_TEXT: &str = "先輩、遅いですよ！";

fn assert_send_sync<T: ?Sized + Send + Sync>() {}

#[test]
fn stage_traits_are_send_and_sync() {
    assert_send_sync::<dyn Ingestor>();
    assert_send_sync::<dyn OpenedSource>();
    assert_send_sync::<dyn Detector>();
    assert_send_sync::<dyn BubbleSegmenter>();
    assert_send_sync::<dyn PanelDetector>();
    assert_send_sync::<dyn RegionClassifier>();
    assert_send_sync::<dyn OcrEngine>();
    assert_send_sync::<dyn Inpainter>();
    assert_send_sync::<dyn Typesetter>();
    assert_send_sync::<dyn DynTranslationProvider>();
    assert_send_sync::<RecordedProvider>();
}

struct OnePageIngestor;

struct OnePageSource([SourcePage; 1]);

impl Ingestor for OnePageIngestor {
    fn open(
        &self,
        _: &IngestRequest,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Box<dyn OpenedSource>, IngestError> {
        if cancelled() {
            return Err(IngestError::Cancelled);
        }
        Ok(Box::new(OnePageSource([SourcePage {
            index: 0,
            locator: SourceLocator::File("privado/página 1.png".into()),
        }])))
    }
}

impl OpenedSource for OnePageSource {
    fn pages(&self) -> &[SourcePage] {
        &self.0
    }

    fn document_fingerprint(&self) -> Option<Fingerprint> {
        None
    }

    fn load(&self, page: &SourcePage) -> Result<IngestedPage, IngestError> {
        if page.index != 0 {
            return Err(IngestError::Page {
                index: page.index,
                failure: PageFailure::Unsupported(UnsupportedVariant::Animated),
            });
        }
        Ok(IngestedPage {
            image: NormalizedImage::gray8(PixelSize::new(2, 3).unwrap(), vec![255; 6]).unwrap(),
            physical: PhysicalSize::new(1.44, 2.16).unwrap(),
            resolution: ResolutionOrigin::Assumed,
            source_fingerprint: Fingerprint::from_bytes([7; 32]),
            profile: ProfileOutcome::None,
            pdf: None,
        })
    }
}

#[test]
fn ingest_opens_a_source_then_loads_each_page_without_leaking_paths() {
    let request = IngestRequest {
        source: IngestSource::ImageFolder("privado".into()),
        options: IngestOptions::default(),
    };
    assert_eq!(request.options.dpi.get(), 300);
    let ingestor: &dyn Ingestor = &OnePageIngestor;
    assert_eq!(
        ingestor.open(&request, &|| true).err(),
        Some(IngestError::Cancelled)
    );
    let source = ingestor.open(&request, &|| false).unwrap();
    let pages = source.pages();
    let page = source.load(&pages[0]).unwrap();
    assert_eq!(page.image.as_image().size(), PixelSize::new(2, 3).unwrap());

    let missing = SourcePage {
        index: 9,
        locator: SourceLocator::PdfPage(9),
    };
    let error = source.load(&missing).unwrap_err();
    assert_eq!(
        error.to_string(),
        "no se pudo importar la página de índice 9"
    );
    let debug = format!("{request:?} {pages:?}");
    assert!(!debug.contains("privado") && !debug.contains("página 1"));

    let pdf = IngestSource::Pdf("privado/capítulo 3.pdf".into());
    assert_eq!(format!("{pdf:?}"), "Pdf(..)");

    // La causa de E/S puede llevar la ruta: el error solo guarda su categoría.
    let leaky = std::io::Error::other("no existe privado/capítulo 3.pdf");
    let errors = [
        IngestError::UnreadableSource(std::io::Error::other(leaky.to_string()).into()),
        IngestError::Page {
            index: 2,
            failure: PageFailure::Damaged(leaky.into()),
        },
    ];
    for error in &errors {
        let debug = format!("{error:?}");
        assert!(!debug.contains("privado"), "{debug}");
        assert!(!error.to_string().contains("privado"));
    }
    assert_eq!(
        format!("{:?}", errors[1]),
        "Page { index: 2, failure: Damaged(Io) }"
    );
}

struct FixedDetector;

impl Detector for FixedDetector {
    fn detect(&self, input: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        if input.image.format() != PixelFormat::Gray8 {
            return Err(VisionError::ModelUnavailable);
        }
        Ok(DetectOutput {
            detections: vec![Detection {
                bbox: rect(0.0, 0.0, 1.0, 2.0),
                class: DetectionClass::TextBubble,
                confidence: Confidence::new(0.8).unwrap(),
                is_class_doubtful: false,
            }],
        })
    }

    fn text_mask(&self, _: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        Ok(None)
    }
}

#[test]
fn a_detection_enters_a_new_region_as_a_model_proposal_with_its_box() {
    let pixels = [0_u8; 6];
    let image = ImageView::new(PixelSize::new(2, 3).unwrap(), PixelFormat::Gray8, &pixels).unwrap();
    let chapter = chapter_fixture();
    let page_id = chapter.pages[0].page.id();
    let detection = FixedDetector
        .detect(&DetectInput { page_id, image })
        .unwrap()
        .detections[0];

    let geometry = Tracked::from_proposal(
        Proposal::new(
            RegionGeometry::from_bbox(detection.bbox),
            AutomaticProvenance::Model,
        )
        .with_confidence(detection.confidence),
    );
    let kind = Tracked::from_proposal(Proposal::new(
        RegionKind::DialogueBubble,
        AutomaticProvenance::Heuristic,
    ));
    let region =
        TextRegion::new(RegionId::generate(&mut ids()), page_id, geometry, kind, 0).unwrap();
    assert_eq!(region.geometry().provenance(), Provenance::Model);
    assert_eq!(region.geometry().value().bbox(), detection.bbox);
    assert_eq!(region.geometry().confidence(), Some(detection.confidence));
    assert!(region.text_mask().is_unset());
}

/// Una viñeta con toda la página, salvo que no haya texto.
struct WholePagePanel;

impl PanelDetector for WholePagePanel {
    fn panels(&self, input: &PanelInput<'_>) -> Result<Vec<PanelCandidate>, VisionError> {
        let size = input.image.size();
        let bbox = rect(0.0, 0.0, size.width() as f32, size.height() as f32);
        Ok(input
            .text_boxes
            .first()
            .map(|_| PanelCandidate {
                geometry: RegionGeometry::from_bbox(bbox),
                confidence: None,
            })
            .into_iter()
            .collect())
    }
}

/// Dentro de un globo, diálogo; fuera, texto de fondo. Duda si el detector
/// dudó o si no intervino.
struct ClassByDetection;

impl RegionClassifier for ClassByDetection {
    fn classify(&self, input: &ClassifyInput<'_>) -> Result<KindProposal, VisionError> {
        let is_bubble = input.bubble_mask.is_some()
            || input
                .detected
                .is_some_and(|text| text.class == DetectionClass::TextBubble);
        Ok(KindProposal {
            kind: if is_bubble {
                RegionKind::DialogueBubble
            } else {
                RegionKind::BackgroundText
            },
            confidence: Confidence::new(0.5).unwrap(),
            has_cleaning_doubt: input.detected.is_none_or(|text| text.is_class_doubtful),
        })
    }
}

#[test]
fn panels_and_kinds_are_proposed_without_io() {
    let pixels = [0_u8; 6];
    let size = PixelSize::new(2, 3).unwrap();
    let image = ImageView::new(size, PixelFormat::Gray8, &pixels).unwrap();
    let chapter = chapter_fixture();
    let page_id = chapter.pages[0].page.id();
    let text = rect(0.0, 0.0, 1.0, 2.0);
    let panels = |text_boxes: &[Rect]| {
        let input = PanelInput {
            page_id,
            image,
            text_boxes,
        };
        (&WholePagePanel as &dyn PanelDetector)
            .panels(&input)
            .unwrap()
    };
    assert!(panels(&[]).is_empty());
    assert_eq!(panels(&[text])[0].geometry.bbox(), rect(0.0, 0.0, 2.0, 3.0));

    let mask = MaskBitmap::new(MaskExtent::FullPage, size, vec![true; 6]).unwrap();
    let classify = |detected, bubble_mask| {
        let input = ClassifyInput {
            page_id,
            region_id: chapter.pages[0].regions[0].id(),
            image,
            region_bbox: text,
            detected,
            container: None,
            text_mask: None,
            bubble_mask,
        };
        let classifier: &dyn RegionClassifier = &ClassByDetection;
        let proposal = classifier.classify(&input).unwrap();
        (proposal.kind, proposal.has_cleaning_doubt)
    };
    let detected = |class, is_class_doubtful| {
        Some(DetectedText {
            class,
            is_class_doubtful,
        })
    };
    assert_eq!(
        classify(detected(DetectionClass::TextBubble, false), None),
        (RegionKind::DialogueBubble, false)
    );
    // La duda no depende del tipo propuesto.
    assert_eq!(
        classify(detected(DetectionClass::TextFree, true), None),
        (RegionKind::BackgroundText, true)
    );
    let bubble = BubbleMask {
        mask: &mask,
        quality: MaskQuality::Provisional,
    };
    assert_eq!(
        classify(None, Some(bubble)),
        (RegionKind::DialogueBubble, true)
    );
}

#[test]
fn a_detection_does_not_change_a_human_kind() {
    let mut chapter = chapter_fixture();
    let region = &mut chapter.pages[0].regions[0];
    region
        .kind_mut()
        .set_by_human(RegionKind::NarrationBox, None);
    let outcome = region.kind_mut().propose(Proposal::new(
        RegionKind::DialogueBubble,
        AutomaticProvenance::Model,
    ));
    assert!(!outcome.is_applied());
    assert_eq!(*region.kind().value(), RegionKind::NarrationBox);
}

/// Rellena la página con el primer píxel de fondo: dentro del globo, si lo
/// hay, y ni letra ni área autorizada.
struct FirstBackgroundPixel;

impl Inpainter for FirstBackgroundPixel {
    fn inpaint(&self, input: &InpaintInput<'_>) -> Result<InpaintOutput, VisionError> {
        let size = input.image.size();
        let background = (0..input.image.data().len())
            .find(|&index| {
                input.bubble.is_none_or(|bubble| bubble.bits()[index])
                    && !input.text.bits()[index]
                    && !input.authorized.bits()[index]
            })
            .ok_or(VisionError::ModelUnavailable)?;
        let fill = vec![input.image.data()[background]; input.image.data().len()];
        Ok(InpaintOutput {
            origin: PixelPoint { x: 0, y: 0 },
            pixels: OwnedImage::new(size, input.image.format(), fill).unwrap(),
        })
    }
}

#[test]
fn inpainting_tells_background_from_text_and_from_outside_the_bubble() {
    // Fuera del globo, letra de otra región, área autorizada y fondo del globo.
    let pixels = [10_u8, 20, 30, 40];
    let size = PixelSize::new(4, 1).unwrap();
    let mask = |bits: [bool; 4]| MaskBitmap::new(MaskExtent::FullPage, size, bits.into()).unwrap();
    let authorized = mask([false, false, true, false]);
    let bubble = mask([false, true, true, true]);
    // No cubre el área autorizada.
    let text = mask([false, true, false, false]);
    let fill = |bubble, text| {
        let input = InpaintInput {
            page_id: chapter_fixture().pages[0].page.id(),
            image: ImageView::new(size, PixelFormat::Gray8, &pixels).unwrap(),
            authorized: &authorized,
            bubble,
            text,
        };
        let inpainter: &dyn Inpainter = &FirstBackgroundPixel;
        inpainter.inpaint(&input).map(|out| out.pixels.into_data())
    };
    assert_eq!(fill(Some(&bubble), &text).unwrap(), [40; 4]);
    assert_eq!(fill(None, &text).unwrap(), [10; 4]);
    let all_text = mask([true; 4]);
    assert!(matches!(
        fill(Some(&bubble), &all_text),
        Err(VisionError::ModelUnavailable)
    ));
}

/// Proveedor simulado que cuenta los envíos y comprueba la autorización
/// antes de cada intento, como exige el contrato.
struct RecordedProvider {
    target: ProviderTarget,
    sends: AtomicUsize,
    attempts: usize,
}

impl RecordedProvider {
    fn new(target: ProviderTarget) -> Self {
        Self {
            target,
            sends: AtomicUsize::new(0),
            attempts: 2,
        }
    }
}

impl TranslationProvider for RecordedProvider {
    fn target(&self) -> &ProviderTarget {
        &self.target
    }

    async fn chapter_bible(
        &self,
        request: &BibleRequest,
    ) -> Result<ProviderResponse<ChapterBible>, TranslationError> {
        request.authorize(&self.target)?;
        self.sends.fetch_add(1, Ordering::SeqCst);
        Ok(ProviderResponse {
            output: ChapterBible::default(),
            call: ProviderCall::default(),
        })
    }

    async fn translate_batch(
        &self,
        request: &TranslationBatchRequest,
    ) -> Result<ProviderResponse<TranslationBatch>, TranslationError> {
        // Primer intento y un reintento: cada uno revalida la autorización.
        for _ in 0..self.attempts {
            request.authorize(&self.target)?;
            self.sends.fetch_add(1, Ordering::SeqCst);
        }
        let translations = request
            .regions
            .iter()
            .map(|region| RegionTranslation {
                id: region.id,
                text: EditorialText::new("¡Llegas tarde, senpai!"),
                speaker: None,
                register: None,
                footnote: None,
                flags: vec![LlmFlag::DoubtfulOcr],
            })
            .collect();
        Ok(ProviderResponse {
            output: TranslationBatch {
                translations,
                glossary_suggestions: Vec::new(),
            },
            call: ProviderCall {
                model: "simulado".to_owned(),
                prompt_version: "1.0.0".to_owned(),
                requests: self.attempts as u32,
                retries: self.attempts as u32 - 1,
                visual: !request.images.is_empty(),
                ..ProviderCall::default()
            },
        })
    }
}

/// Ejecuta un futuro que no espera E/S.
fn ready<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("el doble de prueba no debe quedar pendiente"),
    }
}

fn deepseek() -> ProviderTarget {
    ProviderTarget::remote("deepseek", "https://api.deepseek.com").unwrap()
}

fn batch(
    chapter_id: ChapterId,
    region_id: RegionId,
    authorization: Option<RemoteAuthorization>,
) -> TranslationBatchRequest {
    TranslationBatchRequest {
        chapter_id,
        authorization,
        target: TargetLanguage::LatinAmericanSpanish,
        prefix: Arc::new(TranslationPrefix {
            script: Vec::new(),
            bible: ChapterBible::default(),
            style: StyleGuide::default(),
            glossary: Vec::new(),
        }),
        batch_pages: vec![NonZeroU32::new(1).unwrap()],
        regions: vec![BatchRegion {
            id: region_id,
            page: NonZeroU32::new(1).unwrap(),
            panel: None,
            order: 0,
            kind: RegionKind::DialogueBubble,
            background: None,
            text: EditorialText::new(SOURCE_TEXT),
            ocr_confidence: Some(Confidence::new(0.94).unwrap()),
            max_chars: NonZeroU32::new(42),
        }],
        images: Vec::new(),
    }
}

fn text_only(chapter_id: ChapterId, target: ProviderTarget) -> RemoteAuthorization {
    RemoteAuthorization {
        chapter_id,
        target,
        modalities: Modalities {
            text: true,
            images: false,
        },
    }
}

fn attachment() -> PageImageAttachment {
    PageImageAttachment {
        page: NonZeroU32::new(1).unwrap(),
        image: Arc::new(
            OwnedImage::new(PixelSize::new(1, 1).unwrap(), PixelFormat::Gray8, vec![0]).unwrap(),
        ),
    }
}

fn assert_denied(
    result: Result<ProviderResponse<TranslationBatch>, TranslationError>,
    modality: RemoteModality,
    denial: ConsentDenial,
) {
    match result {
        Err(TranslationError::ConsentRequired {
            target,
            modality: denied,
            denial: reason,
        }) => {
            assert_eq!(target, deepseek());
            assert_eq!(denied, modality);
            assert_eq!(reason, denial);
        }
        other => panic!("se esperaba ConsentRequired y se obtuvo {other:?}"),
    }
}

#[test]
fn errors_and_their_sources_never_expose_external_content() {
    let secret = "guion-y-credencial-privada";
    let external = || std::io::Error::new(std::io::ErrorKind::TimedOut, secret);
    let target = ProviderTarget::remote(
        format!("proveedor-{secret}"),
        format!("https://api.example.com/{secret}"),
    )
    .unwrap();
    if let ProviderTarget::Remote(endpoint) = &target {
        assert!(endpoint.provider().contains(secret));
        assert!(endpoint.base_url().contains(secret));
        assert!(!format!("{endpoint:?} {endpoint}").contains(secret));
    } else {
        panic!("se esperaba un destino remoto");
    }
    assert!(!format!("{target:?} {target}").contains(secret));

    let errors: Vec<Box<dyn Error>> = vec![
        Box::new(IngestError::UnreadableSource(external().into())),
        Box::new(IngestError::Page {
            index: 2,
            failure: PageFailure::Damaged(external().into()),
        }),
        Box::new(VisionError::Inference(external().into())),
        Box::new(TypesetError::Adapter(external().into())),
        Box::new(TranslationError::Unavailable {
            retryable: true,
            source: external().into(),
        }),
        Box::new(TranslationError::Uncertain(external().into())),
        Box::new(TranslationError::ConsentRequired {
            target,
            modality: RemoteModality::Text,
            denial: ConsentDenial::Missing,
        }),
    ];
    for error in errors {
        assert!(!format!("{error:?} {error}").contains(secret));
        let mut cause = error.source();
        while let Some(source) = cause {
            assert!(!format!("{source:?} {source}").contains(secret));
            cause = source.source();
        }
    }
    assert_eq!(AdapterFailure::from(external()), AdapterFailure::Timeout);
}

#[test]
fn text_is_authorized_and_images_are_not() {
    let chapter = chapter_fixture();
    let (chapter_id, region_id) = (chapter.chapter.id, chapter.pages[0].regions[0].id());
    let provider = RecordedProvider::new(deepseek());
    let authorization = Some(text_only(chapter_id, deepseek()));

    let response =
        ready(provider.translate_batch(&batch(chapter_id, region_id, authorization.clone())))
            .unwrap();
    assert_eq!(provider.sends.load(Ordering::SeqCst), 2);
    assert_eq!((response.call.requests, response.call.retries), (2, 1));
    assert!(!response.call.visual);

    let mut with_images = batch(chapter_id, region_id, authorization);
    with_images.images.push(attachment());
    let denied = ready(provider.translate_batch(&with_images));
    assert_denied(
        denied,
        RemoteModality::Images,
        ConsentDenial::ModalityNotGranted,
    );
    assert_eq!(
        provider.sends.load(Ordering::SeqCst),
        2,
        "no debe haber envíos nuevos"
    );
}

#[test]
fn a_change_of_target_or_a_missing_authorization_sends_nothing() {
    let chapter = chapter_fixture();
    let (chapter_id, region_id) = (chapter.chapter.id, chapter.pages[0].regions[0].id());
    let provider = RecordedProvider::new(deepseek());
    let other_target =
        ProviderTarget::remote("compatible-openai", "https://ejemplo.invalid/v1").unwrap();

    let result = ready(provider.translate_batch(&batch(
        chapter_id,
        region_id,
        Some(text_only(chapter_id, other_target)),
    )));
    assert_denied(result, RemoteModality::Text, ConsentDenial::OtherTarget);

    let different_url = ProviderTarget::remote("deepseek", "https://ejemplo.invalid/v1").unwrap();
    let result = ready(provider.translate_batch(&batch(
        chapter_id,
        region_id,
        Some(text_only(chapter_id, different_url)),
    )));
    assert_denied(result, RemoteModality::Text, ConsentDenial::OtherTarget);
    assert_eq!(provider.sends.load(Ordering::SeqCst), 0);

    let different_provider =
        ProviderTarget::remote("compatible-openai", "https://api.deepseek.com").unwrap();
    let result = ready(provider.translate_batch(&batch(
        chapter_id,
        region_id,
        Some(text_only(chapter_id, different_provider)),
    )));
    assert_denied(result, RemoteModality::Text, ConsentDenial::OtherTarget);
    assert_eq!(provider.sends.load(Ordering::SeqCst), 0);

    let result = ready(provider.translate_batch(&batch(chapter_id, region_id, None)));
    assert_denied(result, RemoteModality::Text, ConsentDenial::Missing);

    let other_chapter = ChapterId::generate(&mut ids());
    let result = ready(provider.translate_batch(&batch(
        chapter_id,
        region_id,
        Some(text_only(other_chapter, deepseek())),
    )));
    assert_denied(result, RemoteModality::Text, ConsentDenial::OtherChapter);

    assert_eq!(provider.sends.load(Ordering::SeqCst), 0);
    let message = TranslationError::ConsentRequired {
        target: deepseek(),
        modality: RemoteModality::Images,
        denial: ConsentDenial::ModalityNotGranted,
    }
    .to_string();
    assert_eq!(
        message,
        "falta autorización para enviar imágenes a proveedor remoto: la modalidad no está autorizada"
    );
}

#[test]
fn images_without_text_deny_the_text() {
    let chapter = chapter_fixture();
    let (chapter_id, region_id) = (chapter.chapter.id, chapter.pages[0].regions[0].id());
    let images_only = RemoteAuthorization {
        chapter_id,
        target: deepseek(),
        modalities: Modalities {
            text: false,
            images: true,
        },
    };
    assert!(
        check_consent(
            Some(&images_only),
            chapter_id,
            &deepseek(),
            RemoteModality::Images
        )
        .is_ok()
    );

    let provider = RecordedProvider::new(deepseek());
    let mut request = batch(chapter_id, region_id, Some(images_only));
    request.images.push(attachment());
    assert_denied(
        ready(provider.translate_batch(&request)),
        RemoteModality::Text,
        ConsentDenial::ModalityNotGranted,
    );
    assert_eq!(provider.sends.load(Ordering::SeqCst), 0);
}

fn bible(chapter_id: ChapterId, authorization: Option<RemoteAuthorization>) -> BibleRequest {
    BibleRequest {
        chapter_id,
        authorization,
        target: TargetLanguage::LatinAmericanSpanish,
        glossary: vec![GlossaryEntry {
            source: EditorialText::new("先輩"),
            target: EditorialText::new("senpai"),
        }],
        known_characters: vec![KnownCharacter {
            id: musubi_domain::CharacterId::generate(&mut ids()),
            name: EditorialText::new("春香"),
            gender: Gender::Female,
        }],
        kind_candidate_ids: Vec::new(),
        regions: vec![BibleRegion {
            id: RegionId::generate(&mut ids()),
            page: NonZeroU32::new(1).unwrap(),
            panel: None,
            order: 0,
            kind: RegionKind::DialogueBubble,
            kind_confidence: None,
            background: None,
            text: EditorialText::new(SOURCE_TEXT),
            ocr_confidence: None,
        }],
        images: Vec::new(),
    }
}

#[test]
fn a_bible_request_with_images_needs_both_modalities() {
    let chapter_id = chapter_fixture().chapter.id;
    let provider = RecordedProvider::new(deepseek());
    let mut request = bible(chapter_id, Some(text_only(chapter_id, deepseek())));
    assert!(ready(provider.chapter_bible(&request)).is_ok());
    assert_eq!(provider.sends.load(Ordering::SeqCst), 1);

    request.images.push(attachment());
    match ready(provider.chapter_bible(&request)) {
        Err(TranslationError::ConsentRequired {
            modality, denial, ..
        }) => {
            assert_eq!(modality, RemoteModality::Images);
            assert_eq!(denial, ConsentDenial::ModalityNotGranted);
        }
        other => panic!("se esperaba ConsentRequired y se obtuvo {other:?}"),
    }
    assert_eq!(provider.sends.load(Ordering::SeqCst), 1);

    request.authorization = Some(RemoteAuthorization {
        chapter_id,
        target: deepseek(),
        modalities: Modalities {
            text: true,
            images: true,
        },
    });
    assert!(ready(provider.chapter_bible(&request)).is_ok());
    assert_eq!(provider.sends.load(Ordering::SeqCst), 2);
}

#[test]
fn a_local_target_needs_no_consent() {
    let chapter = chapter_fixture();
    let (chapter_id, region_id) = (chapter.chapter.id, chapter.pages[0].regions[0].id());
    let request = batch(chapter_id, region_id, None);
    assert!(request.authorize(&ProviderTarget::Local).is_ok());
}

#[test]
fn providers_can_be_dispatched_dynamically() {
    let chapter = chapter_fixture();
    let (chapter_id, region_id) = (chapter.chapter.id, chapter.pages[0].regions[0].id());
    let provider: Box<dyn DynTranslationProvider> = Box::new(RecordedProvider::new(deepseek()));
    assert_eq!(provider.provider_target(), &deepseek());
    let request = batch(
        chapter_id,
        region_id,
        Some(text_only(chapter_id, deepseek())),
    );
    let response = ready(provider.translate_batch_boxed(&request)).unwrap();
    let issues: Vec<_> = response.output.translations[0]
        .flags
        .iter()
        .copied()
        .map(Issue::from_llm_flag)
        .collect();
    assert_eq!(issues, [Issue::LowOcrConfidence]);

    let bible = BibleRequest {
        chapter_id,
        authorization: None,
        target: TargetLanguage::LatinAmericanSpanish,
        glossary: Vec::new(),
        known_characters: Vec::new(),
        kind_candidate_ids: Vec::new(),
        regions: Vec::new(),
        images: Vec::new(),
    };
    assert!(matches!(
        ready(provider.chapter_bible_boxed(&bible)),
        Err(TranslationError::ConsentRequired { .. })
    ));
}

#[test]
fn translations_enter_the_domain_as_proposals() {
    let mut chapter = chapter_fixture();
    let (chapter_id, region_id) = (chapter.chapter.id, chapter.pages[0].regions[0].id());
    let provider = RecordedProvider::new(deepseek());
    let request = batch(
        chapter_id,
        region_id,
        Some(text_only(chapter_id, deepseek())),
    );
    let translated = ready(provider.translate_batch(&request))
        .unwrap()
        .output
        .translations[0]
        .text
        .clone();

    let region = &mut chapter.pages[0].regions[0];
    assert!(
        region
            .translation_mut()
            .propose(Proposal::new(translated.clone(), AutomaticProvenance::Llm))
            .is_applied()
    );
    region
        .translation_mut()
        .set_by_human(EditorialText::new("Llegas tarde."), None);
    assert!(
        !region
            .translation_mut()
            .propose(Proposal::new(translated, AutomaticProvenance::Llm))
            .is_applied()
    );
}

#[test]
fn debug_output_never_contains_editorial_content() {
    let chapter = chapter_fixture();
    let (chapter_id, region_id) = (chapter.chapter.id, chapter.pages[0].regions[0].id());
    let mut request = batch(
        chapter_id,
        region_id,
        Some(text_only(chapter_id, deepseek())),
    );
    request.images.push(attachment());
    let debug = format!("{request:?}");
    assert!(!debug.contains(SOURCE_TEXT));
    assert!(!debug.contains("先輩"));

    let mut region = chapter.pages[0].regions[0].clone();
    region
        .source_text_mut()
        .set_by_human(EditorialText::new(SOURCE_TEXT), None);
    assert!(!format!("{region:?}").contains("先輩"));

    let bible_request = bible(chapter_id, None);
    let output = ChapterBible {
        characters: vec![BibleCharacter {
            reference: CharacterAlias::new("春香"),
            character_id: None,
            name: EditorialText::new("春香"),
            gender: Gender::Female,
            speech: EditorialText::new("先輩には敬語"),
        }],
        relations: vec![CharacterRelation {
            from: CharacterAlias::new("春香"),
            to: CharacterAlias::new("先輩"),
            relation: EditorialText::new("先輩の後輩"),
            register: None,
        }],
        terms: vec![BibleTerm {
            source: EditorialText::new("先輩"),
            target: EditorialText::new("senpai"),
            note_candidate: true,
        }],
        kind_suggestions: Vec::new(),
    };
    let footnote = FootnoteProposal {
        term: EditorialText::new("senpai"),
        occurrence: NonZeroU32::new(1),
        explanation: EditorialText::new("N. del T.: 先輩"),
    };
    let translation = RegionTranslation {
        id: region_id,
        text: EditorialText::new("¡Llegas tarde, senpai!"),
        speaker: None,
        register: None,
        footnote: Some(footnote.clone()),
        flags: Vec::new(),
    };
    let batch_output = TranslationBatch {
        translations: vec![translation.clone()],
        glossary_suggestions: vec![GlossaryEntry {
            source: EditorialText::new("先輩"),
            target: EditorialText::new("senpai"),
        }],
    };
    let note = CulturalNote::new(
        NoteId::generate(&mut ids()),
        chapter_id,
        region_id,
        Tracked::human(EditorialText::new("senpai"), None),
        Tracked::human(EditorialText::new("N. del T.: 先輩"), None),
        Tracked::human(NoteAnchor::Background { region_id }, None),
        Tracked::human(NoteDisposition::Included, None),
    )
    .unwrap();
    let debugs = [
        format!("{bible_request:?}"),
        format!("{output:?}"),
        format!("{footnote:?}"),
        format!("{translation:?}"),
        format!("{batch_output:?}"),
        format!("{note:?}"),
    ];
    for debug in debugs {
        for secret in ["先輩", "春香", "senpai", "Llegas", "N. del T."] {
            assert!(!debug.contains(secret), "{secret} aparece en {debug}");
        }
    }

    let violation = ResponseViolation {
        code: ViolationCode::OccurrenceNotFound,
        field: FieldPath::root()
            .key("translations")
            .index(0)
            .key("footnote")
            .key("occurrence"),
    };
    assert_eq!(
        violation.field.to_string(),
        "translations[0].footnote.occurrence"
    );
    let error = TranslationError::InvalidResponse {
        violations: vec![violation],
    };
    assert_eq!(
        error.to_string(),
        "la respuesta no cumple el contrato (1 infracciones)"
    );
}
