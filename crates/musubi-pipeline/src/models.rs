//! Modelos instalados y por qué no se pueden usar (§6.4, §6.8).
//!
//! [`crate::Orchestrator::register_detector`] es la única forma de conectar el
//! detector real: usa los ajustes de [`PipelineConfig::detection`], que son los
//! que entran en la huella. Registrarlo no abre ningún archivo. El modelo se
//! carga con la primera página que haya que detectar, así que reanudar un
//! proyecto ya detectado o calcular la máscara de una caja movida no lo
//! necesita.
//!
//! [`PipelineConfig::detection`]: crate::PipelineConfig::detection

use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use musubi_domain::StageKind;
use musubi_domain::stages::vision::{
    DetectInput, DetectOutput, Detector, MaskProposal, TextMaskInput, VisionError,
};
use musubi_vision::comic_detector::COMIC_DETECTOR;
use musubi_vision::detector::DetectionSettings;
use musubi_vision::{
    ComicTextDetector, InferenceConfig, LoadError, ModelError, ONNXRUNTIME_SHA256, RuntimeError,
};

use crate::detect::DetectStage;
use crate::stages::{StageDriver, StageError, StageInput, StageOutcome};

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

    fn model_failure(&self) -> Option<ModelFailure> {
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
    /// Con el modelo cargado no mira los archivos: ya no los necesita.
    fn failure(&self) -> Option<ModelFailure> {
        if self.detector.is_loaded() {
            return None;
        }
        match self.detector.load_error() {
            Some(error) => Some(error.into()),
            None => not_installed(&self.files, ONNXRUNTIME_SHA256.is_some())
                .as_ref()
                .map(ModelFailure::from),
        }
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

/// Lo que se sabe sin abrir los archivos: no hay biblioteca para la plataforma o
/// no está alguno. Si están pero no sirven, lo dirá la carga.
fn not_installed(files: &DetectorFiles, supported: bool) -> Option<LoadError> {
    let is_missing =
        |path: &Path| fs::metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound);
    if !supported {
        Some(RuntimeError::UnsupportedPlatform.into())
    } else if is_missing(&files.library) {
        Some(RuntimeError::Missing.into())
    } else if is_missing(&files.model) {
        let id = COMIC_DETECTOR.id;
        Some(ModelError::Missing { id }.into())
    } else {
        None
    }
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
        let found = |supported| not_installed(&files, supported).map(kind);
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
