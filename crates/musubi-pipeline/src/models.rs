//! Modelos instalados y por qué no se pueden usar (§6.4, §6.8).
//!
//! Registrar una etapa con sus modelos no abre ningún archivo: se cargan con la primera
//! unidad que los necesita.
//!
//! [`crate::Orchestrator::register_detector`] es la única forma de conectar el
//! detector real: usa los ajustes de [`PipelineConfig::detection`], que son los
//! que entran en la huella. Reanudar un proyecto ya detectado o calcular la
//! máscara de una caja movida no lo necesita.
//!
//! [`crate::Orchestrator::register_ocr`] conecta un lector por idioma de origen. Tiene
//! que coincidir con los idiomas de [`crate::PipelineConfig::ocr_reader`]. Todos los
//! modelos del proceso usan la misma biblioteca y los mismos hilos
//! ([`InferenceConfig`]).
//!
//! [`PipelineConfig::detection`]: crate::PipelineConfig::detection

use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{self, Path, PathBuf};
use std::sync::Arc;

use musubi_domain::stages::vision::{
    DetectInput, DetectOutput, Detector, MaskProposal, OcrEngine, OcrInput, OcrOutput,
    TextMaskInput, VisionError,
};
use musubi_domain::{SourceLanguage, StageKind};
use musubi_vision::comic_detector::COMIC_DETECTOR;
use musubi_vision::detector::DetectionSettings;
use musubi_vision::manga_ocr::{self, CROSS_KV, DECODER_STEP, ENCODER, VOCABULARY_ID};
use musubi_vision::{
    ComicTextDetector, InferenceConfig, LoadError, MangaOcr, MangaOcrFiles, ModelError,
    ONNXRUNTIME_SHA256, RuntimeError,
};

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

    pub fn detector(&self) -> DetectorFiles {
        DetectorFiles {
            library: self.library("onnxruntime"),
            model: self.file("comic-detector"),
        }
    }

    pub fn ocr(&self) -> OcrFiles {
        OcrFiles {
            library: self.library("onnxruntime"),
            japanese: MangaOcrFiles {
                encoder: self.file("manga-ocr-encoder"),
                cross_kv: self.file("manga-ocr-cross-kv"),
                decoder_step: self.file("manga-ocr-decoder-step"),
                vocabulary: self.file("manga-ocr-vocabulary"),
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

/// Archivos del detector que instala `init-models`, con rutas absolutas.
#[derive(Clone, PartialEq, Eq)]
pub struct DetectorFiles {
    /// Biblioteca ONNX Runtime.
    pub library: PathBuf,
    /// Modelo `comic-detector`.
    pub model: PathBuf,
}

/// No muestra las rutas.
impl fmt::Debug for DetectorFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DetectorFiles").finish_non_exhaustive()
    }
}

/// Archivos de los lectores que instala `init-models`, con rutas absolutas.
#[derive(Clone, PartialEq, Eq)]
pub struct OcrFiles {
    /// Biblioteca ONNX Runtime, la misma que la del detector.
    pub library: PathBuf,
    pub japanese: MangaOcrFiles,
}

/// No muestra las rutas.
impl fmt::Debug for OcrFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OcrFiles").finish_non_exhaustive()
    }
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
    detector: Arc<InstalledDetector>,
}

impl InstalledDetect {
    pub(crate) fn new(files: DetectorFiles, settings: DetectionSettings) -> Self {
        let detector = Arc::new(InstalledDetector {
            detector: ComicTextDetector::new(
                InferenceConfig::new(files.library.clone()),
                files.model.clone(),
                settings,
            ),
            files,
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
        if self.detector.detector.settings() != input.config.detection() {
            tracing::error!("el detector no usa los ajustes de la huella");
            return Err(StageError::Rejected);
        }
        self.stage.execute(input)
    }

    fn model_failure(&self, _: SourceLanguage) -> Option<ModelFailure> {
        self.detector.failure()
    }
}

/// Detector que distingue un modelo sin instalar, que es una situación normal,
/// de uno que no se puede cargar.
struct InstalledDetector {
    files: DetectorFiles,
    detector: ComicTextDetector,
}

impl InstalledDetector {
    fn failure(&self) -> Option<ModelFailure> {
        failure(
            self.detector.is_loaded(),
            self.detector.load_error(),
            &self.files.library,
            &[(COMIC_DETECTOR.id, &self.files.model)],
        )
    }
}

impl Detector for InstalledDetector {
    fn detect(&self, input: &DetectInput<'_>) -> Result<DetectOutput, VisionError> {
        if self.failure().is_some() {
            return Err(VisionError::ModelUnavailable);
        }
        self.detector.detect(input)
    }

    fn text_mask(&self, input: &TextMaskInput<'_>) -> Result<Option<MaskProposal>, VisionError> {
        self.detector.text_mask(input)
    }
}

/// Ejecutor de `ocr` con el lector instalado de cada idioma.
pub(crate) struct InstalledOcr {
    stage: OcrStage,
    japanese: Arc<InstalledMangaOcr>,
}

impl InstalledOcr {
    pub(crate) fn new(files: OcrFiles) -> Self {
        let japanese = Arc::new(InstalledMangaOcr {
            reader: MangaOcr::new(
                InferenceConfig::new(files.library.clone()),
                files.japanese.clone(),
            ),
            files,
        });
        let reader: Arc<dyn OcrEngine> = japanese.clone();
        Self {
            stage: OcrStage::new([(SourceLanguage::Japanese, reader)]),
            japanese,
        }
    }
}

impl StageDriver for InstalledOcr {
    fn stage(&self) -> StageKind {
        self.stage.stage()
    }

    fn execute(&self, input: &StageInput<'_>) -> Result<Box<dyn StageOutcome>, StageError> {
        // Otra identidad guardaría lecturas con una huella que no es la suya.
        let language = SourceLanguage::Japanese;
        if input.chapter.chapter.source_language == language
            && input.config.ocr_reader(language) != Some(manga_ocr::identity().as_str())
        {
            tracing::error!("el lector instalado no es el de la huella");
            return Err(StageError::Rejected);
        }
        self.stage.execute(input)
    }

    fn model_failure(&self, language: SourceLanguage) -> Option<ModelFailure> {
        let name = match language {
            SourceLanguage::Japanese => return self.japanese.failure(),
            SourceLanguage::English => "inglés",
            SourceLanguage::Korean => "coreano",
        };
        Some(ModelFailure::new(
            ModelFailureKind::UnsupportedLanguage,
            format!("Musubi todavía no lee textos en {name}"),
        ))
    }
}

/// Como [`InstalledDetector`], para el lector japonés.
struct InstalledMangaOcr {
    files: OcrFiles,
    reader: MangaOcr,
}

impl InstalledMangaOcr {
    fn failure(&self) -> Option<ModelFailure> {
        let files = &self.files.japanese;
        failure(
            self.reader.is_loaded(),
            self.reader.load_error(),
            &self.files.library,
            &[
                (ENCODER.id, &files.encoder),
                (CROSS_KV.id, &files.cross_kv),
                (DECODER_STEP.id, &files.decoder_step),
                (VOCABULARY_ID, &files.vocabulary),
            ],
        )
    }
}

impl OcrEngine for InstalledMangaOcr {
    fn recognize(&self, input: &OcrInput<'_>) -> Result<OcrOutput, VisionError> {
        if self.failure().is_some() {
            return Err(VisionError::ModelUnavailable);
        }
        self.reader.recognize(input)
    }
}

/// Por qué no se puede usar un modelo, a partir de cómo fue su carga. `models` son sus
/// archivos con su `id` en el manifiesto. Una vez cargado no se miran: ya no los necesita.
fn failure(
    is_loaded: bool,
    error: Option<&LoadError>,
    library: &Path,
    models: &[(&'static str, &Path)],
) -> Option<ModelFailure> {
    if is_loaded {
        return None;
    }
    match error {
        Some(error) => Some(error.into()),
        None => not_installed(library, models, ONNXRUNTIME_SHA256.is_some())
            .as_ref()
            .map(ModelFailure::from),
    }
}

/// Lo que se sabe sin abrir los archivos: no hay biblioteca para la plataforma o
/// no está alguno. Si están pero no sirven, lo dirá la carga.
fn not_installed(
    library: &Path,
    models: &[(&'static str, &Path)],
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
    let (id, _) = models.iter().find(|(_, path)| is_missing(path))?;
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
        let files = DetectorFiles {
            library: folder.path().join("biblioteca"),
            model: folder.path().join("modelo"),
        };
        let models: [(&str, &Path); 1] = [(COMIC_DETECTOR.id, &files.model)];
        let found = |supported| not_installed(&files.library, &models, supported).map(kind);
        // Donde no hay biblioteca, instalar no sirve.
        assert_eq!(found(false), Some(ModelFailureKind::UnsupportedPlatform));
        assert_eq!(found(true), Some(ModelFailureKind::NotInstalled));
        fs::write(&files.library, "no es una biblioteca").unwrap();
        assert_eq!(found(true), Some(ModelFailureKind::NotInstalled));
        fs::write(&files.model, "ni un modelo").unwrap();
        assert_eq!(found(true), None);
        assert_eq!(format!("{files:?}"), "DetectorFiles { .. }");
    }

    /// Con el modelo cargado, que desaparezcan sus archivos no afecta a las
    /// páginas que quedan. Necesita el modelo instalado.
    #[test]
    fn a_loaded_model_does_not_need_its_files() {
        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/downloads");
        let detector = InstalledDetector {
            files: DetectorFiles {
                library: PathBuf::from("no/existe"),
                model: PathBuf::from("no/existe"),
            },
            detector: ComicTextDetector::new(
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
            .detector
            .detect(&input)
            .expect("ejecuta `musubi init-models` en la raíz del repositorio");
        assert_eq!(detector.failure(), None);
        assert!(detector.detect(&input).is_ok());
    }
}
