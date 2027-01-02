//! Modelos instalados y por qué no se pueden usar (§6.4, §6.8).
//!
//! [`crate::Orchestrator::register_models`] es la única forma de conectar los modelos
//! reales. Registrarlos no abre ningún archivo: cada uno se carga con la primera unidad
//! que lo necesita, así que un capítulo no carga ni exige los del otro idioma.
//!
//! El detector usa los ajustes de [`PipelineConfig::detection`] y el relleno, los de
//! [`PipelineConfig::inpaint`], que son los que entran en la huella. Reanudar un proyecto ya
//! detectado o calcular la máscara de una caja movida no necesita el detector. Hay un lector
//! por idioma de origen, y tiene que ser el de [`PipelineConfig::ocr_reader`]. El modelo de
//! relleno solo hace falta en las páginas con texto sobre tramas o dibujo: las demás se
//! limpian sin él.
//!
//! [`PipelineConfig::detection`]: crate::PipelineConfig::detection
//! [`PipelineConfig::inpaint`]: crate::PipelineConfig::inpaint
//! [`PipelineConfig::ocr_reader`]: crate::PipelineConfig::ocr_reader

use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{self, Path, PathBuf};
use std::sync::Arc;

use musubi_domain::stages::vision::{
    DetectInput, DetectOutput, Detector, InpaintInput, InpaintOutput, Inpainter, MaskProposal,
    OcrEngine, OcrInput, OcrOutput, TextMaskInput, VisionError,
};
use musubi_domain::{SourceLanguage, StageKind};
use musubi_vision::comic_detector::COMIC_DETECTOR;
use musubi_vision::detector::DetectionSettings;
use musubi_vision::lama_manga::{self, LAMA_MANGA};
use musubi_vision::manga_ocr::{self, CROSS_KV, DECODER_STEP, ENCODER, VOCABULARY_ID};
use musubi_vision::paddle_ocr::{self, CHARACTERS_ID, LINE_DETECTOR, RECOGNIZER};
use musubi_vision::{
    ComicTextDetector, HybridInpainter, InferenceConfig, InpaintSettings, LoadError, MangaOcr,
    MangaOcrFiles, ModelError, ONNXRUNTIME_SHA256, PaddleOcr, PaddleOcrFiles, RuntimeError,
};

use crate::clean::CleanStage;
use crate::detect::DetectStage;
use crate::ocr::OcrStage;
use crate::stages::{StageDriver, StageError, StageInput, StageOutcome};

/// Carpeta `models` de Musubi, donde `init-models` deja los modelos y las
/// bibliotecas. La CLI y Desktop los buscan aquí con los mismos nombres. No
/// comprueba que estén: se sabrá al usarlos.
#[derive(Clone, PartialEq, Eq)]
pub struct ModelFolder(PathBuf);

impl ModelFolder {
    /// Falla si `models` es relativa y no se puede hacer absoluta. Lo es siempre
    /// después: si no, dependería de la carpeta actual al cargar un archivo.
    pub fn new(models: &Path) -> io::Result<Self> {
        path::absolute(models).map(Self)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Archivos del detector, del relleno y de los lectores de todos los idiomas.
    pub fn files(&self) -> ModelFiles {
        ModelFiles {
            library: self.library("onnxruntime"),
            detector: self.file("comic-detector"),
            inpainter: self.file("lama-manga"),
            ocr: OcrFiles {
                japanese: MangaOcrFiles {
                    encoder: self.file("manga-ocr-encoder"),
                    cross_kv: self.file("manga-ocr-cross-kv"),
                    decoder_step: self.file("manga-ocr-decoder-step"),
                    vocabulary: self.file("manga-ocr-vocabulary"),
                },
                english: PaddleOcrFiles {
                    line_detector: self.file("paddle-ocr-line-detector"),
                    recognizer: self.file("paddle-ocr-recognizer"),
                    characters: self.file("paddle-ocr-recognizer-config"),
                },
            },
        }
    }

    /// Biblioteca con la que se leen los PDF.
    pub fn pdfium(&self) -> PathBuf {
        self.library("pdfium")
    }

    /// Con el nombre que le da el manifiesto en esta plataforma.
    fn library(&self, name: &str) -> PathBuf {
        self.file(&format!("{DLL_PREFIX}{name}{DLL_SUFFIX}"))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join("downloads").join(name)
    }
}

/// No muestra la ruta.
impl fmt::Debug for ModelFolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelFolder").finish_non_exhaustive()
    }
}

/// Archivos que instala `init-models`, con rutas absolutas.
///
/// La biblioteca se da una sola vez: un proceso no puede usar ONNX Runtime desde dos
/// rutas ([`RuntimeError::LibraryConflict`]).
#[derive(Clone, PartialEq, Eq)]
pub struct ModelFiles {
    /// Biblioteca ONNX Runtime.
    pub library: PathBuf,
    /// Modelo `comic-detector`.
    pub detector: PathBuf,
    /// Modelo `lama-manga`, que rellena tramas y dibujo.
    pub inpainter: PathBuf,
    pub ocr: OcrFiles,
}

/// No muestra las rutas.
impl fmt::Debug for ModelFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelFiles").finish_non_exhaustive()
    }
}

/// Archivos del lector de cada idioma. Pueden faltar los de un idioma que no se usa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrFiles {
    pub japanese: MangaOcrFiles,
    pub english: PaddleOcrFiles,
}

/// Qué hace falta para poder usar un modelo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelFailureKind {
    /// Falta un archivo que instala `init-models`.
    NotInstalled,
    /// Un archivo no es el esperado; `init-models` lo repone.
    Damaged,
    /// No hay una biblioteca para esta plataforma: no se puede instalar.
    UnsupportedPlatform,
    /// Los archivos están en una red.
    NotLocal,
    /// Musubi no tiene todavía un modelo para el idioma del capítulo.
    UnsupportedLanguage,
    /// Reinstalar no lo resuelve.
    Other,
}

/// Por qué no se pudo cargar el modelo de una etapa. El mensaje no lleva rutas
/// y, si `init-models` lo resuelve, lo dice.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ModelFailure {
    kind: ModelFailureKind,
    message: String,
}

impl ModelFailure {
    /// `message` es la causa, sin rutas ni punto final. Si `init-models` la
    /// resuelve, tiene que decirlo.
    pub fn new(kind: ModelFailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub const fn kind(&self) -> ModelFailureKind {
        self.kind
    }
}

impl From<&LoadError> for ModelFailure {
    fn from(error: &LoadError) -> Self {
        let kind = match error {
            LoadError::Runtime(RuntimeError::Missing)
            | LoadError::Model(ModelError::Missing { .. }) => ModelFailureKind::NotInstalled,
            LoadError::Runtime(RuntimeError::FingerprintMismatch)
            | LoadError::Model(ModelError::FingerprintMismatch { .. }) => ModelFailureKind::Damaged,
            LoadError::Runtime(RuntimeError::UnsupportedPlatform) => {
                ModelFailureKind::UnsupportedPlatform
            }
            LoadError::Runtime(RuntimeError::NotLocal)
            | LoadError::Model(ModelError::NotLocal { .. }) => ModelFailureKind::NotLocal,
            LoadError::Runtime(_) | LoadError::Model(_) => ModelFailureKind::Other,
        };
        Self::new(kind, error.to_string())
    }
}

/// Ejecutor de `detect` con el detector instalado.
pub(crate) struct InstalledDetect {
    stage: DetectStage,
    detector: Arc<Installed<ComicTextDetector>>,
}

impl InstalledDetect {
    pub(crate) fn new(
        inference: InferenceConfig,
        model: PathBuf,
        settings: DetectionSettings,
    ) -> Self {
        let detector = Arc::new(Installed {
            library: inference.library.clone(),
            files: vec![(COMIC_DETECTOR.id, model.clone())],
            adapter: ComicTextDetector::new(inference, model, settings),
        });
        Self {
            stage: DetectStage::new(detector.clone()),
            detector,
        }
    }
}

impl StageDriver for InstalledDetect {
    fn stage(&self) -> StageKind {
        self.stage.stage()
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        // Solo ocurre si el ejecutor se comparte con otra configuración.
        if self.detector.adapter.settings() != input.config.detection() {
            tracing::error!("el detector no usa los ajustes de la huella");
            return Err(StageError::Rejected);
        }
        self.stage.execute(input)
    }

    fn model_failure(&self, _: SourceLanguage) -> Option<ModelFailure> {
        self.detector.failure()
    }
}

/// Ejecutor de `ocr` con el lector instalado de cada idioma.
pub(crate) struct InstalledOcr {
    stage: OcrStage,
    japanese: Arc<Installed<MangaOcr>>,
    english: Arc<Installed<PaddleOcr>>,
}

impl InstalledOcr {
    pub(crate) fn new(inference: InferenceConfig, files: OcrFiles) -> Self {
        let OcrFiles { japanese, english } = files;
        let japanese = Arc::new(Installed {
            library: inference.library.clone(),
            files: vec![
                (ENCODER.id, japanese.encoder.clone()),
                (CROSS_KV.id, japanese.cross_kv.clone()),
                (DECODER_STEP.id, japanese.decoder_step.clone()),
                (VOCABULARY_ID, japanese.vocabulary.clone()),
            ],
            adapter: MangaOcr::new(inference.clone(), japanese),
        });
        let english = Arc::new(Installed {
            library: inference.library.clone(),
            files: vec![
                (LINE_DETECTOR.id, english.line_detector.clone()),
                (RECOGNIZER.id, english.recognizer.clone()),
                (CHARACTERS_ID, english.characters.clone()),
            ],
            adapter: PaddleOcr::new(inference, english),
        });
        let readers: [(SourceLanguage, Arc<dyn OcrEngine>); 2] = [
            (SourceLanguage::Japanese, japanese.clone()),
            (SourceLanguage::English, english.clone()),
        ];
        Self {
            stage: OcrStage::new(readers),
            japanese,
            english,
        }
    }
}

impl StageDriver for InstalledOcr {
    fn stage(&self) -> StageKind {
        self.stage.stage()
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        let language = input.chapter.chapter.source_language;
        let installed = match language {
            SourceLanguage::Japanese => Some(manga_ocr::identity()),
            SourceLanguage::English => Some(paddle_ocr::identity()),
            SourceLanguage::Korean => None,
        };
        // Otra identidad guardaría lecturas con una huella que no es la suya.
        if installed.is_some() && input.config.ocr_reader(language) != installed.as_deref() {
            tracing::error!("el lector instalado no es el de la huella");
            return Err(StageError::Rejected);
        }
        self.stage.execute(input)
    }

    fn model_failure(&self, language: SourceLanguage) -> Option<ModelFailure> {
        match language {
            SourceLanguage::Japanese => self.japanese.failure(),
            SourceLanguage::English => self.english.failure(),
            SourceLanguage::Korean => Some(ModelFailure::new(
                ModelFailureKind::UnsupportedLanguage,
                "Musubi todavía no lee textos en coreano",
            )),
        }
    }
}

/// Ejecutor de `clean` con el relleno instalado.
pub(crate) struct InstalledClean {
    stage: CleanStage,
    inpainter: Arc<Installed<HybridInpainter>>,
}

impl InstalledClean {
    pub(crate) fn new(
        inference: InferenceConfig,
        model: PathBuf,
        settings: InpaintSettings,
    ) -> Self {
        let inpainter = Arc::new(Installed {
            library: inference.library.clone(),
            files: vec![(LAMA_MANGA.id, model.clone())],
            adapter: HybridInpainter::new(inference, model, settings),
        });
        Self {
            stage: CleanStage::new(inpainter.clone()),
            inpainter,
        }
    }

    pub(crate) fn inpainter(&self) -> Arc<dyn Inpainter> {
        self.inpainter.clone()
    }
}

impl StageDriver for InstalledClean {
    fn stage(&self) -> StageKind {
        self.stage.stage()
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        let config = input.config;
        if self.inpainter.adapter.settings() != config.inpaint()
            || config.inpainter() != lama_manga::identity()
        {
            tracing::error!("el relleno instalado no es el de la huella");
            return Err(StageError::Rejected);
        }
        self.stage.execute(input)
    }

    fn model_failure(&self, _: SourceLanguage) -> Option<ModelFailure> {
        self.inpainter.failure()
    }
}

/// Adaptador que distingue un modelo sin instalar, que es una situación normal, de uno
/// que no se puede cargar.
struct Installed<A> {
    library: PathBuf,
    /// Los demás archivos que necesita, con su `id` en el manifiesto.
    files: Vec<(&'static str, PathBuf)>,
    adapter: A,
}

/// Cómo fue la carga diferida de un adaptador. Consultarlo no carga nada.
trait LazyAdapter {
    fn is_loaded(&self) -> bool;
    fn load_error(&self) -> Option<&LoadError>;
}

impl LazyAdapter for ComicTextDetector {
    fn is_loaded(&self) -> bool {
        self.is_loaded()
    }

    fn load_error(&self) -> Option<&LoadError> {
        self.load_error()
    }
}

impl LazyAdapter for MangaOcr {
    fn is_loaded(&self) -> bool {
        self.is_loaded()
    }

    fn load_error(&self) -> Option<&LoadError> {
        self.load_error()
    }
}

impl LazyAdapter for PaddleOcr {
    fn is_loaded(&self) -> bool {
        self.is_loaded()
    }

    fn load_error(&self) -> Option<&LoadError> {
        self.load_error()
    }
}

impl LazyAdapter for HybridInpainter {
    fn is_loaded(&self) -> bool {
        self.is_loaded()
    }

    fn load_error(&self) -> Option<&LoadError> {
        self.load_error()
    }
}

impl<A: LazyAdapter> Installed<A> {
    /// Por qué no se puede usar. Una vez cargado no se miran los archivos: ya no los
    /// necesita.
    fn failure(&self) -> Option<ModelFailure> {
        if self.adapter.is_loaded() {
            return None;
        }
        match self.adapter.load_error() {
            Some(error) => Some(error.into()),
            None => not_installed(&self.library, &self.files, ONNXRUNTIME_SHA256.is_some())
                .as_ref()
                .map(ModelFailure::from),
        }
    }

    fn available(&self) -> Result<&A, VisionError> {
        match self.failure() {
            Some(_) => Err(VisionError::ModelUnavailable),
            None => Ok(&self.adapter),
        }
    }
}

impl Detector for Installed<ComicTextDetector> {
    fn detect(&self, input: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        self.available()?.detect(input)
    }

    /// No usa el modelo.
    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        self.adapter.text_mask(input)
    }
}

impl<A: LazyAdapter + OcrEngine> OcrEngine for Installed<A> {
    fn recognize(&self, input: &OcrInput<'_>) -> Result<OcrOutput, VisionError> {
        self.available()?.recognize(input)
    }
}

impl Inpainter for Installed<HybridInpainter> {
    /// Casi ninguna región necesita el modelo, y solo lo sabe el relleno: no se comprueba
    /// antes que esté. Por eso, a diferencia de los demás, si falta no se vuelve a buscar
    /// hasta crear otro adaptador.
    fn inpaint(&self, input: &InpaintInput<'_>) -> Result<InpaintOutput, VisionError> {
        self.adapter.inpaint(input)
    }
}

/// Lo que se sabe sin abrir los archivos: no hay biblioteca para la plataforma o
/// no está alguno. Si están pero no sirven, lo dirá la carga.
fn not_installed(
    library: &Path,
    files: &[(&'static str, PathBuf)],
    supported: bool,
) -> Option<LoadError> {
    let is_missing =
        |path: &Path| fs::metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound);
    if !supported {
        return Some(RuntimeError::UnsupportedPlatform.into());
    }
    if is_missing(library) {
        return Some(RuntimeError::Missing.into());
    }
    let (id, _) = files.iter().find(|(_, path)| is_missing(path))?;
    Some(ModelError::Missing { id }.into())
}

#[cfg(test)]
mod tests {
    use musubi_domain::{OwnedImage, PageId, PixelFormat, PixelSize, RawUlid};

    use super::*;

    fn kind(error: impl Into<LoadError>) -> ModelFailureKind {
        ModelFailure::from(&error.into()).kind()
    }

    /// `init-models` solo se aconseja cuando lo resuelve.
    #[test]
    fn the_message_only_sends_to_init_models_when_it_helps() {
        let id = COMIC_DETECTOR.id;
        let denied = ErrorKind::PermissionDenied;
        let errors: [(LoadError, ModelFailureKind); 11] = [
            (RuntimeError::Missing.into(), ModelFailureKind::NotInstalled),
            (
                ModelError::Missing { id }.into(),
                ModelFailureKind::NotInstalled,
            ),
            (
                RuntimeError::FingerprintMismatch.into(),
                ModelFailureKind::Damaged,
            ),
            (
                ModelError::FingerprintMismatch { id }.into(),
                ModelFailureKind::Damaged,
            ),
            (
                RuntimeError::UnsupportedPlatform.into(),
                ModelFailureKind::UnsupportedPlatform,
            ),
            (RuntimeError::NotLocal.into(), ModelFailureKind::NotLocal),
            (
                ModelError::NotLocal { id }.into(),
                ModelFailureKind::NotLocal,
            ),
            (RuntimeError::Unloadable.into(), ModelFailureKind::Other),
            (
                RuntimeError::Unreadable(denied).into(),
                ModelFailureKind::Other,
            ),
            (
                ModelError::Unreadable { id, kind: denied }.into(),
                ModelFailureKind::Other,
            ),
            (
                RuntimeError::Initialize {
                    message: "causa".to_owned(),
                }
                .into(),
                ModelFailureKind::Other,
            ),
        ];
        for (error, expected) in errors {
            let failure = ModelFailure::from(&error);
            assert_eq!(failure.kind(), expected);
            assert_eq!(failure.to_string(), error.to_string());
            let helps = matches!(
                expected,
                ModelFailureKind::NotInstalled | ModelFailureKind::Damaged
            );
            assert_eq!(failure.to_string().contains("init-models"), helps);
        }
    }

    #[test]
    fn a_missing_file_is_known_without_opening_the_others() {
        let folder = tempfile::tempdir().unwrap();
        let library = folder.path().join("biblioteca");
        let model = folder.path().join("modelo");
        let files = [(COMIC_DETECTOR.id, model.clone())];
        let found = |supported| not_installed(&library, &files, supported).map(kind);
        // Donde no hay biblioteca, instalar no sirve.
        assert_eq!(found(false), Some(ModelFailureKind::UnsupportedPlatform));
        assert_eq!(found(true), Some(ModelFailureKind::NotInstalled));
        fs::write(&library, "no es una biblioteca").unwrap();
        assert_eq!(found(true), Some(ModelFailureKind::NotInstalled));
        fs::write(&model, "ni un modelo").unwrap();
        assert_eq!(found(true), None);
    }

    /// Con el modelo cargado, que desaparezcan sus archivos no afecta a las
    /// páginas que quedan. Necesita el modelo instalado.
    #[test]
    fn a_loaded_model_does_not_need_its_files() {
        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/downloads");
        let detector = Installed {
            library: PathBuf::from("no/existe"),
            files: vec![(COMIC_DETECTOR.id, PathBuf::from("no/existe"))],
            adapter: ComicTextDetector::new(
                InferenceConfig::new(models.join("onnxruntime.dll")),
                models.join("comic-detector"),
                DetectionSettings::default(),
            ),
        };
        let size = PixelSize::new(64, 96).unwrap();
        let image = OwnedImage::new(size, PixelFormat::Gray8, vec![255; 64 * 96]).unwrap();
        let input = DetectInput {
            page_id: PageId::from_raw(RawUlid::from_u128(1)),
            image: image.view(),
        };
        assert_eq!(
            detector.failure().unwrap().kind(),
            ModelFailureKind::NotInstalled
        );
        assert!(matches!(
            detector.detect(&input),
            Err(VisionError::ModelUnavailable)
        ));

        detector
            .adapter
            .detect(&input)
            .expect("ejecuta `musubi init-models` en la raíz del repositorio");
        assert_eq!(detector.failure(), None);
        assert!(detector.detect(&input).is_ok());
    }
}
