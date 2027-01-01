//! Contratos de visión: detector, segmentadores de globos y viñetas,
//! clasificador, OCR e inpainting (§5, §6.4).
//!
//! Las imágenes de entrada son la imagen de trabajo de la página y todas las
//! coordenadas están en su espacio. Las máscaras devueltas indican su
//! cobertura en la página.
//!
//! **Concurrencia.** Los traits exigen `Send + Sync` para que el pipeline los
//! comparta entre hilos de CPU. Un adaptador sobre `ort` cuya sesión necesite
//! acceso exclusivo para inferir debe protegerla con un `Mutex` o usar un
//! conjunto de sesiones, sin exponer esa mutabilidad en el contrato.

use super::AdapterFailure;
use crate::asset::MaskQuality;
use crate::geometry::{PixelPoint, Polygon, Rect, RegionGeometry};
use crate::id::{PageId, RegionId};
use crate::image::{ImageView, MaskBitmap, OwnedImage};
use crate::language::SourceLanguage;
use crate::region::RegionKind;
use crate::text::EditorialText;
use crate::tracked::Confidence;

/// Motivo de una entrada rechazada por un adaptador de visión.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InvalidVisionInput {
    UnsupportedPixelFormat,
    /// La caja o el recorte quedan fuera de la imagen.
    BoxOutsideImage,
    /// La máscara no corresponde al tamaño de la imagen.
    MaskSizeMismatch,
    /// La imagen excede el tamaño que admite el modelo.
    ImageTooLarge,
}

/// Error común de los adaptadores de visión. `Inference` describe la causa
/// técnica y nunca incluye rutas, píxeles ni texto reconocido.
#[derive(Debug, thiserror::Error)]
pub enum VisionError {
    #[error("la entrada no es válida para el adaptador: {0:?}")]
    InvalidInput(InvalidVisionInput),
    #[error("el modelo requerido no está disponible")]
    ModelUnavailable,
    #[error("el idioma {} no está admitido por este adaptador", .0.tag())]
    UnsupportedLanguage(SourceLanguage),
    #[error("falló la inferencia")]
    Inference(#[source] AdapterFailure),
}

/// Máscara producida por una etapa automática.
#[derive(Debug, Clone, PartialEq)]
pub struct MaskProposal {
    pub mask: MaskBitmap,
    pub quality: MaskQuality,
    pub confidence: Option<Confidence>,
}

/// Clase devuelta por el detector de globos y texto (§6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DetectionClass {
    Bubble,
    TextBubble,
    TextFree,
}

/// Caja candidata.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Detection {
    pub bbox: Rect,
    pub class: DetectionClass,
    pub confidence: Confidence,
    /// El detector vio el mismo texto también como la otra clase de texto
    /// (`TextBubble` o `TextFree`) y se quedó con esta. Siempre `false` en
    /// `Bubble`.
    pub is_class_doubtful: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct DetectInput<'a> {
    pub page_id: PageId,
    pub image: ImageView<'a>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DetectOutput {
    pub detections: Vec<Detection>,
}

/// Máscara de texto en la caja efectiva de una región.
#[derive(Debug, Clone, Copy)]
pub struct TextMaskInput<'a> {
    pub page_id: PageId,
    pub region_id: RegionId,
    pub image: ImageView<'a>,
    pub bbox: Rect,
}

/// Detector: origen → cajas candidatas; caja efectiva y origen → máscara de
/// texto (§5 `detect`).
///
/// El adaptador recorta cada caja a los límites de la imagen de trabajo y
/// descarta las que queden sin área, de modo que toda detección devuelta
/// cabe en la página.
pub trait Detector: Send + Sync {
    fn detect(&self, input: &DetectInput<'_>) -> Result<DetectOutput, VisionError>;

    /// `None` si no hay una máscara de texto utilizable (`MissingTextMask`).
    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError>;
}

#[derive(Debug, Clone, Copy)]
pub struct BubbleSegmentInput<'a> {
    pub page_id: PageId,
    pub region_id: RegionId,
    pub image: ImageView<'a>,
    /// Caja efectiva de la región.
    pub region_bbox: Rect,
    /// Caja `bubble` que contiene la región, si la hay.
    pub container: Option<Rect>,
    pub text_mask: Option<&'a MaskBitmap>,
    /// Cajas de otros textos de la página, para separar globos unidos.
    pub other_text_boxes: &'a [Rect],
}

/// Segmentador de globos: origen, cajas y máscara de texto → contorno útil y
/// confianza (§5 `bubble_seg`). `None` deja `bubble_mask` vacía. Una elipse de
/// baja confianza se devuelve como `MaskQuality::Provisional`.
pub trait BubbleSegmenter: Send + Sync {
    fn segment(&self, input: &BubbleSegmentInput<'_>) -> Result<Option<MaskProposal>, VisionError>;
}

#[derive(Debug, Clone, Copy)]
pub struct PanelInput<'a> {
    pub page_id: PageId,
    pub image: ImageView<'a>,
    /// Cajas de texto de la página, para que el texto fuera de viñetas o que
    /// cruza un medianil no estorbe.
    pub text_boxes: &'a [Rect],
}

/// Viñeta candidata.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelCandidate {
    pub geometry: RegionGeometry,
    pub confidence: Option<Confidence>,
}

/// Segmentador de viñetas: origen y cajas de texto → viñetas (§5
/// `panels_order`).
///
/// Las viñetas caben en la página y no hay dos con un IoU de 0.5 o más: la
/// reconciliación cuenta con ello (§4.4). El orden de la lista es determinista,
/// pero no es el de lectura. Una lista vacía es un resultado válido.
pub trait PanelDetector: Send + Sync {
    fn panels(&self, input: &PanelInput<'_>) -> Result<Vec<PanelCandidate>, VisionError>;
}

/// Lo que dijo el detector del texto de una región.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DetectedText {
    pub class: DetectionClass,
    /// Véase [`Detection::is_class_doubtful`].
    pub is_class_doubtful: bool,
}

/// Máscara de globo de una región, con su calidad.
#[derive(Debug, Clone, Copy)]
pub struct BubbleMask<'a> {
    pub mask: &'a MaskBitmap,
    pub quality: MaskQuality,
}

#[derive(Debug, Clone, Copy)]
pub struct ClassifyInput<'a> {
    pub page_id: PageId,
    pub region_id: RegionId,
    pub image: ImageView<'a>,
    /// Caja efectiva de la región.
    pub region_bbox: Rect,
    /// `None` si ningún texto detectado corresponde a la región, también si la
    /// añadió el editor. Una detección que solo se solapa en parte y es
    /// `TextFree` o dudosa se pasa con `is_class_doubtful: true`.
    pub detected: Option<DetectedText>,
    /// Caja `bubble` que contiene la región, si la hay.
    pub container: Option<Rect>,
    pub text_mask: Option<&'a MaskBitmap>,
    pub bubble_mask: Option<BubbleMask<'a>>,
}

/// Tipo propuesto por la heurística local.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KindProposal {
    /// Nunca `Ignore`: solo el editor descarta una región (§4.4).
    pub kind: RegionKind,
    pub confidence: Confidence,
    /// Hay duda entre un tipo que se limpia y otro que protege el arte, sea
    /// cual sea el propuesto (§5).
    pub has_cleaning_doubt: bool,
}

/// Clasificador local: cajas, máscaras y rasgos visuales → tipo heurístico
/// (§5 `classify`).
pub trait RegionClassifier: Send + Sync {
    fn classify(&self, input: &ClassifyInput<'_>) -> Result<KindProposal, VisionError>;
}

#[derive(Debug, Clone, Copy)]
pub struct OcrInput<'a> {
    pub page_id: PageId,
    pub region_id: RegionId,
    pub image: ImageView<'a>,
    /// Caja efectiva; el adaptador recorta con margen.
    pub bbox: Rect,
    pub polygon: Option<&'a Polygon>,
    pub language: SourceLanguage,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrOutput {
    pub text: EditorialText,
    /// Derivada o calibrada por el adaptador; `None` si no hay una medida.
    pub confidence: Option<Confidence>,
    /// Lectura original antes de reglas como retirar furigana, para cotejar
    /// casos dudosos. `None` si coincide con `text`.
    pub raw_text: Option<EditorialText>,
}

/// OCR: origen, caja efectiva e idioma → texto fuente y confianza (§5 `ocr`).
pub trait OcrEngine: Send + Sync {
    fn recognize(&self, input: &OcrInput<'_>) -> Result<OcrOutput, VisionError>;
}

#[derive(Debug, Clone, Copy)]
pub struct InpaintInput<'a> {
    pub page_id: PageId,
    pub image: ImageView<'a>,
    /// Área autorizada (§6.4 «Limpieza híbrida»).
    pub authorized: &'a MaskBitmap,
    /// Globo de la región; `None` si no lo hay. Si lo hay, el fondo solo se
    /// mide dentro de él.
    pub bubble: Option<&'a MaskBitmap>,
    /// Todo lo que es letra en la página, de cualquier región, también de las
    /// protegidas. No es fondo: ni se mide ni debe llegar al modelo. Puede no
    /// cubrir toda el área autorizada, que tampoco es fondo.
    pub text: &'a MaskBitmap,
}

/// Píxeles propuestos para un recorte de la página. Quien compone el arte
/// limpio solo copia los píxeles marcados en el área autorizada.
#[derive(Debug, Clone, PartialEq)]
pub struct InpaintOutput {
    pub origin: PixelPoint,
    pub pixels: OwnedImage,
}

/// Inpainting de un área autorizada.
pub trait Inpainter: Send + Sync {
    fn inpaint(&self, input: &InpaintInput<'_>) -> Result<InpaintOutput, VisionError>;
}
